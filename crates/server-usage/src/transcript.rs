//! Finding transcripts under a folder and reading their records, from where the last read
//! stopped when the file only grew (`usageTranscriptReader.ts`).
//!
//! What a read yields and where it stopped are kept on disk between restarts: raise
//! `cache::PARSER_VERSION` when a change here, in `claude.rs` or in `codex.rs` changes either.

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use crate::record::Record;
use crate::{claude, codex};

/// Which transcripts a folder holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Format {
    Claude,
    Codex,
}

impl Format {
    pub fn provider(self) -> &'static str {
        match self {
            Self::Claude => tern_protocol::usage::PROVIDER_CLAUDE,
            Self::Codex => tern_protocol::usage::PROVIDER_CODEX,
        }
    }

    fn markers(self) -> &'static [&'static str] {
        match self {
            Self::Claude => claude::MARKERS,
            Self::Codex => codex::MARKERS,
        }
    }

    /// Whether one session's records can be in several files: a Codex rollout moved after it
    /// was read leaves a copy in both places.
    pub fn shares_sessions_across_files(self) -> bool {
        matches!(self, Self::Codex)
    }
}

/// What a file's earlier lines leave for the later ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum State {
    Claude(claude::State),
    Codex(Box<codex::State>),
}

impl State {
    pub fn new(format: Format) -> Self {
        match format {
            Format::Claude => Self::Claude(claude::State::default()),
            Format::Codex => Self::Codex(Box::default()),
        }
    }

    fn parse_line(&mut self, line: &str, out: &mut Vec<Record>) {
        match self {
            Self::Claude(state) => claude::parse_line(line, state, out),
            Self::Codex(state) => codex::parse_line(line, state, out),
        }
    }

    /// When each record skipped as malformed was written.
    pub fn malformed(&self) -> &[i64] {
        match self {
            Self::Claude(state) => &state.malformed,
            Self::Codex(state) => &state.malformed,
        }
    }
}

// Unlike the pinned reader's size and mtime check, distinguish a rename over the
// same path from an in-place write. Keep the old check where identity is unavailable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub(crate) struct FileIdentity {
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

impl FileIdentity {
    #[cfg(unix)]
    fn of(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }

    #[cfg(not(unix))]
    fn of(_: &std::fs::Metadata) -> Self {
        Self {}
    }
}

/// A transcript a listing found.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct TranscriptFile {
    pub path: PathBuf,
    pub(crate) identity: FileIdentity,
    pub size: u64,
    pub mtime_ms: i64,
}

/// What [`list`] found under a folder.
#[derive(Debug, Default)]
pub struct Listing {
    /// Every transcript, in walk order.
    pub files: Vec<TranscriptFile>,
    /// Folders and files that could not be read.
    pub failed: u64,
}

fn archived(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().ends_with(b".jsonl.zst")
}

/// Plain and archived transcripts in stable order, so the same copy wins each scan.
pub fn list(root: &Path) -> Listing {
    let mut listing = Listing::default();
    walk(root, &mut listing);
    listing
}

fn walk(dir: &Path, listing: &mut Listing) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        listing.failed += 1;
        return;
    };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            listing.failed += 1;
            continue;
        };
        if kind.is_dir() {
            walk(&path, listing);
            continue;
        }
        if !(path.extension().is_some_and(|ext| ext == "jsonl")
            || kind.is_file() && archived(&path))
        {
            continue;
        }
        match std::fs::metadata(&path) {
            Ok(metadata) => listing.files.push(TranscriptFile {
                path,
                identity: FileIdentity::of(&metadata),
                size: metadata.len(),
                mtime_ms: modified_ms(&metadata),
            }),
            // Removed between the listing and the look: nothing to read.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => listing.failed += 1,
        }
    }
}

fn modified_ms(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis() as i64)
}

/// The bytes before a resume point, hashed, so a file rewritten to the same or a larger size is
/// read again from the start instead of from the middle of other content.
const GUARD_LENGTH: u64 = 64;

/// Where a read stopped: after the last whole line, with the state those lines left.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Position {
    pub offset: u64,
    guard_hash: u32,
    pub state: State,
}

/// What [`read`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct Parsed {
    /// Records of whole lines.
    pub records: Vec<Record>,
    /// Records of an unfinished last line, read against a copy of the state: the line can still
    /// change, so the next read starts before it.
    pub tail_records: Vec<Record>,
    /// When each malformed record was written, the unfinished line's included.
    pub malformed: Vec<i64>,
    pub position: Position,
    /// Whether the read went on from `resume` rather than from the start.
    pub resumed: bool,
}

fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

fn guard_hash(file: &mut File, offset: u64) -> io::Result<u32> {
    let length = GUARD_LENGTH.min(offset);
    let mut window = vec![0; length as usize];
    file.seek(SeekFrom::Start(offset - length))?;
    file.read_exact(&mut window)?;
    Ok(fnv1a(&window))
}

/// Read the listed file, going on from `resume` when the bytes before it are unchanged.
pub fn read(
    listed: &TranscriptFile,
    format: Format,
    resume: Option<&Position>,
) -> io::Result<Parsed> {
    let mut file = File::open(&listed.path)?;
    // A rename between the walk and open must not resume or cache a different file.
    #[cfg(unix)]
    if FileIdentity::of(&file.metadata()?) != listed.identity {
        return Err(io::Error::other("transcript replaced during scan"));
    }
    if archived(&listed.path) {
        return read_archive(file, format, MAX_COMPRESSED, MAX_DECOMPRESSED, MAX_LINE);
    }
    let mut state = State::new(format);
    let mut start = 0;
    let mut resumed = false;
    if let Some(position) = resume.filter(|position| position.offset > 0)
        && guard_hash(&mut file, position.offset).ok() == Some(position.guard_hash)
    {
        state = position.state.clone();
        start = position.offset;
        resumed = true;
    }
    file.seek(SeekFrom::Start(start))?;
    let mut parsed = read_lines(&mut file, format, state, start, resumed, None)?;
    if parsed.position.offset > 0 {
        parsed.position.guard_hash = guard_hash(&mut file, parsed.position.offset)?;
    }
    Ok(parsed)
}

// Per archive, across all frames. Bound the input too: skippable frames may yield no bytes.
const MAX_COMPRESSED: u64 = 256 * 1024 * 1024;
const MAX_DECOMPRESSED: u64 = 1024 * 1024 * 1024;
const MAX_LINE: u64 = 16 * 1024 * 1024;

fn read_archive(
    file: File,
    format: Format,
    max_input: u64,
    max_bytes: u64,
    max_line: u64,
) -> io::Result<Parsed> {
    let mut input = file.take(max_input + 1);
    let mut decoder = zstd::stream::read::Decoder::new(&mut input)?;
    decoder.window_log_max(24)?; // 16 MiB per scan worker.
    let mut decoded = decoder.take(max_bytes + 1);
    let mut parsed = read_lines(
        &mut decoded,
        format,
        State::new(format),
        0,
        false,
        Some(max_line),
    )?;
    let exhausted = decoded.limit() == 0;
    drop(decoded);
    if exhausted || input.limit() == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "transcript archive too large",
        ));
    }
    // A decoded offset cannot resume a compressed stream. Reparse changed archives in full.
    parsed.position.offset = 0;
    Ok(parsed)
}

fn read_lines(
    input: impl Read,
    format: Format,
    mut state: State,
    start: u64,
    resumed: bool,
    max_line: Option<u64>,
) -> io::Result<Parsed> {
    let mut reader = BufReader::with_capacity(256 * 1024, input);
    let markers = format.markers();
    let mut records = Vec::new();
    let mut offset = start;
    let mut line = Vec::new();
    let mut tail = None;
    loop {
        line.clear();
        let read = if let Some(limit) = max_line {
            let n = reader
                .by_ref()
                .take(limit + 1)
                .read_until(b'\n', &mut line)?;
            if n as u64 > limit {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "transcript archive line too long",
                ));
            }
            n
        } else {
            reader.read_until(b'\n', &mut line)?
        };
        if read == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            tail = Some(std::mem::take(&mut line));
            break;
        }
        offset += read as u64;
        parse(&line, markers, &mut state, &mut records);
    }

    let committed = state.clone();
    let mut tail_records = Vec::new();
    if let Some(tail) = tail {
        parse(&tail, markers, &mut state, &mut tail_records);
    }
    Ok(Parsed {
        records,
        tail_records,
        // An unfinished Claude line is not JSON yet, which says nothing about the record.
        malformed: match format {
            Format::Claude => committed.malformed().to_vec(),
            Format::Codex => state.malformed().to_vec(),
        },
        position: Position {
            offset,
            guard_hash: 0,
            state: committed,
        },
        resumed,
    })
}

fn parse(line: &[u8], markers: &[&str], state: &mut State, out: &mut Vec<Record>) {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if !markers
        .iter()
        .any(|marker| contains(line, marker.as_bytes()))
    {
        return;
    }
    state.parse_line(&String::from_utf8_lossy(line), out);
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(haystack, needle).is_some()
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    // Not on Windows: the server knows a file there by its size and time alone.
    #[cfg(unix)]
    #[test]
    fn a_rename_between_listing_and_open_retries_on_the_next_scan() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("one.jsonl");
        File::create(&path).unwrap();
        let before = list(root.path());
        tempfile::NamedTempFile::new_in(root.path())
            .unwrap()
            .persist(&path)
            .unwrap();
        assert!(read(&before.files[0], Format::Claude, None).is_err());
        assert!(read(&list(root.path()).files[0], Format::Claude, None).is_ok());
    }

    #[test]
    fn archive_limits_apply_to_whole_lines_and_across_frames() {
        let mut file = tempfile::tempfile().unwrap();
        for chunk in [b"abc".as_slice(), b"d\nef\n"] {
            file.write_all(&zstd::encode_all(chunk, 1).unwrap())
                .unwrap();
        }
        let size = file.metadata().unwrap().len();
        let mut read = |input, bytes, line| {
            file.rewind().unwrap();
            read_archive(
                file.try_clone().unwrap(),
                Format::Claude,
                input,
                bytes,
                line,
            )
        };
        assert!(read(size, 8, 5).is_ok());
        assert!(read(size, 7, 5).is_err());
        assert!(read(size, 8, 4).is_err());
        assert!(read(size - 1, 8, 5).is_err());
    }

    #[test]
    fn rejects_a_frame_requiring_a_larger_window() {
        let mut encoder = zstd::Encoder::new(tempfile::tempfile().unwrap(), 1).unwrap();
        encoder.window_log(25).unwrap();
        encoder.write_all(b"{}\n").unwrap();
        let mut file = encoder.finish().unwrap();
        file.rewind().unwrap();
        assert!(
            read_archive(
                file,
                Format::Claude,
                MAX_COMPRESSED,
                MAX_DECOMPRESSED,
                MAX_LINE
            )
            .is_err()
        );
    }
}
