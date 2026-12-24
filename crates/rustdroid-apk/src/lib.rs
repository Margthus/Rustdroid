mod axml;

pub use axml::AppOrientation;

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

use thiserror::Error;
use zip::ZipArchive;

pub type Result<T> = std::result::Result<T, ApkError>;

#[derive(Debug, Error)]
pub enum ApkError {
    #[error("failed to open APK file: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid APK ZIP archive: {0}")]
    Zip(#[from] zip::result::ZipError),

    #[error("APK is missing AndroidManifest.xml")]
    MissingManifest,

    #[error("invalid Android binary XML (AXML): {0}")]
    InvalidAxml(String),
}

/// Extracted metadata from an Android `.apk` package without external `aapt2`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApkMetadata {
    pub package_name: String,
    pub app_label: Option<String>,
    pub version_name: Option<String>,
    pub version_code: Option<i64>,
    pub min_sdk: Option<u32>,
    pub target_sdk: Option<u32>,
    pub launchable_activity: Option<String>,
    /// Preferred screen orientation declared on the launchable activity.
    pub orientation: AppOrientation,
    /// Native ABIs found under `lib/<abi>/` (e.g. `arm64-v8a`, `armeabi-v7a`, `x86_64`).
    pub native_abis: Vec<String>,
    /// Whether the APK has native libraries that require ARM translation on x86_64.
    pub requires_arm_translation: bool,
    /// Best PNG icon entry path inside the APK, if found.
    pub icon_entry_path: Option<String>,
}

/// Inspects an `.apk` file on disk and returns its parsed metadata.
pub fn inspect_apk(path: &Path) -> Result<ApkMetadata> {
    let file = File::open(path)?;
    inspect_reader(file)
}

/// Inspects an `.apk` from any `Read + Seek` source (file or in-memory buffer).
pub fn inspect_reader<R: Read + Seek>(reader: R) -> Result<ApkMetadata> {
    let mut archive = ZipArchive::new(reader)?;

    let mut manifest_bytes = Vec::new();
    {
        let mut entry = archive
            .by_name("AndroidManifest.xml")
            .map_err(|_| ApkError::MissingManifest)?;
        entry.read_to_end(&mut manifest_bytes)?;
    }

    let manifest = axml::parse_manifest(&manifest_bytes)?;

    let mut abis = BTreeSet::new();
    let mut best_icon: Option<(u32, String)> = None;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let name = entry.name();

        if let Some(rest) = name.strip_prefix("lib/")
            && let Some((abi, _)) = rest.split_once('/')
            && !abi.is_empty()
        {
            abis.insert(abi.to_string());
        }

        if let Some(score) = icon_candidate_score(name) {
            let replace = match &best_icon {
                Some((best_score, _)) => score > *best_score,
                None => true,
            };
            if replace {
                best_icon = Some((score, name.to_string()));
            }
        }
    }

    let native_abis: Vec<String> = abis.into_iter().collect();
    let has_x86_64 = native_abis.iter().any(|a| a == "x86_64");
    let has_arm = native_abis
        .iter()
        .any(|a| a == "arm64-v8a" || a == "armeabi-v7a" || a == "armeabi");
    let requires_arm_translation = !native_abis.is_empty() && !has_x86_64 && has_arm;

    Ok(ApkMetadata {
        package_name: manifest.package_name,
        app_label: manifest.app_label,
        version_name: manifest.version_name,
        version_code: manifest.version_code,
        min_sdk: manifest.min_sdk,
        target_sdk: manifest.target_sdk,
        launchable_activity: manifest.launchable_activity,
        orientation: manifest.orientation,
        native_abis,
        requires_arm_translation,
        icon_entry_path: best_icon.map(|(_, path)| path),
    })
}

/// Extracts the raw bytes of the best PNG icon from an APK, if available.
pub fn extract_icon_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    let meta = inspect_apk(path)?;
    let Some(icon_path) = meta.icon_entry_path else {
        return Ok(None);
    };
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)?;
    let mut entry = archive.by_name(&icon_path)?;
    let mut buf = Vec::new();
    entry.read_to_end(&mut buf)?;
    Ok(Some(buf))
}

/// Helper for inspecting raw APK bytes in tests or memory buffers.
pub fn inspect_bytes(bytes: &[u8]) -> Result<ApkMetadata> {
    inspect_reader(Cursor::new(bytes))
}

fn icon_candidate_score(path: &str) -> Option<u32> {
    if !path.starts_with("res/") || !path.ends_with(".png") {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let is_launcher = lower.contains("ic_launcher")
        || lower.contains("app_icon")
        || lower.contains("/icon.png");
    if !is_launcher {
        return None;
    }

    let mut score = 10u32;
    if lower.contains("mipmap") {
        score += 50;
    }
    if lower.contains("xxxhdpi") {
        score += 60;
    } else if lower.contains("xxhdpi") {
        score += 50;
    } else if lower.contains("xhdpi") {
        score += 40;
    } else if lower.contains("hdpi") {
        score += 30;
    } else if lower.contains("mdpi") {
        score += 20;
    }
    if lower.contains("round") {
        score -= 5;
    }
    if lower.contains("foreground") || lower.contains("background") {
        score -= 15;
    }
    Some(score)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn parses_synthetic_apk_manifest_abis_and_icon() {
        let axml = axml::tests::build_test_manifest(
            "com.example.rustgame",
            "Rust Game",
            "1.4.2",
            42,
            24,
            34,
            ".MainActivity",
        );

        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();

            zip.start_file("AndroidManifest.xml", opts).unwrap();
            zip.write_all(&axml).unwrap();

            zip.start_file("lib/arm64-v8a/libgame.so", opts).unwrap();
            zip.write_all(&[0x7F, b'E', b'L', b'F']).unwrap();

            zip.start_file("res/mipmap-xxxhdpi/ic_launcher.png", opts)
                .unwrap();
            zip.write_all(&[0x89, b'P', b'N', b'G']).unwrap();

            zip.finish().unwrap();
        }

        let meta = inspect_bytes(cursor.get_ref()).expect("inspect synthetic apk");
        assert_eq!(meta.package_name, "com.example.rustgame");
        assert_eq!(meta.app_label.as_deref(), Some("Rust Game"));
        assert_eq!(meta.version_name.as_deref(), Some("1.4.2"));
        assert_eq!(meta.version_code, Some(42));
        assert_eq!(meta.min_sdk, Some(24));
        assert_eq!(meta.target_sdk, Some(34));
        assert_eq!(
            meta.launchable_activity.as_deref(),
            Some("com.example.rustgame.MainActivity")
        );
        assert_eq!(meta.native_abis, vec!["arm64-v8a".to_string()]);
        assert!(meta.requires_arm_translation);
        assert_eq!(
            meta.icon_entry_path.as_deref(),
            Some("res/mipmap-xxxhdpi/ic_launcher.png")
        );
    }
}
