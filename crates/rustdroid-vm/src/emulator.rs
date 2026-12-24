use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustdroid_core::{DisplayConfig, GpuBackend, HypervisorPreference, RustDroidPaths, VmConfig};
use rustdroid_win::hypervisor::HypervisorReport;
use tracing::{info, warn};

use crate::Result;

/// Launch specification for the managed portable Android QEMU2 engine (`emulator.exe`).
#[derive(Debug, Clone)]
pub struct EmulatorLaunchSpec {
    pub emulator_bin: PathBuf,
    pub paths: RustDroidPaths,
    pub instance_name: String,
    pub vm: VmConfig,
    pub display: DisplayConfig,
    pub hypervisor: HypervisorReport,
    /// When `false` (Direct Native GPU mode), renders directly to a lossless native GPU window
    /// with zero H.264 video compression. When `true`, runs headless for `scrcpy` streaming.
    pub headless: bool,
}

impl EmulatorLaunchSpec {
    /// Android emulator console port must be even (e.g. 5554 -> ADB port 5555).
    pub fn console_port(&self) -> u16 {
        if self.vm.adb_port % 2 == 1 && self.vm.adb_port > 5554 {
            self.vm.adb_port - 1
        } else if self.vm.adb_port == 5555 {
            5554
        } else {
            self.vm.adb_port & !1
        }
    }

    pub fn adb_serial(&self) -> String {
        format!("emulator-{}", self.console_port())
    }

    pub fn sysdir(&self) -> PathBuf {
        self.paths.images_dir.join("aosp-microg-x86_64")
    }

    pub fn avd_dir(&self) -> PathBuf {
        self.paths
            .instances_dir
            .join(format!("{}.avd", self.instance_name))
    }

    pub fn log_path(&self) -> PathBuf {
        self.avd_dir().join("vm.log")
    }
}

/// Removes cached snapshots and userdata for an instance (used when switching Android images).
pub fn reset_avd_state(paths: &RustDroidPaths, instance_name: &str) -> Result<()> {
    let avd_dir = paths.instances_dir.join(format!("{instance_name}.avd"));
    let ini_path = paths.instances_dir.join(format!("{instance_name}.ini"));
    if avd_dir.exists() {
        fs::remove_dir_all(&avd_dir)?;
    }
    if ini_path.exists() {
        fs::remove_file(&ini_path)?;
    }
    Ok(())
}

/// Prepares the portable, self-contained AVD directory under `%LOCALAPPDATA%\RustDroid\instances\`
/// without touching Android Studio or any global user configuration.
pub fn prepare_avd_instance(spec: &EmulatorLaunchSpec) -> Result<PathBuf> {
    let avd_home = &spec.paths.instances_dir;
    let avd_dir = spec.avd_dir();
    let ini_path = avd_home.join(format!("{}.ini", spec.instance_name));

    fs::create_dir_all(&avd_dir)?;
    // Android emulator expects `platforms/` under ANDROID_SDK_ROOT (runtime_dir) to recognize it.
    fs::create_dir_all(spec.paths.runtime_dir.join("platforms"))?;

    let (api_level, tag_id, tag_display) = detect_image_props(&spec.sysdir());

    let ini_content = format!(
        "avd.ini.encoding=UTF-8\npath={}\npath.rel=avd/{}.avd\ntarget=android-{api_level}\n",
        avd_dir.display(),
        spec.instance_name
    );
    fs::write(&ini_path, ini_content)?;

    let gpu_mode = resolve_gpu_mode(spec.vm.gpu);
    let config_content = format!(
        "AvdId={name}\n\
         PlayStore.enabled=false\n\
         abi.type=x86_64\n\
         disk.dataPartition.size={disk_gb}G\n\
         fastboot.forceColdBoot=no\n\
         hw.arc=false\n\
         hw.audioInput=no\n\
         hw.audioOutput=yes\n\
         hw.battery=yes\n\
         hw.cpu.arch=x86_64\n\
         hw.cpu.ncore={cores}\n\
         hw.gpu.enabled=yes\n\
         hw.gpu.mode={gpu_mode}\n\
         hw.keyboard=yes\n\
         hw.lcd.density={dpi}\n\
         hw.lcd.height={height}\n\
         hw.lcd.width={width}\n\
         hw.ramSize={ram_mb}\n\
         image.sysdir.1=../images/aosp-microg-x86_64/\n\
         tag.display={tag_display}\n\
         tag.id={tag_id}\n",
        name = spec.instance_name,
        disk_gb = spec.vm.userdata_gb,
        cores = spec.vm.cpu_cores,
        gpu_mode = gpu_mode,
        dpi = spec.display.dpi,
        height = spec.display.height,
        width = spec.display.width,
        ram_mb = spec.vm.memory_mb,
    );
    fs::write(avd_dir.join("config.ini"), config_content)?;

    Ok(avd_dir)
}

fn detect_image_props(sysdir: &Path) -> (String, String, String) {
    let props_path = sysdir.join("source.properties");
    let content = fs::read_to_string(props_path).unwrap_or_default();
    let mut api = "30".to_string();
    let mut tag_id = "google_apis".to_string();
    let mut tag_display = "Google APIs".to_string();

    for line in content.lines() {
        if let Some((k, v)) = line.split_once('=') {
            match k.trim() {
                "AndroidVersion.ApiLevel" => api = v.trim().to_string(),
                "SystemImage.TagId" => tag_id = v.trim().to_string(),
                "SystemImage.TagDisplay" => tag_display = v.trim().to_string(),
                _ => {}
            }
        }
    }
    (api, tag_id, tag_display)
}

/// Builds Android QEMU2 (`emulator.exe`) command-line arguments.
pub fn build_emulator_args(spec: &EmulatorLaunchSpec) -> Vec<String> {
    let gpu_mode = resolve_gpu_mode(spec.vm.gpu);
    let accel_mode = match spec.vm.hypervisor {
        HypervisorPreference::Tcg => "off",
        HypervisorPreference::Whpx | HypervisorPreference::Aehd => "on",
        HypervisorPreference::Auto => "auto",
    };

    let mut args = vec![
        "-avd".into(),
        spec.instance_name.clone(),
        "-sysdir".into(),
        spec.sysdir().display().to_string(),
        "-no-boot-anim".into(),
        "-no-metrics".into(),
        "-no-snapshot".into(),
        "-port".into(),
        spec.console_port().to_string(),
        "-gpu".into(),
        gpu_mode.into(),
        "-accel".into(),
        accel_mode.into(),
        "-cores".into(),
        spec.vm.cpu_cores.to_string(),
        "-memory".into(),
        spec.vm.memory_mb.to_string(),
    ];

    if !spec.display.audio_enabled {
        args.push("-no-audio".into());
    }

    if spec.headless {
        args.push("-no-window".into());
    } else {
        args.push("-skin".into());
        args.push(format!("{}x{}", spec.display.width, spec.display.height));
    }

    args
}

fn resolve_gpu_mode(gpu: GpuBackend) -> &'static str {
    match gpu {
        // Note: `-gpu auto` combined with `-no-window` silently downgrades to CPU software
        // rendering (swiftshader/lavapipe). Using `host` enables real Vulkan/GLES hardware GPU
        // acceleration even in headless mode.
        GpuBackend::Auto | GpuBackend::Gfxstream => "host",
        GpuBackend::Angle => "angle_indirect",
        GpuBackend::Software => "swiftshader_indirect",
    }
}

/// Running headless Android QEMU2 emulator process handle.
pub struct EmulatorHandle {
    child: Child,
    log_path: PathBuf,
}

impl EmulatorHandle {
    pub fn spawn(spec: &EmulatorLaunchSpec) -> Result<Self> {
        prepare_avd_instance(spec)?;
        let args = build_emulator_args(spec);
        let log_path = spec.log_path();
        let log_file = File::create(&log_path)?;
        let err_file = log_file.try_clone()?;

        info!(
            bin = %spec.emulator_bin.display(),
            serial = %spec.adb_serial(),
            log = %log_path.display(),
            "starting headless Android QEMU2 engine"
        );

        let mut cmd = Command::new(&spec.emulator_bin);
        cmd.args(&args)
            .env("ANDROID_SDK_ROOT", &spec.paths.runtime_dir)
            .env("ANDROID_HOME", &spec.paths.runtime_dir)
            .env("ANDROID_AVD_HOME", &spec.paths.instances_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(err_file));

        if spec.vm.hypervisor == HypervisorPreference::Tcg {
            cmd.env("ANDROID_I_WANT_MY_TCG", "yes");
        }

        let child = cmd.spawn()?;

        Ok(Self { child, log_path })
    }

    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }

    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Blocks until the user closes the Direct Native GPU window (QEMU2 saves Quick Boot snapshot
    /// and releases all RAM/CPU automatically on window close).
    pub fn wait(mut self) -> Result<()> {
        let _ = self.child.wait()?;
        Ok(())
    }

    /// Waits for a graceful shutdown (triggered via `adb emu kill`) so Quick Boot snapshot
    /// and `userdata-qemu.img.qcow2` flush cleanly, then ensures termination.
    pub fn stop(mut self) -> Result<()> {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(200));
        }

        if let Err(err) = self.child.kill() {
            warn!(error = %err, "failed to kill headless emulator process");
        }
        let _ = self.child.wait();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_headless_emulator_args_with_whpx_and_angle() {
        let mut vm = VmConfig::default();
        vm.gpu = GpuBackend::Angle;
        let spec = EmulatorLaunchSpec {
            emulator_bin: PathBuf::from("emulator.exe"),
            paths: RustDroidPaths::from_root("C:/Temp/RustDroid"),
            instance_name: "default".into(),
            vm,
            display: DisplayConfig::default(),
            hypervisor: HypervisorReport {
                whpx_dll_present: true,
                whpx_hypervisor_present: true,
                aehd_driver_present: false,
            },
            headless: true,
        };

        assert_eq!(spec.console_port(), 5554);
        assert_eq!(spec.adb_serial(), "emulator-5554");

        let args = build_emulator_args(&spec);
        assert!(args.contains(&"-sysdir".to_string()));
        assert!(args.contains(&"-no-window".to_string()));
        assert!(!args.contains(&"-no-audio".to_string()));
        assert!(args.contains(&"angle_indirect".to_string()));
        assert!(args.contains(&"auto".to_string()));
        assert!(args.contains(&"5554".to_string()));
    }
}
