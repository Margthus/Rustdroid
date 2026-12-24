use crate::{Result, RuntimeError};

const REPO_XML_URL: &str = "https://dl.google.com/android/repository/repository2-3.xml";
const AOSP_SYSIMG_XML_URL: &str =
    "https://dl.google.com/android/repository/sys-img/android/sys-img2-3.xml";
const GAPI_SYSIMG_XML_URL: &str =
    "https://dl.google.com/android/repository/sys-img/google_apis/sys-img2-3.xml";

const REPO_BASE_URL: &str = "https://dl.google.com/android/repository/";
const AOSP_SYSIMG_BASE_URL: &str = "https://dl.google.com/android/repository/sys-img/android/";
const GAPI_SYSIMG_BASE_URL: &str = "https://dl.google.com/android/repository/sys-img/google_apis/";

/// System image variant managed by RustDroid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageProfile {
    /// Full 4-ABI support (`x86_64`, `x86`, `arm64-v8a`, `armeabi-v7a`) with built-in
    /// `libndk_translation` ARM translation (Android 11 / API 30). Best for games & legacy APKs.
    Game,
    /// Minimal pure open-source AOSP `x86_64` (Android 14 / API 34, 64-bit x86_64 only).
    AospMinimal,
}

impl ImageProfile {
    pub fn default_api_level(self) -> u32 {
        match self {
            Self::Game => 30,
            Self::AospMinimal => 34,
        }
    }
}

/// Resolved download entry from Google's official Android repository XML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedArchive {
    pub url: String,
    pub filename: String,
    pub size_bytes: Option<u64>,
}

/// Fetches `repository2-3.xml` and resolves the latest official Windows x64 Android QEMU2 emulator ZIP.
pub fn resolve_latest_emulator_win64() -> Result<ResolvedArchive> {
    let xml = fetch_text(REPO_XML_URL)?;
    parse_emulator_win64_from_xml(&xml).ok_or_else(|| RuntimeError::DownloadFailed {
        url: REPO_XML_URL.into(),
        reason: "could not find emulator-windows_x64 archive in repository2-3.xml".into(),
    })
}

/// Resolves the x86_64 Android system image for the chosen profile and API level.
pub fn resolve_system_image(profile: ImageProfile, api_level: u32) -> Result<ResolvedArchive> {
    let (xml_url, base_url, tag) = match profile {
        ImageProfile::Game => (GAPI_SYSIMG_XML_URL, GAPI_SYSIMG_BASE_URL, "google_apis"),
        ImageProfile::AospMinimal => (AOSP_SYSIMG_XML_URL, AOSP_SYSIMG_BASE_URL, "default"),
    };

    let xml = fetch_text(xml_url)?;
    parse_sysimg_from_xml(&xml, base_url, api_level, tag).ok_or_else(|| {
        RuntimeError::DownloadFailed {
            url: xml_url.into(),
            reason: format!(
                "could not find system-images;android-{api_level};{tag};x86_64 in {xml_url}"
            ),
        }
    })
}

fn fetch_text(url: &str) -> Result<String> {
    let resp = ureq::get(url).call().map_err(|e| RuntimeError::DownloadFailed {
        url: url.to_string(),
        reason: e.to_string(),
    })?;
    resp.into_string().map_err(|e| RuntimeError::DownloadFailed {
        url: url.to_string(),
        reason: e.to_string(),
    })
}

pub(crate) fn parse_emulator_win64_from_xml(xml: &str) -> Option<ResolvedArchive> {
    let marker = "emulator-windows_x64-";
    let start_idx = xml.find(marker)?;
    let rest = &xml[start_idx..];
    let end_idx = rest.find("</url>")?;
    let filename = rest[..end_idx].trim().to_string();

    let prefix = &xml[..start_idx];
    let size_bytes = extract_last_tag(prefix, "size").and_then(|s| s.parse::<u64>().ok());

    Some(ResolvedArchive {
        url: format!("{REPO_BASE_URL}{filename}"),
        filename,
        size_bytes,
    })
}

pub(crate) fn parse_sysimg_from_xml(
    xml: &str,
    base_url: &str,
    api_level: u32,
    tag: &str,
) -> Option<ResolvedArchive> {
    let pkg_attr = format!("path=\"system-images;android-{api_level};{tag};x86_64\"");
    let pkg_start = xml.find(&pkg_attr)?;
    let pkg_slice = &xml[pkg_start..];
    let pkg_end = pkg_slice.find("</remotePackage>").unwrap_or(pkg_slice.len());
    let block = &pkg_slice[..pkg_end];

    let filename = extract_first_tag(block, "url")?.trim().to_string();
    let size_bytes = extract_first_tag(block, "size").and_then(|s| s.trim().parse::<u64>().ok());

    Some(ResolvedArchive {
        url: format!("{base_url}{filename}"),
        filename,
        size_bytes,
    })
}

fn extract_first_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(&xml[start..start + end])
}

fn extract_last_tag<'a>(xml: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.rfind(&open)? + open.len();
    let end = xml[start..].find(&close)?;
    Some(&xml[start..start + end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_emulator_win64_archive_from_repo_xml() {
        let sample = r#"<remotePackage path="emulator"><archives><archive><complete><size>452737573</size><url>emulator-windows_x64-17302827.zip</url></complete><host-os>windows</host-os></archive></archives></remotePackage>"#;
        let parsed = parse_emulator_win64_from_xml(sample).unwrap();
        assert_eq!(parsed.filename, "emulator-windows_x64-17302827.zip");
        assert_eq!(
            parsed.url,
            "https://dl.google.com/android/repository/emulator-windows_x64-17302827.zip"
        );
        assert_eq!(parsed.size_bytes, Some(452_737_573));
    }

    #[test]
    fn parses_game_profile_api30_image_from_sysimg_xml() {
        let sample = r#"<remotePackage path="system-images;android-30;google_apis;x86_64"><archives><archive><complete><size>1438186618</size><url>x86_64-30_r16.zip</url></complete></archive></archives></remotePackage>"#;
        let parsed = parse_sysimg_from_xml(sample, GAPI_SYSIMG_BASE_URL, 30, "google_apis").unwrap();
        assert_eq!(parsed.filename, "x86_64-30_r16.zip");
        assert_eq!(
            parsed.url,
            "https://dl.google.com/android/repository/sys-img/google_apis/x86_64-30_r16.zip"
        );
        assert_eq!(parsed.size_bytes, Some(1_438_186_618));
    }
}
