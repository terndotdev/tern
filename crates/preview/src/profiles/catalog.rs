//! The file the browser identities of this computer are kept in.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use super::Profiles;

/// Kept apart from portable settings. A restored list cannot point at a
/// different person's website data on the destination computer.
pub struct Catalog(pub(super) PathBuf);

impl Catalog {
    pub fn here() -> Option<Self> {
        Some(Self(tern_core::dirs::data()?.join("preview-profiles.json")))
    }

    pub fn load(&self) -> io::Result<Profiles> {
        match fs::read(&self.0) {
            Ok(bytes) => {
                let value: Profiles = serde_json::from_slice(&bytes)?;
                if !value.valid() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                Ok(value)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Profiles::default()),
            Err(error) => Err(error),
        }
    }

    /// Serialize edits from different windows and refuse to overwrite an
    /// unexpected revision or a file that can no longer be read.
    pub fn save(&self, old: &Profiles, next: &Profiles) -> io::Result<()> {
        let dir = self.0.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(dir)?;
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.with_extension("lock"))?;
        lock.try_lock()?;
        if self.load()? != *old {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        let temp = self.0.with_extension("tmp");
        // Only while holding the lock. Never truncate a symlink left there.
        if let Err(error) = fs::remove_file(&temp)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        let mut file = File::create_new(&temp)?;
        file.write_all(&serde_json::to_vec(next)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, &self.0)
    }
}

impl Profiles {
    /// Whether what the file holds is what [`Catalog::save`] can have written.
    pub(super) fn valid(&self) -> bool {
        let mut check = Self::default();
        self.available(self.chosen)
            && self.named.iter().all(|entry| {
                entry.name.trim() == entry.name && check.name_profile(entry.id, &entry.name, true)
            })
    }
}
