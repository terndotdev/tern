//! The per-folder search indexes behind `projects.searchEntries`,
//! `projects.searchContents` and the whole-project `projects.listEntries`,
//! kept while in use and dropped after 15 idle minutes, as upstream keeps
//! its own.

mod contents;
mod finder;
mod ignore;
mod text;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use self::finder::{Entry, Index, IndexError, Kind, Variant};
use super::listing::{EntriesFailure, RootError, entries_error, normalize_workspace_root};
use super::wire::{Defect, ErrorValue, Fields, js_length, js_trim};
use super::{Outcome, Reads, node, real_path};

/// How long an unused index is kept.
const IDLE_TIME_TO_LIVE: Duration = Duration::from_secs(15 * 60);
/// How often idle indexes are looked for.
const SWEEP_INTERVAL: Duration = Duration::from_secs(60);
const SEARCH_ENTRIES_MAX_LIMIT: i64 = 200;
const SEARCH_CONTENTS_MAX_LIMIT: i64 = 500;
const QUERY_MAX_LENGTH: usize = 256;
/// How long the app's content search looks for more once it found something.
pub const SEARCH_BUDGET: Duration = Duration::from_millis(250);

type Key = (Variant, String);

type Slot = Arc<Mutex<Option<Arc<Index>>>>;

struct Cached {
    slot: Slot,
    last_used: Instant,
}

type Slots = Mutex<HashMap<Key, Cached>>;

#[derive(Default)]
pub struct Indexes {
    slots: Arc<Slots>,
    sweeping: std::sync::OnceLock<Result<(), IndexError>>,
}

impl Indexes {
    /// The index of `cwd`, made on first use. Callers for the same folder
    /// share one creation; a failed one is not kept.
    fn get(&self, variant: Variant, cwd: &str) -> Result<Arc<Index>, IndexError> {
        self.start_sweeping()?;
        let key = (variant, cwd.to_owned());
        let slot = {
            let mut slots = self.slots.lock().map_err(IndexError::poisoned)?;
            let now = Instant::now();
            let cached = slots.entry(key.clone()).or_insert_with(|| Cached {
                slot: Slot::default(),
                last_used: now,
            });
            cached.last_used = now;
            cached.slot.clone()
        };
        let mut index = slot.lock().map_err(IndexError::poisoned)?;
        if let Some(index) = index.as_ref() {
            return Ok(index.clone());
        }
        match Index::create(cwd, variant) {
            Ok(created) => {
                *index = Some(created.clone());
                Ok(created)
            }
            Err(error) => {
                self.invalidate(&key, &slot)?;
                Err(error)
            }
        }
    }

    /// Whether the content index of `cwd` is there and ready; it makes none.
    pub(crate) fn content_ready(&self, cwd: &str) -> Result<bool, IndexError> {
        let key = (Variant::Content, cwd.to_owned());
        let slot = {
            let slots = self.slots.lock().map_err(IndexError::poisoned)?;
            slots.get(&key).map(|cached| cached.slot.clone())
        };
        let Some(slot) = slot else {
            return Ok(false);
        };
        let index = slot.lock().map_err(IndexError::poisoned)?.clone();
        index.map_or(Ok(false), |index| index.is_content_index_ready())
    }

    /// Drops indexes nobody used for `IDLE_TIME_TO_LIVE`, from a thread
    /// that ends with the indexes.
    fn start_sweeping(&self) -> Result<(), IndexError> {
        let slots: Weak<Slots> = Arc::downgrade(&self.slots);
        self.sweeping
            .get_or_init(|| {
                std::thread::Builder::new()
                    .spawn(move || {
                        loop {
                            std::thread::sleep(SWEEP_INTERVAL);
                            let Some(slots) = slots.upgrade() else { return };
                            let idle: Vec<_> = {
                                let Ok(mut slots) = slots.lock() else {
                                    tracing::error!(
                                        "Cannot expire search indexes. Restart the server."
                                    );
                                    return;
                                };
                                slots
                                    .extract_if(|_, cached| {
                                        cached.last_used.elapsed() >= IDLE_TIME_TO_LIVE
                                    })
                                    .collect()
                            };
                            // Dropped outside the lock: stopping fff's threads waits.
                            drop(idle);
                        }
                    })
                    .map(|_| ())
                    .map_err(|error| IndexError::CreateFailed {
                        reason: format!(
                            "Cannot start search index cleanup: {error}. Restart the server."
                        ),
                    })
            })
            .clone()
    }

    fn invalidate(&self, key: &Key, slot: &Slot) -> Result<(), IndexError> {
        let mut slots = self.slots.lock().map_err(IndexError::poisoned)?;
        if slots
            .get(key)
            .is_some_and(|kept| Arc::ptr_eq(&kept.slot, slot))
        {
            slots.remove(key);
        }
        Ok(())
    }

    /// Rescans the indexes of a folder something was just written to, as
    /// upstream does after `projects.writeFile`.
    pub fn refresh(&self, reads: &Reads, cwd: &str) {
        let normalized = reads
            .home()
            .and_then(|home| normalize_workspace_root(cwd, home))
            .and_then(Result::ok)
            .unwrap_or_else(|| cwd.to_owned());
        for variant in [Variant::Paths, Variant::Content] {
            let key = (variant, normalized.clone());
            if let Err(error) = self.refresh_one(&key) {
                tracing::warn!(cwd, ?variant, ?error, "failed to refresh a search index");
            }
        }
    }

    fn refresh_one(&self, key: &Key) -> Result<(), IndexError> {
        let slot = {
            let mut slots = self.slots.lock().map_err(IndexError::poisoned)?;
            let Some(cached) = slots.get(key) else {
                return Ok(());
            };
            if cached.last_used.elapsed() >= IDLE_TIME_TO_LIVE {
                let idle = slots.remove(key);
                drop(slots);
                drop(idle);
                return Ok(());
            }
            cached.slot.clone()
        };
        let index = slot.lock().map_err(IndexError::poisoned)?.clone();
        if let Some(index) = index
            && let Err(reason) = index.refresh()
        {
            self.invalidate(key, &slot)?;
            return Err(IndexError::SearchFailed { reason });
        }
        Ok(())
    }
}

/// An index error as the `failure` context of a project error.
fn index_failure(error: IndexError, cwd: &str) -> EntriesFailure {
    let normalized_cwd = Some(cwd.to_owned());
    match error {
        IndexError::CreateFailed { reason } => EntriesFailure {
            failure: "search_index_create_failed",
            normalized_cwd,
            timeout: None,
            detail: Some(reason),
            cause: Defect::new(
                "WorkspaceSearchIndexCreateFailed",
                format!("Failed to create the workspace search index for '{cwd}'."),
            ),
        },
        IndexError::ScanTimedOut => EntriesFailure {
            failure: "search_index_scan_timed_out",
            normalized_cwd,
            timeout: Some(finder::SCAN_TIMEOUT_TEXT.to_owned()),
            detail: None,
            cause: Defect::new(
                "WorkspaceSearchIndexScanTimedOut",
                format!(
                    "Workspace search index for '{cwd}' did not finish scanning within {}",
                    finder::SCAN_TIMEOUT_TEXT
                ),
            ),
        },
        IndexError::SearchFailed { reason } => EntriesFailure {
            failure: "search_index_search_failed",
            normalized_cwd,
            timeout: None,
            detail: Some(reason),
            cause: Defect::new(
                "WorkspaceSearchIndexSearchFailed",
                format!("Workspace search failed for '{cwd}'."),
            ),
        },
    }
}

fn entries_value(entries: &[Entry], truncated: bool) -> Value {
    let entries: Vec<Value> = entries
        .iter()
        .map(|entry| json!({ "path": entry.path, "kind": entry.kind.name() }))
        .collect();
    json!({ "entries": entries, "truncated": truncated })
}

/// Every entry of a project, for `projects.listEntries` without a folder.
pub fn list(reads: &Reads, root: &str) -> Result<Value, Box<EntriesFailure>> {
    let index = reads
        .indexes
        .get(Variant::Paths, root)
        .map_err(|error| Box::new(index_failure(error, root)))?;
    let found = index
        .list()
        .map_err(|error| Box::new(index_failure(error, root)))?;
    Ok(entries_value(&found.entries, found.truncated))
}

/// A search's root, or the error upstream answers for it; `None` when Rust
/// does not answer.
fn root_of(reads: &Reads, cwd: &str) -> Option<Result<String, RootError>> {
    normalize_workspace_root(cwd, reads.home()?)
}

pub fn search_entries(reads: &Reads, payload: &Value) -> Outcome {
    let Some(fields) = Fields::of(payload) else {
        return Outcome::Unanswered;
    };
    let (Some(cwd), Some(query), Some(limit), Some(kind), Some(image_only)) = (
        fields.trimmed_non_empty("cwd"),
        fields
            .trimmed("query")
            .filter(|query| js_length(query) <= QUERY_MAX_LENGTH),
        fields.int("limit", 1, SEARCH_ENTRIES_MAX_LIMIT),
        fields.optional_literal("kind", &["file", "directory"]),
        fields.optional_boolean("imageOnly"),
    ) else {
        return Outcome::Unanswered;
    };
    let limit = limit as usize;
    let error = |failure: EntriesFailure| {
        Outcome::Failure(entries_error(
            ErrorValue::new("ProjectSearchEntriesError")
                .field("cwd", cwd)
                .field("queryLength", js_length(query))
                .field("limit", limit),
            format!("Failed to search workspace entries in '{cwd}'."),
            failure,
        ))
    };
    let root = match root_of(reads, cwd) {
        None => return Outcome::Unanswered,
        Some(Err(root_error)) => return error(root_error.into()),
        Some(Ok(root)) => root,
    };
    let kind = kind.map(|kind| {
        if kind == "file" {
            Kind::File
        } else {
            Kind::Directory
        }
    });
    let image_only = image_only.unwrap_or(false);
    let normalized = normalize_search_query(query);
    let found = match reads
        .indexes
        .get(Variant::Paths, &root)
        .and_then(|index| index.search(&normalized, limit, kind, image_only))
    {
        Ok(found) => found,
        Err(failure) => return error(index_failure(failure, &root)),
    };
    if kind == Some(Kind::Directory) || image_only {
        return Outcome::Value(entries_value(&found.entries, found.truncated));
    }
    let worktree_files = nested_worktree_files(&root, query, &found.entries);
    if worktree_files.is_empty() {
        return Outcome::Value(entries_value(&found.entries, found.truncated));
    }
    let mut entries = worktree_files;
    entries.extend(found.entries);
    let truncated = found.truncated || entries.len() > limit;
    entries.truncate(limit);
    Outcome::Value(entries_value(&entries, truncated))
}

/// `normalizeSearchQuery` with leading `@`, `.` and `/` dropped.
fn normalize_search_query(query: &str) -> String {
    let trimmed = js_trim(query);
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed.trim_start_matches(['@', '.', '/']).to_lowercase()
}

/// The index skips ignored folders, where agents often put worktrees
/// (`.worktrees/x`). A path relative to such a worktree is found only when
/// it names an existing file exactly.
fn nested_worktree_files(cwd: &str, query: &str, indexed: &[Entry]) -> Vec<Entry> {
    let relative_path = js_trim(query).replace('\\', "/");
    if !relative_path.contains('/')
        || relative_path.ends_with('/')
        || node::is_absolute(&relative_path)
        || node::is_windows_absolute_path(&relative_path)
        || relative_path.split('/').any(|segment| segment == "..")
        || indexed.iter().any(|entry| {
            entry.kind == Kind::File
                && (entry.path == relative_path
                    || entry.path.ends_with(&format!("/{relative_path}")))
        })
    {
        return Vec::new();
    }
    let list = |extra: &[&str]| {
        let mut args = vec!["worktree", "list", "--porcelain"];
        args.extend(extra);
        super::git::run(super::git::Run {
            args: &args,
            cwd,
            stdin: None,
            timeout: Duration::from_secs(5),
            max_output_bytes: 1_000_000,
            allow_non_zero_exit: true,
            env: &[],
        })
        .filter(|output| output.exit_code == 0)
        .map(|output| output.stdout)
    };
    // Only NUL framing keeps a newline in a worktree path; Git before 2.36
    // rejects `-z`.
    let Some(listed) = list(&["-z"]).or_else(|| list(&[]).map(|text| text.replace('\n', "\0")))
    else {
        return Vec::new();
    };
    let real_cwd = real_path(cwd).unwrap_or_else(|_| cwd.to_owned());
    listed
        .split("\0\0")
        .filter_map(|record| {
            let fields: Vec<&str> = record.split('\0').collect();
            let worktree = fields
                .iter()
                .find_map(|field| field.strip_prefix("worktree "))?;
            // A prunable record's folder is gone; another checkout may sit
            // there now.
            if fields.iter().any(|field| field.starts_with("prunable")) {
                return None;
            }
            let relative_root = node::relative(&real_cwd, worktree);
            if relative_root.is_empty() || node::is_outside(&relative_root) {
                return None;
            }
            let candidate = format!("{relative_root}/{relative_path}");
            std::fs::metadata(node::join(&[&real_cwd, &candidate]))
                .is_ok_and(|stat| stat.is_file())
                .then_some(Entry {
                    path: candidate,
                    kind: Kind::File,
                })
        })
        .collect()
}

pub fn search_contents(reads: &Reads, payload: &Value) -> Outcome {
    let Some(fields) = Fields::of(payload) else {
        return Outcome::Unanswered;
    };
    let (
        Some(cwd),
        Some(query),
        Some(limit),
        Some(case_sensitive),
        Some(whole_word),
        Some(use_regex),
    ) = (
        fields.trimmed_non_empty("cwd"),
        // Whitespace is significant in content queries.
        fields
            .string("query")
            .filter(|query| !query.is_empty() && js_length(query) <= QUERY_MAX_LENGTH),
        fields.int("limit", 1, SEARCH_CONTENTS_MAX_LIMIT),
        fields.boolean("caseSensitive"),
        fields.boolean("wholeWord"),
        fields.boolean("useRegex"),
    )
    else {
        return Outcome::Unanswered;
    };
    let limit = limit as usize;
    let error = |failure: EntriesFailure| {
        Outcome::Failure(entries_error(
            ErrorValue::new("ProjectSearchContentsError")
                .field("cwd", cwd)
                .field("queryLength", js_length(query))
                .field("limit", limit),
            format!("Failed to search workspace contents in '{cwd}'."),
            failure,
        ))
    };
    let root = match root_of(reads, cwd) {
        None => return Outcome::Unanswered,
        Some(Err(root_error)) => return error(root_error.into()),
        Some(Ok(root)) => root,
    };
    let query = contents::Query {
        query,
        limit,
        case_sensitive,
        whole_word,
        use_regex,
    };
    match reads
        .indexes
        .get(Variant::Content, &root)
        .and_then(|index| contents::search(&index, &query, reads.search_budget))
    {
        Ok(value) => Outcome::Value(value),
        Err(failure) => error(index_failure(failure, &root)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_queries_lose_leading_path_marks() {
        assert_eq!(normalize_search_query("  @./Src/Main "), "src/main");
        assert_eq!(normalize_search_query("   "), "");
        assert_eq!(normalize_search_query("a.b"), "a.b");
    }
}
