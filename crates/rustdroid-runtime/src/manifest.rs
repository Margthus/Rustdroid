use serde::{Deserialize, Serialize};

/// Known portable runtime components managed by RustDroid on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeComponent {
    PlatformTools,
    Scrcpy,
    Qemu,
}

impl RuntimeComponent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PlatformTools => "platform-tools",
            Self::Scrcpy => "scrcpy",
            Self::Qemu => "qemu",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentSpec {
    pub name: String,
    pub url: String,
    pub archive_name: String,
    pub install_subdir: String,
    pub verify_file: String,
    pub strip_top_dir: bool,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeManifest {
    pub platform_tools: ComponentSpec,
    pub scrcpy: ComponentSpec,
    pub qemu: Option<ComponentSpec>,
}

impl Default for RuntimeManifest {
    fn default() -> Self {
        Self {
            platform_tools: ComponentSpec {
                name: "platform-tools".into(),
                url: "https://dl.google.com/android/repository/platform-tools-latest-windows.zip"
                    .into(),
                archive_name: "platform-tools-latest-windows.zip".into(),
                install_subdir: "platform-tools".into(),
                verify_file: "adb.exe".into(),
                strip_top_dir: true,
                sha256: None,
            },
            scrcpy: ComponentSpec {
                name: "scrcpy".into(),
                url: "https://github.com/Genymobile/scrcpy/releases/download/v3.1/scrcpy-win64-v3.1.zip"
                    .into(),
                archive_name: "scrcpy-win64-v3.1.zip".into(),
                install_subdir: "scrcpy".into(),
                verify_file: "scrcpy.exe".into(),
                strip_top_dir: true,
                sha256: None,
            },
            // QEMU portable zip can be provided via custom manifest / GitHub Releases artifact
            // (official Windows QEMU is distributed as an NSIS .exe installer rather than a raw .zip).
            qemu: None,
        }
    }
}

impl RuntimeManifest {
    pub fn component_spec(&self, component: RuntimeComponent) -> Option<&ComponentSpec> {
        match component {
            RuntimeComponent::PlatformTools => Some(&self.platform_tools),
            RuntimeComponent::Scrcpy => Some(&self.scrcpy),
            RuntimeComponent::Qemu => self.qemu.as_ref(),
        }
    }
}
