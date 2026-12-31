//! The threads and workflow runs whose notifications the user muted, kept
//! between launches.
//!
//! Notifications are tern's own, not the server's, so this lives beside
//! tern's settings, in `muted-threads.json` (`tern_core::dirs::config`), each
//! thread or run named by its key (`ServerThread::key` and `ServerRun::key` in
//! `tern-connections`), since ids repeat across servers.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use tern_core::dirs;

#[derive(Debug, Clone, Default)]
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

impl FromIterator<String> for Mutes {
    fn from_iter<T: IntoIterator<Item = String>>(keys: T) -> Self {
        Self(keys.into_iter().collect())
    }
}

impl Mutes {
    /// Whether the thread or run with this key is muted, or the run of the
    /// need with this key (`ServerRun::need_key`), whose key starts it.
    pub fn contains(&self, key: &str) -> bool {
        let mut runs = key.match_indices('#').map(|(end, _)| &key[..end]);
        self.0.contains(key) || runs.any(|run| self.0.contains(run))
    }

    /// Mutes the thread or run with this key or unmutes it, and keeps that for
    /// the next launch.
    pub fn toggle(&mut self, key: String) {
        if !self.0.remove(&key) {
            self.0.insert(key);
        }
        // A choice that cannot be saved still holds until the app quits.
        let _ = save(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_muted_run_mutes_all_it_needs_and_no_other() {
        let run = "ws://host:3000#workflow#run-1";
        let mutes = Mutes::from_iter([run.to_owned()]);
        for muted in ["", "#question:1", "#paused:2026-12-28T09:00:00Z"] {
            assert!(mutes.contains(&format!("{run}{muted}")), "{muted}");
        }
        for other in [
            "ws://host:3000#workflow#run-10#question:1",
            "ws://host:3001#workflow#run-1#question:1",
            "ws://host:3000#run-1",
        ] {
            assert!(!mutes.contains(other), "{other}");
        }
    }
}
