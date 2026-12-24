use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tracing::info;
use zip::ZipArchive;

use crate::{Result, RuntimeError};

/// Downloads a ZIP archive from `url` with live progress output, optionally checks its SHA-256
/// digest, and extracts it into `target_dir`.
pub fn download_and_extract_zip(
    url: &str,
    archive_path: &Path,
    target_dir: &Path,
    expected_sha256: Option<&str>,
    strip_top_dir: bool,
) -> Result<()> {
    if let Some(parent) = archive_path.parent() {
        fs::create_dir_all(parent)?;
    }

    info!(url, dest = %archive_path.display(), "downloading runtime archive");
    let response = ureq::get(url).call().map_err(|e| RuntimeError::DownloadFailed {
        url: url.to_string(),
        reason: e.to_string(),
    })?;

    let total_bytes: Option<u64> = response
        .header("Content-Length")
        .and_then(|v| v.parse::<u64>().ok());

    let mut reader = response.into_reader();
    let tmp_path = archive_path.with_extension("part");
    {
        let mut out = File::create(&tmp_path)?;
        let mut buf = [0u8; 128 * 1024];
        let mut downloaded: u64 = 0;
        let mut last_report = Instant::now();

        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])?;
            downloaded += n as u64;

            if last_report.elapsed() >= Duration::from_millis(500) {
                print_progress(downloaded, total_bytes);
                last_report = Instant::now();
            }
        }
        print_progress(downloaded, total_bytes);
        eprintln!();
        out.flush()?;
    }
    fs::rename(&tmp_path, archive_path)?;

    if let Some(expected) = expected_sha256 {
        verify_sha256(archive_path, expected)?;
    }

    eprintln!("  Extracting to {} ...", target_dir.display());
    extract_zip_file(archive_path, target_dir, strip_top_dir)?;
    Ok(())
}

fn print_progress(downloaded: u64, total: Option<u64>) {
    let dl_mb = downloaded as f64 / (1024.0 * 1024.0);
    if let Some(total) = total
        && total > 0
    {
        let total_mb = total as f64 / (1024.0 * 1024.0);
        let pct = (downloaded as f64 / total as f64) * 100.0;
        eprint!("\r  Downloaded: {dl_mb:.1} / {total_mb:.1} MB ({pct:.0}%)   ");
    } else {
        eprint!("\r  Downloaded: {dl_mb:.1} MB   ");
    }
    let _ = io::stderr().flush();
}

/// Computes SHA-256 of `path` and verifies it matches `expected_hex` (case-insensitive).
pub fn verify_sha256(path: &Path, expected_hex: &str) -> Result<()> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let actual = hex_lower(&hasher.finalize());
    if !actual.eq_ignore_ascii_case(expected_hex.trim()) {
        return Err(RuntimeError::ChecksumMismatch {
            file: path.display().to_string(),
            expected: expected_hex.to_string(),
            actual,
        });
    }
    Ok(())
}

/// Safely extracts a ZIP archive into `target_dir`, preventing zip-slip path traversal.
/// When `strip_top_dir` is true and every entry shares a single top-level directory,
/// that wrapper directory is stripped automatically.
pub fn extract_zip_file(archive_path: &Path, target_dir: &Path, strip_top_dir: bool) -> Result<()> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)?;
    fs::create_dir_all(target_dir)?;

    let common_prefix = if strip_top_dir {
        detect_single_top_dir(&mut archive)?
    } else {
        None
    };

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };

        let rel_path: PathBuf = match &common_prefix {
            Some(prefix) => match enclosed.strip_prefix(prefix) {
                Ok(stripped) if !stripped.as_os_str().is_empty() => stripped.to_path_buf(),
                _ => continue,
            },
            None => enclosed.to_path_buf(),
        };

        let out_path = target_dir.join(rel_path);
        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out_file = File::create(&out_path)?;
            io::copy(&mut entry, &mut out_file)?;
        }
    }

    Ok(())
}

fn detect_single_top_dir(archive: &mut ZipArchive<File>) -> Result<Option<PathBuf>> {
    let mut first_root: Option<PathBuf> = None;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let mut comps = enclosed.components();
        let Some(Component::Normal(top)) = comps.next() else {
            return Ok(None);
        };
        if comps.next().is_none() && !entry.is_dir() {
            return Ok(None);
        }
        let top_buf = PathBuf::from(top);
        match &first_root {
            None => first_root = Some(top_buf),
            Some(existing) if existing == &top_buf => {}
            Some(_) => return Ok(None),
        }
    }

    Ok(first_root)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    #[test]
    fn extracts_zip_and_strips_common_wrapper_dir() {
        let temp_root = std::env::temp_dir().join("rustdroid_runtime_test_zip");
        let _ = fs::remove_dir_all(&temp_root);
        fs::create_dir_all(&temp_root).unwrap();

        let zip_path = temp_root.join("pkg.zip");
        {
            let file = File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zw.start_file("scrcpy-win64-v3.1/scrcpy.exe", opts).unwrap();
            zw.write_all(b"MZ_FAKE_BINARY").unwrap();
            zw.finish().unwrap();
        }

        let out_dir = temp_root.join("out");
        extract_zip_file(&zip_path, &out_dir, true).unwrap();

        let extracted = out_dir.join("scrcpy.exe");
        assert!(extracted.is_file());
        assert_eq!(fs::read(&extracted).unwrap(), b"MZ_FAKE_BINARY");

        let _ = fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn verifies_sha256_correctly() {
        let temp_file = std::env::temp_dir().join("rustdroid_sha256_test.bin");
        fs::write(&temp_file, b"rustdroid").unwrap();
        let mut hasher = Sha256::new();
        hasher.update(b"rustdroid");
        let expected = hex_lower(&hasher.finalize());

        assert!(verify_sha256(&temp_file, &expected).is_ok());
        assert!(verify_sha256(&temp_file, "0000").is_err());

        let _ = fs::remove_file(&temp_file);
    }
}
