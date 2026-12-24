#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod library;
mod theme;
mod worker;

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use app::{RustDroidApp, StartupAction};
use eframe::egui;
use tracing_subscriber::EnvFilter;
use worker::{ExternalCommand, WorkerEvent};

pub const APP_ICON_PNG: &[u8] = include_bytes!("../assets/rustdroid-icon.png");
const IPC_ADDR: &str = "127.0.0.1:47621";

fn main() -> eframe::Result {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .without_time()
        .init();

    let startup = parse_startup_args();

    // Single-instance check: if RustDroid is already running, forward the shortcut/APK
    // launch command to the existing window and exit immediately without opening a duplicate window.
    if try_forward_to_existing_instance(&startup) {
        return Ok(());
    }

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("RustDroid")
        .with_inner_size([1060.0, 680.0])
        .with_min_inner_size([860.0, 560.0])
        .with_drag_and_drop(true);

    if let Ok(icon) = eframe::icon_data::from_png_bytes(APP_ICON_PNG) {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "RustDroid",
        options,
        Box::new(move |cc| Ok(Box::new(RustDroidApp::new(cc, startup)))),
    )
}

/// Supports opening `.apk` files directly (`rustdroid-gui run app.apk` or `rustdroid-gui app.apk`)
/// as well as desktop shortcuts (`rustdroid-gui launch com.example.app`).
fn parse_startup_args() -> StartupAction {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, target, ..] if cmd.eq_ignore_ascii_case("run") => {
            StartupAction::RunApk(PathBuf::from(target))
        }
        [cmd, pkg, ..] if cmd.eq_ignore_ascii_case("launch") => {
            StartupAction::LaunchPackage(pkg.clone())
        }
        [single] if single.to_ascii_lowercase().ends_with(".apk") => {
            StartupAction::RunApk(PathBuf::from(single))
        }
        _ => StartupAction::None,
    }
}

fn try_forward_to_existing_instance(startup: &StartupAction) -> bool {
    let Ok(addr) = IPC_ADDR.parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(150)) else {
        return false;
    };

    let line = match startup {
        StartupAction::None => "FOCUS\n".to_string(),
        StartupAction::RunApk(path) => format!("RUN\t{}\n", path.display()),
        StartupAction::LaunchPackage(pkg) => format!("LAUNCH\t{pkg}\n"),
    };
    let _ = stream.write_all(line.as_bytes());
    let _ = stream.flush();
    true
}

/// Listens on localhost for commands from secondary `rustdroid-gui` launches (shortcuts / `.apk` clicks).
pub fn spawn_ipc_listener(tx: Sender<WorkerEvent>, ctx: egui::Context) {
    thread::spawn(move || {
        let Ok(listener) = TcpListener::bind(IPC_ADDR) else {
            return;
        };
        for incoming in listener.incoming().flatten() {
            let mut reader = BufReader::new(incoming);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let trimmed = line.trim_end_matches(['\r', '\n']);
                let cmd = if let Some(path) = trimmed.strip_prefix("RUN\t") {
                    ExternalCommand::RunApk(PathBuf::from(path))
                } else if let Some(pkg) = trimmed.strip_prefix("LAUNCH\t") {
                    ExternalCommand::LaunchPackage(pkg.to_string())
                } else {
                    ExternalCommand::Focus
                };
                let _ = tx.send(WorkerEvent::ExternalCommand(cmd));
                ctx.request_repaint();
            }
        }
    });
}
