//! Locations of files owned by the desktop client.

use std::path::PathBuf;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::migrate_legacy;

fn application_support() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("HOME")?).join("Library/Application Support/tern"))
}

#[derive(Clone, Copy)]
pub enum Directory {
    Config,
    Data,
    State,
}

impl Directory {
    pub fn file(self, name: &str) -> Option<PathBuf> {
        Some(self.path()?.join(name))
    }

    /// The tern subdirectory of this platform's user directory.
    pub fn path(self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            linux::directory(self, |key| std::env::var_os(key).map(PathBuf::from))
        }
        #[cfg(not(target_os = "linux"))]
        application_support()
    }
}
