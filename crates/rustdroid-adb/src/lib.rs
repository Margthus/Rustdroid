use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use thiserror::Error;
use tracing::{debug, info};

pub type Result<T> = std::result::Result<T, AdbError>;

#[derive(Debug, Error)]
pub enum AdbError {
    #[error("I/O error executing adb: {0}")]
    Io(#[from] std::io::Error),

    #[error("adb command failed: {0}")]
    CommandFailed(String),

    #[error("timed out waiting for Android guest to finish booting")]
    BootTimeout,
}

/// Result of a smart APK installation check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    AlreadyUpToDate,
}

/// Thin ADB automation client targeting the local headless Android VM.
#[derive(Debug, Clone)]
pub struct AdbClient {
    adb_bin: PathBuf,
    serial: String,
}

impl AdbClient {
    pub fn new(adb_bin: impl Into<PathBuf>, port: u16) -> Self {
        Self {
            adb_bin: adb_bin.into(),
            serial: format!("127.0.0.1:{port}"),
        }
    }

    pub fn with_serial(adb_bin: impl Into<PathBuf>, serial: impl Into<String>) -> Self {
        Self {
            adb_bin: adb_bin.into(),
            serial: serial.into(),
        }
    }

    pub fn serial(&self) -> &str {
        &self.serial
    }

    /// Returns `true` if this serial is already online in `adb devices`.
    pub fn is_online(&self) -> bool {
        Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "get-state"])
            .output()
            .map(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "device")
            .unwrap_or(false)
    }

    pub fn connect(&self) -> Result<()> {
        if self.serial.starts_with("emulator-") {
            return Ok(());
        }
        let out = Command::new(&self.adb_bin)
            .args(["connect", &self.serial])
            .output()?;
        if !out.status.success() {
            return Err(AdbError::CommandFailed(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        Ok(())
    }

    pub fn disconnect(&self) -> Result<()> {
        if self.serial.starts_with("emulator-") {
            return Ok(());
        }
        let _ = Command::new(&self.adb_bin)
            .args(["disconnect", &self.serial])
            .output()?;
        Ok(())
    }

    /// Gracefully shuts down a managed Android QEMU2 emulator via `adb emu kill`.
    pub fn emu_kill(&self) -> Result<()> {
        let _ = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "emu", "kill"])
            .output()?;
        Ok(())
    }

    /// Waits until `sys.boot_completed` reports `1` on the guest.
    pub fn wait_for_boot(&self, timeout: Duration) -> Result<()> {
        self.wait_for_boot_with_check(timeout, || Ok(()))
    }

    /// Waits until `sys.boot_completed` reports `1`, invoking `check_alive` every tick
    /// so we fail fast if the underlying VM process exited unexpectedly.
    pub fn wait_for_boot_with_check<F>(&self, timeout: Duration, mut check_alive: F) -> Result<()>
    where
        F: FnMut() -> std::result::Result<(), String>,
    {
        let start = Instant::now();
        let deadline = start + timeout;
        let mut last_notice = Instant::now();

        while Instant::now() < deadline {
            if let Err(reason) = check_alive() {
                return Err(AdbError::CommandFailed(reason));
            }

            let _ = self.connect();
            if let Ok(val) = self.shell(&["getprop", "sys.boot_completed"]) {
                if val.trim() == "1" {
                    info!(
                        serial = %self.serial,
                        elapsed_secs = start.elapsed().as_secs(),
                        "Android guest boot completed"
                    );
                    return Ok(());
                }
            }

            if last_notice.elapsed() >= Duration::from_secs(10) {
                info!(
                    elapsed_secs = start.elapsed().as_secs(),
                    "waiting for Android to finish booting..."
                );
                last_notice = Instant::now();
            } else {
                debug!("waiting for Android boot_completed...");
            }
            thread::sleep(Duration::from_millis(300));
        }
        Err(AdbError::BootTimeout)
    }

    /// Queries the currently installed `versionCode` for a package, if installed.
    pub fn installed_version_code(&self, package: &str) -> Result<Option<i64>> {
        let out = self.shell(&["dumpsys", "package", package])?;
        Ok(parse_version_code(&out))
    }

    /// Installs (or updates) an APK only when the package is missing or has a different `versionCode`.
    pub fn install_apk_if_needed(
        &self,
        apk_path: &Path,
        package: &str,
        expected_version_code: Option<i64>,
    ) -> Result<InstallOutcome> {
        if let Some(expected) = expected_version_code
            && let Ok(Some(installed)) = self.installed_version_code(package)
            && installed == expected
        {
            info!(
                package,
                version_code = installed,
                "package already installed at matching versionCode; skipping reinstall"
            );
            return Ok(InstallOutcome::AlreadyUpToDate);
        }

        self.install_apk(apk_path)?;
        Ok(InstallOutcome::Installed)
    }

    /// Installs (or updates) an APK on the guest, granting runtime permissions
    /// and bypassing Android 14's low-targetSdk block so classic games can install cleanly.
    pub fn install_apk(&self, apk_path: &Path) -> Result<()> {
        info!(apk = %apk_path.display(), "installing APK via adb");
        let out = Command::new(&self.adb_bin)
            .args([
                "-s",
                &self.serial,
                "install",
                "-r",
                "-g",
                "--bypass-low-target-sdk-block",
            ])
            .arg(apk_path)
            .output()?;
        if out.status.success() {
            return Ok(());
        }

        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        // Fallback for older Android versions that don't recognize `--bypass-low-target-sdk-block`.
        if stderr.contains("Unknown option") || stderr.contains("bypass-low-target-sdk-block") {
            let retry = Command::new(&self.adb_bin)
                .args(["-s", &self.serial, "install", "-r", "-g"])
                .arg(apk_path)
                .output()?;
            if retry.status.success() {
                return Ok(());
            }
            return Err(AdbError::CommandFailed(
                String::from_utf8_lossy(&retry.stderr).into_owned(),
            ));
        }

        Err(AdbError::CommandFailed(stderr))
    }

    /// Lists all installed third-party (user-installed) Android packages.
    pub fn list_third_party_packages(&self) -> Result<Vec<String>> {
        let out = self.shell(&["pm", "list", "packages", "-3"])?;
        Ok(parse_package_list(&out))
    }

    /// Returns `true` if the target package currently has a running process.
    pub fn is_app_running(&self, package: &str) -> bool {
        self.shell(&["pidof", package])
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    /// Locks display rotation and virtual accelerometer to upright (0°) so sensorPortrait
    /// games (e.g. Unity / Subway Surfers) never flip 180° upside down.
    pub fn lock_upright_rotation(&self) {
        if self.serial.starts_with("emulator-") {
            let _ = Command::new(&self.adb_bin)
                .args([
                    "-s",
                    &self.serial,
                    "emu",
                    "sensor",
                    "set",
                    "acceleration",
                    "0:9.77622:0.813417",
                ])
                .output();
        }
        let _ = self.shell(&["settings", "put", "system", "accelerometer_rotation", "0"]);
        let _ = self.shell(&["settings", "put", "system", "user_rotation", "0"]);
        let _ = self.shell(&["settings", "put", "global", "development_settings_enabled", "1"]);
        let _ = self.shell(&["settings", "put", "global", "force_resizable_activities", "1"]);
        let _ = self.shell(&["settings", "put", "global", "enable_non_resizable_multi_window", "1"]);
    }

    /// Wakes the virtual display and dismisses the keyguard so apps render immediately
    /// without staying on a black screen waiting for a click.
    pub fn wake_and_unlock(&self) {
        let _ = self.shell(&["input", "keyevent", "KEYCODE_WAKEUP"]);
        let _ = self.shell(&["wm", "dismiss-keyguard"]);
    }

    /// Hides Android's system status/navigation bars so the app fills the native window cleanly.
    pub fn enable_immersive_mode(&self) {
        let _ = self.shell(&["settings", "put", "global", "policy_control", "immersive.full=*"]);
    }

    /// Launches an Android app directly on the main display (used in Direct Native GPU mode).
    pub fn launch_app(&self, package: &str, launchable_activity: Option<&str>) -> Result<()> {
        if let Some(activity) = launchable_activity {
            let component = format!("{package}/{activity}");
            if self
                .shell(&["am", "start", "-W", "-n", &component])
                .is_ok()
            {
                return Ok(());
            }
        }
        let _ = self.shell(&[
            "monkey",
            "-p",
            package,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ])?;
        Ok(())
    }

    /// Force-stops an Android app cleanly.
    pub fn force_stop(&self, package: &str) -> Result<()> {
        let _ = self.shell(&["am", "force-stop", package])?;
        Ok(())
    }

    /// Gracefully powers off the Android guest so `userdata.qcow2` flushes cleanly.
    pub fn shutdown_guest(&self) -> Result<()> {
        let _ = self.shell(&["reboot", "-p"]);
        Ok(())
    }

    pub fn shell(&self, args: &[&str]) -> Result<String> {
        let out = Command::new(&self.adb_bin)
            .args(["-s", &self.serial, "shell"])
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(AdbError::CommandFailed(
                String::from_utf8_lossy(&out.stderr).into_owned(),
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

pub(crate) fn parse_version_code(dumpsys_output: &str) -> Option<i64> {
    for line in dumpsys_output.lines() {
        if let Some(idx) = line.find("versionCode=") {
            let rest = &line[idx + "versionCode=".len()..];
            let digits: String = rest
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '-')
                .collect();
            if let Ok(code) = digits.parse::<i64>() {
                return Some(code);
            }
        }
    }
    None
}

pub(crate) fn parse_package_list(pm_output: &str) -> Vec<String> {
    let mut pkgs: Vec<String> = pm_output
        .lines()
        .filter_map(|line| line.trim().strip_prefix("package:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    pkgs.sort();
    pkgs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_version_code_from_dumpsys() {
        let sample = "  Packages:\n    Package [com.example.game] (abcd):\n      versionCode=1042 minSdk=24 targetSdk=34\n      versionName=1.4.2\n";
        assert_eq!(parse_version_code(sample), Some(1042));
        assert_eq!(parse_version_code("Unable to find package"), None);
    }

    #[test]
    fn parses_third_party_package_list() {
        let sample = "package:com.b.app\npackage:com.a.game\n\n";
        assert_eq!(
            parse_package_list(sample),
            vec!["com.a.game".to_string(), "com.b.app".to_string()]
        );
    }
}
