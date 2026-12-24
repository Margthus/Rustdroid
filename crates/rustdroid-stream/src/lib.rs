use std::path::PathBuf;
use std::process::Command;

use rustdroid_core::DisplayConfig;
use thiserror::Error;
use tracing::info;

pub type Result<T> = std::result::Result<T, StreamError>;

#[derive(Debug, Error)]
pub enum StreamError {
    #[error("I/O error launching stream client: {0}")]
    Io(#[from] std::io::Error),

    #[error("stream client exited with error: {0}")]
    ExitedWithError(String),
}

/// Configuration for a single-window Android app stream session.
#[derive(Debug, Clone)]
pub struct StreamLaunchSpec {
    pub scrcpy_bin: PathBuf,
    pub adb_serial: String,
    pub package_name: String,
    pub window_title: String,
    pub display: DisplayConfig,
    /// Optional window borderless / fullscreen override.
    pub fullscreen: bool,
    /// Print live FPS counter in the terminal.
    pub print_fps: bool,
    /// Optional client-side scrcpy orientation (`0`, `90`, `180`, `270`).
    pub orientation: Option<String>,
}

/// Builds `scrcpy` arguments to open ONLY the target app on an isolated virtual display.
pub fn build_scrcpy_args(spec: &StreamLaunchSpec) -> Vec<String> {
    let mut args = vec![
        "--serial".into(),
        spec.adb_serial.clone(),
        format!(
            "--new-display={}x{}/{}",
            spec.display.width, spec.display.height, spec.display.dpi
        ),
        format!("--start-app={}", spec.package_name),
        "--window-title".into(),
        spec.window_title.clone(),
        "--max-fps".into(),
        spec.display.max_fps.to_string(),
        "--video-codec=h264".into(),
        "--video-bit-rate".into(),
        spec.display.video_bit_rate.to_string(),
        "--video-codec-options=operating-rate=60,priority=0".into(),
        "--video-buffer=0".into(),
        // Audio is played natively with zero latency by the QEMU2 host audio backend,
        // avoiding Android 11 scrcpy audio-capture errors and saving guest CPU for higher FPS.
        "--no-audio".into(),
        "--no-vd-system-decorations".into(),
        "--stay-awake".into(),
        "--render-driver=direct3d".into(),
    ];

    if spec.fullscreen {
        args.push("--fullscreen".into());
    }

    if spec.print_fps {
        args.push("--print-fps".into());
    }

    if let Some(orient) = &spec.orientation {
        // `--capture-orientation` rotates both the video stream AND touch/mouse coordinates together,
        // avoiding inverted controls that happen with client-side `--display-orientation`.
        args.push(format!("--capture-orientation={orient}"));
    }

    args
}

/// Launches the single-window stream and blocks until the user closes the window.
pub fn run_window_session(spec: &StreamLaunchSpec) -> Result<()> {
    let args = build_scrcpy_args(spec);
    info!(
        package = %spec.package_name,
        title = %spec.window_title,
        width = spec.display.width,
        height = spec.display.height,
        "opening single-window Android stream"
    );

    let status = Command::new(&spec.scrcpy_bin).args(&args).status()?;
    if !status.success() {
        return Err(StreamError::ExitedWithError(format!(
            "scrcpy exited with status {status}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_virtual_display_single_app_args() {
        let spec = StreamLaunchSpec {
            scrcpy_bin: PathBuf::from("scrcpy.exe"),
            adb_serial: "127.0.0.1:5555".into(),
            package_name: "com.example.game".into(),
            window_title: "Example Game".into(),
            display: DisplayConfig::default(),
            fullscreen: false,
            print_fps: false,
            orientation: None,
        };

        let args = build_scrcpy_args(&spec);
        assert!(args.contains(&"--new-display=720x1280/240".to_string()));
        assert!(args.contains(&"--start-app=com.example.game".to_string()));
        assert!(args.contains(&"Example Game".to_string()));
        assert!(args.contains(&"--render-driver=direct3d".to_string()));
        assert!(args.contains(&"--no-audio".to_string()));
    }

    #[test]
    fn supports_muted_fullscreen_profile() {
        let mut display = DisplayConfig::default();
        display.audio_enabled = false;
        let spec = StreamLaunchSpec {
            scrcpy_bin: PathBuf::from("scrcpy.exe"),
            adb_serial: "127.0.0.1:5555".into(),
            package_name: "com.example.game".into(),
            window_title: "Game".into(),
            display,
            fullscreen: true,
            print_fps: true,
            orientation: None,
        };
        let args = build_scrcpy_args(&spec);
        assert!(args.contains(&"--no-audio".to_string()));
        assert!(args.contains(&"--fullscreen".to_string()));
        assert!(args.contains(&"--print-fps".to_string()));
    }
}
