//! Browser identities on this computer. A name is only a label. Engines get
//! the same random identifier even after a rename, never a user-entered path.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum Profile {
    /// The engine's original store, including on the first run after an update.
    #[default]
    Original,
    Incognito,
    Named([u8; 16]),
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profiles {
    chosen: Profile,
    named: Vec<Entry>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
struct Entry {
    id: Profile,
    name: String,
    /// Persisted before touching the engine. Never reopen a partially erased
    /// store, even across a crash. The person can retry the deletion.
    removing: bool,
}

pub const LIMIT: usize = 24;

impl Profiles {
    pub fn chosen(&self) -> Profile {
        self.chosen
    }

    pub fn all(&self) -> impl Iterator<Item = Profile> + '_ {
        [Profile::Original, Profile::Incognito]
            .into_iter()
            .chain(self.named.iter().map(|entry| entry.id))
    }

    pub fn name(&self, id: Profile) -> Option<&str> {
        self.named
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.name.as_str())
    }

    pub fn available(&self, id: Profile) -> bool {
        matches!(id, Profile::Original | Profile::Incognito)
            || self
                .named
                .iter()
                .any(|entry| entry.id == id && !entry.removing)
    }

    pub fn choose(&mut self, id: Profile) -> bool {
        if !self.available(id) {
            return false;
        }
        self.chosen = id;
        true
    }

    /// Names are unique in both languages, so a change of language never
    /// makes a different account appear to be the built-in one.
    pub fn name_profile(&mut self, id: Profile, label: &str, create: bool) -> bool {
        let Profile::Named(bytes) = id else {
            return false;
        };
        let name = label.trim();
        let same = |other: &str| name.to_lowercase() == other.to_lowercase();
        if bytes == [0; 16]
            || name.is_empty()
            || name.chars().count() > 40
            || name.chars().any(|c| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
            || ["Default", "Incognito", "기본", "시크릿"]
                .into_iter()
                .any(same)
            || self
                .named
                .iter()
                .any(|entry| entry.id != id && same(&entry.name))
        {
            return false;
        }
        if create {
            if self.named.len() >= LIMIT || self.name(id).is_some() {
                return false;
            }
            self.named.push(Entry {
                id,
                name: name.into(),
                removing: false,
            });
        } else if let Some(entry) = self
            .named
            .iter_mut()
            .find(|entry| entry.id == id && !entry.removing)
        {
            entry.name = name.into();
        } else {
            return false;
        }
        true
    }

    pub fn begin_removal(&mut self, id: Profile) -> bool {
        let Some(entry) = self.named.iter_mut().find(|entry| entry.id == id) else {
            return false;
        };
        entry.removing = true;
        if self.chosen == id {
            self.chosen = Profile::Original;
        }
        true
    }

    pub fn finish_removal(&mut self, id: Profile) -> bool {
        let before = self.named.len();
        self.named.retain(|entry| entry.id != id || !entry.removing);
        before != self.named.len()
    }

    fn valid(&self) -> bool {
        let mut check = Self::default();
        self.available(self.chosen)
            && self.named.iter().all(|entry| {
                entry.name.trim() == entry.name && check.name_profile(entry.id, &entry.name, true)
            })
    }
}

/// Kept apart from portable settings. A restored list cannot point at a
/// different person's website data on the destination computer.
pub struct Catalog(PathBuf);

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_install_rename_restart_and_interrupted_removal() {
        let root = tempfile::tempdir().unwrap();
        let catalog = Catalog(root.path().join("profiles.json"));
        let old = catalog.load().unwrap();
        assert_eq!(old.chosen(), Profile::Original);
        let work = Profile::Named([1; 16]);
        let mut next = old.clone();
        assert!(next.name_profile(work, "../work", true));
        assert!(next.choose(work));
        assert!(next.name_profile(work, "Team", false));
        catalog.save(&old, &next).unwrap();
        assert_eq!(catalog.load().unwrap(), next);
        assert!(catalog.save(&old, &old).is_err());
        let mut pending = next.clone();
        assert!(pending.begin_removal(work));
        catalog.save(&next, &pending).unwrap();
        let mut retry = catalog.load().unwrap();
        assert_eq!(retry.chosen(), Profile::Original);
        assert!(!retry.choose(work));
        assert!(!retry.name_profile(work, "Renamed", false));
        assert!(retry.begin_removal(work));
        assert!(retry.finish_removal(work));
        assert_eq!(retry, old);
    }

    #[test]
    fn built_ins_are_permanent_and_account_labels_are_unambiguous() {
        let mut profiles = Profiles::default();
        for built_in in profiles.clone().all() {
            assert!(profiles.choose(built_in));
            assert!(!profiles.begin_removal(built_in));
            assert!(!profiles.name_profile(built_in, "Other", false));
        }
        let id = Profile::Named([1; 16]);
        for bad in [
            " ",
            "default",
            "시크릿",
            "x\ny",
            "abc\u{202e}",
            &"x".repeat(41),
        ] {
            assert!(!profiles.name_profile(id, bad, true));
        }
        assert!(profiles.name_profile(id, " One ", true));
        assert!(!profiles.name_profile(Profile::Named([2; 16]), "one", true));
        for byte in 2..=LIMIT as u8 {
            assert!(profiles.name_profile(Profile::Named([byte; 16]), &byte.to_string(), true));
        }
        assert!(!profiles.name_profile(Profile::Named([99; 16]), "Extra", true));
        assert!(profiles.name_profile(id, "Other", false));
        assert!(profiles.valid());
    }

    #[test]
    fn damaged_list_is_not_replaced() {
        let root = tempfile::tempdir().unwrap();
        let catalog = Catalog(root.path().join("profiles.json"));
        fs::write(&catalog.0, "broken").unwrap();
        assert!(catalog.load().is_err());
        assert!(
            catalog
                .save(&Profiles::default(), &Profiles::default())
                .is_err()
        );
        assert_eq!(fs::read(&catalog.0).unwrap(), b"broken");
    }
}
