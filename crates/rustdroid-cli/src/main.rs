use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use rustdroid_adb::AdbClient;
use rustdroid_apk::{AppOrientation, extract_icon_bytes, inspect_apk};
use rustdroid_core::{AppConfig, DisplayConfig, RustDroidPaths};
use rustdroid_runtime::{
    ImageProfile, RuntimeComponent, RuntimeManifest, RuntimeStatus, download_aehd,
    import_local_image, install_component, install_managed_emulator, install_system_image,
};
use rustdroid_stream::{StreamLaunchSpec, run_window_session};
use rustdroid_vm::{
    EmulatorHandle, EmulatorLaunchSpec, QemuLaunchSpec, VmHandle, ensure_userdata_disk,
    is_qmp_reachable, reset_avd_state, shutdown_via_qmp,
};
use rustdroid_win::hypervisor::detect_hypervisor;
use rustdroid_win::icon::png_to_ico;
use rustdroid_win::shell::{create_app_shortcut, install_aehd_driver, register_apk_association};
use rustdroid_win::window::customize_emulator_window;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum SetupProfile {
    /// Android 11 (API 30) with all 4 ABIs (x86_64, x86, arm64-v8a, armeabi-v7a) + ARM translation.
    Game,
    /// Minimal pure open-source AOSP Android 14 (API 34, x86_64 only).
    Aosp,
}

impl From<SetupProfile> for ImageProfile {
    fn from(value: SetupProfile) -> Self {
        match value {
            SetupProfile::Game => ImageProfile::Game,
            SetupProfile::Aosp => ImageProfile::AospMinimal,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "rustdroid",
    version,
    about = "Lightweight, headless, single-window Android APK runner for Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Check Windows hypervisor (WHPX/AEHD), runtime tools, VM state, and AOSP image.
    Doctor,

    /// Automatically download and configure all runtime components (ADB, scrcpy, Android QEMU2, Android image).
    Setup {
        /// Re-download and overwrite already installed runtime components (also resets VM snapshot if image changes).
        #[arg(long)]
        force: bool,
        /// Only initialize directories and config.toml without downloading binaries.
        #[arg(long)]
        skip_download: bool,
        /// System image profile (`game` = full 4-ABI + ARM translation; `aosp` = minimal x86_64 only).
        #[arg(long, value_enum, default_value_t = SetupProfile::Game)]
        profile: SetupProfile,
        /// Optional Android API level override (defaults to 30 for `game`, 34 for `aosp`).
        #[arg(long)]
        api_level: Option<u32>,
    },

    /// Import a local AOSP + microG image folder or .zip bundle.
    ImportImage {
        /// Path to an image directory or .zip containing kernel/kernel-ranchu, ramdisk.img, and system.img.
        source: PathBuf,
    },

    /// Inspect an .apk file in pure Rust (package name, version, ABIs, activity, icon).
    Inspect {
        /// Path to the .apk file.
        apk: PathBuf,
    },

    /// Install (if needed) and run an .apk in a single headless-backed window.
    Run {
        /// Path to the .apk file.
        apk: PathBuf,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        fullscreen: bool,
        /// Keep the background VM running after closing the app window.
        #[arg(long)]
        no_shutdown: bool,
        /// Force slow software CPU emulation (TCG) when BIOS VT-x/SVM is disabled.
        #[arg(long)]
        software_cpu: bool,
        /// Print live FPS counter in the terminal (stream mode).
        #[arg(long)]
        show_fps: bool,
        /// Use scrcpy H.264 virtual-display streaming instead of Direct Native GPU rendering.
        #[arg(long)]
        stream: bool,
    },

    /// Launch an already-installed Android package directly in a single window.
    Launch {
        /// Android package ID (e.g. com.example.app).
        package: String,
        /// Optional window title override.
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        width: Option<u32>,
        #[arg(long)]
        height: Option<u32>,
        #[arg(long)]
        fullscreen: bool,
        /// Keep the background VM running after closing the app window.
        #[arg(long)]
        no_shutdown: bool,
        /// Print live FPS counter in the terminal (stream mode).
        #[arg(long)]
        show_fps: bool,
        /// Use scrcpy H.264 virtual-display streaming instead of Direct Native GPU rendering.
        #[arg(long)]
        stream: bool,
    },

    /// List third-party apps installed inside the running Android VM.
    Apps,

    /// Gracefully stop any running background RustDroid VM.
    Stop,

    /// Create a Windows Desktop shortcut (.lnk) with the APK's extracted icon.
    Shortcut {
        /// Path to the .apk file.
        apk: PathBuf,
        /// Custom output path for the .lnk file (defaults to Desktop).
        #[arg(long)]
        output: Option<PathBuf>,
    },

    /// Register .apk double-click file association for the current Windows user.
    Register,

    /// Download and install Google's open-source AEHD hypervisor driver (no reboot required).
    InstallAccel,
}

enum RunningEngine {
    ManagedEmulator(EmulatorHandle),
    RawQemu(VmHandle),
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .without_time()
        .init();

    let cli = Cli::parse();
    let paths = RustDroidPaths::discover().context("failed to discover RustDroid paths")?;

    match cli.command {
        Commands::Doctor => cmd_doctor(&paths),
        Commands::Setup {
            force,
            skip_download,
            profile,
            api_level,
        } => cmd_setup(&paths, force, skip_download, profile.into(), api_level),
        Commands::ImportImage { source } => cmd_import_image(&paths, &source),
        Commands::Inspect { apk } => cmd_inspect(&apk),
        Commands::Run {
            apk,
            width,
            height,
            fullscreen,
            no_shutdown,
            software_cpu,
            show_fps,
            stream,
        } => cmd_run(
            &paths,
            &apk,
            width,
            height,
            fullscreen,
            no_shutdown,
            software_cpu,
            show_fps,
            stream,
        ),
        Commands::Launch {
            package,
            title,
            width,
            height,
            fullscreen,
            no_shutdown,
            show_fps,
            stream,
        } => cmd_launch(
            &paths,
            &package,
            title.as_deref(),
            width,
            height,
            fullscreen,
            no_shutdown,
            show_fps,
            stream,
        ),
        Commands::Apps => cmd_apps(&paths),
        Commands::Stop => cmd_stop(&paths),
        Commands::Shortcut { apk, output } => cmd_shortcut(&paths, &apk, output.as_deref()),
        Commands::Register => cmd_register(),
        Commands::InstallAccel => cmd_install_accel(&paths),
    }
}

fn cmd_doctor(paths: &RustDroidPaths) -> Result<()> {
    let hv = detect_hypervisor();
    let rt = RuntimeStatus::discover(paths);
    let cfg = AppConfig::load_or_default(&paths.config_file)?;
    let vm_running = is_any_vm_running(&rt, &cfg);

    println!("RustDroid Doctor");
    println!("================");
    println!("Data Root        : {}", paths.root.display());
    println!("Config File      : {}", paths.config_file.display());
    println!(
        "VM Profile       : {} vCPU | {} MB RAM | {} GB qcow2 | ADB :{}",
        cfg.vm.cpu_cores, cfg.vm.memory_mb, cfg.vm.userdata_gb, cfg.vm.adb_port
    );
    println!(
        "VM State         : {}",
        if vm_running { "RUNNING" } else { "STOPPED" }
    );
    println!();
    println!("Windows Hypervisor:");
    println!("  WHPX DLL       : {}", status_label(hv.whpx_dll_present));
    println!(
        "  WHPX Enabled   : {}",
        status_label(hv.whpx_hypervisor_present)
    );
    println!(
        "  AEHD Driver    : {}",
        status_label(hv.aehd_driver_present)
    );
    println!("  Selected Accel : {}", hv.best_accelerator());
    println!();
    println!("Runtime Components:");
    println!(
        "  Android QEMU2  : {}",
        path_status(rt.emulator_bin.as_deref())
    );
    println!("  QEMU x86_64    : {}", path_status(rt.qemu_bin.as_deref()));
    println!("  ADB            : {}", path_status(rt.adb_bin.as_deref()));
    println!("  scrcpy         : {}", path_status(rt.scrcpy_bin.as_deref()));
    println!(
        "  AOSP x86_64    : {} ({})",
        status_label(rt.image_ready),
        rt.image_dir.display()
    );
    println!();
    if rt.is_ready_to_run() {
        println!("Status: READY to run APKs.");
    } else {
        println!("Status: INCOMPLETE — run `rustdroid setup` to download all required components automatically.");
    }

    Ok(())
}

fn cmd_setup(
    paths: &RustDroidPaths,
    force: bool,
    skip_download: bool,
    profile: ImageProfile,
    api_level: Option<u32>,
) -> Result<()> {
    paths.ensure_layout()?;
    let cfg = AppConfig::load_or_default(&paths.config_file)?;
    if !paths.config_file.exists() {
        cfg.save(&paths.config_file)?;
        println!("Created default config at {}", paths.config_file.display());
    } else {
        println!("Existing config kept at {}", paths.config_file.display());
    }
    println!(
        "Initialized RustDroid directory layout at {}",
        paths.root.display()
    );

    if skip_download {
        return Ok(());
    }

    let manifest = RuntimeManifest::default();
    for component in [RuntimeComponent::PlatformTools, RuntimeComponent::Scrcpy] {
        if let Some(spec) = manifest.component_spec(component) {
            println!("[1/4..2/4] Installing {} ...", spec.name);
            let dir = install_component(paths, spec, false)
                .with_context(|| format!("failed to install {}", spec.name))?;
            println!("  -> Ready at {}", dir.display());
        }
    }

    println!("[3/4] Installing Android QEMU2 engine (WHPX/AEHD + Vulkan/GLES GPU) ...");
    let emu_dir = install_managed_emulator(paths, false)
        .context("failed to install Android QEMU2 emulator")?;
    println!("  -> Ready at {}", emu_dir.display());

    let api = api_level.unwrap_or_else(|| profile.default_api_level());
    println!(
        "[4/4] Installing Android API {api} x86_64 image ({:?} profile) ...",
        profile
    );
    let img_dir = install_system_image(paths, profile, api, force)
        .context("failed to install Android x86_64 system image")?;
    if force {
        let _ = reset_avd_state(paths, &cfg.instance_name);
        println!("  -> Reset cached VM snapshot/state for clean new image boot.");
    }
    println!("  -> Ready at {}", img_dir.display());

    println!();
    println!("All RustDroid components are installed and ready!");
    println!("Run `rustdroid doctor` to verify or `rustdroid run <app.apk>` to launch an app.");
    Ok(())
}

fn cmd_import_image(paths: &RustDroidPaths, source: &Path) -> Result<()> {
    paths.ensure_layout()?;
    let dest = import_local_image(paths, source)?;
    println!("Imported AOSP + microG image into {}", dest.display());
    Ok(())
}

fn cmd_inspect(apk: &Path) -> Result<()> {
    let meta = inspect_apk(apk).with_context(|| format!("failed to inspect {}", apk.display()))?;
    println!("APK Inspection: {}", apk.display());
    println!("  Package Name   : {}", meta.package_name);
    println!(
        "  App Label      : {}",
        meta.app_label.as_deref().unwrap_or("(resource ref / unknown)")
    );
    println!(
        "  Version        : {} (code: {})",
        meta.version_name.as_deref().unwrap_or("?"),
        meta.version_code
            .map(|c| c.to_string())
            .unwrap_or_else(|| "?".into())
    );
    println!(
        "  SDK            : min={} target={}",
        meta.min_sdk
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into()),
        meta.target_sdk
            .map(|v| v.to_string())
            .unwrap_or_else(|| "?".into())
    );
    println!(
        "  Launch Activity: {}",
        meta.launchable_activity.as_deref().unwrap_or("(none)")
    );
    println!(
        "  Native ABIs    : {}",
        if meta.native_abis.is_empty() {
            "none (pure DEX/Java)".to_string()
        } else {
            meta.native_abis.join(", ")
        }
    );
    println!(
        "  ARM Translation: {}",
        if meta.requires_arm_translation {
            "REQUIRED (no x86_64 .so found)"
        } else {
            "not required"
        }
    );
    println!(
        "  Icon Entry     : {}",
        meta.icon_entry_path.as_deref().unwrap_or("(not found)")
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn cmd_run(
    paths: &RustDroidPaths,
    apk: &Path,
    width: Option<u32>,
    height: Option<u32>,
    fullscreen: bool,
    no_shutdown: bool,
    software_cpu: bool,
    show_fps: bool,
    use_stream: bool,
) -> Result<()> {
    let meta = inspect_apk(apk).with_context(|| format!("failed to inspect {}", apk.display()))?;
    let title = meta
        .app_label
        .clone()
        .unwrap_or_else(|| meta.package_name.clone());

    info!(
        package = %meta.package_name,
        version_code = ?meta.version_code,
        orientation = ?meta.orientation,
        arm_translation = meta.requires_arm_translation,
        mode = if use_stream { "scrcpy-stream" } else { "direct-native-gpu" },
        "preparing to run APK"
    );

    // If the APK declares Portrait orientation and the user didn't pass custom dimensions,
    // open a crisp 720x1280 HD portrait window directly.
    let (eff_w, eff_h) = match (width, height, meta.orientation) {
        (None, None, AppOrientation::Portrait) => (Some(720), Some(1280)),
        _ => (width, height),
    };

    orchestrate_session(
        paths,
        Some((apk, meta.version_code)),
        &meta.package_name,
        meta.launchable_activity.as_deref(),
        &title,
        eff_w,
        eff_h,
        fullscreen,
        no_shutdown,
        software_cpu,
        show_fps,
        use_stream,
    )
}

#[allow(clippy::too_many_arguments)]
fn cmd_launch(
    paths: &RustDroidPaths,
    package: &str,
    title: Option<&str>,
    width: Option<u32>,
    height: Option<u32>,
    fullscreen: bool,
    no_shutdown: bool,
    show_fps: bool,
    use_stream: bool,
) -> Result<()> {
    let window_title = title.unwrap_or(package);
    orchestrate_session(
        paths,
        None,
        package,
        None,
        window_title,
        width,
        height,
        fullscreen,
        no_shutdown,
        false,
        show_fps,
        use_stream,
    )
}

#[allow(clippy::too_many_arguments)]
fn orchestrate_session(
    paths: &RustDroidPaths,
    apk_to_install: Option<(&Path, Option<i64>)>,
    package_name: &str,
    launchable_activity: Option<&str>,
    window_title: &str,
    width_override: Option<u32>,
    height_override: Option<u32>,
    fullscreen: bool,
    no_shutdown: bool,
    software_cpu: bool,
    show_fps: bool,
    use_stream: bool,
) -> Result<()> {
    paths.ensure_layout()?;
    let mut cfg = AppConfig::load_or_default(&paths.config_file)?;
    if software_cpu {
        cfg.vm.hypervisor = rustdroid_core::HypervisorPreference::Tcg;
    }
    let rt = RuntimeStatus::discover(paths);

    let adb_bin = rt
        .adb_bin
        .clone()
        .context("ADB binary not found. Run `rustdroid setup` first.")?;
    let scrcpy_bin = rt
        .scrcpy_bin
        .clone()
        .context("scrcpy binary not found. Run `rustdroid setup` first.")?;

    if !rt.image_ready {
        bail!(
            "AOSP x86_64 image is missing in {}. Run `rustdroid setup` first.",
            rt.image_dir.display()
        );
    }

    let mut display: DisplayConfig = cfg.display.clone();
    if let Some(w) = width_override {
        display.width = w;
    }
    if let Some(h) = height_override {
        display.height = h;
    }

    let hv = detect_hypervisor();
    if !hv.whpx_hypervisor_present && !hv.aehd_driver_present {
        tracing::warn!(
            "WHPX and AEHD are both disabled — falling back to software CPU emulation (TCG). \
             First boot may take 2-4 minutes. Enable Windows Hypervisor Platform (WHPX) for ~15s boot."
        );
    }

    let (adb, mut spawned_engine) = if let Some(emulator_bin) = rt.emulator_bin.clone() {
        let emu_spec = EmulatorLaunchSpec {
            emulator_bin,
            paths: paths.clone(),
            instance_name: cfg.instance_name.clone(),
            vm: cfg.vm.clone(),
            display: display.clone(),
            hypervisor: hv,
            headless: use_stream,
        };
        let adb = AdbClient::with_serial(adb_bin, emu_spec.adb_serial());
        let engine = if adb.is_online() {
            info!("reusing already running Android QEMU2 instance");
            None
        } else {
            Some(RunningEngine::ManagedEmulator(EmulatorHandle::spawn(
                &emu_spec,
            )?))
        };
        (adb, engine)
    } else {
        let adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
        let engine = if is_qmp_reachable(cfg.vm.qmp_port) {
            info!("reusing already running raw QEMU VM");
            None
        } else {
            let qemu_bin = rt
                .qemu_bin
                .context("No QEMU or Android Emulator binary found. Run `rustdroid setup`.")?;
            let qemu_img_bin = rt
                .qemu_img_bin
                .context("qemu-img binary not found. Run `rustdroid setup`.")?;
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
        adb.wait_for_boot_with_check(Duration::from_secs(300), || {
            if let Some(RunningEngine::ManagedEmulator(handle)) = spawned_engine.as_mut()
                && let Ok(Some(status)) = handle.try_wait()
            {
                let tail = fs::read_to_string(handle.log_path())
                    .unwrap_or_default()
                    .lines()
                    .rev()
                    .take(15)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!(
                    "Android QEMU2 exited early with {status}. Log ({}):\n{tail}",
                    handle.log_path().display()
                ));
            }
            Ok(())
        })?;
        adb.lock_upright_rotation();
        adb.wake_and_unlock();
        if let Some((apk, version_code)) = apk_to_install {
            adb.install_apk_if_needed(apk, package_name, version_code)?;
        }

        if use_stream {
            let stream_spec = StreamLaunchSpec {
                scrcpy_bin,
                adb_serial: adb.serial().to_string(),
                package_name: package_name.to_string(),
                window_title: window_title.to_string(),
                display,
                fullscreen,
                print_fps: show_fps,
                orientation: None,
            };
            let adb_waker = adb.clone();
            std::thread::spawn(move || {
                for delay_ms in [1200u64, 1500u64] {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                    let _ = adb_waker.shell(&["input", "-d", "1", "tap", "1", "1"]);
                    let _ = adb_waker.shell(&["input", "keyevent", "KEYCODE_WAKEUP"]);
                }
            });
            run_window_session(&stream_spec)?;
        } else {
            // Direct Native GPU mode: lossless RX/RTX/Intel GPU framebuffer, zero H.264 blur,
            // zero streaming latency, native Windows WASAPI audio.
            adb.enable_immersive_mode();
            adb.launch_app(package_name, launchable_activity)?;

            // Keep hiding the emulator floating side toolbar during the first few seconds
            // (Qt may spawn it slightly after the main window) and set the window title.
            let win_title = window_title.to_string();
            std::thread::spawn(move || {
                for _ in 0..20 {
                    let _ = customize_emulator_window(&win_title);
                    std::thread::sleep(Duration::from_millis(300));
                }
            });

            info!(
                package = %package_name,
                title = %window_title,
                "running in Direct Native GPU mode (close window to exit & free RAM/CPU)"
            );
            if let Some(RunningEngine::ManagedEmulator(handle)) = spawned_engine.take() {
                handle.wait()?;
            }
        }
        Ok(())
    })();

    if let Some(engine) = spawned_engine
        && cfg.vm.shutdown_on_window_close
        && !no_shutdown
    {
        info!("app window closed; shutting down headless VM to free RAM/CPU");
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
    }

    session_result
}

fn cmd_apps(paths: &RustDroidPaths) -> Result<()> {
    let cfg = AppConfig::load_or_default(&paths.config_file)?;
    let rt = RuntimeStatus::discover(paths);
    let adb = resolve_active_adb(&rt, &cfg)?;
    let pkgs = adb.list_third_party_packages()?;
    if pkgs.is_empty() {
        println!("No third-party apps installed yet.");
    } else {
        for pkg in pkgs {
            println!("{pkg}");
        }
    }
    Ok(())
}

fn cmd_stop(paths: &RustDroidPaths) -> Result<()> {
    let cfg = AppConfig::load_or_default(&paths.config_file)?;
    let rt = RuntimeStatus::discover(paths);

    if let Some(adb_bin) = rt.adb_bin.clone() {
        let emu_serial = emulator_serial_for(&cfg);
        let emu_adb = AdbClient::with_serial(adb_bin.clone(), emu_serial);
        if emu_adb.is_online() {
            let _ = emu_adb.emu_kill();
            println!("Stopped headless Android QEMU2 instance.");
            return Ok(());
        }

        if is_qmp_reachable(cfg.vm.qmp_port) {
            let raw_adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
            let _ = raw_adb.shutdown_guest();
            let _ = raw_adb.disconnect();
            shutdown_via_qmp(cfg.vm.qmp_port, Duration::from_secs(6))?;
            println!("Stopped RustDroid QEMU VM cleanly.");
            return Ok(());
        }
    }

    println!("RustDroid VM is already stopped.");
    Ok(())
}

fn cmd_shortcut(paths: &RustDroidPaths, apk: &Path, output: Option<&Path>) -> Result<()> {
    paths.ensure_layout()?;
    let meta = inspect_apk(apk)?;
    let app_name = meta.app_label.as_deref().unwrap_or(&meta.package_name);

    let icon_path = if let Some(png_bytes) = extract_icon_bytes(apk)? {
        let ico_bytes = png_to_ico(&png_bytes)?;
        let out_ico = paths.icons_dir.join(format!("{}.ico", meta.package_name));
        fs::write(&out_ico, ico_bytes)?;
        Some(out_ico)
    } else {
        None
    };

    let shortcut_path = match output {
        Some(p) => p.to_path_buf(),
        None => {
            let user_profile = std::env::var_os("USERPROFILE")
                .context("USERPROFILE environment variable not set")?;
            PathBuf::from(user_profile)
                .join("Desktop")
                .join(format!("{app_name}.lnk"))
        }
    };

    let exe = std::env::current_exe()?;
    create_app_shortcut(&shortcut_path, &exe, &meta.package_name, icon_path.as_deref())?;
    println!("Created shortcut: {}", shortcut_path.display());
    Ok(())
}

fn cmd_register() -> Result<()> {
    let exe = std::env::current_exe()?;
    register_apk_association(&exe)?;
    println!(
        "Registered .apk file association -> \"{}\" run \"%1\"",
        exe.display()
    );
    Ok(())
}

fn cmd_install_accel(paths: &RustDroidPaths) -> Result<()> {
    paths.ensure_layout()?;
    let hv = detect_hypervisor();
    if hv.whpx_hypervisor_present || hv.aehd_driver_present {
        println!(
            "Hardware acceleration is already available ({}).",
            hv.best_accelerator()
        );
        return Ok(());
    }

    println!("Downloading Google open-source AEHD v2.2.0 hypervisor driver ...");
    let aehd_dir = download_aehd(paths, false)?;
    println!("Installing AEHD driver (accept the Windows UAC prompt — no reboot required) ...");
    install_aehd_driver(&aehd_dir)?;

    let hv_after = detect_hypervisor();
    println!(
        "Done! Active accelerator: {}",
        hv_after.best_accelerator()
    );
    Ok(())
}

fn emulator_serial_for(cfg: &AppConfig) -> String {
    let port = if cfg.vm.adb_port % 2 == 1 && cfg.vm.adb_port > 5554 {
        cfg.vm.adb_port - 1
    } else if cfg.vm.adb_port == 5555 {
        5554
    } else {
        cfg.vm.adb_port & !1
    };
    format!("emulator-{port}")
}

fn is_any_vm_running(rt: &RuntimeStatus, cfg: &AppConfig) -> bool {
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

fn resolve_active_adb(rt: &RuntimeStatus, cfg: &AppConfig) -> Result<AdbClient> {
    let adb_bin = rt
        .adb_bin
        .clone()
        .context("ADB binary not found. Run `rustdroid setup` first.")?;

    let emu_adb = AdbClient::with_serial(adb_bin.clone(), emulator_serial_for(cfg));
    if emu_adb.is_online() {
        return Ok(emu_adb);
    }

    if is_qmp_reachable(cfg.vm.qmp_port) {
        let raw_adb = AdbClient::new(adb_bin, cfg.vm.adb_port);
        raw_adb.connect()?;
        return Ok(raw_adb);
    }

    bail!("No running RustDroid VM detected.")
}

fn status_label(ok: bool) -> &'static str {
    if ok { "OK" } else { "MISSING" }
}

fn path_status(path: Option<&Path>) -> String {
    match path {
        Some(p) => format!("OK ({})", p.display()),
        None => "MISSING".to_string(),
    }
}
