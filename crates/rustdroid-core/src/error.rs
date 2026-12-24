use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, CoreError>;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("failed to resolve local application data directory")]
    DataDirUnavailable,

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse configuration TOML: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("failed to serialize configuration TOML: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),
}
