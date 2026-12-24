use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{CoreError, Result};

/// Standard directory layout under `%LOCALAPPDATA%\RustDroid` (on Windows).
#[derive(Debug, Clone)]
pub struct RustDroidPaths {
    pub root: PathBuf,
    pub config_file: PathBuf,
    pub runtime_dir: PathBuf,
    pub images_dir: PathBuf,
    pub instances_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub icons_dir: PathBuf,
}

impl RustDroidPaths {
    /// Resolves the default RustDroid root directory.
    /// Respects `RUSTDROID_HOME` override if set, otherwise uses `%LOCALAPPDATA%\RustDroid`.
    pub fn discover() -> Result<Self> {
        let root = if let Some(override_dir) = std::env::var_os("RUSTDROID_HOME") {
            PathBuf::from(override_dir)
        } else if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
            PathBuf::from(local_app_data).join("RustDroid")
        } else if let Some(home) = std::env::var_os("HOME") {
            PathBuf::from(home).join(".rustdroid")
        } else {
            return Err(CoreError::DataDirUnavailable);
        };

        Ok(Self::from_root(root))
    }

    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            config_file: root.join("config.toml"),
            runtime_dir: root.join("runtime"),
            images_dir: root.join("images"),
            instances_dir: root.join("instances"),
            cache_dir: root.join("cache"),
            icons_dir: root.join("icons"),
            root,
        }
    }

    /// Creates all required directories on disk if they do not already exist.
    pub fn ensure_layout(&self) -> Result<()> {
        for dir in [
            &self.root,
            &self.runtime_dir,
            &self.images_dir,
            &self.instances_dir,
            &self.cache_dir,
            &self.icons_dir,
        ] {
            create_dir(dir)?;
        }
        Ok(())
    }

    /// Returns the persistent instance directory for a given VM profile (default: `default`).
    pub fn instance_dir(&self, name: &str) -> PathBuf {
        self.instances_dir.join(name)
    }

    /// Returns the path to the persistent `userdata.qcow2` disk for an instance.
    pub fn userdata_disk(&self, instance_name: &str) -> PathBuf {
        self.instance_dir(instance_name).join("userdata.qcow2")
    }
}

fn create_dir(path: &Path) -> Result<()> {
    fs::create_dir_all(path).map_err(|source| CoreError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_expected_subdirectories() {
        let paths = RustDroidPaths::from_root("C:/Temp/RustDroidTest");
        assert_eq!(
            paths.userdata_disk("default"),
            PathBuf::from("C:/Temp/RustDroidTest/instances/default/userdata.qcow2")
        );
        assert_eq!(
            paths.config_file,
            PathBuf::from("C:/Temp/RustDroidTest/config.toml")
        );
    }
}
