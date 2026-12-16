//! One folder's search index: an fff file picker set up as upstream's
//! `@ff-labs/fff-node` sets it up, with upstream's corrections on top. fff
//! applies `.gitignore` files only, so Git's other ignore rules are applied
//! here; fff skips symbolic links, so links inside the workspace are read
//! from the folders fff indexed and merged into its answers.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use fff_search::{
    DirSearchConfig, FFFMode, FilePicker, FilePickerOptions, FuzzySearchOptions, MixedItemRef,
    MixedSearchConfig, PaginationArgs, QueryParser, SharedFilePicker, SharedFrecency, WatchEvent,
    WatchEventKind, WatchId, WatchOptions,
};

use rayon::prelude::*;

use super::ignore::{Decision, IgnoreFile};
use super::text::{
    image_search_constraint, is_image_path, is_lone_fuzzy_path, score_subsequence_match,
};
use crate::{git, node, real_path};

/// fff 0.11 disables filename fallback above this match count.
const FFF_FILENAME_FALLBACK_MAX_MATCHES: usize = 15_000;
pub const MAX_ENTRIES: usize = 25_000;
pub const PAGE_SIZE: usize = MAX_ENTRIES + 2;
pub const SCAN_TIMEOUT: Duration = Duration::from_secs(15);
pub const SCAN_TIMEOUT_TEXT: &str = "15 seconds";
const SCAN_POLL: Duration = Duration::from_millis(50);
/// A scan no watcher can invalidate is reused this long, so typing does not
/// rescan every folder.
const UNWATCHED_SYMLINK_SCAN_TTL: Duration = Duration::from_secs(2);
/// A rescan that outlasts this leaves the read on the previous scan.
const SYMLINK_RESCAN_WAIT: Duration = Duration::from_millis(5);
const SYMLINK_DIRECTORY_PAGE_SIZE: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Variant {
    /// Path search only.
    Paths,
    /// With fff's content index, for content search.
    Content,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Directory,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Directory => "directory",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: String,
    pub kind: Kind,
}

/// How an index call failed, as upstream's index errors carry it.
#[derive(Debug, Clone)]
pub enum IndexError {
    CreateFailed { reason: String },
    ScanTimedOut,
    SearchFailed { reason: String },
}

/// One page of an fff search, with paths as fff writes them.
struct Page {
    items: Vec<Item>,
    total_matched: usize,
    total_files: usize,
}

struct Item {
    path: String,
    kind: Kind,
}

/// A name search's answer.
pub struct Found {
    pub entries: Vec<Entry>,
    pub truncated: bool,
}

/// The links a scan found.
struct LinkScan {
    entries: Vec<Entry>,
    /// Every link in the indexed folders, including ones left out.
    link_paths: HashSet<String>,
    index_complete: bool,
}

const LOCK_FAILURE: &str = "Search index lock poisoned. Restart the server to rebuild the index.";

impl IndexError {
    pub(super) fn poisoned<T>(_: std::sync::PoisonError<T>) -> Self {
        Self::SearchFailed {
            reason: LOCK_FAILURE.into(),
        }
    }
}

type ScanResult = Result<Arc<LinkScan>, IndexError>;

#[derive(Default)]
struct PendingScan {
    done: Mutex<Option<ScanResult>>,
    finished: Condvar,
}

impl PendingScan {
    fn finish(&self, scan: ScanResult) {
        if let Ok(mut done) = self.done.lock() {
            *done = Some(scan);
        }
        // Even a poisoned result lock must wake every waiter to report the error.
        self.finished.notify_all();
    }

    fn wait(&self, timeout: Duration) -> Result<Option<Arc<LinkScan>>, IndexError> {
        let done = self.done.lock().map_err(IndexError::poisoned)?;
        let (done, _) = self
            .finished
            .wait_timeout_while(done, timeout, |done| done.is_none())
            .map_err(IndexError::poisoned)?;
        done.clone().transpose()
    }
}

/// A worker that unwinds must also release readers and allow a retry.
struct ScanWorker<'a> {
    index: &'a Index,
    pending: &'a PendingScan,
    result: Option<ScanResult>,
}

impl Drop for ScanWorker<'_> {
    fn drop(&mut self) {
        let result = self.result.take().unwrap_or_else(|| {
            Err(IndexError::SearchFailed {
                reason: "Link scan stopped unexpectedly. Retry the search.".into(),
            })
        });
        if result.is_err()
            && let Ok(mut slot) = self.index.slot.lock()
        {
            slot.pending = None;
            self.index.links.stale.store(true, Ordering::SeqCst);
        }
        self.pending.finish(result);
    }
}

#[derive(Default)]
struct LinkSlot {
    last: Option<Arc<LinkScan>>,
    expires_at: Option<Instant>,
    pending: Option<Arc<PendingScan>>,
}

/// What the watcher callback shares with the index.
struct LinkWatch {
    cwd: String,
    root: String,
    stale: AtomicBool,
    known_link_paths: Mutex<Arc<HashSet<String>>>,
}

impl LinkWatch {
    fn is_known_link(&self, absolute: &str) -> bool {
        let Ok(known) = self.known_link_paths.lock() else {
            tracing::error!("{LOCK_FAILURE}");
            // Force a rescan so the next search reports the poisoned cache.
            return true;
        };
        [&self.cwd, &self.root]
            .iter()
            .any(|base| known.contains(&node::relative(base, absolute)))
    }

    /// fff reports a link replaced in place as `modified`, so edits to known
    /// links count too; only plain edits leave the scan current.
    fn on_batch(&self, events: &[WatchEvent]) {
        let edits_only = events.iter().all(|event| {
            let path = event.path.to_string_lossy();
            event.kind == WatchEventKind::Modified
                && !is_ignore_file_path(&path)
                && !self.is_known_link(&path)
        });
        if !edits_only {
            self.stale.store(true, Ordering::SeqCst);
        }
    }
}

/// `/(^|[\\/])\.(git)?ignore$/`.
fn is_ignore_file_path(path: &str) -> bool {
    [".ignore", ".gitignore"].iter().any(|name| {
        path.strip_suffix(name)
            .is_some_and(|rest| rest.is_empty() || rest.ends_with(['/', '\\']))
    })
}

pub struct Index {
    pub cwd: String,
    picker: SharedFilePicker,
    frecency: SharedFrecency,
    initial_scan_timed_out: AtomicBool,
    content_index_pending: AtomicBool,
    ignored_paths: RwLock<Arc<HashSet<String>>>,
    links: Arc<LinkWatch>,
    slot: Mutex<LinkSlot>,
    watch: Mutex<Option<WatchId>>,
    refresh_permit: Mutex<()>,
}

impl Drop for Index {
    fn drop(&mut self) {
        // As fff's own `fff_destroy`: stop the watch callbacks, then drop the
        // picker, which stops its threads.
        self.picker.shutdown_watches_and_wait();
        if let Ok(mut guard) = self.picker.write() {
            guard.take();
        }
    }
}

impl Index {
    /// Starts an index of `cwd` and, for path search, waits for its first
    /// scan as upstream does.
    pub fn create(cwd: &str, variant: Variant) -> Result<Arc<Self>, IndexError> {
        let picker = SharedFilePicker::default();
        let frecency = SharedFrecency::default();
        FilePicker::new_with_shared_state(
            picker.clone(),
            frecency.clone(),
            FilePickerOptions {
                base_path: cwd.to_owned(),
                enable_mmap_cache: false,
                // Content indexing costs CPU and memory; path search does
                // without it.
                enable_content_indexing: variant == Variant::Content,
                watch: true,
                mode: FFFMode::Neovim,
                cache_budget: None,
                follow_symlinks: false,
                enable_fs_root_scanning: false,
                enable_home_dir_scanning: false,
                git_recency: Default::default(),
            },
        )
        .map_err(|error| IndexError::CreateFailed {
            reason: format!("Failed to init file picker: {error}"),
        })?;
        let root = real_path(cwd).unwrap_or_else(|_| cwd.to_owned());
        let index = Arc::new(Self {
            cwd: cwd.to_owned(),
            picker,
            frecency,
            initial_scan_timed_out: AtomicBool::new(false),
            // The content index reads every file, which can take minutes, so
            // content search does not wait for it; Git answers until then.
            content_index_pending: AtomicBool::new(variant == Variant::Content),
            ignored_paths: RwLock::default(),
            links: Arc::new(LinkWatch {
                cwd: cwd.to_owned(),
                root,
                stale: AtomicBool::new(false),
                known_link_paths: Mutex::default(),
            }),
            slot: Mutex::default(),
            watch: Mutex::default(),
            refresh_permit: Mutex::new(()),
        });
        *index.ignored_paths.write().map_err(IndexError::poisoned)? =
            Arc::new(index.load_ignored_paths());
        if variant == Variant::Paths {
            match index.wait_for_index_ready() {
                Ok(true) => {}
                Ok(false) => index.initial_scan_timed_out.store(true, Ordering::SeqCst),
                Err(reason) => return Err(IndexError::CreateFailed { reason }),
            }
        }
        Ok(index)
    }

    fn with_picker<T>(&self, use_picker: impl FnOnce(&FilePicker) -> T) -> Result<T, String> {
        let guard = self
            .picker
            .read()
            .map_err(|error| format!("Failed to acquire file picker lock: {error}"))?;
        let picker = guard.as_ref().ok_or_else(|| {
            "File picker not initialized. Call fff_create_instance first.".to_owned()
        })?;
        Ok(use_picker(picker))
    }

    fn scan_progress(&self) -> Result<fff_search::file_picker::ScanProgress, String> {
        let guard = self
            .picker
            .read()
            .map_err(|error| format!("Failed to acquire file picker lock: {error}"))?;
        let picker = guard
            .as_ref()
            .ok_or_else(|| "File picker not initialized".to_owned())?;
        Ok(picker.get_scan_progress())
    }

    /// Polls until the scan and any content warmup finish: `Ok(false)` when
    /// `SCAN_TIMEOUT` passes first.
    pub fn wait_for_index_ready(&self) -> Result<bool, String> {
        let deadline = Instant::now() + SCAN_TIMEOUT;
        loop {
            let progress = self.scan_progress()?;
            if !progress.is_scanning && progress.is_warmup_complete {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(SCAN_POLL);
        }
    }

    fn is_scanning(&self) -> bool {
        self.scan_progress()
            .map_or(true, |progress| progress.is_scanning)
    }

    pub fn has_incomplete_initial_scan(&self) -> bool {
        self.initial_scan_timed_out.load(Ordering::SeqCst) && self.is_scanning()
    }

    /// Whether the content index is ready; once it is, it stays so.
    pub fn is_content_index_ready(&self) -> bool {
        if !self.content_index_pending.load(Ordering::SeqCst) {
            return true;
        }
        if let Ok(progress) = self.scan_progress()
            && !progress.is_scanning
            && progress.is_warmup_complete
        {
            self.content_index_pending.store(false, Ordering::SeqCst);
        }
        !self.content_index_pending.load(Ordering::SeqCst)
    }

    pub fn mark_content_index_ready(&self) {
        self.content_index_pending.store(false, Ordering::SeqCst);
    }

    pub fn ignored_paths(&self) -> Result<Arc<HashSet<String>>, IndexError> {
        Ok(self
            .ignored_paths
            .read()
            .map_err(IndexError::poisoned)?
            .clone())
    }

    pub fn picker(&self) -> &SharedFilePicker {
        &self.picker
    }

    // --- Ignore rules -----------------------------------------------------

    /// A decider over the `.ignore` files on the way to a path, nearest
    /// first, each read once.
    pub fn ignore_decider(&self) -> IgnoreDecider<'_> {
        IgnoreDecider {
            cwd: &self.cwd,
            files: HashMap::new(),
        }
    }

    /// Paths Git ignores that fff does not know to: `.git/info/exclude` and
    /// the global excludes file. A `.ignore` that re-includes one wins, as
    /// in ripgrep and fff.
    fn load_ignored_paths(&self) -> HashSet<String> {
        let mut decider = self.ignore_decider();
        let mut ignored = HashSet::new();
        for entry in list_git_ignored_paths(&self.cwd) {
            let relative = entry.strip_suffix('/').unwrap_or(&entry);
            if decider.decide(relative, entry.ends_with('/')) != Some(Decision::Included) {
                ignored.insert(relative.to_owned());
            }
        }
        ignored
    }

    // --- Searches ---------------------------------------------------------

    fn file_search(&self, query: &str, page_size: usize) -> Result<Page, String> {
        self.with_picker(|picker| {
            let parsed = QueryParser::default().parse(query);
            let result =
                picker.fuzzy_search(&parsed, None, search_options(picker, 0, page_size, true));
            Page {
                items: result
                    .items
                    .iter()
                    .map(|file| Item {
                        path: file.relative_path(picker),
                        kind: Kind::File,
                    })
                    .collect(),
                total_matched: result.total_matched,
                total_files: result.total_files,
            }
        })
    }

    fn directory_search(
        &self,
        query: &str,
        offset: usize,
        page_size: usize,
    ) -> Result<Page, String> {
        self.with_picker(|picker| {
            let parsed = QueryParser::new(DirSearchConfig).parse(query);
            let result = picker.fuzzy_search_directories(
                &parsed,
                search_options(picker, offset, page_size, false),
            );
            Page {
                items: result
                    .items
                    .iter()
                    .map(|dir| Item {
                        path: dir.relative_path(picker),
                        kind: Kind::Directory,
                    })
                    .collect(),
                total_matched: result.total_matched,
                total_files: 0,
            }
        })
    }

    fn mixed_search(&self, query: &str, page_size: usize) -> Result<Page, String> {
        self.with_picker(|picker| {
            let parsed = QueryParser::new(MixedSearchConfig).parse(query);
            let result = picker.fuzzy_search_mixed(
                &parsed,
                None,
                search_options(picker, 0, page_size, true),
            );
            Page {
                items: result
                    .items
                    .iter()
                    .map(|item| match item {
                        MixedItemRef::File(file) => Item {
                            path: file.relative_path(picker),
                            kind: Kind::File,
                        },
                        MixedItemRef::Dir(dir) => Item {
                            path: dir.relative_path(picker),
                            kind: Kind::Directory,
                        },
                    })
                    .collect(),
                total_matched: result.total_matched,
                total_files: result.total_files,
            }
        })
    }

    /// Grows the first page until ignored entries can no longer crowd
    /// visible ones out of it.
    fn search_visible(
        &self,
        page_size: usize,
        execute: impl Fn(usize) -> Result<Page, String>,
    ) -> Result<Page, IndexError> {
        let ignored = self.ignored_paths()?;
        let mut size = page_size;
        loop {
            let fetched = size;
            let mut result =
                execute(fetched).map_err(|reason| IndexError::SearchFailed { reason })?;
            if ignored.is_empty() {
                return Ok(result);
            }
            let before = result.items.len();
            result
                .items
                .retain(|item| !is_ignored_path(&ignored, &item.path));
            if result.items.len() >= page_size
                || before >= result.total_matched
                || fetched >= PAGE_SIZE
            {
                result.total_matched -= before - result.items.len();
                return Ok(result);
            }
            size = PAGE_SIZE.min(fetched * 4);
        }
    }

    /// Every indexed entry with its folders, sorted, up to 25,000.
    pub fn list(self: &Arc<Self>) -> Result<Found, IndexError> {
        let incomplete = self.has_incomplete_initial_scan();
        let result = self.search_visible(PAGE_SIZE, |size| self.mixed_search("", size))?;
        let mapped = map_mixed(result, MAX_ENTRIES);
        let links = self.list_symlink_entries()?;
        // fff's watcher can index a link the scan rejected; only accepted
        // links are listed.
        let mut all: Vec<Entry> = mapped
            .entries
            .into_iter()
            .filter(|entry| !links.link_paths.contains(&entry.path))
            .collect();
        all.extend(links.entries.iter().cloned());
        let mut sorted = with_directory_ancestors(all);
        // Stable, as JavaScript's sort is.
        sorted.sort_by_cached_key(|entry| crate::collation::SortKey::new(&entry.path, false));
        let total = sorted.len();
        sorted.truncate(MAX_ENTRIES);
        let truncated = incomplete || mapped.truncated || sorted.len() < total;
        Ok(Found {
            entries: sorted,
            truncated,
        })
    }

    /// Upstream's `search`: names matching `query` (lowercased, without
    /// leading `@./`), with `[` dropped since fff reads it as a glob.
    pub fn search(
        self: &Arc<Self>,
        raw_query: &str,
        limit: usize,
        kind: Option<Kind>,
        image_only: bool,
    ) -> Result<Found, IndexError> {
        let query = raw_query.replace('[', "");
        let incomplete = self.has_incomplete_initial_scan();
        let mut found = self.search_names(&query, limit, kind, image_only)?;
        // `{` is dropped only when the query finds nothing as a glob, so
        // `*.{ts,tsx}` keeps working.
        if found.entries.is_empty() && query.contains('{') {
            found = self.search_names(&query.replace('{', ""), limit, kind, image_only)?;
        }
        found.truncated = incomplete || found.truncated;
        Ok(found)
    }

    fn search_names(
        self: &Arc<Self>,
        query: &str,
        limit: usize,
        kind: Option<Kind>,
        image_only: bool,
    ) -> Result<Found, IndexError> {
        let links = self.list_symlink_entries()?;
        let symlinks: Vec<Entry> = links
            .entries
            .iter()
            .filter(|entry| {
                if image_only {
                    entry.kind == Kind::File && is_image_path(&entry.path)
                } else {
                    kind.is_none_or(|kind| entry.kind == kind)
                }
            })
            .cloned()
            .collect();
        // Index results that are filtered-out links get dropped in the merge,
        // so fetch past them.
        let index_limit = (limit + links.link_paths.len()).saturating_sub(symlinks.len());
        let page_size = (index_limit + 1).max(1);
        let merge = |indexed: Found| {
            merge_symlink_matches(indexed, &links.link_paths, &symlinks, query, limit)
        };
        if kind == Some(Kind::File) || image_only {
            let search_files = |file_query: &str, size: usize| {
                self.search_visible(size, |fetch| self.file_search(file_query, fetch))
            };
            // Adding a constraint changes fff's lone-path parse.
            if image_only && is_lone_fuzzy_path(query) {
                let result = search_files(query, PAGE_SIZE)?;
                return Ok(merge(map_files(result, index_limit, true)));
            }
            let file_query = if image_only {
                format!("{query} {}", image_search_constraint())
            } else {
                query.to_owned()
            };
            let mut result = search_files(&file_query, page_size)?;
            if image_only
                && !crate::wire::js_trim(query).is_empty()
                && result.total_files > FFF_FILENAME_FALLBACK_MAX_MATCHES
                && result.total_matched > 0
            {
                let unfiltered = self
                    .file_search(query, 1)
                    .map_err(|reason| IndexError::SearchFailed { reason })?;
                if unfiltered.total_matched > FFF_FILENAME_FALLBACK_MAX_MATCHES {
                    result = search_files(query, PAGE_SIZE)?;
                }
            }
            return Ok(merge(map_files(result, index_limit, image_only)));
        }
        if kind == Some(Kind::Directory) {
            let result =
                self.search_visible(page_size, |size| self.directory_search(query, 0, size))?;
            return Ok(merge(map_directories(result, index_limit)));
        }
        let result = self.search_visible(page_size, |size| self.mixed_search(query, size))?;
        Ok(merge(map_mixed(result, index_limit)))
    }

    // --- Refresh ----------------------------------------------------------

    /// Rescans the folder, waiting for a refresh already running.
    pub fn refresh(&self) -> Result<(), String> {
        let _permit = self.refresh_permit.lock().map_err(|_| LOCK_FAILURE)?;
        self.picker
            .trigger_full_rescan_async(&self.frecency)
            .map_err(|error| format!("Failed to trigger rescan: {error}"))?;
        // A rescan that outlasts the wait keeps running, and fff answers from
        // its previous index until it finishes.
        self.wait_for_index_ready()?;
        *self.ignored_paths.write().map_err(|_| LOCK_FAILURE)? =
            Arc::new(self.load_ignored_paths());
        self.links.stale.store(true, Ordering::SeqCst);
        Ok(())
    }

    // --- Links ------------------------------------------------------------

    /// The links fff left out, from the last scan or a fresh one. Only the
    /// first read waits for a scan in full; later reads wait briefly for a
    /// rescan, then answer from the last finished one.
    fn list_symlink_entries(self: &Arc<Self>) -> ScanResult {
        let (pending, last) = {
            let mut slot = self.slot.lock().map_err(IndexError::poisoned)?;
            if slot.expires_at.is_some_and(|at| Instant::now() >= at) {
                self.links.stale.store(true, Ordering::SeqCst);
            }
            let pending = match &slot.pending {
                Some(pending) => Some(pending.clone()),
                None if slot.last.is_none() || self.links.stale.load(Ordering::SeqCst) => {
                    Some(self.start_symlink_scan(&mut slot)?)
                }
                None => None,
            };
            (pending, slot.last.clone())
        };
        let scan = match (pending, last) {
            (Some(pending), None) => pending
                .wait(SCAN_TIMEOUT)?
                .ok_or(IndexError::ScanTimedOut)?,
            (Some(pending), Some(last)) => pending.wait(SYMLINK_RESCAN_WAIT)?.unwrap_or(last),
            (None, Some(last)) => last,
            (None, None) => {
                return Err(IndexError::SearchFailed {
                    reason: "Missing link scan. Retry the search.".into(),
                });
            }
        };
        // Git's ignore rules hide a link the way they hide indexed files.
        let ignored = self.ignored_paths()?;
        Ok(Arc::new(LinkScan {
            entries: scan
                .entries
                .iter()
                .filter(|entry| !is_ignored_path(&ignored, &entry.path))
                .cloned()
                .collect(),
            link_paths: scan.link_paths.clone(),
            index_complete: scan.index_complete,
        }))
    }

    fn start_symlink_scan(
        self: &Arc<Self>,
        slot: &mut LinkSlot,
    ) -> Result<Arc<PendingScan>, IndexError> {
        self.links.stale.store(false, Ordering::SeqCst);
        let pending = Arc::new(PendingScan::default());
        let index = self.clone();
        let done = pending.clone();
        if let Err(error) = std::thread::Builder::new().spawn(move || {
            let mut worker = ScanWorker {
                index: &index,
                pending: &done,
                result: None,
            };
            worker.result = Some(index.run_scan());
        }) {
            self.links.stale.store(true, Ordering::SeqCst);
            return Err(IndexError::SearchFailed {
                reason: format!("Cannot start link scan: {error}. Retry the search."),
            });
        }
        slot.pending = Some(pending.clone());
        Ok(pending)
    }

    fn run_scan(&self) -> ScanResult {
        // Subscribe first so no change during the scan goes unseen.
        let watched = self.ensure_watching()?;
        let scan = Arc::new(self.scan_symlink_entries()?);
        let mut slot = self.slot.lock().map_err(IndexError::poisoned)?;
        *self
            .links
            .known_link_paths
            .lock()
            .map_err(IndexError::poisoned)? = Arc::new(scan.link_paths.clone());
        slot.last = Some(scan.clone());
        slot.expires_at = (!(watched && scan.index_complete))
            .then(|| Instant::now() + UNWATCHED_SYMLINK_SCAN_TTL);
        slot.pending = None;
        Ok(scan)
    }

    /// fff refuses subscriptions until its watcher is up, so each scan tries
    /// again until one is in place.
    fn ensure_watching(&self) -> Result<bool, IndexError> {
        let mut watch = self.watch.lock().map_err(IndexError::poisoned)?;
        if watch.is_some() {
            return Ok(true);
        }
        let links = self.links.clone();
        if let Ok(id) = self
            .picker
            .watch("", WatchOptions::default(), move |_, events| {
                links.on_batch(events)
            })
        {
            *watch = Some(id);
        }
        Ok(watch.is_some())
    }

    fn list_indexed_directories(&self) -> Result<Vec<String>, IndexError> {
        let mut directories = Vec::new();
        // fff's page index is an offset into the results.
        let mut offset = 0;
        loop {
            let page = self
                .directory_search("", offset, SYMLINK_DIRECTORY_PAGE_SIZE)
                .map_err(|reason| IndexError::SearchFailed { reason })?;
            let count = page.items.len();
            directories.extend(
                page.items
                    .into_iter()
                    .map(|item| trim_separator(&item.path).to_owned())
                    .filter(|directory| !directory.is_empty()),
            );
            if count < SYMLINK_DIRECTORY_PAGE_SIZE {
                return Ok(directories);
            }
            offset += SYMLINK_DIRECTORY_PAGE_SIZE;
        }
    }

    fn scan_symlink_entries(&self) -> Result<LinkScan, IndexError> {
        let index_complete = !self.is_scanning();
        let mut directories = vec![String::new()];
        directories.extend(self.list_indexed_directories()?);
        let scanned: Vec<ScannedDirectory> = directories
            .par_iter()
            .map(|directory| scan_directory(&self.cwd, &self.links.root, directory))
            .collect();
        let candidates: Vec<Entry> = scanned
            .iter()
            .flat_map(|directory| directory.links.iter().cloned())
            .collect();
        let link_paths: HashSet<String> = scanned
            .iter()
            .flat_map(|directory| directory.link_paths.iter().cloned())
            .collect();
        if candidates.is_empty() {
            return Ok(LinkScan {
                entries: candidates,
                link_paths,
                index_complete,
            });
        }
        let mut ignore_files: Vec<(&str, IgnoreFile)> = scanned
            .iter()
            .filter_map(|directory| {
                directory
                    .ignore_file
                    .as_deref()
                    .map(|text| (directory.directory.as_str(), IgnoreFile::parse(text)))
            })
            .collect();
        ignore_files.sort_by_key(|(directory, _)| std::cmp::Reverse(directory.len()));
        let decisions: HashMap<&str, Option<Decision>> = candidates
            .iter()
            .map(|entry| {
                (
                    entry.path.as_str(),
                    decide_by_ignore_files(entry, &ignore_files),
                )
            })
            .collect();
        let mut repositories: Vec<&str> = vec![""];
        repositories.extend(
            scanned
                .iter()
                .filter(|directory| directory.is_repository && !directory.directory.is_empty())
                .map(|directory| directory.directory.as_str()),
        );
        repositories.sort_by_key(|repository| std::cmp::Reverse(repository.len()));
        let mut by_repository: Vec<(&str, Vec<&Entry>)> = Vec::new();
        for entry in candidates
            .iter()
            .filter(|entry| decisions[entry.path.as_str()].is_none())
        {
            let repository = repositories
                .iter()
                .find(|repository| is_within(&entry.path, repository) && entry.path != **repository)
                .copied()
                .unwrap_or("");
            match by_repository
                .iter_mut()
                .find(|(name, _)| *name == repository)
            {
                Some((_, entries)) => entries.push(entry),
                None => by_repository.push((repository, vec![entry])),
            }
        }
        let ignored: HashSet<String> = by_repository
            .iter()
            .flat_map(|(repository, entries)| list_git_ignored(&self.cwd, repository, entries))
            .collect();
        Ok(LinkScan {
            entries: candidates
                .iter()
                .filter(|entry| match decisions[entry.path.as_str()] {
                    None => !ignored.contains(&entry.path),
                    Some(decision) => decision == Decision::Included,
                })
                .cloned()
                .collect(),
            link_paths,
            index_complete,
        })
    }
}

fn search_options(
    picker: &FilePicker,
    offset: usize,
    limit: usize,
    combo: bool,
) -> FuzzySearchOptions<'_> {
    FuzzySearchOptions {
        max_threads: 0,
        current_file: None,
        project_path: Some(picker.base_path()),
        combo_boost_score_multiplier: if combo { 100 } else { 0 },
        min_combo_count: if combo { 3 } else { 0 },
        pagination: PaginationArgs { offset, limit },
    }
}

/// The `.ignore` files on the way to a path, read once each.
pub struct IgnoreDecider<'a> {
    cwd: &'a str,
    files: HashMap<String, Option<IgnoreFile>>,
}

impl IgnoreDecider<'_> {
    /// The nearest `.ignore` with a pattern matching `relative_path` itself
    /// decides.
    pub fn decide(&mut self, relative_path: &str, is_folder: bool) -> Option<Decision> {
        let segments: Vec<&str> = relative_path.split('/').collect();
        for ancestor in (0..segments.len()).rev() {
            let directory = segments[..ancestor].join("/");
            let relative = if directory.is_empty() {
                relative_path
            } else {
                &relative_path[directory.len() + 1..]
            };
            let cwd = self.cwd;
            let file = self.files.entry(directory.clone()).or_insert_with(|| {
                std::fs::read(node::join(&[cwd, &directory, ".ignore"]))
                    .ok()
                    .map(|bytes| IgnoreFile::parse(&String::from_utf8_lossy(&bytes)))
            });
            if let Some(decision) = file
                .as_ref()
                .and_then(|file| file.decide(relative, is_folder))
            {
                return Some(decision);
            }
        }
        None
    }

    /// Whether a `.ignore` on the way excludes the path or a folder above it.
    pub fn excludes(&mut self, relative_path: &str) -> bool {
        let segments: Vec<&str> = relative_path.split('/').collect();
        (1..=segments.len()).any(|depth| {
            let candidate = segments[..depth].join("/");
            self.decide(&candidate, depth < segments.len()) == Some(Decision::Ignored)
        })
    }
}

/// Git's ignored paths, folders with a trailing `/`.
fn list_git_ignored_paths(cwd: &str) -> Vec<String> {
    let output = git::run(git::Run {
        args: &[
            "-c",
            "core.fsmonitor=false",
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ],
        cwd,
        stdin: None,
        timeout: Duration::from_secs(10),
        max_output_bytes: 16 * 1024 * 1024,
        allow_non_zero_exit: true,
        env: &[],
    });
    match output {
        Some(output) if output.exit_code == 0 && !output.stdout_truncated => output
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether `relative_path` or a folder above it is ignored.
pub fn is_ignored_path(ignored: &HashSet<String>, relative_path: &str) -> bool {
    if ignored.is_empty() {
        return false;
    }
    let mut candidate = trim_separator(relative_path);
    while !candidate.is_empty() {
        if ignored.contains(candidate) {
            return true;
        }
        match candidate.rfind('/') {
            Some(index) => candidate = &candidate[..index],
            None => return false,
        }
    }
    false
}

fn trim_separator(path: &str) -> &str {
    path.strip_suffix('/').unwrap_or(path)
}

fn entry_of(item: &Item) -> Option<Entry> {
    let path = trim_separator(&item.path);
    (!path.is_empty()).then(|| Entry {
        path: path.to_owned(),
        kind: item.kind,
    })
}

fn map_files(result: Page, limit: usize, image_only: bool) -> Found {
    let mut entries: Vec<Entry> = result
        .items
        .iter()
        .filter_map(entry_of)
        .filter(|entry| !image_only || is_image_path(&entry.path))
        .collect();
    let truncated = entries.len() > limit || result.total_matched > result.items.len();
    entries.truncate(limit);
    Found { entries, truncated }
}

fn root_count(result: &Page) -> usize {
    usize::from(
        result
            .items
            .iter()
            .any(|item| item.kind == Kind::Directory && item.path.is_empty()),
    )
}

fn map_directories(result: Page, limit: usize) -> Found {
    let mut entries: Vec<Entry> = result.items.iter().filter_map(entry_of).collect();
    entries.truncate(limit);
    Found {
        entries,
        truncated: result.total_matched.saturating_sub(root_count(&result)) > limit,
    }
}

fn map_mixed(result: Page, limit: usize) -> Found {
    let mut entries = Vec::new();
    for item in &result.items {
        if let Some(entry) = entry_of(item) {
            entries.push(entry);
        }
        if entries.len() >= limit {
            break;
        }
    }
    Found {
        entries,
        truncated: result.total_matched.saturating_sub(root_count(&result)) > limit,
    }
}

/// Every entry's folders added, in first-seen order.
fn with_directory_ancestors(entries: Vec<Entry>) -> Vec<Entry> {
    let mut order: Vec<Entry> = Vec::with_capacity(entries.len());
    let mut positions: HashMap<String, usize> = HashMap::new();
    for entry in entries.iter() {
        match positions.get(&entry.path) {
            Some(&position) => order[position] = entry.clone(),
            None => {
                positions.insert(entry.path.clone(), order.len());
                order.push(entry.clone());
            }
        }
    }
    for entry in &entries {
        let mut parent = entry.path.as_str();
        while let Some(index) = parent.rfind('/') {
            parent = &parent[..index];
            if parent.is_empty() {
                break;
            }
            if !positions.contains_key(parent) {
                positions.insert(parent.to_owned(), order.len());
                order.push(Entry {
                    path: parent.to_owned(),
                    kind: Kind::Directory,
                });
            }
        }
    }
    order
}

/// Places each link before the first index result that matches the query
/// less closely.
fn merge_symlink_matches(
    indexed: Found,
    link_paths: &HashSet<String>,
    symlinks: &[Entry],
    query: &str,
    limit: usize,
) -> Found {
    if link_paths.is_empty() {
        return indexed;
    }
    // fff's watcher indexes links created after its scan under a kind of its
    // own, so a path it returned takes the link's kind or drops out.
    let by_path: HashMap<&str, &Entry> = symlinks
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let score = |entry: &Entry| {
        score_subsequence_match(&entry.path.to_lowercase(), query).unwrap_or(f64::INFINITY)
    };
    let indexed_paths: HashSet<&str> = indexed
        .entries
        .iter()
        .map(|entry| entry.path.as_str())
        .collect();
    let mut pending: Vec<(&Entry, f64)> = symlinks
        .iter()
        .map(|entry| (entry, score(entry)))
        .filter(|(entry, score)| score.is_finite() && !indexed_paths.contains(entry.path.as_str()))
        .collect();
    pending.sort_by(|left, right| left.1.total_cmp(&right.1));
    let mut entries = Vec::new();
    let mut next = 0;
    for indexed_entry in &indexed.entries {
        let entry = if link_paths.contains(&indexed_entry.path) {
            match by_path.get(indexed_entry.path.as_str()) {
                Some(entry) => (*entry).clone(),
                None => continue,
            }
        } else {
            indexed_entry.clone()
        };
        let entry_score = score(&entry);
        while next < pending.len() && pending[next].1 < entry_score {
            entries.push(pending[next].0.clone());
            next += 1;
        }
        entries.push(entry);
    }
    entries.extend(pending[next..].iter().map(|(entry, _)| (*entry).clone()));
    let truncated = indexed.truncated || entries.len() > limit;
    entries.truncate(limit);
    Found { entries, truncated }
}

/// Whether `entry_path` is `directory` itself or below it.
fn is_within(entry_path: &str, directory: &str) -> bool {
    directory.is_empty() || entry_path.starts_with(&format!("{directory}/"))
}

/// The nearest `.ignore` that matches decides, ahead of any `.gitignore`.
/// `ignore_files` is ordered deepest folder first.
fn decide_by_ignore_files(entry: &Entry, ignore_files: &[(&str, IgnoreFile)]) -> Option<Decision> {
    for (directory, file) in ignore_files {
        if !is_within(&entry.path, directory) || entry.path == *directory {
            continue;
        }
        let relative = if directory.is_empty() {
            entry.path.as_str()
        } else {
            &entry.path[directory.len() + 1..]
        };
        // A link is never a folder to a folder-only rule.
        if let Some(decision) = file.decide(relative, false) {
            return Some(decision);
        }
    }
    None
}

struct ScannedDirectory {
    directory: String,
    links: Vec<Entry>,
    link_paths: Vec<String>,
    /// A nested repository (or the workspace's own), whose ignore rules own
    /// what is below it.
    is_repository: bool,
    ignore_file: Option<String>,
}

fn join_entry_path(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_owned()
    } else {
        format!("{directory}/{name}")
    }
}

/// The links in one indexed folder that resolve inside the workspace.
fn scan_directory(cwd: &str, root: &str, directory: &str) -> ScannedDirectory {
    let mut scanned = ScannedDirectory {
        directory: directory.to_owned(),
        links: Vec::new(),
        link_paths: Vec::new(),
        is_repository: false,
        ignore_file: None,
    };
    let Ok(children) = crate::read_dir(&node::join(&[cwd, directory])) else {
        return scanned;
    };
    for child in children {
        let name = child.file_name().to_string_lossy().into_owned();
        let Ok(kind) = child.file_type() else {
            continue;
        };
        if name == ".git" {
            scanned.is_repository = true;
        }
        if name == ".ignore" && kind.is_file() {
            scanned.ignore_file = std::fs::read(node::join(&[cwd, directory, &name]))
                .ok()
                .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        }
        if !kind.is_symlink() {
            continue;
        }
        let entry_path = join_entry_path(directory, &name);
        scanned.link_paths.push(entry_path.clone());
        let absolute = node::join(&[cwd, &entry_path]);
        let (Ok(target), Ok(stat)) = (real_path(&absolute), std::fs::metadata(&absolute)) else {
            continue;
        };
        let relative = node::relative(root, &target);
        if relative == ".."
            || relative.starts_with("../")
            || relative.split('/').any(|segment| segment == ".git")
            || !(stat.is_dir() || stat.is_file())
        {
            continue;
        }
        scanned.links.push(Entry {
            path: entry_path,
            kind: if stat.is_dir() {
                Kind::Directory
            } else {
                Kind::File
            },
        });
    }
    scanned
}

/// The links among `entries` the repository at `repository` ignores.
fn list_git_ignored(cwd: &str, repository: &str, entries: &[&Entry]) -> Vec<String> {
    let mut stdin = Vec::new();
    for entry in entries {
        let relative = if repository.is_empty() {
            entry.path.as_str()
        } else {
            &entry.path[repository.len() + 1..]
        };
        stdin.extend_from_slice(b"./");
        stdin.extend_from_slice(relative.as_bytes());
        stdin.push(0);
    }
    let repository_cwd = node::join(&[cwd, repository]);
    // fff applies ignore rules to tracked paths too, so the index is not
    // consulted.
    let output = git::run(git::Run {
        args: &[
            "-c",
            "core.fsmonitor=false",
            "check-ignore",
            "--no-index",
            "-z",
            "--stdin",
        ],
        cwd: &repository_cwd,
        stdin: Some(stdin),
        timeout: Duration::from_secs(10),
        max_output_bytes: 16 * 1024 * 1024,
        allow_non_zero_exit: true,
        env: &[],
    });
    match output {
        Some(output) if output.exit_code == 1 => Vec::new(),
        Some(output) if output.exit_code == 0 && !output.stdout_truncated => output
            .stdout
            .split('\0')
            .filter(|path| !path.is_empty())
            .map(|path| {
                let relative = path.strip_prefix("./").unwrap_or(path);
                join_entry_path(repository, relative)
            })
            .collect(),
        _ => {
            // Outside Git no rules apply; any other failure hides the
            // repository's links rather than leaking ones it ignores.
            let inside = git::run(git::Run {
                args: &["rev-parse", "--git-dir"],
                cwd: &repository_cwd,
                stdin: None,
                timeout: Duration::from_secs(10),
                max_output_bytes: 1_000_000,
                allow_non_zero_exit: false,
                env: &[],
            })
            .is_some();
            if inside {
                entries.iter().map(|entry| entry.path.clone()).collect()
            } else {
                Vec::new()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, kind: Kind) -> Entry {
        Entry {
            path: path.to_owned(),
            kind,
        }
    }

    #[test]
    fn ignored_paths_hide_what_is_below_them() {
        let ignored: HashSet<String> = ["build".to_owned()].into();
        assert!(is_ignored_path(&ignored, "build/out.js"));
        assert!(is_ignored_path(&ignored, "build/"));
        assert!(!is_ignored_path(&ignored, "builder/x"));
    }

    #[test]
    fn listings_gain_their_folders() {
        let listed =
            with_directory_ancestors(vec![entry("a/b/c.rs", Kind::File), entry("d", Kind::File)]);
        let paths: Vec<&str> = listed.iter().map(|entry| entry.path.as_str()).collect();
        assert_eq!(paths, ["a/b/c.rs", "d", "a/b", "a"]);
    }

    #[test]
    fn links_merge_before_weaker_matches() {
        let indexed = Found {
            entries: vec![
                entry("src/main.rs", Kind::File),
                entry("zz/m/a/i/n", Kind::File),
            ],
            truncated: false,
        };
        let links: HashSet<String> = ["main-link".to_owned()].into();
        let symlinks = vec![entry("main-link", Kind::File)];
        let merged = merge_symlink_matches(indexed, &links, &symlinks, "main", 2);
        let paths: Vec<&str> = merged
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(paths, ["main-link", "src/main.rs"]);
        assert!(merged.truncated);
    }

    #[test]
    fn ignore_file_edits_mark_the_link_scan_stale() {
        assert!(is_ignore_file_path("/w/.gitignore"));
        assert!(is_ignore_file_path(".ignore"));
        assert!(!is_ignore_file_path("/w/x.ignore"));
    }
}

#[cfg(test)]
mod failures;
