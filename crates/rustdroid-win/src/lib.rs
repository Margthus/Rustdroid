pub mod hardware;
pub mod hypervisor;
pub mod icon;
pub mod shell;
pub mod window;

use thiserror::Error;

pub type Result<T> = std::result::Result<T, WinError>;

#[derive(Debug, Error)]
pub enum WinError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid PNG image data for icon conversion")]
    InvalidPng,

    #[error("Windows shell operation failed: {0}")]
    ShellFailed(String),
}
