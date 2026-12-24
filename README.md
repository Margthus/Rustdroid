<p align="center">
  <img src="crates/rustdroid-gui/assets/rustdroid-icon.png" alt="RustDroid Logo" width="128" />
</p>

<h1 align="center">RustDroid</h1>

<p align="center">
  <strong>Lightweight, headless, single-window Android APK runner for Windows — built in Rust.</strong>
</p>

<p align="center">
  <img alt="Language: Rust" src="https://img.shields.io/badge/Rust-2024-CE422B?logo=rust&logoColor=white" />
  <img alt="Platform: Windows" src="https://img.shields.io/badge/Platform-Windows%2010%2F11-0078D6?logo=windows&logoColor=white" />
  <img alt="License: MIT OR Apache-2.0" src="https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-3FB950" />
</p>

---

## Overview

**RustDroid** lets you open Android `.apk` files on Windows like native desktop apps — **without** a bloated Android home screen, ads, WSL2, or Docker.

Drop an `.apk` into RustDroid (or double-click it), and RustDroid automatically inspects the package in pure Rust, boots a lightweight headless Android QEMU2 backend in the background, installs the app if needed, and streams **only that app's window** to your desktop. When you close the app window, the background VM shuts down cleanly so RAM and CPU usage drop back to zero while your app data and game saves persist on disk.

---

## Key Features

- **Single-Window Headless Experience:** No Android launcher or desktop clutter — only the target app opens in its own clean Windows window.
- **Rust-Dark Native GUI (`rustdroid-gui`):** Built with `eframe` / `egui` — includes an App Library with extracted APK icons, drag-and-drop `.apk` support, per-app launch options (resolution, fullscreen, FPS counter, orientation), animated collapsible sidebar, and floating toast notifications.
- **Zero Background Load & Persistent Storage:** App installs, logins, and game saves persist across sessions; closing the app window cleanly stops the VM.
- **No WSL2 or Docker Required:** Uses Windows Hypervisor Platform (**WHPX**) or Google's open-source **AEHD** driver with hardware GPU acceleration (`gfxstream` / `ANGLE`) and ARM translation support (`Game` profile).
- **Hardware-Aware Settings:** Automatically detects host CPU cores, physical RAM, free disk space, monitor resolution, and refresh rate via native Win32 APIs to keep VM settings safe.
- **Pure-Rust APK Inspector:** Reads `AndroidManifest.xml` (AXML), native ABIs, ARM translation requirements, and launcher icons directly from `.apk` files without external `aapt2`.
- **Windows Integration:** One-click `.apk` double-click file association (`HKCU`, no admin required), Desktop `.lnk` shortcuts with extracted `.ico` icons, and single-instance IPC so shortcuts never spawn duplicate launcher windows.

---

## Quick Start

### Prerequisites

- **Windows 10 / 11 (x64)** with hardware virtualization enabled in BIOS (VT-x / AMD-V)
- **WHPX** (Windows Hypervisor Platform) enabled **or** install **AEHD** directly from RustDroid's *System & Setup* tab
- **Rust toolchain** (`rustup` — Rust 2024 edition)

### Run the Desktop GUI

```powershell
git clone https://github.com/Margthus/Rustdroid.git
cd Rustdroid
cargo run --release -p rustdroid-gui
```

1. Open the **System & Setup** tab and click **Run Automatic Setup** to download portable `platform-tools` (ADB), `scrcpy`, Android QEMU2, and the Android x86_64 system image into `%LOCALAPPDATA%\RustDroid`.
2. Drag and drop any `.apk` file onto the window (or click **Open APK**) and hit **Play**!

### Use the CLI (`rustdroid`)

```powershell
# Check hypervisor, runtime binaries, and system image status
cargo run -p rustdroid-cli -- doctor

# Automatically download and configure all runtime components
cargo run -p rustdroid-cli -- setup

# Inspect an .apk file in pure Rust
cargo run -p rustdroid-cli -- inspect path\to\app.apk

# Run an .apk in a single window
cargo run -p rustdroid-cli -- run path\to\app.apk

# Create a Desktop shortcut (.lnk) with the APK's icon
cargo run -p rustdroid-cli -- shortcut path\to\app.apk

# Register .apk double-click association for the current Windows user
cargo run -p rustdroid-cli -- register
```

---

## Workspace Architecture

| Crate | Responsibility |
| --- | --- |
| `crates/rustdroid-core` | Shared `config.toml` model, `%LOCALAPPDATA%\RustDroid` path layout, and core types |
| `crates/rustdroid-apk` | Pure-Rust `.apk` (ZIP + Android Binary XML / AXML) parser and PNG icon extractor |
| `crates/rustdroid-win` | Windows WHPX/AEHD detection, host hardware probing, `.apk` file association, `.lnk`/`.ico` generation |
| `crates/rustdroid-runtime` | Portable runtime & Android SDK XML resolver/downloader (`ADB`, `scrcpy`, QEMU2, system images, AEHD) |
| `crates/rustdroid-vm` | Headless Android QEMU2 & raw QEMU lifecycle, persistent disks, and QMP graceful shutdown |
| `crates/rustdroid-adb` | ADB automation (boot wait, smart `versionCode` install, rotation/display setup, app control) |
| `crates/rustdroid-stream` | Low-latency single-window `scrcpy` virtual display session builder and runner |
| `crates/rustdroid-gui` | Rust-dark `eframe`/`egui` desktop interface with library, per-app options, and single-instance IPC |
| `crates/rustdroid-cli` | Command-line interface (`doctor`, `setup`, `inspect`, `run`, `launch`, `apps`, `stop`, `shortcut`, `register`) |

---

## Testing

```powershell
cargo test --workspace
```

---

## License

Dual-licensed under either **MIT** or **Apache-2.0**, at your option.
