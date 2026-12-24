pub mod emulator;
pub mod qmp;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustdroid_core::{GpuBackend, HypervisorPreference, VmConfig};
use rustdroid_win::hypervisor::HypervisorReport;
use thiserror::Error;
use tracing::{info, warn};

pub use emulator::{
    EmulatorHandle, EmulatorLaunchSpec, build_emulator_args, prepare_avd_instance, reset_avd_state,
};
pub use qmp::{QmpClient, is_qmp_reachable};

pub type Result<T> = std::result::Result<T, VmError>;

#[derive(Debug, Error)]
pub enum VmError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("failed to create persistent userdata.qcow2 disk: {0}")]
    DiskCreationFailed(String),

    #[error("QMP protocol error: {0}")]
    QmpProtocol(String),
}

/// Complete specification needed to launch a headless Android QEMU instance.
#[derive(Debug, Clone)]
pub struct QemuLaunchSpec {
    pub qemu_bin: PathBuf,
    pub kernel: PathBuf,
    pub ramdisk: PathBuf,
    pub system_img: PathBuf,
    pub vendor_img: Option<PathBuf>,
    pub vbmeta_img: Option<PathBuf>,
    pub userdata_qcow2: PathBuf,
    pub vm: VmConfig,
    pub hypervisor: HypervisorReport,
}

/// Ensures the persistent `userdata.qcow2` disk exists, creating it via `qemu-img` if needed.
pub fn ensure_userdata_disk(
    qemu_img_bin: &Path,
    userdata_path: &Path,
    size_gb: u32,
) -> Result<()> {
    if userdata_path.is_file() {
        return Ok(());
    }
    if let Some(parent) = userdata_path.parent() {
        fs::create_dir_all(parent)?;
    }

    let size_arg = format!("{size_gb}G");
    let status = Command::new(qemu_img_bin)
        .args(["create", "-f", "qcow2"])
        .arg(userdata_path)
        .arg(&size_arg)
        .status()?;

    if !status.success() {
        return Err(VmError::DiskCreationFailed(format!(
            "qemu-img exited with status {status}"
        )));
    }
    Ok(())
}

/// Builds headless QEMU command-line arguments for Android + WHPX/AEHD + persistent qcow2.
pub fn build_qemu_args(spec: &QemuLaunchSpec) -> Vec<String> {
    let accel = resolve_accel(spec.vm.hypervisor, &spec.hypervisor);

    let mut args = vec![
        "-name".into(),
        "RustDroid-Android".into(),
        "-machine".into(),
        "q35".into(),
        "-accel".into(),
        accel.into(),
        "-cpu".into(),
        if accel.starts_with("tcg") {
            "qemu64".into()
        } else {
            "host".into()
        },
        "-smp".into(),
        spec.vm.cpu_cores.to_string(),
        "-m".into(),
        format!("{}M", spec.vm.memory_mb),
        // Always headless: the user only sees the streamed single-app window.
        "-display".into(),
        "none".into(),
        "-serial".into(),
        "none".into(),
        // Audio is streamed directly by scrcpy with lower latency than QEMU audio devices.
        "-audiodev".into(),
        "none,id=audio0".into(),
        // Fast hardware RNG entropy for quick Android boot.
        "-device".into(),
        "virtio-rng-pci".into(),
        "-kernel".into(),
        spec.kernel.display().to_string(),
        "-initrd".into(),
        spec.ramdisk.display().to_string(),
        "-append".into(),
        "console=ttyS0 androidboot.hardware=rustdroid androidboot.selinux=permissive".into(),
        // Read-only base system image
        "-drive".into(),
        format!(
            "file={},format=raw,if=virtio,readonly=on",
            spec.system_img.display()
        ),
        // Persistent user data disk (saves, logins, installed APKs)
        "-drive".into(),
        format!(
            "file={},format=qcow2,if=virtio",
            spec.userdata_qcow2.display()
        ),
    ];

    if let Some(vendor) = &spec.vendor_img {
        args.push("-drive".into());
        args.push(format!(
            "file={},format=raw,if=virtio,readonly=on",
            vendor.display()
        ));
    }

    if let Some(vbmeta) = &spec.vbmeta_img {
        args.push("-drive".into());
        args.push(format!(
            "file={},format=raw,if=virtio,readonly=on",
            vbmeta.display()
        ));
    }

    // User-mode networking with localhost ADB port forwarding
    args.extend([
        "-netdev".into(),
        format!(
            "user,id=net0,hostfwd=tcp:127.0.0.1:{}-:5555",
            spec.vm.adb_port
        ),
        "-device".into(),
        "virtio-net-pci,netdev=net0".into(),
        // QMP control socket for clean shutdown & future snapshot support
        "-qmp".into(),
        format!("tcp:127.0.0.1:{},server,nowait", spec.vm.qmp_port),
    ]);

    match spec.vm.gpu {
        GpuBackend::Auto | GpuBackend::Angle | GpuBackend::Gfxstream => {
            args.push("-device".into());
            args.push("virtio-gpu-pci".into());
        }
        GpuBackend::Software => {
            args.push("-vga".into());
            args.push("std".into());
        }
    }

    args
}

fn resolve_accel(pref: HypervisorPreference, host: &HypervisorReport) -> &'static str {
    match pref {
        HypervisorPreference::Whpx => "whpx,kernel-irqchip=off",
        HypervisorPreference::Aehd => "aehd",
        HypervisorPreference::Tcg => "tcg",
        HypervisorPreference::Auto => match host.best_accelerator() {
            "whpx" => "whpx,kernel-irqchip=off",
            "aehd" => "aehd",
            _ => "tcg",
        },
    }
}

/// Sends a graceful shutdown sequence to a running VM over QMP (`system_powerdown` -> `quit`).
pub fn shutdown_via_qmp(qmp_port: u16, grace_period: Duration) -> Result<()> {
    let mut qmp = QmpClient::connect(qmp_port, Duration::from_secs(2))?;
    let _ = qmp.system_powerdown();

    let deadline = Instant::now() + grace_period;
    while Instant::now() < deadline {
        if !is_qmp_reachable(qmp_port) {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }

    // Still up after grace period: request clean QEMU exit via QMP `quit`.
    if let Ok(mut qmp) = QmpClient::connect(qmp_port, Duration::from_secs(1)) {
        let _ = qmp.quit();
    }
    Ok(())
}

/// Handle to a running headless QEMU VM process.
pub struct VmHandle {
    child: Child,
    qmp_port: u16,
}

impl VmHandle {
    pub fn spawn(spec: &QemuLaunchSpec) -> Result<Self> {
        let args = build_qemu_args(spec);
        info!(bin = %spec.qemu_bin.display(), "starting headless QEMU VM");

        let child = Command::new(&spec.qemu_bin)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        Ok(Self {
            child,
            qmp_port: spec.vm.qmp_port,
        })
    }

    /// Gracefully stops the VM (QMP powerdown -> wait -> QMP quit -> process kill)
    /// so `userdata.qcow2` flushes cleanly and RAM/CPU drops to 0.
    pub fn stop(mut self) -> Result<()> {
        if let Ok(Some(_)) = self.child.try_wait() {
            return Ok(());
        }

        let _ = shutdown_via_qmp(self.qmp_port, Duration::from_secs(6));

        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(150));
        }

        if let Err(err) = self.child.kill() {
            warn!(error = %err, "failed to kill QEMU child process");
        }
        let _ = self.child.wait();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_headless_whpx_qemu_args() {
        let spec = QemuLaunchSpec {
            qemu_bin: PathBuf::from("qemu-system-x86_64.exe"),
            kernel: PathBuf::from("images/kernel"),
            ramdisk: PathBuf::from("images/ramdisk.img"),
            system_img: PathBuf::from("images/system.img"),
            vendor_img: Some(PathBuf::from("images/vendor.img")),
            vbmeta_img: None,
            userdata_qcow2: PathBuf::from("instances/default/userdata.qcow2"),
            vm: VmConfig::default(),
            hypervisor: HypervisorReport {
                whpx_dll_present: true,
                whpx_hypervisor_present: true,
                aehd_driver_present: false,
            },
        };

        let args = build_qemu_args(&spec);
        assert!(args.contains(&"none".to_string()));
        assert!(args.contains(&"whpx,kernel-irqchip=off".to_string()));
        assert!(args.contains(&"virtio-rng-pci".to_string()));
        assert!(
            args.iter()
                .any(|a| a.contains("userdata.qcow2") && a.contains("format=qcow2"))
        );
        assert!(
            args.iter()
                .any(|a| a.contains("vendor.img") && a.contains("readonly=on"))
        );
        assert!(
            args.iter()
                .any(|a| a.contains("hostfwd=tcp:127.0.0.1:5555-:5555"))
        );
    }
}
