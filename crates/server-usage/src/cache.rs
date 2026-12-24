//! What the scans read of each transcript, kept on disk in the server's state folder: neither a
//! restart nor the next scan reads every transcript again, and the server does not hold a
//! quarter's records in memory between scans.
//!
//! Each transcript has one entry, `usage-cache/<version>/<hash>.json`, written whole and renamed
//! into place. Its first line is what the scans keep in memory ([`Indexed`]) and its second what
//! the transcript held ([`Cached`]). The scan uses an entry only while its transcript keeps its
//! identity, size and mtime. It goes on from the entry's position when the same transcript only
//! grew. Antigravity's conversations have entries of their own in a folder beside them
//! ([`crate::antigravity::Cache`]). A release or a parser change starts a new version folder and
//! removes the old ones.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::parallel;
use crate::record::Record;
use crate::transcript::{FileIdentity, Format, Position, TranscriptFile};

/// The cache's folder in the server's state folder.
const DIR: &str = "usage-cache";

/// The folder of Antigravity's conversations beside the transcripts' entries.
const CONVERSATIONS: &str = "antigravity";

/// The file of what each complete scan covered beside the transcripts' entries.
const COVERAGE: &str = "coverage";

/// Raise it when `claude.rs`, `codex.rs`, `transcript.rs`, `antigravity.rs` or a stored type
/// change what a read keeps of a transcript or a conversation, so entries an older parser wrote
/// are read again. tern's version is in the folder name too, so a release never trusts another
/// release's entries.
const PARSER_VERSION: u32 = 5;

/// A transcript as the scans know it: its path and how it is read.
pub(crate) type Key = (PathBuf, Format);

/// Which write of a transcript a read saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Version {
    identity: FileIdentity,
    size: u64,
    mtime_ms: i64,
}

impl Version {
    pub fn of(file: &TranscriptFile) -> Self {
        Self {
            identity: file.identity,
            size: file.size,
            mtime_ms: file.mtime_ms,
        }
    }

    /// Whether the same file only grew into `file` since. One the same size with a new time was
    /// rewritten.
    pub fn grew_into(&self, file: &TranscriptFile) -> bool {
        self.identity == file.identity && file.size > self.size
    }
}

/// What a transcript held when it was last read.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Cached {
    pub records: Vec<Record>,
    pub tail_records: Vec<Record>,
    pub malformed: Vec<i64>,
    pub position: Position,
}

impl Cached {
    /// Its records, the unfinished last line's included.
    pub fn all_records(&self) -> impl Iterator<Item = &Record> {
        self.records.iter().chain(&self.tail_records)
    }
}

/// What the scans keep in memory of a transcript between reads: enough to tell whether it
/// changed and to plan a scan without opening its entry.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Indexed {
    pub version: Version,
    /// How many records it held.
    pub records: usize,
    /// The sessions it named, for a format whose sessions can be in several files.
    pub sessions: Vec<String>,
    /// Codex turns whose speed the server's history can still tell.
    pub unresolved_turns: Vec<String>,
    /// What it held, while the disk does not have it.
    #[serde(skip)]
    pub held: Option<Arc<Cached>>,
}

impl Indexed {
    pub fn new(version: Version, format: Format, cached: &Cached) -> Self {
        let mut sessions = BTreeSet::new();
        let mut unresolved_turns = BTreeSet::new();
        for record in cached.all_records() {
            if format.shares_sessions_across_files() && !record.session_id.is_empty() {
                sessions.insert(record.session_id.as_str());
            }
            if let Some(turn) = record.history.as_ref().filter(|turn| !turn.resolved) {
                unresolved_turns.insert(turn.id.as_str());
            }
        }
        let owned = |names: BTreeSet<&str>| names.into_iter().map(str::to_owned).collect();
        Self {
            version,
            records: cached.all_records().count(),
            sessions: owned(sessions),
            unresolved_turns: owned(unresolved_turns),
            held: None,
        }
    }
}

/// An entry's first line as it is written.
#[derive(Serialize)]
struct HeaderRef<'a> {
    path: &'a Path,
    format: Format,
    indexed: &'a Indexed,
}

/// An entry's first line as it is read back.
#[derive(Deserialize)]
struct Header {
    path: PathBuf,
    format: Format,
    indexed: Indexed,
}

/// Writes an entry whole: `header` on its first line and `body` on its second.
pub(crate) fn write_entry(
    file: &Path,
    header: &impl Serialize,
    body: &impl Serialize,
) -> io::Result<()> {
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(dir)?;
    let mut temp = tempfile::Builder::new()
        .suffix(".partial")
        .tempfile_in(dir)?;
    let mut writer = BufWriter::new(temp.as_file_mut());
    serde_json::to_writer(&mut writer, header)?;
    writer.write_all(b"\n")?;
    serde_json::to_writer(&mut writer, body)?;
    writer.flush()?;
    drop(writer);
    temp.persist(file).map_err(|error| error.error)?;
    Ok(())
}

/// Reads an entry [`write_entry`] wrote.
pub(crate) fn read_entry<H: DeserializeOwned, B: DeserializeOwned>(
    file: &Path,
) -> io::Result<(H, B)> {
    let bytes = std::fs::read(file)?;
    let mut lines = bytes.splitn(2, |byte| *byte == b'\n');
    let (Some(header), Some(body)) = (lines.next(), lines.next()) else {
        return Err(io::ErrorKind::UnexpectedEof.into());
    };
    Ok((
        serde_json::from_slice(header)?,
        serde_json::from_slice(body)?,
    ))
}

/// The entry in `dir` of what `kind` of thing is at `path`: named by a hash of both, so any path
/// makes a valid name.
pub(crate) fn entry_file(dir: &Path, kind: &str, path: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(format!("{kind}\0").as_bytes());
    hasher.update(path.as_os_str().as_encoded_bytes());
    let name: String = hasher.finalize()[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    dir.join(format!("{name}.json"))
}

/// Removes an entry that names nothing any more.
pub(crate) fn remove_entry(file: &Path) {
    if let Err(error) = std::fs::remove_file(file)
        && error.kind() != io::ErrorKind::NotFound
    {
        tracing::debug!(file = %file.display(), %error, "could not remove a usage cache entry");
    }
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
        self.dir.join(COVERAGE)
    }

    /// Where Antigravity's conversations are kept.
    pub fn conversations_dir(&self) -> PathBuf {
        self.dir.join(CONVERSATIONS)
    }

    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }

    /// Whether the entries are kept in `state_dir`.
    pub fn is_in(&self, state_dir: &Path) -> bool {
        self.state_dir == state_dir
    }

    /// Every entry's first line, `None` for a damaged one. Load only server state here.
    /// Checking transcript paths belongs to the walk of currently allowed folders, which also
    /// prunes entries for files that disappeared.
    pub fn index(&self, workers: usize) -> Vec<Option<(Key, Indexed)>> {
        self.remove_other_versions();
        let files: Vec<PathBuf> = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name()
                        .is_none_or(|name| name != COVERAGE && name != CONVERSATIONS)
                })
                .collect(),
            Err(error) => {
                if error.kind() != io::ErrorKind::NotFound {
                    tracing::debug!(dir = %self.dir.display(), %error, "could not read the usage cache");
                }
                return Vec::new();
            }
        };
        parallel::map(workers, &files, |file| self.index_entry(file))
    }

    fn index_entry(&self, file: &Path) -> Option<(Key, Indexed)> {
        // What a write that stopped part way left.
        if file.extension().is_none_or(|extension| extension != "json") {
            self.discard(file, "an unfinished write");
            return None;
        }
        let read = || -> io::Result<Header> {
            let mut line = Vec::new();
            BufReader::new(File::open(file)?).read_until(b'\n', &mut line)?;
            Ok(serde_json::from_slice(&line)?)
        };
        let header = match read() {
            Ok(header) => header,
            Err(error) => {
                self.discard(file, &error.to_string());
                return None;
            }
        };
        let key = (header.path, header.format);
        if self.file(&key) != file {
            self.discard(file, "an entry under another transcript's name");
            return None;
        }
        Some((key, header.indexed))
    }

    /// What `key`'s transcript held at `version`; `None` when its entry is gone, damaged or of
    /// another read, and the transcript has to be read again.
    pub fn load(&self, key: &Key, version: Version) -> Option<Cached> {
        let file = self.file(key);
        let reason = match read_entry::<Header, Cached>(&file) {
            Ok((header, cached))
                if header.path == key.0
                    && header.format == key.1
                    && header.indexed.version == version =>
            {
                return Some(cached);
            }
            Ok(_) => "an entry of another read".to_owned(),
            Err(error) => error.to_string(),
        };
        self.discard(&file, &reason);
        None
    }

    /// Keeps what `key`'s transcript held.
    pub fn save(&self, key: &Key, indexed: &Indexed, cached: &Cached) -> io::Result<()> {
        let header = HeaderRef {
            path: &key.0,
            format: key.1,
            indexed,
        };
        write_entry(&self.file(key), &header, cached)
    }

    /// Forgets `key`'s transcript.
    pub fn remove(&self, key: &Key) {
        remove_entry(&self.file(key));
    }

    fn discard(&self, file: &Path, reason: &str) {
        tracing::debug!(file = %file.display(), reason, "dropping a usage cache entry");
        remove_entry(file);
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

    fn file(&self, (path, format): &Key) -> PathBuf {
        entry_file(&self.dir, &format!("{format:?}"), path)
    }
}
