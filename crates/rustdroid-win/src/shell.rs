use std::path::Path;
use std::process::Command;

use crate::{Result, WinError};

/// Registers `.apk` file association for the current Windows user (`HKCU\Software\Classes`)
/// without requiring Administrator privileges.
#[cfg(windows)]
pub fn register_apk_association(rustdroid_exe: &Path) -> Result<()> {
    let exe = rustdroid_exe.display().to_string();
    let command_value = format!("\"{exe}\" run \"%1\"");

    run_reg(&[
        "add",
        r"HKCU\Software\Classes\.apk",
        "/ve",
        "/d",
        "RustDroid.Apk",
        "/f",
    ])?;
    run_reg(&[
        "add",
        r"HKCU\Software\Classes\RustDroid.Apk",
        "/ve",
        "/d",
        "Android Application Package (RustDroid)",
        "/f",
    ])?;
    run_reg(&[
        "add",
        r"HKCU\Software\Classes\RustDroid.Apk\shell\open\command",
        "/ve",
        "/d",
        &command_value,
        "/f",
    ])?;
    Ok(())
}

#[cfg(not(windows))]
pub fn register_apk_association(_rustdroid_exe: &Path) -> Result<()> {
    Err(WinError::ShellFailed(
        "file association is only supported on Windows".into(),
    ))
}

/// Creates a Windows `.lnk` shortcut pointing to `rustdroid.exe launch <package>`.
#[cfg(windows)]
pub fn create_app_shortcut(
    shortcut_path: &Path,
    rustdroid_exe: &Path,
    package_name: &str,
    icon_path: Option<&Path>,
) -> Result<()> {
    let lnk = escape_ps(&shortcut_path.display().to_string());
    let target = escape_ps(&rustdroid_exe.display().to_string());
    let args = escape_ps(&format!("launch \"{package_name}\""));

    let mut script = format!(
        "$ws = New-Object -ComObject WScript.Shell; \
         $s = $ws.CreateShortcut('{lnk}'); \
         $s.TargetPath = '{target}'; \
         $s.Arguments = '{args}';"
    );
    if let Some(icon) = icon_path {
        let icon_str = escape_ps(&icon.display().to_string());
        script.push_str(&format!(" $s.IconLocation = '{icon_str}';"));
    }
    script.push_str(" $s.Save()");

    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()?;
    if !status.success() {
        return Err(WinError::ShellFailed(format!(
            "failed to create shortcut at {}",
            shortcut_path.display()
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn create_app_shortcut(
    _shortcut_path: &Path,
    _rustdroid_exe: &Path,
    _package_name: &str,
    _icon_path: Option<&Path>,
) -> Result<()> {
    Err(WinError::ShellFailed(
        "Windows shortcuts are only supported on Windows".into(),
    ))
}

/// Runs Google's AEHD `silent_install.bat` with Windows UAC elevation (no reboot required).
#[cfg(windows)]
pub fn install_aehd_driver(aehd_dir: &Path) -> Result<()> {
    let bat = aehd_dir.join("silent_install.bat");
    if !bat.is_file() {
        return Err(WinError::ShellFailed(format!(
            "AEHD installer not found at {}",
            bat.display()
        )));
    }

    let bat_str = escape_ps(&bat.display().to_string());
    let dir_str = escape_ps(&aehd_dir.display().to_string());
    let script = format!(
        "$p = Start-Process -FilePath '{bat_str}' \
         -WorkingDirectory '{dir_str}' -Verb RunAs -Wait -PassThru; \
         exit $p.ExitCode"
    );

    let status = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .status()?;
    if !status.success() {
        return Err(WinError::ShellFailed(format!(
            "AEHD driver installer exited with status {status}"
        )));
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn install_aehd_driver(_aehd_dir: &Path) -> Result<()> {
    Err(WinError::ShellFailed(
        "AEHD driver is only supported on Windows".into(),
    ))
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<()> {
    let status = Command::new("reg").args(args).status()?;
    if !status.success() {
        return Err(WinError::ShellFailed(format!(
            "reg.exe exited with status {status}"
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn escape_ps(input: &str) -> String {
    input.replace('\'', "''")
}
