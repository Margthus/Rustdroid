pub mod downloader;
pub mod manifest;
pub mod sdk_repo;

use std::fs;
use std::path::{Path, PathBuf};

use rustdroid_core::RustDroidPaths;
use thiserror::Error;
use tracing::info;

pub use downloader::{download_and_extract_zip, verify_sha256};
pub use manifest::{ComponentSpec, RuntimeComponent, RuntimeManifest};
pub use sdk_repo::{
    ImageProfile, ResolvedArchive, resolve_latest_emulator_win64, resolve_system_image,
};

pub type Result<T> = std::result::Result<T, RuntimeError>;

#[derive(Debug, Error)]
pub enum RuntimeError {
    #[error("required runtime component is missing: {0}. Run `rustdroid setup` first.")]
    MissingComponent(&'static str),

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("HTTP download failed for {url}: {reason}")]
    DownloadFailed { url: String, reason: String },

    #[error("SHA-256 checksum mismatch for {file}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },

    #[error("ZIP extraction failed: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("invalid AOSP image bundle at {0}: missing kernel/kernel-ranchu, ramdisk.img, or system.img")]
    InvalidImageBundle(PathBuf),
}

/// Resolved locations of managed (or host PATH) binaries and Android system images.
#[derive(Debug, Clone)]
pub struct RuntimeStatus {
    /// Managed Android QEMU2 headless launcher (`emulator.exe`) with built-in WHPX + ANGLE/gfxstream.
    pub emulator_bin: Option<PathBuf>,
    pub qemu_bin: Option<PathBuf>,
    pub qemu_img_bin: Option<PathBuf>,
    pub adb_bin: Option<PathBuf>,
    pub scrcpy_bin: Option<PathBuf>,
    pub image_dir: PathBuf,
    pub image_ready: bool,
    pub has_vendor_img: bool,
    pub has_vbmeta_img: bool,
}

impl RuntimeStatus {
    /// Checks `%LOCALAPPDATA%\RustDroid\runtime\` first, then standard install dirs and `PATH`.
    pub fn discover(paths: &RustDroidPaths) -> Self {
        let emu_dir = paths.runtime_dir.join("emulator");
        let emulator_bin = find_binary(&emu_dir, &[], &["emulator.exe", "emulator"]);

        let extra_qemu_dirs = [
            emu_dir.join("qemu").join("windows-x86_64"),
            emu_dir.clone(),
            PathBuf::from(r"C:\Program Files\qemu"),
        ];
        let qemu_bin = find_binary(
            &paths.runtime_dir.join("qemu"),
            &extra_qemu_dirs,
            &["qemu-system-x86_64.exe", "qemu-system-x86_64"],
        );
        let qemu_img_bin = find_binary(
            &paths.runtime_dir.join("qemu"),
            &extra_qemu_dirs,
            &["qemu-img.exe", "qemu-img"],
        );
        let adb_bin = find_binary(
            &paths.runtime_dir.join("platform-tools"),
            &[],
            &["adb.exe", "adb"],
        );
        let scrcpy_bin = find_binary(
            &paths.runtime_dir.join("scrcpy"),
            &[],
            &["scrcpy.exe", "scrcpy"],
        );

        let image_dir = paths.images_dir.join("aosp-microg-x86_64");
        let has_kernel =
            image_dir.join("kernel-ranchu").is_file() || image_dir.join("kernel").is_file();
        let image_ready = has_kernel
            && image_dir.join("ramdisk.img").is_file()
            && image_dir.join("system.img").is_file();
        let has_vendor_img = image_dir.join("vendor.img").is_file();
        let has_vbmeta_img = image_dir.join("vbmeta.img").is_file();

        Self {
            emulator_bin,
            qemu_bin,
            qemu_img_bin,
            adb_bin,
            scrcpy_bin,
            image_dir,
            image_ready,
            has_vendor_img,
            has_vbmeta_img,
        }
    }

    pub fn is_ready_to_run(&self) -> bool {
        (self.emulator_bin.is_some() || self.qemu_bin.is_some())
            && self.adb_bin.is_some()
            && self.scrcpy_bin.is_some()
            && self.image_ready
    }
}

/// Installs a single managed runtime component (downloading + verifying + extracting).
pub fn install_component(
    paths: &RustDroidPaths,
    spec: &ComponentSpec,
    force: bool,
) -> Result<PathBuf> {
    let target_dir = paths.runtime_dir.join(&spec.install_subdir);
    let expected_bin = target_dir.join(&spec.verify_file);

    if !force && expected_bin.is_file() {
        info!(
            component = %spec.name,
            path = %expected_bin.display(),
            "component already installed; skipping"
        );
        return Ok(target_dir);
    }

    let archive_path = paths.cache_dir.join(&spec.archive_name);
    download_and_extract_zip(
        &spec.url,
        &archive_path,
        &target_dir,
        spec.sha256.as_deref(),
        spec.strip_top_dir,
    )?;

    if !expected_bin.is_file() {
        return Err(RuntimeError::DownloadFailed {
            url: spec.url.clone(),
            reason: format!(
                "extracted archive did not contain expected file {}",
                expected_bin.display()
            ),
        });
    }

    Ok(target_dir)
}

/// Automatically resolves and installs the official portable Android QEMU2 emulator
/// (with built-in WHPX/AEHD + ANGLE/gfxstream GPU support) into `runtime/emulator/`.
pub fn install_managed_emulator(paths: &RustDroidPaths, force: bool) -> Result<PathBuf> {
    let target_dir = paths.runtime_dir.join("emulator");
    let expected_bin = target_dir.join("emulator.exe");
    if !force && expected_bin.is_file() {
        info!(path = %expected_bin.display(), "Android QEMU2 emulator already installed; skipping");
        return Ok(target_dir);
    }

    let resolved = resolve_latest_emulator_win64()?;
    let archive_path = paths.cache_dir.join(&resolved.filename);
    download_and_extract_zip(&resolved.url, &archive_path, &target_dir, None, true)?;

    if !expected_bin.is_file() {
        return Err(RuntimeError::DownloadFailed {
            url: resolved.url,
            reason: format!("missing {} after extraction", expected_bin.display()),
        });
    }
    Ok(target_dir)
}

/// Automatically resolves and installs the requested Android x86_64 system image
/// (`ImageProfile::Game` = API 30 with 4-ABI + ARM translation, or `ImageProfile::AospMinimal` = API 34).
pub fn install_system_image(
    paths: &RustDroidPaths,
    profile: ImageProfile,
    api_level: u32,
    force: bool,
) -> Result<PathBuf> {
    let dest = paths.images_dir.join("aosp-microg-x86_64");
    let already_ready = (dest.join("kernel-ranchu").is_file() || dest.join("kernel").is_file())
        && dest.join("ramdisk.img").is_file()
        && dest.join("system.img").is_file();

    if !force && already_ready {
        info!(path = %dest.display(), "Android system image already installed; skipping");
        return Ok(dest);
    }

    if force && dest.exists() {
        let _ = fs::remove_dir_all(&dest);
    }

    let resolved = resolve_system_image(profile, api_level)?;
    let archive_path = paths.cache_dir.join(&resolved.filename);
    download_and_extract_zip(&resolved.url, &archive_path, &dest, None, true)?;

    let ready = (dest.join("kernel-ranchu").is_file() || dest.join("kernel").is_file())
        && dest.join("ramdisk.img").is_file()
        && dest.join("system.img").is_file();
    if !ready {
        return Err(RuntimeError::InvalidImageBundle(dest));
    }

    Ok(dest)
}

/// Automatically downloads Google's open-source AEHD (Android Emulator Hypervisor Driver) v2.2.0
/// for Windows into `runtime/aehd/`.
pub fn download_aehd(paths: &RustDroidPaths, force: bool) -> Result<PathBuf> {
    const AEHD_URL: &str = "https://github.com/google/android-emulator-hypervisor-driver/releases/download/v2.2/aehd-windows_v2_2_0.zip";
    let target_dir = paths.runtime_dir.join("aehd");
    let installer = target_dir.join("silent_install.bat");
    if !force && installer.is_file() {
        info!(path = %installer.display(), "AEHD package already downloaded; skipping");
        return Ok(target_dir);
    }

    let archive_path = paths.cache_dir.join("aehd-windows_v2_2_0.zip");
    download_and_extract_zip(AEHD_URL, &archive_path, &target_dir, None, true)?;

    if !installer.is_file() {
        return Err(RuntimeError::DownloadFailed {
            url: AEHD_URL.into(),
            reason: format!("missing {} after extraction", installer.display()),
        });
    }
    Ok(target_dir)
}

/// Imports a local AOSP + microG image directory or `.zip` archive into
/// `%LOCALAPPDATA%\RustDroid\images\aosp-microg-x86_64`.
pub fn import_local_image(paths: &RustDroidPaths, source: &Path) -> Result<PathBuf> {
    let dest = paths.images_dir.join("aosp-microg-x86_64");
    fs::create_dir_all(&dest)?;

    if source.is_dir() {
        for filename in [
            "kernel",
            "kernel-ranchu",
            "ramdisk.img",
            "system.img",
            "vendor.img",
            "vbmeta.img",
            "encryptionkey.img",
            "build.prop",
            "source.properties",
            "image-manifest.toml",
        ] {
            let src_file = source.join(filename);
            if src_file.is_file() {
                fs::copy(&src_file, dest.join(filename))?;
            }
        }
    } else if source.is_file() {
        downloader::extract_zip_file(source, &dest, true)?;
    } else {
        return Err(RuntimeError::InvalidImageBundle(source.to_path_buf()));
    }

    let ready = (dest.join("kernel-ranchu").is_file() || dest.join("kernel").is_file())
        && dest.join("ramdisk.img").is_file()
        && dest.join("system.img").is_file();
    if !ready {
        return Err(RuntimeError::InvalidImageBundle(dest));
    }

    info!(dest = %dest.display(), "imported AOSP + microG image bundle");
    Ok(dest)
}

fn find_binary(managed_dir: &Path, extra_dirs: &[PathBuf], candidates: &[&str]) -> Option<PathBuf> {
    for name in candidates {
        let p = managed_dir.join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    for dir in extra_dirs {
        for name in candidates {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for name in candidates {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    None
}
