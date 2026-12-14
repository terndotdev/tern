//! What the scans read of each transcript, kept on disk in the server's state folder so a
//! restart does not read every transcript again.
//!
//! Each transcript has one entry, `usage-cache/<version>/<hash>.json`, written whole and renamed
//! into place. The scan uses an entry only while its transcript keeps its identity, size and mtime.
//! It goes on from the entry's position when the same transcript only grew. A
//! release or a parser change starts a new version folder and removes the old ones.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::parallel;
use crate::record::Record;
use crate::transcript::{FileIdentity, Format, Position, TranscriptFile};

/// The cache's folder in the server's state folder.
const DIR: &str = "usage-cache";

/// Raise it when `claude.rs`, `codex.rs`, `transcript.rs` or a stored type change what a read
/// keeps of a transcript, so entries an older parser wrote are read again. tern's version is in
/// the folder name too, so a release never trusts another release's entries.
const PARSER_VERSION: u32 = 4;

/// A transcript as the scans know it: its path and how it is read.
pub(crate) type Key = (PathBuf, Format);

/// What a transcript held when it was last read.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Cached {
    pub identity: FileIdentity,
    pub size: u64,
    pub mtime_ms: i64,
    pub records: Vec<Record>,
    pub tail_records: Vec<Record>,
    pub malformed: Vec<i64>,
    pub position: Position,
}

impl Cached {
    pub fn matches(&self, file: &TranscriptFile) -> bool {
        self.identity == file.identity && self.size == file.size && self.mtime_ms == file.mtime_ms
    }
}

/// An entry as it is written.
#[derive(Serialize)]
struct EntryRef<'a> {
    path: &'a Path,
    format: Format,
    cached: &'a Cached,
}

/// An entry as it is read back.
#[derive(Deserialize)]
struct Entry {
    path: PathBuf,
    format: Format,
    cached: Cached,
}

/// The entries of one version of the cache.
pub(crate) struct Store {
    state_dir: PathBuf,
    dir: PathBuf,
}

impl Store {
    pub fn new(state_dir: &Path) -> Self {
        let version = format!("v{PARSER_VERSION}-{}", env!("CARGO_PKG_VERSION"));
        Self {
            state_dir: state_dir.to_owned(),
            dir: state_dir.join(DIR).join(version),
        }
    }

    pub fn coverage_path(&self) -> PathBuf {
        self.dir.join("coverage")
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Whether the entries are kept in `state_dir`.
    pub fn is_in(&self, state_dir: &Path) -> bool {
        self.state_dir == state_dir
    }

    /// Load only server state here. Checking transcript paths belongs to the walk of
    /// currently allowed folders, which also prunes entries for files that disappeared.
    pub fn load(&self, workers: usize) -> Vec<Option<(Key, Cached)>> {
        self.remove_other_versions();
        let files: Vec<PathBuf> = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.file_name().is_none_or(|name| name != "coverage"))
                .collect(),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::debug!(dir = %self.dir.display(), %error, "could not read the usage cache");
                }
                return Vec::new();
            }
        };
        parallel::map(workers, &files, |file| self.load_entry(file))
    }

    fn load_entry(&self, file: &Path) -> Option<(Key, Cached)> {
        // What a write that stopped part way left.
        if file.extension().is_none_or(|extension| extension != "json") {
            self.discard(file, "an unfinished write");
            return None;
        }
        let entry = std::fs::read(file)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<Entry>(&bytes).map_err(|error| error.to_string())
            });
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                self.discard(file, &error);
                return None;
            }
        };
        let key = (entry.path, entry.format);
        if self.file(&key) != file {
            self.discard(file, "an entry under another transcript's name");
            return None;
        }
        Some((key, entry.cached))
    }

    /// Keeps what `key`'s transcript held. A failure is only logged: the next start reads the
    /// transcript again.
    pub fn save(&self, key: &Key, cached: &Cached) {
        if let Err(error) = self.write(key, cached) {
            tracing::debug!(path = %key.0.display(), %error, "could not keep a transcript in the usage cache");
        }
    }

    fn write(&self, key: &Key, cached: &Cached) -> io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut temp = tempfile::Builder::new()
            .suffix(".partial")
            .tempfile_in(&self.dir)?;
        let mut writer = BufWriter::new(temp.as_file_mut());
        serde_json::to_writer(
            &mut writer,
            &EntryRef {
                path: &key.0,
                format: key.1,
                cached,
            },
        )?;
        writer.flush()?;
        drop(writer);
        temp.persist(self.file(key)).map_err(|error| error.error)?;
        Ok(())
    }

    /// Forgets `key`'s transcript.
    pub fn remove(&self, key: &Key) {
        let file = self.file(key);
        if let Err(error) = std::fs::remove_file(&file)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::debug!(file = %file.display(), %error, "could not remove a usage cache entry");
        }
    }

    fn discard(&self, file: &Path, reason: &str) {
        tracing::debug!(file = %file.display(), reason, "dropping a usage cache entry");
        if let Err(error) = std::fs::remove_file(file)
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::debug!(file = %file.display(), %error, "could not remove a usage cache entry");
        }
    }

    fn remove_other_versions(&self) {
        let Ok(versions) = std::fs::read_dir(self.state_dir.join(DIR)) else {
            return;
        };
        for version in versions.flatten() {
            let path = version.path();
            if path == self.dir {
                continue;
            }
            let removed = if version.file_type().is_ok_and(|kind| kind.is_dir()) {
                std::fs::remove_dir_all(&path)
            } else {
                std::fs::remove_file(&path)
            };
            if let Err(error) = removed {
                tracing::debug!(path = %path.display(), %error, "could not remove an old usage cache");
            }
        }
    }

    /// The entry's file: a hash of the format and the path, so any path makes a valid name.
    fn file(&self, (path, format): &Key) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(format!("{format:?}\0").as_bytes());
        hasher.update(path.as_os_str().as_encoded_bytes());
        let name: String = hasher.finalize()[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        self.dir.join(format!("{name}.json"))
    }
}
