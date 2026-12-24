use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub instance_name: String,
    pub vm: VmConfig,
    pub display: DisplayConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            instance_name: "default".to_string(),
            vm: VmConfig::default(),
            display: DisplayConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct VmConfig {
    /// Number of virtual CPU cores assigned to the Android guest.
    pub cpu_cores: u32,
    /// RAM in megabytes assigned to the Android guest.
    pub memory_mb: u32,
    /// Virtual persistent userdata disk size in gigabytes (qcow2 sparse).
    pub userdata_gb: u32,
    /// Local host port forwarded to guest ADB daemon (guest port 5555).
    pub adb_port: u16,
    /// Local host port for QEMU Machine Protocol (QMP) graceful shutdown/control.
    pub qmp_port: u16,
    /// Hypervisor preference on Windows.
    pub hypervisor: HypervisorPreference,
    /// GPU acceleration backend.
    pub gpu: GpuBackend,
    /// Whether to gracefully stop the VM immediately after the app window closes.
    pub shutdown_on_window_close: bool,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            cpu_cores: 6,
            memory_mb: 3072,
            userdata_gb: 16,
            adb_port: 5555,
            qmp_port: 4444,
            hypervisor: HypervisorPreference::Auto,
            gpu: GpuBackend::Auto,
            shutdown_on_window_close: true,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum HypervisorPreference {
    /// Prefer WHPX, then AEHD, then TCG fallback.
    Auto,
    Whpx,
    Aehd,
    Tcg,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GpuBackend {
    /// Prefer ANGLE / virtio-gpu hardware acceleration, fallback to software if unavailable.
    Auto,
    Angle,
    Gfxstream,
    Software,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DisplayConfig {
    /// Default virtual display width in pixels for single-window apps.
    pub width: u32,
    /// Default virtual display height in pixels.
    pub height: u32,
    /// Virtual display density (DPI).
    pub dpi: u32,
    /// Target maximum frame rate for video streaming.
    pub max_fps: u32,
    /// Video bit rate in bits per second (e.g. 12_000_000 = 12 Mbps).
    pub video_bit_rate: u32,
    /// Enable audio forwarding from Android app to Windows host.
    pub audio_enabled: bool,
}

impl Default for DisplayConfig {
    fn default() -> Self {
        Self {
            width: 720,
            height: 1280,
            dpi: 240,
            max_fps: 60,
            video_bit_rate: 24_000_000,
            audio_enabled: true,
        }
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path).map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(toml::from_str(&raw)?)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let serialized = toml::to_string_pretty(self)?;
        fs::write(path, serialized).map_err(|source| CoreError::Io {
            path: path.to_path_buf(),
            source,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_default_config() {
        let cfg = AppConfig::default();
        let raw = toml::to_string_pretty(&cfg).expect("serialize");
        let parsed: AppConfig = toml::from_str(&raw).expect("deserialize");
        assert_eq!(cfg, parsed);
    }
}
