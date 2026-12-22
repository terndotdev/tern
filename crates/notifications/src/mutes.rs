//! The threads whose notifications the user muted, kept between launches.
//!
//! Notifications are tern's own, not the server's, so this lives beside
//! tern's settings, in `muted-threads.json` (`tern_core::dirs::config`), each
//! thread named by its key (`ServerThread::key` in `tern-connections`), since
//! ids repeat across servers.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use tern_core::dirs;

#[derive(Debug, Default)]
pub struct Mutes(HashSet<String>);

fn path() -> Option<PathBuf> {
    Some(dirs::config()?.join("muted-threads.json"))
}

pub fn load() -> Mutes {
    let read = || -> Option<HashSet<String>> {
        serde_json::from_str(&fs::read_to_string(path()?).ok()?).ok()
    };
    Mutes(read().unwrap_or_default())
}

fn save(mutes: &Mutes) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other(dirs::UNKNOWN))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut keys: Vec<&String> = mutes.0.iter().collect();
    keys.sort();
    fs::write(path, serde_json::to_string(&keys)?)
}

impl Mutes {
    /// Whether the thread with this key is muted.
    pub fn contains(&self, key: &str) -> bool {
        self.0.contains(key)
    }

    /// Mutes the thread with this key or unmutes it, and keeps that for the
    /// next launch.
    pub fn toggle(&mut self, key: String) {
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
        // A choice that cannot be saved still holds until the app quits.
        let _ = save(self);
    }
}
