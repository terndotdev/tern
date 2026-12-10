//! Home selection for managed Codex. Per-instance overlays share the transcript
//! and runtime state while retaining their own authentication files.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, Metadata};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::process::geteuid;
use tern_server_provider::instance_environment::expand_home_path;
use tokio::sync::Mutex;

use crate::managed_token::valid_instance_id;

const SHARED_DIRECTORIES: &[&str] = &[
    "sessions",
    "archived_sessions",
    "sqlite",
    "shell_snapshots",
    "worktrees",
    "skills",
    "plugins",
    "cache",
    "logs",
    "mcp-oauth-locks",
    "thread-writer-locks",
];
const PRIVATE_ENTRIES: &[&str] = &["auth.json", "auth.lock", "models_cache.json"];
const LOCAL_ENTRIES: &[&str] = &["log", "memories", "tmp", ".DS_Store"];

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("The managed Codex home configuration is invalid.")]
    Configuration,
    #[error("The Codex shadow home conflicts with the shared home.")]
    Overlap,
    #[error("Codex shadow home auth.json must be a private regular file.")]
    Auth,
    #[error("A Codex shadow home entry is already in use. Check the home or stop Codex and retry.")]
    Conflict,
    #[error("Could not prepare the managed Codex home.")]
    Io(#[from] io::Error),
}

pub struct ManagedHomes {
    state_dir: PathBuf,
    home: PathBuf,
    cwd: PathBuf,
    gate: Arc<Mutex<()>>,
}

impl ManagedHomes {
    pub fn new(state_dir: PathBuf, home: PathBuf, cwd: PathBuf) -> Self {
        Self {
            state_dir,
            home,
            cwd,
            gate: Arc::default(),
        }
    }

    /// Resolve the configured home and materialize a shadow when the instance
    /// needs one. The gate covers the filesystem work through completion.
    pub async fn prepare(
        &self,
        instance: &str,
        home: &str,
        shadow: &str,
    ) -> Result<PathBuf, Error> {
        if !valid_instance_id(instance)
            || !self.home.is_absolute()
            || !self.cwd.is_absolute()
            || !self.state_dir.is_absolute()
        {
            return Err(Error::Configuration);
        }
        let home = home.trim();
        let shadow = shadow.trim();
        let shared = if home.is_empty() {
            self.home.join(".codex")
        } else {
            self.resolve(home)
        };
        let effective = if !shadow.is_empty() {
            Some(self.resolve(shadow))
        } else if instance != "codex" {
            Some(
                self.state_dir
                    .join("providers/codex")
                    .join(instance)
                    .join("shadow"),
            )
        } else {
            None
        };

        let gate = self.gate.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _gate = gate;
            if let Some(effective) = effective {
                materialize(&shared, &effective)?;
                Ok(effective)
            } else {
                create_directory(&shared)?;
                Ok(shared)
            }
        })
        .await
        .map_err(io::Error::other)?
    }

    fn resolve(&self, config: &str) -> PathBuf {
        let path = PathBuf::from(expand_home_path(config, &self.home));
        normalize(if path.is_absolute() {
            path
        } else {
            self.cwd.join(path)
        })
    }
}

fn normalize(path: PathBuf) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn create_directory(path: &Path) -> Result<(), Error> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    Ok(())
}

/// Links `effective` to `shared`, keeping its own sign-in. Existing instances with a shadow home
/// use it too, so a lock directory still in use is left for a later setup rather than failing.
pub(crate) fn materialize(shared: &Path, effective: &Path) -> Result<(), Error> {
    if shared == effective {
        return Err(Error::Overlap);
    }
    create_directory(shared)?;
    create_directory(effective)?;
    let shared = fs::canonicalize(shared)?;
    let effective = fs::canonicalize(effective)?;
    if shared == effective {
        return Err(Error::Overlap);
    }
    let nested = effective
        .strip_prefix(&shared)
        .ok()
        .and_then(|path| path.components().next())
        .map(|component| component.as_os_str());
    if nested.is_some_and(|name| {
        matches_name(name, SHARED_DIRECTORIES) || matches_name(name, PRIVATE_ENTRIES)
    }) {
        return Err(Error::Overlap);
    }
    let info = fs::symlink_metadata(&effective)?;
    if info.uid() != geteuid().as_raw() || info.mode() & 0o022 != 0 {
        return Err(Error::Auth);
    }
    if let Some(auth) = metadata(&effective.join("auth.json"))?
        && (!auth.is_file() || auth.uid() != info.uid() || auth.nlink() != 1)
    {
        return Err(Error::Auth);
    }

    let mut entries: BTreeSet<OsString> = SHARED_DIRECTORIES.iter().map(OsString::from).collect();
    for directory in SHARED_DIRECTORIES {
        create_directory(&shared.join(directory))?;
    }
    for entry in fs::read_dir(&shared)? {
        let name = entry?.file_name();
        if nested != Some(name.as_os_str())
            && !matches_name(&name, PRIVATE_ENTRIES)
            && !matches_name(&name, LOCAL_ENTRIES)
        {
            entries.insert(name);
        }
    }

    for name in &PRIVATE_ENTRIES[1..] {
        let private = effective.join(name);
        if metadata(&private)?.is_some_and(|info| info.is_symlink()) {
            fs::remove_file(private)?;
        }
    }
    for entry in entries {
        link(&entry, &shared, &effective)?;
    }
    Ok(())
}

fn holds_thread_locks(directory: &Path) -> Result<bool, Error> {
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".lock") && name != ".coordination.lock" {
            return Ok(true);
        }
    }
    Ok(false)
}

fn matches_name(name: &OsStr, list: &[&str]) -> bool {
    list.iter().any(|entry| name == *entry)
}

fn metadata(path: &Path) -> Result<Option<Metadata>, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn link(name: &OsStr, shared: &Path, effective: &Path) -> Result<(), Error> {
    let target = shared.join(name);
    let destination = effective.join(name);
    if let Some(existing) = metadata(&destination)? {
        if existing.is_symlink() {
            let actual = fs::read_link(&destination)?;
            if normalize(effective.join(actual)) == target {
                return Ok(());
            }
            fs::remove_file(&destination)?;
        } else if existing.is_dir() && name == "thread-writer-locks" {
            // Codex deletes a thread lock on release, so one left may still guard a live writer:
            // keep the local directory until a later setup finds none (`CodexHomeLayout.ts`).
            if holds_thread_locks(&destination)? {
                tracing::warn!(path = %destination.display(), "Codex shadow home still has thread writer locks; it will share them on a later setup.");
                return Ok(());
            }
            fs::remove_dir_all(&destination)?;
        } else if existing.is_dir() && name == "mcp-oauth-locks" {
            // Empty legacy lock directories can be shared once no process holds a lock.
            if let Err(error) = fs::remove_dir(&destination) {
                if error.kind() == io::ErrorKind::DirectoryNotEmpty {
                    return Err(Error::Conflict);
                }
                return Err(error.into());
            }
        } else if existing.is_file() && name == ".sqlite-maintenance.lock" {
            // A local runtime lock guards shared state, so the shared one replaces it.
            fs::remove_file(&destination)?;
        } else {
            return Err(Error::Conflict);
        }
    }
    symlink(target, destination)?;
    Ok(())
}

#[cfg(test)]
mod tests;
