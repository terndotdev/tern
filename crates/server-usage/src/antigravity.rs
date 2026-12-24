//! Antigravity's conversations (`antigravityUsageReader.ts`): one SQLite database per
//! conversation, `<id>.db`, whose generation and step rows carry protobuf metadata with each
//! model call's usage, and its retries'.
//!
//! The same call can be in a generation row and in a step row, and in the copy of a
//! conversation another store keeps, so records that share a call id are one call: it keeps
//! each token type's largest count, the best-known model and time, and the first copy's place.
//! A call that names only a numeric model id takes the name another row gave that id, else
//! the name in [`MODEL_IDS`].

mod proto;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::UNIX_EPOCH;

use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use tern_protocol::usage::{PROVIDER_ANTIGRAVITY, UsageTokenTotals};

use crate::cache;
use crate::record::{Record, Speed};
use proto::{Fields, Invalid, Value};

/// Names for records that carry only a model id, cross-checked upstream against other readers.
/// Names the scanned rows give an id win over these.
const MODEL_IDS: &[(u64, &str)] = &[
    (246, "gemini-2.5-pro"),
    (312, "gemini-2.5-flash"),
    (313, "gemini-2.5-flash-thinking"),
    (329, "gemini-2.5-flash-thinking"),
    (330, "gemini-2.5-flash-lite"),
    (281, "claude-sonnet-4"),
    (282, "claude-sonnet-4"),
    (290, "claude-opus-4"),
    (291, "claude-opus-4"),
    (333, "claude-sonnet-4-5"),
    (334, "claude-sonnet-4-5"),
    (340, "claude-haiku-4-5"),
    (341, "claude-haiku-4-5"),
    (342, "gpt-oss-120b-medium"),
    (1026, "claude-opus-4-6"),
    (1035, "claude-sonnet-4-6"),
    (1016, "gemini-3.1-pro"),
    (1036, "gemini-3.1-pro"),
    (1037, "gemini-3.1-pro"),
    (1018, "gemini-3-flash-preview"),
    (1084, "gemini-3-flash-preview"),
    (1047, "gemini-3-flash-preview"),
    (1020, "gemini-3.5-flash-medium"),
    (1021, "gemini-3.1-flash-image"),
    (1050, "gemini-3.1-flash-lite"),
    (1071, "gemini-3.6-flash-high"),
    (1072, "gemini-3.6-flash-medium"),
    (1073, "gemini-3.6-flash-low"),
    (1132, "gemini-3.5-flash-high"),
    (1133, "gemini-3.5-flash-high"),
    (1187, "gemini-3.5-flash-extra-low"),
    (1196, "gemini-3.6-flash"),
    (1266, "gemini-3.6-flash"),
    (1298, "gemini-3.7-flash-high"),
    (1299, "gemini-3.7-flash-medium"),
    (1300, "gemini-3.7-flash-low"),
    (1301, "gemini-3.7-flash-tiered"),
    (1318, "gemini-3.8-flash-high"),
    (1319, "gemini-3.8-flash-medium"),
    (1320, "gemini-3.8-flash-low"),
    (1322, "gemini-3.8-flash-tiered"),
    (1402, "claude-opus-5-5"),
    (1417, "gemini-4-argon"),
    (1418, "gemini-4-argon"),
    (1419, "gemini-4-argon"),
    (1427, "gemini-4-carbon"),
    (1437, "gemini-4-carbon"),
    (1525, "gemini-4-hydrogen"),
    (1526, "gemini-4-hydrogen"),
    (1527, "gemini-4-hydrogen"),
    (1532, "gemini-4-neon"),
    (1533, "gemini-4-neon"),
    (1537, "gemini-pro-orchestrator-neon"),
    (1667, "gemini-pro-orchestrator"),
    (1669, "gemini-4-hydrogen-orchestrator"),
];

fn known_model(id: u64) -> Option<&'static str> {
    MODEL_IDS
        .iter()
        .find(|(known, _)| *known == id)
        .map(|(_, name)| *name)
}

#[expect(
    clippy::expect_used,
    reason = "fixed pattern with a balanced group of literal alternatives"
)]
static VARIANT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        "-(?:extra-low|low|medium|high|tiered|control|thinking|agent|orchestrator|trial|n|r)$",
    )
    .expect("valid model pattern")
});
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with balanced optional groups and an ordered a-b range"
)]
static ROUTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new("^gemini-3-flash-(?:agent(?:-[ab])?|[ab])$").expect("valid model pattern")
});
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with balanced groups and single digit classes"
)]
static CONCRETE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:gemini-\d|claude-(?:sonnet|opus|haiku)-\d|gpt-)").expect("valid model pattern")
});
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with escaped parentheses, a closed negated class and simple repetitions"
)]
static PARENTHESIZED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s*\(([^)]*)\)\s*$").expect("valid model pattern"));
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with a single whitespace class with one quantifier"
)]
static SPACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("valid model pattern"));
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with balanced capture groups and an escaped decimal point"
)]
static CLAUDE_VERSION_FIRST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^claude-(\d+(?:\.\d+)?)-(sonnet|opus|haiku)").expect("valid model pattern")
});
#[expect(
    clippy::expect_used,
    reason = "fixed pattern with a closed class with a trailing literal hyphen"
)]
static PLACEHOLDER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("^model[_-]").expect("valid model pattern"));

#[test]
fn model_patterns_compile() {
    for pattern in [
        &VARIANT,
        &ROUTER,
        &CONCRETE,
        &PARENTHESIZED,
        &SPACES,
        &CLAUDE_VERSION_FIRST,
        &PLACEHOLDER,
    ] {
        LazyLock::force(pattern);
    }
}

/// `antigravityRateModel`: effort and routing variants price as their base model, so two
/// names that price alike are the same model for an id.
pub(crate) fn rate_model(model: &str) -> String {
    let base = VARIANT.replace(model, "");
    if ROUTER.is_match(model) {
        return "gemini-3.5-flash".into();
    }
    match model {
        "gemini-3.7-flash-safety-le" => "gemini-3.7-flash".into(),
        "gemini-pro-orchestrator-neon" => "gemini-4-neon".into(),
        "gemini-pro-orchestrator-g1-pro" => "gemini-4-argon".into(),
        "gemini-pro-orchestrator" => "gemini-4-carbon".into(),
        _ if base == "gemini-3-flash" => "gemini-3-flash-preview".into(),
        _ => base.into_owned(),
    }
}

/// `modelName`: a display name as a model id, such as `Claude 4.5 Sonnet (Thinking)` as
/// `claude-sonnet-4-5-thinking`.
fn model_name(name: &str) -> String {
    if name.is_empty() {
        return String::new();
    }
    let lowered = name.to_lowercase();
    let normalized = PARENTHESIZED.replace(&lowered, "-$1");
    let normalized = SPACES.replace_all(&normalized, "-").into_owned();
    if normalized.starts_with("claude-") {
        return CLAUDE_VERSION_FIRST
            .replace(&normalized, "claude-$2-$1")
            .replace('.', "-");
    }
    normalized
}

fn is_concrete(model: &str) -> bool {
    CONCRETE.is_match(model) && !ROUTER.is_match(model)
}

/// `rememberModel`: an id that two rows name differently, beyond effort, has no one name.
fn remember_model(models: &mut HashMap<u64, Option<String>>, id: u64, model: Option<&str>) {
    match models.get(&id) {
        None => {
            models.insert(id, model.map(str::to_owned));
        }
        Some(previous) => {
            let differs = previous.as_deref() != model
                && match (previous.as_deref(), model) {
                    (Some(previous), Some(model)) => rate_model(previous) != rate_model(model),
                    _ => true,
                };
            if differs {
                models.insert(id, None);
            }
        }
    }
}

/// One generation's or step's metadata.
struct Metadata {
    model: String,
    model_id: u64,
    timestamp_ms: Option<i64>,
    /// The call's usage, then each retry's.
    usages: Vec<Vec<u8>>,
}

fn metadata(bytes: &[u8], step: bool) -> Result<Metadata, Invalid> {
    let root = Fields::parse(bytes)?;
    if !step && root.bytes(1).is_none() {
        return Err(Invalid("Missing Antigravity generation metadata"));
    }
    let data = if step { root } else { root.nested(1)? };
    // A step names its model in a message of its own; a generation on its data.
    let step_model;
    let model = if step {
        step_model = data.nested(24)?;
        &step_model
    } else {
        &data
    };
    let primary = data.bytes(if step { 9 } else { 4 });
    let mut usages: Vec<Vec<u8>> = primary.into_iter().map(<[u8]>::to_vec).collect();
    for retry in data.all(if step { 28 } else { 17 }) {
        let Value::Bytes(retry) = retry else {
            return Err(Invalid("Invalid retry metadata"));
        };
        if let Some(usage) = Fields::parse(retry)?.bytes(2) {
            usages.push(usage.to_vec());
        }
    }
    let names = [
        model_name(&model.text(if step { 12 } else { 19 })?),
        model_name(&model.text(if step { 8 } else { 21 })?),
    ];
    let chosen = names
        .iter()
        .find(|name| is_concrete(name))
        .or_else(|| {
            names
                .iter()
                .find(|name| !name.is_empty() && !PLACEHOLDER.is_match(name))
        })
        .cloned()
        .unwrap_or_default();
    let primary_model_id = match primary {
        Some(usage) => Fields::parse(usage)?.number(1),
        None => 0,
    };
    let model_id = match model.number(if step { 1 } else { 3 }) {
        0 => primary_model_id,
        id => id,
    };
    let timestamp_ms = if step {
        data.nested(8)?.timestamp().or(data.nested(1)?.timestamp())
    } else {
        data.nested(9)?.nested(4)?.timestamp()
    };
    Ok(Metadata {
        model: chosen,
        model_id,
        timestamp_ms,
        usages,
    })
}

/// One call's usage as a row reports it, before the copies of it are merged.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Candidate {
    record: Record,
    model_id: u64,
    /// 4 a concrete name, 3 a name learned for the id, 2 a known id, 1 another name, 0 none.
    model_quality: u8,
    keys: Vec<String>,
    /// 2 the row's own time, 1 the conversation's, 0 the file's.
    timestamp_quality: u8,
}

/// What one database holds.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct Database {
    candidates: Vec<Candidate>,
    models: HashMap<u64, Option<String>>,
}

fn candidates(
    session_id: &str,
    generations: &[(i64, Metadata)],
    steps: &[(i64, Metadata)],
    trajectory_ms: Option<i64>,
    fallback_ms: i64,
) -> Result<Vec<Candidate>, Invalid> {
    let mut out = Vec::new();
    let generation_by_idx: HashMap<i64, &Metadata> = generations
        .iter()
        .map(|(idx, entry)| (*idx, entry))
        .collect();
    for (source, entries) in [("step", steps), ("generation", generations)] {
        for (index, (idx, entry)) in entries.iter().enumerate() {
            for (usage_index, usage) in entry.usages.iter().enumerate() {
                let usage = Fields::parse(usage)?;
                let model_id = match usage.number(1) {
                    0 => entry.model_id,
                    id => id,
                };
                let generation = (source == "step")
                    .then(|| generation_by_idx.get(idx).copied())
                    .flatten();
                // A retry can run on another model than its generation or step.
                let matches = |metadata: &Metadata| model_id == 0 || metadata.model_id == model_id;
                let model = if matches(entry) && !entry.model.is_empty() {
                    entry.model.clone()
                } else {
                    generation
                        .filter(|generation| matches(generation))
                        .map(|generation| generation.model.clone())
                        .unwrap_or_default()
                };
                let output = usage.number(3).max(usage.number(9) + usage.number(10));
                let totals = UsageTokenTotals {
                    uncached_input_tokens: usage.number(2),
                    cached_input_tokens: usage.number(5),
                    cache_creation_tokens: usage.number(4),
                    output_tokens: output,
                    reasoning_tokens: output.min(usage.number(9)),
                };
                if totals.total() == 0 {
                    continue;
                }
                let mut keys = Vec::new();
                for key in [11, 12, 7] {
                    let id = usage.text(key)?;
                    if !id.is_empty() {
                        keys.push(format!("antigravity:{key}:{id}"));
                    }
                }
                let dedupe_key = keys.first().cloned().unwrap_or_else(|| {
                    format!("antigravity:{session_id}:{source}:{index}:{usage_index}")
                });
                let model_quality = if is_concrete(&model) {
                    4
                } else {
                    u8::from(!model.is_empty())
                };
                out.push(Candidate {
                    record: Record {
                        provider: PROVIDER_ANTIGRAVITY,
                        timestamp_ms: entry.timestamp_ms.or(trajectory_ms).unwrap_or(fallback_ms),
                        model,
                        session_id: session_id.to_owned(),
                        totals,
                        cache_creation_1h_tokens: 0,
                        reported_cost_usd: None,
                        speed: Speed::Standard,
                        history: None,
                        dedupe_key: Some(dedupe_key),
                    },
                    model_id,
                    model_quality,
                    keys,
                    timestamp_quality: if entry.timestamp_ms.is_some() {
                        2
                    } else {
                        u8::from(trajectory_ms.is_some())
                    },
                });
            }
        }
    }
    Ok(out)
}

/// Why a database could not be read.
#[derive(Debug)]
pub(crate) enum ReadError {
    Sqlite(rusqlite::Error),
    Decode(&'static str),
}

impl From<rusqlite::Error> for ReadError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<Invalid> for ReadError {
    fn from(Invalid(why): Invalid) -> Self {
        Self::Decode(why)
    }
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "{error}"),
            Self::Decode(why) => f.write_str(why),
        }
    }
}

/// Reads one conversation database, read-only, in one read transaction. `None` for a database
/// that is not a conversation store, such as the CLI's index of conversation summaries.
fn read_database(
    path: &Path,
    session_id: &str,
    fallback_ms: i64,
) -> Result<Option<Database>, ReadError> {
    let mut connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.busy_timeout(std::time::Duration::from_millis(100))?;
    let transaction = connection.transaction()?;
    let tables: HashSet<String> = transaction
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<_, _>>()?;
    if !tables.contains("gen_metadata") && !tables.contains("steps") {
        return Ok(None);
    }
    let read_rows = |query: &str, step: bool| -> Result<Vec<(i64, Metadata)>, ReadError> {
        let mut statement = transaction.prepare(query)?;
        let mut rows = statement.query([])?;
        let mut entries = Vec::new();
        // Rows are read one at a time: a generation row can hold megabytes of context.
        while let Some(row) = rows.next()? {
            let data = row.get_ref(1)?;
            if step && data == ValueRef::Null {
                continue;
            }
            let idx = match row.get_ref(0)? {
                ValueRef::Integer(idx) => idx,
                ValueRef::Real(idx) if idx.fract() == 0.0 => idx as i64,
                _ => return Err(ReadError::Decode("A row's idx is not a number")),
            };
            let ValueRef::Blob(blob) = data else {
                return Err(ReadError::Decode("Invalid Antigravity metadata blob"));
            };
            entries.push((idx, metadata(blob, step)?));
        }
        entries.sort_by_key(|(idx, _)| *idx);
        Ok(entries)
    };
    let generations = if tables.contains("gen_metadata") {
        read_rows("SELECT idx, data FROM gen_metadata ORDER BY rowid", false)?
    } else {
        Vec::new()
    };
    let mut trajectory_ms = None;
    if tables.contains("trajectory_metadata_blob") {
        let mut statement = transaction.prepare("SELECT data FROM trajectory_metadata_blob")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let ValueRef::Blob(blob) = row.get_ref(0)? else {
                return Err(ReadError::Decode("Invalid Antigravity metadata blob"));
            };
            let found = Fields::parse(blob)?.nested(2)?.timestamp();
            trajectory_ms = trajectory_ms.or(found);
        }
    }
    let steps = if tables.contains("steps") {
        read_rows("SELECT idx, metadata FROM steps ORDER BY rowid", true)?
    } else {
        Vec::new()
    };
    let mut models = HashMap::new();
    for (_, entry) in generations.iter().chain(&steps) {
        if entry.model_id > 0 && is_concrete(&entry.model) {
            remember_model(&mut models, entry.model_id, Some(&entry.model));
        }
    }
    Ok(Some(Database {
        candidates: candidates(session_id, &generations, &steps, trajectory_ms, fallback_ms)?,
        models,
    }))
}

/// What identifies a database's contents without reading it: the size, mtime and ctime of the
/// file and of its write-ahead log, which holds the newest rows.
fn fingerprint(path: &Path) -> std::io::Result<(String, i64)> {
    let part = |metadata: &std::fs::Metadata| {
        let millis = |time: std::io::Result<std::time::SystemTime>| {
            time.ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |since| since.as_millis() as i64)
        };
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            metadata.ctime() * 1000 + metadata.ctime_nsec() / 1_000_000
        };
        #[cfg(not(unix))]
        let changed = millis(metadata.created());
        format!(
            "{}:{}:{changed}",
            metadata.len(),
            millis(metadata.modified())
        )
    };
    let metadata = std::fs::metadata(path)?;
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal =
        std::fs::metadata(PathBuf::from(wal)).map_or_else(|_| "-".to_owned(), |wal| part(&wal));
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |since| since.as_millis() as i64);
    Ok((format!("{}/{wal}", part(&metadata)), modified))
}

/// The databases read before, by canonical path, with the fingerprint they were read at. They
/// are kept on disk, so the server holds no calls in memory between scans and a restart reads no
/// unchanged database again.
#[derive(Default)]
pub struct Cache {
    dir: Option<PathBuf>,
    /// The ones the disk did not take, or every one without a folder for them.
    held: HashMap<PathBuf, (String, Option<Database>)>,
}

impl Cache {
    pub(crate) fn in_dir(dir: PathBuf) -> Self {
        Self {
            dir: Some(dir),
            held: HashMap::new(),
        }
    }

    fn file(&self, path: &Path) -> Option<PathBuf> {
        let dir = self.dir.as_deref()?;
        Some(cache::entry_file(dir, "Antigravity", path))
    }

    /// What `path` held at `fingerprint`, when it was read then.
    fn load(&self, path: &Path, fingerprint: &str) -> Option<Option<Database>> {
        if let Some((known, database)) = self.held.get(path) {
            return (known == fingerprint).then(|| database.clone());
        }
        let (header, database) =
            cache::read_entry::<(PathBuf, String), _>(&self.file(path)?).ok()?;
        (header.0 == path && header.1 == fingerprint).then_some(database)
    }

    fn keep(&mut self, path: PathBuf, fingerprint: String, database: &Option<Database>) {
        let saved = self.file(&path).is_some_and(|file| {
            cache::write_entry(&file, &(&path, &fingerprint), database)
                .inspect_err(|error| {
                    tracing::debug!(path = %path.display(), %error, "could not keep an Antigravity conversation in the usage cache");
                })
                .is_ok()
        });
        if saved {
            self.held.remove(&path);
        } else {
            self.held.insert(path, (fingerprint, database.clone()));
        }
    }

    /// Forgets every database but `paths`.
    fn retain(&mut self, paths: &HashSet<PathBuf>) {
        self.held.retain(|path, _| paths.contains(path));
        let kept: HashSet<PathBuf> = paths.iter().filter_map(|path| self.file(path)).collect();
        let entries = self.dir.iter().flat_map(std::fs::read_dir).flatten();
        for entry in entries.flatten() {
            if !kept.contains(&entry.path()) {
                cache::remove_entry(&entry.path());
            }
        }
    }
}

/// One conversations folder's records.
pub(crate) struct FolderRecords {
    /// Each database's records in the window, by file.
    pub files: Vec<Vec<Record>>,
    /// Whether something under the folder could not be read.
    pub failed: bool,
}

/// Reads every database under `roots` and merges the copies of each call across all of them,
/// returning each root's records written at `since_ms` or later.
pub(crate) fn read(roots: &[PathBuf], since_ms: i64, cache: &mut Cache) -> Vec<FolderRecords> {
    let mut errors: Vec<PathBuf> = Vec::new();
    let mut visited = HashSet::new();
    // Each database in walk order, with the root it was found under.
    let mut found: Vec<(usize, Database)> = Vec::new();
    for (root_index, root) in roots.iter().enumerate() {
        walk(
            root,
            root_index,
            cache,
            &mut visited,
            &mut found,
            &mut errors,
        );
    }
    cache.retain(&visited);

    let mut models: HashMap<u64, Option<String>> = HashMap::new();
    for (_, database) in &found {
        for (id, model) in &database.models {
            remember_model(&mut models, *id, model.as_deref());
        }
    }

    let mut groups = Groups::default();
    let root_indexes: Vec<usize> = found.iter().map(|(root_index, _)| *root_index).collect();
    for (file_index, (_, database)) in found.into_iter().enumerate() {
        for mut candidate in database.candidates {
            let learned = models.get(&candidate.model_id);
            let fallback = match learned {
                Some(None) => None,
                _ => known_model(candidate.model_id),
            };
            let learned = learned.cloned().flatten().filter(|model| !model.is_empty());
            let concrete = (candidate.model_quality == 4).then(|| candidate.record.model.clone());
            let model = concrete
                .or_else(|| learned.clone())
                .or_else(|| fallback.map(str::to_owned))
                .or_else(|| Some(candidate.record.model.clone()).filter(|model| !model.is_empty()))
                .unwrap_or_else(|| {
                    if candidate.model_id > 0 {
                        format!("antigravity-model-{}", candidate.model_id)
                    } else {
                        "antigravity-unknown".into()
                    }
                });
            candidate.model_quality = if candidate.model_quality == 4 {
                4
            } else if learned.is_some() {
                3
            } else if fallback.is_some() {
                2
            } else {
                candidate.model_quality
            };
            candidate.record.model = model;
            groups.append(candidate, file_index);
        }
    }

    let mut by_file: Vec<Vec<Record>> = vec![Vec::new(); root_indexes.len()];
    for (index, group) in groups.groups.into_iter().enumerate() {
        if group.parent == index && group.candidate.record.timestamp_ms >= since_ms {
            by_file[group.file_index].push(group.candidate.record);
        }
    }
    let mut folders: Vec<FolderRecords> = roots
        .iter()
        .map(|root| FolderRecords {
            files: Vec::new(),
            failed: errors.iter().any(|error| error.starts_with(root)),
        })
        .collect();
    for (root_index, records) in root_indexes.into_iter().zip(by_file) {
        folders[root_index].files.push(records);
    }
    folders
}

fn walk(
    dir: &Path,
    root_index: usize,
    cache: &mut Cache,
    visited: &mut HashSet<PathBuf>,
    found: &mut Vec<(usize, Database)>,
    errors: &mut Vec<PathBuf>,
) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => {
            if error.kind() != std::io::ErrorKind::NotFound {
                errors.push(dir.to_owned());
            }
            return;
        }
    };
    let mut names: Vec<_> = entries.flatten().map(|entry| entry.file_name()).collect();
    names.sort();
    for name in names {
        let path = dir.join(&name);
        // As a listing's entry types: a link is neither a file nor a folder.
        let kind = std::fs::symlink_metadata(&path).map(|metadata| metadata.file_type());
        match kind {
            Ok(kind) if kind.is_symlink() => continue,
            Ok(kind) if kind.is_dir() => {
                walk(&path, root_index, cache, visited, found, errors);
                continue;
            }
            _ => {}
        }
        if !name.to_string_lossy().ends_with(".db") {
            continue;
        }
        match read_file(&path, cache, visited) {
            Ok(Some(database)) => found.push((root_index, database)),
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(path = %path.display(), %error, "could not read an Antigravity conversation");
                errors.push(path);
            }
        }
    }
}

fn read_file(
    path: &Path,
    cache: &mut Cache,
    visited: &mut HashSet<PathBuf>,
) -> Result<Option<Database>, ReadError> {
    let canonical = tern_server_paths::canonicalize(path)
        .map_err(|_| ReadError::Decode("The file went away"))?;
    if !visited.insert(canonical.clone()) {
        return Ok(None);
    }
    let (fingerprint, modified) =
        fingerprint(path).map_err(|_| ReadError::Decode("The file could not be read"))?;
    if let Some(database) = cache.load(&canonical, &fingerprint) {
        return Ok(database);
    }
    let session_id = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let database = read_database(path, &session_id, modified)?;
    cache.keep(canonical, fingerprint, &database);
    Ok(database)
}

/// Records that share a call id, kept as one: union-find over the candidates.
#[derive(Default)]
struct Groups {
    groups: Vec<Group>,
    identities: HashMap<String, usize>,
}

struct Group {
    candidate: Candidate,
    parent: usize,
    size: usize,
    /// The first candidate in the group, whose place the merged record keeps.
    owner: usize,
    file_index: usize,
}

impl Groups {
    fn find(&mut self, mut index: usize) -> usize {
        let mut root = index;
        while self.groups[root].parent != root {
            root = self.groups[root].parent;
        }
        while index != root {
            let parent = self.groups[index].parent;
            self.groups[index].parent = root;
            index = parent;
        }
        root
    }

    fn merge(&mut self, left: usize, right: usize) {
        let (mut a, mut b) = (self.find(left), self.find(right));
        if a == b {
            return;
        }
        if self.groups[a].size < self.groups[b].size {
            std::mem::swap(&mut a, &mut b);
        }
        let (target, source) = (&self.groups[a], &self.groups[b]);
        let first = if target.owner < source.owner {
            target
        } else {
            source
        };
        let best_model = match source
            .candidate
            .model_quality
            .cmp(&target.candidate.model_quality)
        {
            std::cmp::Ordering::Equal => first,
            std::cmp::Ordering::Greater => source,
            std::cmp::Ordering::Less => target,
        };
        let best_time = if source.candidate.timestamp_quality > target.candidate.timestamp_quality
            || (source.candidate.timestamp_quality == target.candidate.timestamp_quality
                && source.candidate.record.timestamp_ms < target.candidate.record.timestamp_ms)
        {
            source
        } else {
            target
        };
        let (x, y) = (
            &target.candidate.record.totals,
            &source.candidate.record.totals,
        );
        let mut record = first.candidate.record.clone();
        record.model = best_model.candidate.record.model.clone();
        record.timestamp_ms = best_time.candidate.record.timestamp_ms;
        record.totals = UsageTokenTotals {
            uncached_input_tokens: x.uncached_input_tokens.max(y.uncached_input_tokens),
            cached_input_tokens: x.cached_input_tokens.max(y.cached_input_tokens),
            cache_creation_tokens: x.cache_creation_tokens.max(y.cache_creation_tokens),
            output_tokens: x.output_tokens.max(y.output_tokens),
            reasoning_tokens: x.reasoning_tokens.max(y.reasoning_tokens),
        };
        let timestamp_quality = best_time.candidate.timestamp_quality;
        let model_quality = best_model.candidate.model_quality;
        let (owner, file_index) = (first.owner, first.file_index);
        let source_size = source.size;
        let target = &mut self.groups[a];
        target.candidate.record = record;
        target.candidate.timestamp_quality = timestamp_quality;
        target.candidate.model_quality = model_quality;
        target.owner = owner;
        target.file_index = file_index;
        target.size += source_size;
        self.groups[b].parent = a;
    }

    fn append(&mut self, mut candidate: Candidate, file_index: usize) {
        let index = self.groups.len();
        let keys = std::mem::take(&mut candidate.keys);
        self.groups.push(Group {
            candidate,
            parent: index,
            size: 1,
            owner: index,
            file_index,
        });
        for key in keys {
            if let Some(existing) = self.identities.get(&key).copied() {
                self.merge(index, existing);
            }
            self.identities.insert(key, index);
        }
    }
}

#[cfg(test)]
mod tests;
