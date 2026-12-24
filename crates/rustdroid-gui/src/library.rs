use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use eframe::egui::ColorImage;
use rustdroid_apk::{ApkMetadata, extract_icon_bytes};
use rustdroid_core::RustDroidPaths;
use serde::{Deserialize, Serialize};

/// Persistent catalog of Android apps added or launched through RustDroid.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppLibrary {
    pub apps: Vec<LibraryApp>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppLaunchPrefs {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fullscreen: bool,
    pub show_fps: bool,
    pub no_shutdown: bool,
    pub software_cpu: bool,
    pub orientation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibraryApp {
    pub package_name: String,
    pub display_name: String,
    pub apk_path: Option<PathBuf>,
    pub version_name: Option<String>,
    pub version_code: Option<i64>,
    #[serde(default)]
    pub launchable_activity: Option<String>,
    pub requires_arm_translation: bool,
    pub icon_png_path: Option<PathBuf>,
    pub last_launched_unix: u64,
    #[serde(default)]
    pub prefs: AppLaunchPrefs,
}

impl AppLibrary {
    pub fn file_path(paths: &RustDroidPaths) -> PathBuf {
        paths.root.join("library.json")
    }

    pub fn load(paths: &RustDroidPaths) -> Self {
        let path = Self::file_path(paths);
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    pub fn save(&self, paths: &RustDroidPaths) -> Result<()> {
        paths.ensure_layout()?;
        let path = Self::file_path(paths);
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, json)?;
        Ok(())
    }

    /// Inserts or updates an app entry from inspected APK metadata and caches its PNG icon.
    pub fn upsert_from_apk(
        &mut self,
        paths: &RustDroidPaths,
        apk_path: &Path,
        meta: &ApkMetadata,
    ) -> Result<()> {
        paths.ensure_layout()?;

        let mut icon_png_path = None;
        if let Ok(Some(png_bytes)) = extract_icon_bytes(apk_path) {
            let out_png = paths.icons_dir.join(format!("{}.png", meta.package_name));
            if fs::write(&out_png, &png_bytes).is_ok() {
                icon_png_path = Some(out_png);
            }
        }

        let display_name = meta
            .app_label
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| pretty_package_name(&meta.package_name));

        let now = unix_now();
        if let Some(existing) = self
            .apps
            .iter_mut()
            .find(|a| a.package_name == meta.package_name)
        {
            existing.display_name = display_name;
            existing.apk_path = Some(apk_path.to_path_buf());
            existing.version_name = meta.version_name.clone();
            existing.version_code = meta.version_code;
            existing.launchable_activity = meta.launchable_activity.clone();
            existing.requires_arm_translation = meta.requires_arm_translation;
            if icon_png_path.is_some() {
                existing.icon_png_path = icon_png_path;
            }
            existing.last_launched_unix = now;
        } else {
            self.apps.push(LibraryApp {
                package_name: meta.package_name.clone(),
                display_name,
                apk_path: Some(apk_path.to_path_buf()),
                version_name: meta.version_name.clone(),
                version_code: meta.version_code,
                launchable_activity: meta.launchable_activity.clone(),
                requires_arm_translation: meta.requires_arm_translation,
                icon_png_path,
                last_launched_unix: now,
                prefs: AppLaunchPrefs::default(),
            });
        }

        self.sort_recent();
        self.save(paths)?;
        Ok(())
    }

    /// Merges third-party package IDs discovered directly from a running VM via ADB.
    pub fn merge_vm_packages(&mut self, paths: &RustDroidPaths, packages: &[String]) -> Result<()> {
        let mut changed = false;
        for pkg in packages {
            if !self.apps.iter().any(|a| &a.package_name == pkg) {
                let cached_png = paths.icons_dir.join(format!("{pkg}.png"));
                self.apps.push(LibraryApp {
                    package_name: pkg.clone(),
                    display_name: pretty_package_name(pkg),
                    apk_path: None,
                    version_name: None,
                    version_code: None,
                    launchable_activity: None,
                    requires_arm_translation: false,
                    icon_png_path: cached_png.is_file().then_some(cached_png),
                    last_launched_unix: 0,
                    prefs: AppLaunchPrefs::default(),
                });
                changed = true;
            }
        }
        if changed {
            self.sort_recent();
            self.save(paths)?;
        }
        Ok(())
    }

    pub fn update_prefs(
        &mut self,
        paths: &RustDroidPaths,
        package_name: &str,
        prefs: AppLaunchPrefs,
    ) -> Result<()> {
        if let Some(app) = self
            .apps
            .iter_mut()
            .find(|a| a.package_name == package_name)
        {
            app.prefs = prefs;
            self.save(paths)?;
        }
        Ok(())
    }

    pub fn remove(&mut self, paths: &RustDroidPaths, package_name: &str) -> Result<()> {
        self.apps.retain(|a| a.package_name != package_name);
        self.save(paths)
    }

    pub fn touch(&mut self, paths: &RustDroidPaths, package_name: &str) -> Result<()> {
        if let Some(app) = self
            .apps
            .iter_mut()
            .find(|a| a.package_name == package_name)
        {
            app.last_launched_unix = unix_now();
            self.sort_recent();
            self.save(paths)?;
        }
        Ok(())
    }

    fn sort_recent(&mut self) {
        self.apps.sort_by(|a, b| {
            b.last_launched_unix
                .cmp(&a.last_launched_unix)
                .then_with(|| a.display_name.cmp(&b.display_name))
        });
    }
}

/// Decodes raw PNG bytes into an `egui::ColorImage` for rendering app icons.
pub fn decode_png_to_color_image(png_bytes: &[u8]) -> Option<ColorImage> {
    let img = image::load_from_memory_with_format(png_bytes, image::ImageFormat::Png).ok()?;
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

/// Turns `com.kiloo.subwaysurf` into `Subwaysurf` when an APK label is a resource reference.
pub fn pretty_package_name(package: &str) -> String {
    let last = package.rsplit('.').next().unwrap_or(package);
    let mut chars = last.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => package.to_string(),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
