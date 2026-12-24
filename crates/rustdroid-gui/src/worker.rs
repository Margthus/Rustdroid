use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use eframe::egui;
use rustdroid_adb::AdbClient;
use rustdroid_core::{AppConfig, DisplayConfig, HypervisorPreference, RustDroidPaths};
use rustdroid_runtime::{
    ImageProfile, RuntimeComponent, RuntimeManifest, RuntimeStatus, download_aehd,
    install_component, install_managed_emulator, install_system_image,
};
use rustdroid_stream::{StreamLaunchSpec, run_window_session};
use rustdroid_vm::{
    EmulatorHandle, EmulatorLaunchSpec, QemuLaunchSpec, VmHandle, ensure_userdata_disk,
    is_qmp_reachable, reset_avd_state, shutdown_via_qmp,
};
use rustdroid_win::hypervisor::detect_hypervisor;
use rustdroid_win::shell::install_aehd_driver;
use rustdroid_win::window::customize_emulator_window;

/// Events emitted by background worker threads back to the egui UI loop.
#[derive(Debug, Clone)]
pub enum WorkerEvent {
    Status(String),
    Log(String),
    AppsSynced(Vec<String>),
    RefreshEnvironment,
    ExternalCommand(ExternalCommand),
    Finished { ok: bool, summary: String },
}

/// Commands forwarded from a second `rustdroid-gui` invocation (e.g. desktop shortcut or `.apk` double-click).
#[derive(Debug, Clone)]
pub enum ExternalCommand {
    Focus,
    RunApk(PathBuf),
    LaunchPackage(String),
}

/// Parameters for launching an APK or an already-installed Android package.
#[derive(Debug, Clone)]
pub struct LaunchRequest {
    pub apk_path: Option<PathBuf>,
    pub version_code: Option<i64>,
    pub package_name: String,
    pub launchable_activity: Option<String>,
    pub window_title: String,
    pub width_override: Option<u32>,
    pub height_override: Option<u32>,
    pub fullscreen: bool,
    pub no_shutdown: bool,
    pub software_cpu: bool,
    pub show_fps: bool,
    pub orientation: Option<String>,
    /// When `false` (default), uses Direct Native GPU window (lossless, zero H.264 blur, upright).
    /// When `true`, uses headless `scrcpy` H.264 stream.
    pub use_stream: bool,
}

enum RunningEngine {
    ManagedEmulator(EmulatorHandle),
    RawQemu(VmHandle),
}

fn emit(tx: &Sender<WorkerEvent>, ctx: &egui::Context, ev: WorkerEvent) {
    let _ = tx.send(ev);
    ctx.request_repaint();
}

/// Spawns a background thread to boot the headless VM, install the APK if needed,
/// open the single-window scrcpy stream, and cleanly stop the VM on close.
pub fn spawn_launch_session(
    paths: RustDroidPaths,
    req: LaunchRequest,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    thread::spawn(move || {
        let res = run_launch_session(&paths, &req, &tx, &ctx);
        emit(&tx, &ctx, WorkerEvent::RefreshEnvironment);
        match res {
            Ok(()) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: true,
                    summary: format!("{} session finished.", req.window_title),
                },
            ),
            Err(err) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: false,
                    summary: format!("Launch failed: {err:#}"),
                },
            ),
        }
    });
}

fn run_launch_session(
    paths: &RustDroidPaths,
    req: &LaunchRequest,
    tx: &Sender<WorkerEvent>,
    ctx: &egui::Context,
) -> Result<()> {
    paths.ensure_layout()?;
    let mut cfg = AppConfig::load_or_default(&paths.config_file)?;
    if req.software_cpu {
        cfg.vm.hypervisor = HypervisorPreference::Tcg;
    }

    let rt = RuntimeStatus::discover(paths);
    let adb_bin = rt
        .adb_bin
        .clone()
        .context("ADB not found. Complete installation in the System & Setup tab first.")?;
    let scrcpy_bin = rt.scrcpy_bin.clone();
    if req.use_stream && scrcpy_bin.is_none() {
        bail!("scrcpy not found. Complete installation in the System & Setup tab first.");
    }

    if !rt.image_ready {
        bail!("Android system image is missing. Run Setup in the System & Setup tab first.");
    }

    let mut display: DisplayConfig = cfg.display.clone();
    if let Some(w) = req.width_override {
        display.width = w;
    }
    if let Some(h) = req.height_override {
        display.height = h;
    }

    let hv = detect_hypervisor();
    if !hv.whpx_hypervisor_present && !hv.aehd_driver_present {
        emit(
            tx,
            ctx,
            WorkerEvent::Log(
                "Warning: WHPX and AEHD are disabled — falling back to software CPU (TCG); boot may be slow."
                    .into(),
            ),
        );
    }

    emit(
        tx,
        ctx,
        WorkerEvent::Status(if req.use_stream {
            "Preparing headless Android stream engine...".into()
        } else {
            "Preparing Direct Native GPU Android engine...".into()
        }),
    );

    let (adb, mut spawned_engine) = if let Some(emulator_bin) = rt.emulator_bin.clone() {
        let emu_spec = EmulatorLaunchSpec {
            emulator_bin,
            paths: paths.clone(),
            instance_name: cfg.instance_name.clone(),
            vm: cfg.vm.clone(),
            display: display.clone(),
            hypervisor: hv,
            headless: req.use_stream,
        };
        let adb = AdbClient::with_serial(adb_bin, emu_spec.adb_serial());
        let engine = if adb.is_online() {
            emit(
                tx,
                ctx,
                WorkerEvent::Log("Reusing already running Android QEMU2 instance.".into()),
            );
            None
        } else {
            emit(
                tx,
                ctx,
                WorkerEvent::Log(if req.use_stream {
                    "Starting headless Android QEMU2 engine...".into()
                } else {
                    "Starting Direct Native GPU Android QEMU2 engine...".into()
                }),
            );
            Some(RunningEngine::ManagedEmulator(EmulatorHandle::spawn(
                &emu_spec,
            )?))
        };
        (adb, engine)
    } else {
        let adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
        let engine = if is_qmp_reachable(cfg.vm.qmp_port) {
            emit(
                tx,
                ctx,
                WorkerEvent::Log("Reusing already running raw QEMU VM.".into()),
            );
            None
        } else {
            let qemu_bin = rt
                .qemu_bin
                .context("No QEMU or Android Emulator binary found.")?;
            let qemu_img_bin = rt.qemu_img_bin.context("qemu-img binary not found.")?;
            let userdata_qcow2 = paths.userdata_disk(&cfg.instance_name);
            ensure_userdata_disk(&qemu_img_bin, &userdata_qcow2, cfg.vm.userdata_gb)?;

            let kernel = if rt.image_dir.join("kernel-ranchu").is_file() {
                rt.image_dir.join("kernel-ranchu")
            } else {
                rt.image_dir.join("kernel")
            };

            let vm_spec = QemuLaunchSpec {
                qemu_bin,
                kernel,
                ramdisk: rt.image_dir.join("ramdisk.img"),
                system_img: rt.image_dir.join("system.img"),
                vendor_img: rt.has_vendor_img.then(|| rt.image_dir.join("vendor.img")),
                vbmeta_img: rt.has_vbmeta_img.then(|| rt.image_dir.join("vbmeta.img")),
                userdata_qcow2,
                vm: cfg.vm.clone(),
                hypervisor: hv,
            };
            Some(RunningEngine::RawQemu(VmHandle::spawn(&vm_spec)?))
        };
        (adb, engine)
    };

    let session_result = (|| -> Result<()> {
        emit(
            tx,
            ctx,
            WorkerEvent::Status("Waiting for Android guest to finish booting...".into()),
        );
        adb.wait_for_boot_with_check(Duration::from_secs(300), || {
            if let Some(RunningEngine::ManagedEmulator(handle)) = spawned_engine.as_mut()
                && let Ok(Some(status)) = handle.try_wait()
            {
                let tail = fs::read_to_string(handle.log_path())
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .take(12)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!("Android QEMU2 exited early ({status}):\n{tail}"));
            }
            Ok(())
        })?;
        emit(tx, ctx, WorkerEvent::RefreshEnvironment);

        // Lock upright orientation and wake screen before launching the app.
        adb.lock_upright_rotation();
        adb.wake_and_unlock();

        if let Some(apk) = req.apk_path.as_deref() {
            emit(
                tx,
                ctx,
                WorkerEvent::Status(format!("Installing / verifying {}...", req.window_title)),
            );
            emit(
                tx,
                ctx,
                WorkerEvent::Log(format!("Checking APK: {}", apk.display())),
            );
            adb.install_apk_if_needed(apk, &req.package_name, req.version_code)?;
        }

        if req.use_stream || !matches!(spawned_engine, Some(RunningEngine::ManagedEmulator(_))) && !adb.serial().starts_with("emulator-") {
            let scrcpy_bin = scrcpy_bin
                .clone()
                .context("scrcpy binary is required for stream mode.")?;
            emit(
                tx,
                ctx,
                WorkerEvent::Status(format!("Running {} (stream mode)...", req.window_title)),
            );
            emit(
                tx,
                ctx,
                WorkerEvent::Log(format!(
                    "Opened single-window stream: {} ({}x{})",
                    req.package_name, display.width, display.height
                )),
            );

            let stream_spec = StreamLaunchSpec {
                scrcpy_bin,
                adb_serial: adb.serial().to_string(),
                package_name: req.package_name.clone(),
                window_title: req.window_title.clone(),
                display,
                fullscreen: req.fullscreen,
                print_fps: req.show_fps,
                orientation: req.orientation.clone(),
            };
            // Wake virtual display & auto-dismiss Android 11's old-SDK warning dialog if shown.
            let adb_waker = adb.clone();
            thread::spawn(move || {
                for delay_ms in [1200u64, 1500u64] {
                    thread::sleep(Duration::from_millis(delay_ms));
                    let _ = adb_waker.shell(&["input", "-d", "1", "tap", "1", "1"]);
                    let _ = adb_waker.shell(&["input", "keyevent", "KEYCODE_WAKEUP"]);
                }
                for _ in 0..6 {
                    thread::sleep(Duration::from_millis(600));
                    if let Ok(focus) = adb_waker.shell(&["dumpsys", "window", "windows"])
                        && focus.contains("DeprecatedTargetSdkVersionDialog")
                    {
                        let _ = adb_waker.shell(&["input", "keyevent", "KEYCODE_ENTER"]);
                        thread::sleep(Duration::from_millis(200));
                        let _ = adb_waker.shell(&["input", "keyevent", "KEYCODE_DPAD_RIGHT"]);
                        let _ = adb_waker.shell(&["input", "keyevent", "KEYCODE_ENTER"]);
                        break;
                    }
                }
            });
            run_window_session(&stream_spec)?;
        } else {
            // Direct Native GPU mode: lossless GPU framebuffer, zero H.264 blur,
            // zero streaming latency, upright display, native Windows WASAPI audio.
            adb.enable_immersive_mode();
            adb.launch_app(&req.package_name, req.launchable_activity.as_deref())?;

            // Auto-dismiss Android 11's "This app was built for an older version of Android" dialog
            // so legacy games (e.g. Subway Surfers) jump straight into gameplay.
            let adb_dialog = adb.clone();
            thread::spawn(move || {
                for _ in 0..10 {
                    thread::sleep(Duration::from_millis(600));
                    if let Ok(focus) = adb_dialog.shell(&["dumpsys", "window", "windows"])
                        && focus.contains("DeprecatedTargetSdkVersionDialog")
                    {
                        let _ = adb_dialog.shell(&["input", "keyevent", "KEYCODE_ENTER"]);
                        thread::sleep(Duration::from_millis(250));
                        let _ = adb_dialog.shell(&["input", "keyevent", "KEYCODE_DPAD_RIGHT"]);
                        let _ = adb_dialog.shell(&["input", "keyevent", "KEYCODE_ENTER"]);
                        break;
                    }
                }
            });

            let win_title = req.window_title.clone();
            thread::spawn(move || {
                for _ in 0..35 {
                    let _ = customize_emulator_window(&win_title);
                    thread::sleep(Duration::from_millis(300));
                }
            });

            emit(
                tx,
                ctx,
                WorkerEvent::Status(format!("Running {} (Direct Native GPU)...", req.window_title)),
            );
            emit(
                tx,
                ctx,
                WorkerEvent::Log(format!(
                    "Launched {} in Direct Native GPU mode ({}x{}, lossless)",
                    req.package_name, display.width, display.height
                )),
            );

            if let Some(RunningEngine::ManagedEmulator(handle)) = spawned_engine.take() {
                handle.wait()?;
            }
        }
        Ok(())
    })();

    if let Some(engine) = spawned_engine
        && cfg.vm.shutdown_on_window_close
        && !req.no_shutdown
    {
        emit(
            tx,
            ctx,
            WorkerEvent::Status("Window closed — stopping background VM cleanly...".into()),
        );
        // Stop the app first so audio streams close cleanly before VM shutdown.
        let _ = adb.force_stop(&req.package_name);
        match engine {
            RunningEngine::ManagedEmulator(handle) => {
                let _ = adb.emu_kill();
                let _ = handle.stop();
            }
            RunningEngine::RawQemu(handle) => {
                let _ = adb.shutdown_guest();
                let _ = handle.stop();
                let _ = adb.disconnect();
            }
        }
        emit(
            tx,
            ctx,
            WorkerEvent::Log("Background VM stopped; RAM and CPU released.".into()),
        );
    }

    session_result
}

/// Spawns a background thread to download & install all runtime components and system image.
pub fn spawn_setup(
    paths: RustDroidPaths,
    profile: ImageProfile,
    force: bool,
    tx: Sender<WorkerEvent>,
    ctx: egui::Context,
) {
    thread::spawn(move || {
        let res = (|| -> Result<()> {
            paths.ensure_layout()?;
            let cfg = AppConfig::load_or_default(&paths.config_file)?;
            if !paths.config_file.exists() {
                cfg.save(&paths.config_file)?;
            }

            let manifest = RuntimeManifest::default();
            for (idx, comp) in [
                (1, RuntimeComponent::PlatformTools),
                (2, RuntimeComponent::Scrcpy),
            ] {
                if let Some(spec) = manifest.component_spec(comp) {
                    emit(
                        &tx,
                        &ctx,
                        WorkerEvent::Status(format!("[{idx}/4] Downloading {}...", spec.name)),
                    );
                    emit(
                        &tx,
                        &ctx,
                        WorkerEvent::Log(format!("Installing: {}", spec.name)),
                    );
                    let dir = install_component(&paths, spec, force)?;
                    emit(
                        &tx,
                        &ctx,
                        WorkerEvent::Log(format!("Ready: {}", dir.display())),
                    );
                }
            }

            emit(
                &tx,
                &ctx,
                WorkerEvent::Status("[3/4] Downloading Android QEMU2 engine...".into()),
            );
            let emu_dir = install_managed_emulator(&paths, force)?;
            emit(
                &tx,
                &ctx,
                WorkerEvent::Log(format!("Android QEMU2 ready: {}", emu_dir.display())),
            );

            let api = profile.default_api_level();
            emit(
                &tx,
                &ctx,
                WorkerEvent::Status(format!(
                    "[4/4] Downloading Android API {api} ({profile:?}) system image..."
                )),
            );
            let img_dir = install_system_image(&paths, profile, api, force)?;
            if force {
                let _ = reset_avd_state(&paths, &cfg.instance_name);
                emit(
                    &tx,
                    &ctx,
                    WorkerEvent::Log("Cleared cached VM snapshot for clean new image boot.".into()),
                );
            }
            emit(
                &tx,
                &ctx,
                WorkerEvent::Log(format!("Android image ready: {}", img_dir.display())),
            );
            Ok(())
        })();

        emit(&tx, &ctx, WorkerEvent::RefreshEnvironment);
        match res {
            Ok(()) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: true,
                    summary: "All RustDroid components are installed and ready!".into(),
                },
            ),
            Err(err) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: false,
                    summary: format!("Setup failed: {err:#}"),
                },
            ),
        }
    });
}

/// Spawns a background thread to download & install Google's open-source AEHD driver.
pub fn spawn_install_aehd(paths: RustDroidPaths, tx: Sender<WorkerEvent>, ctx: egui::Context) {
    thread::spawn(move || {
        let res = (|| -> Result<()> {
            paths.ensure_layout()?;
            emit(
                &tx,
                &ctx,
                WorkerEvent::Status("Downloading Google AEHD driver...".into()),
            );
            let dir = download_aehd(&paths, false)?;
            emit(
                &tx,
                &ctx,
                WorkerEvent::Status("Installing AEHD (accept the Windows UAC prompt)...".into()),
            );
            install_aehd_driver(&dir)?;
            Ok(())
        })();

        emit(&tx, &ctx, WorkerEvent::RefreshEnvironment);
        match res {
            Ok(()) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: true,
                    summary: "AEHD hardware acceleration driver installed.".into(),
                },
            ),
            Err(err) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: false,
                    summary: format!("AEHD installation failed: {err:#}"),
                },
            ),
        }
    });
}

/// Spawns a background thread to gracefully stop any running RustDroid VM.
pub fn spawn_stop_vm(paths: RustDroidPaths, tx: Sender<WorkerEvent>, ctx: egui::Context) {
    thread::spawn(move || {
        let res = (|| -> Result<()> {
            let cfg = AppConfig::load_or_default(&paths.config_file)?;
            let rt = RuntimeStatus::discover(&paths);
            if let Some(adb_bin) = rt.adb_bin {
                let emu_adb = AdbClient::with_serial(adb_bin.clone(), emulator_serial_for(&cfg));
                if emu_adb.is_online() {
                    emit(
                        &tx,
                        &ctx,
                        WorkerEvent::Status("Stopping Android QEMU2...".into()),
                    );
                    let _ = emu_adb.emu_kill();
                    return Ok(());
                }
                if is_qmp_reachable(cfg.vm.qmp_port) {
                    emit(&tx, &ctx, WorkerEvent::Status("Stopping QEMU VM...".into()));
                    let raw_adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
                    let _ = raw_adb.shutdown_guest();
                    let _ = raw_adb.disconnect();
                    shutdown_via_qmp(cfg.vm.qmp_port, Duration::from_secs(6))?;
                }
            }
            Ok(())
        })();

        emit(&tx, &ctx, WorkerEvent::RefreshEnvironment);
        match res {
            Ok(()) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: true,
                    summary: "Background VM stopped.".into(),
                },
            ),
            Err(err) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: false,
                    summary: format!("Failed to stop VM: {err:#}"),
                },
            ),
        }
    });
}

/// Spawns a background thread to query installed third-party packages from a running VM.
pub fn spawn_sync_apps(paths: RustDroidPaths, tx: Sender<WorkerEvent>, ctx: egui::Context) {
    thread::spawn(move || {
        let res = (|| -> Result<Vec<String>> {
            let cfg = AppConfig::load_or_default(&paths.config_file)?;
            let rt = RuntimeStatus::discover(&paths);
            let adb_bin = rt.adb_bin.context("ADB binary not found.")?;

            let emu_adb = AdbClient::with_serial(adb_bin.clone(), emulator_serial_for(&cfg));
            if emu_adb.is_online() {
                return Ok(emu_adb.list_third_party_packages()?);
            }
            if is_qmp_reachable(cfg.vm.qmp_port) {
                let raw_adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
                raw_adb.connect()?;
                return Ok(raw_adb.list_third_party_packages()?);
            }
            bail!("No running Android VM detected. Launch an app first to sync.")
        })();

        match res {
            Ok(pkgs) => {
                let count = pkgs.len();
                emit(&tx, &ctx, WorkerEvent::AppsSynced(pkgs));
                emit(
                    &tx,
                    &ctx,
                    WorkerEvent::Finished {
                        ok: true,
                        summary: format!("Synced {count} app(s) from the Android VM."),
                    },
                );
            }
            Err(err) => emit(
                &tx,
                &ctx,
                WorkerEvent::Finished {
                    ok: false,
                    summary: format!("Sync failed: {err:#}"),
                },
            ),
        }
    });
}

pub fn emulator_serial_for(cfg: &AppConfig) -> String {
    let port = if cfg.vm.adb_port % 2 == 1 && cfg.vm.adb_port > 5554 {
        cfg.vm.adb_port - 1
    } else if cfg.vm.adb_port == 5555 {
        5554
    } else {
        cfg.vm.adb_port & !1
    };
    format!("emulator-{port}")
}

pub fn is_any_vm_running(rt: &RuntimeStatus, cfg: &AppConfig) -> bool {
    if is_qmp_reachable(cfg.vm.qmp_port) {
        return true;
    }
    if let Some(adb_bin) = &rt.adb_bin {
        let emu_adb = AdbClient::with_serial(adb_bin.clone(), emulator_serial_for(cfg));
        if emu_adb.is_online() {
            return true;
        }
    }
    false
}
