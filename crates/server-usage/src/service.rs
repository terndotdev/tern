//! `server.getUsageSummary` (`UsageService.ts`): reads the allowed folders' transcripts,
//! several at a time, keeping what each file held, in memory and on disk ([`crate::cache`]), so
//! the next read, after a restart too, only stats unchanged files and reads grown ones from
//! where it stopped, and sums them for the window asked for.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use jiff::Timestamp;
use tern_protocol::usage::{
    CONTRACT_VERSION, READ_INVALID_WINDOW, READ_SCAN_FAILED, SOURCE_MISSING, SOURCE_OK,
    SOURCE_PARTIAL, UsageModelPrices, UsageReadError, UsageResolution, UsageSource,
    UsageSourceFingerprint, UsageSummary, UsageSummaryInput,
};
use tokio::sync::Mutex;

use crate::aggregate::{self, Aggregator, Days, Window};
use crate::antigravity;
use crate::cache::{Cached, Key, Store};
use crate::parallel;
use crate::price_catalog::{Catalog, Snapshot};
use crate::pricing::{Pricing, RateTable};
use crate::record::{Record, merge_copies};
use crate::sources::{Folder, Resolved};
use crate::transcript::{self, Listing};

mod coverage;
mod inflight;
use inflight::{Inflight, Request};

/// Transcripts written up to a day and a half before the window's first midnight in UTC can
/// still hold its records: the zone can be ahead of UTC, and a file's mtime is its last line.
const MTIME_SLACK_MS: i64 = 36 * aggregate::HOUR_MS;
const MAX_HOURLY_WINDOW_MS: i64 = 24 * aggregate::HOUR_MS;

/// The file naming this machine in usage answers, beside the server's other state.
const HOST_ID_FILE: &str = "usage-host-id";

/// What the reads keep between scans.
#[derive(Default)]
struct Kept {
    /// Transcripts by path and format.
    files: HashMap<Key, Cached>,
    coverage: coverage::Coverage,
    /// Where `files` is kept on disk, once a scan named the state folder.
    store: Option<Store>,
    antigravity: antigravity::Cache,
}

/// Concurrent identical requests share a read. A provisional read can reuse the last
/// complete transcript scan until the caller asks for a current one with `awaitRefresh`.
#[derive(Clone)]
pub struct Usage {
    host_id: String,
    kept: Arc<Mutex<Kept>>,
    catalog: Arc<Catalog>,
    inflight: Arc<Inflight>,
    /// How many threads a scan reads with.
    workers: usize,
}

impl Usage {
    pub fn new(host_id: String) -> Self {
        Self::with_workers(host_id, parallel::workers())
    }

    pub(crate) fn with_workers(host_id: String, workers: usize) -> Self {
        Self {
            host_id,
            kept: Arc::default(),
            catalog: Arc::default(),
            inflight: Arc::default(),
            workers,
        }
    }

    /// The summary `input` asks for, from the folders `resolved` names. The reading runs off
    /// the async workers, so a long first read holds up nothing else.
    pub async fn summary(
        &self,
        input: UsageSummaryInput,
        resolved: Resolved,
        state_dir: &Path,
        custom_prices: UsageModelPrices,
    ) -> Result<UsageSummary, UsageReadError> {
        let mut input = input;
        input.resolution = Some(input.resolution.unwrap_or_default());
        input.model_filter = aggregate::canonical_filter(input.model_filter);
        input.provisional =
            Some(input.provisional == Some(true) && input.await_refresh != Some(true));
        input.await_refresh = Some(input.await_refresh == Some(true));
        self.shared(Request {
            input,
            resolved,
            state_dir: Some(state_dir.to_owned()),
            custom_prices,
        })
        .await
    }

    #[cfg(test)]
    pub(crate) async fn summary_offline(
        &self,
        input: UsageSummaryInput,
        resolved: Resolved,
        prices: Snapshot,
    ) -> Result<UsageSummary, UsageReadError> {
        self.summary_offline_with_prices(input, resolved, prices, UsageModelPrices::default())
            .await
    }

    #[cfg(test)]
    pub(crate) async fn summary_offline_with_prices(
        &self,
        input: UsageSummaryInput,
        resolved: Resolved,
        prices: Snapshot,
        custom_prices: UsageModelPrices,
    ) -> Result<UsageSummary, UsageReadError> {
        self.scan(
            Arc::new(Request {
                input,
                resolved,
                custom_prices,
                state_dir: None,
            }),
            Some(prices),
        )
        .await
    }

    /// The summary, with the parsed transcripts kept in `state_dir`.
    #[cfg(test)]
    pub(crate) async fn summary_offline_in(
        &self,
        input: UsageSummaryInput,
        resolved: Resolved,
        state_dir: &Path,
    ) -> Result<UsageSummary, UsageReadError> {
        self.summary_offline_in_with_prices(input, resolved, state_dir, Snapshot::default())
            .await
    }

    #[cfg(test)]
    pub(crate) async fn summary_offline_in_with_prices(
        &self,
        input: UsageSummaryInput,
        resolved: Resolved,
        state_dir: &Path,
        prices: Snapshot,
    ) -> Result<UsageSummary, UsageReadError> {
        self.scan(
            Arc::new(Request {
                input,
                resolved,
                custom_prices: UsageModelPrices::default(),
                state_dir: Some(state_dir.to_owned()),
            }),
            Some(prices),
        )
        .await
    }

    async fn scan(
        &self,
        request: Arc<Request>,
        offline: Option<Snapshot>,
    ) -> Result<UsageSummary, UsageReadError> {
        let Request {
            input,
            resolved,
            state_dir,
            ..
        } = request.as_ref();
        let span = window(input)?;
        let mut saved = input.provisional == Some(true)
            && input.await_refresh != Some(true)
            && !resolved.folders.is_empty();
        loop {
            let prices = match (&offline, state_dir.as_deref()) {
                (Some(prices), _) => prices.clone(),
                (_, Some(dir)) if saved => self.catalog.saved(dir).await,
                (_, Some(dir))
                    if !resolved.folders.is_empty() || !resolved.antigravity.is_empty() =>
                {
                    self.catalog.read(dir).await
                }
                _ => Snapshot::default(),
            };
            let mut kept = self.kept.clone().lock_owned().await;
            let host_id = self.host_id.clone();
            let workers = self.workers;
            let request = request.clone();
            let window = span.clone();
            let answer = tokio::task::spawn_blocking(move || {
                if let Some(dir) = &request.state_dir {
                    open_store(&mut kept, dir, workers);
                }
                scan(
                    &mut kept, &host_id, workers, &request, window, prices, saved,
                )
            })
            .await
            .map_err(|error| {
                UsageReadError::new(READ_SCAN_FAILED, format!("The usage scan stopped: {error}"))
            })?;
            if let Some(summary) = answer {
                return Ok(summary);
            }
            // No complete coverage, or nothing to mark refreshing after filtering.
            saved = false;
        }
    }
}

/// Loads the transcripts kept in `state_dir` the first time a scan names it, leaving what this
/// process read since alone.
fn open_store(kept: &mut Kept, state_dir: &Path, workers: usize) {
    if kept
        .store
        .as_ref()
        .is_some_and(|store| store.is_in(state_dir))
    {
        return;
    }
    let started = Instant::now();
    let store = Store::new(state_dir);
    if kept.store.is_some() {
        *kept = Kept::default();
    }
    let loaded = store.load(workers);
    // A damaged entry could have been part of any directory's saved scan.
    if loaded.iter().all(Option::is_some) {
        kept.coverage = coverage::Coverage::load(&store);
    }
    let count = loaded.len();
    for (key, cached) in loaded.into_iter().flatten() {
        kept.files.entry(key).or_insert(cached);
    }
    tracing::debug!(
        files = count,
        load_ms = started.elapsed().as_millis() as u64,
        "loaded the usage cache"
    );
    kept.store = Some(store);
}

/// This machine's name in usage answers, kept in `state_dir` so it stays the same when the
/// host name changes; `hostname` names it the first time, and stands in when the file cannot
/// be written.
pub fn host_id(state_dir: &Path, hostname: &str) -> String {
    let path = state_dir.join(HOST_ID_FILE);
    let read = || {
        std::fs::read_to_string(&path)
            .ok()
            .map(|text| text.trim().to_owned())
            .filter(|id| !id.is_empty())
    };
    if let Some(id) = read() {
        return id;
    }
    let temp = state_dir.join(format!(".{HOST_ID_FILE}-{}", std::process::id()));
    let made = std::fs::create_dir_all(state_dir)
        .and_then(|()| std::fs::write(&temp, format!("{hostname}\n")))
        // Publishes the whole file without replacing one another process made first.
        .and_then(|()| {
            std::fs::hard_link(&temp, &path).or_else(|error| {
                if error.kind() == std::io::ErrorKind::AlreadyExists {
                    Ok(())
                } else {
                    Err(error)
                }
            })
        });
    let _ = std::fs::remove_file(&temp);
    if let Err(error) = made {
        tracing::warn!(%error, "could not keep the usage host id");
    }
    read().unwrap_or_else(|| hostname.to_owned())
}

/// The window `input` names, or why it names none.
#[derive(Clone)]
pub(crate) struct Span {
    since_day: String,
    until_day: String,
    hourly: Option<(i64, i64)>,
    /// Files last written before this cannot hold the window's records.
    oldest_mtime_ms: i64,
}

fn invalid(detail: impl Into<String>) -> UsageReadError {
    UsageReadError::new(READ_INVALID_WINDOW, detail)
}

fn window(input: &UsageSummaryInput) -> Result<Span, UsageReadError> {
    let day = |text: &str| {
        let valid = text.len() == 10 && text.parse::<jiff::civil::Date>().is_ok();
        valid
            .then(|| text.to_owned())
            .ok_or_else(|| invalid(format!("'{text}' is not a valid day (YYYY-MM-DD)")))
    };
    let since_day = day(&input.since_day)?;
    let until_day = day(&input.until_day)?;
    if since_day > until_day {
        return Err(invalid(format!(
            "sinceDay '{since_day}' is after untilDay '{until_day}'"
        )));
    }
    let hourly = match input.resolution.unwrap_or_default() {
        UsageResolution::Day => None,
        UsageResolution::Hour => {
            let instant =
                |text: &Option<String>| text.as_deref().and_then(crate::record::parse_instant);
            let (Some(since), Some(until)) =
                (instant(&input.since_time), instant(&input.until_time))
            else {
                return Err(invalid(
                    "Hourly usage requires valid sinceTime and untilTime instants",
                ));
            };
            let length = until - since;
            if length <= 0 || length > MAX_HOURLY_WINDOW_MS {
                return Err(invalid(
                    "Hourly usage window must be greater than zero and at most 24 hours",
                ));
            }
            Some((since, until))
        }
    };
    let first_midnight = crate::record::parse_instant(&format!("{since_day}T00:00:00Z"))
        .ok_or_else(|| invalid(format!("sinceDay '{since_day}' is not a valid date")))?;
    let oldest_mtime_ms = hourly.map_or(first_midnight, |(since, _)| since) - MTIME_SLACK_MS;
    Ok(Span {
        since_day,
        until_day,
        hourly,
        oldest_mtime_ms,
    })
}

/// One file's records in the window, as the scan hands them on: borrowed from the cache, or
/// owned when nothing keeps them.
struct FileRecords<'a> {
    records: Vec<Cow<'a, Record>>,
    malformed: usize,
}

/// One folder as the scan left it.
struct Scanned<'a> {
    provider: &'static str,
    dir: PathBuf,
    /// Whether one session's records can be in several of its files.
    shares_sessions: bool,
    /// `None` when the folder is not there.
    files: Option<Vec<FileRecords<'a>>>,
    /// What could not be read, when something could not.
    unread: Option<String>,
}

/// One transcripts folder as it was listed, before its files are read.
struct Listed {
    folder: Folder,
    /// `None` when the folder is not there.
    listing: Option<Listing>,
}

fn scan(
    kept: &mut Kept,
    host_id: &str,
    workers: usize,
    request: &Request,
    span: Span,
    prices: Snapshot,
    saved: bool,
) -> Option<UsageSummary> {
    let Request {
        input,
        resolved,
        custom_prices,
        ..
    } = request;
    let started = Instant::now();
    let model_filter = aggregate::canonical_filter(input.model_filter.clone());
    let empty_rates = RateTable::default();
    let mut aggregator = Aggregator::new(
        Window {
            days: Days::new(&input.time_zone),
            since_day: span.since_day.clone(),
            until_day: span.until_day.clone(),
            hourly: span.hourly,
        },
        model_filter.clone(),
        Pricing::new(prices.rates().unwrap_or(&empty_rates), custom_prices),
    );

    let listed: Vec<Listed> = if saved {
        kept.coverage
            .listings(&resolved.folders, span.oldest_mtime_ms, &kept.files)?
    } else {
        resolved
            .folders
            .iter()
            .cloned()
            .map(|folder| Listed {
                listing: folder.dir.is_dir().then(|| transcript::list(&folder.dir)),
                folder,
            })
            .collect()
    };
    let mut refreshed = if saved {
        Refreshed::default()
    } else {
        refresh(&mut kept.files, &listed, &span, workers)
    };
    let Kept {
        files: cache,
        store,
        antigravity,
        coverage,
    } = kept;
    if !saved && let Some(store) = store {
        let allowed: HashSet<_> = listed
            .iter()
            .filter(|entry| entry.folder.format == transcript::Format::Codex)
            .flat_map(|entry| entry.listing.iter().flat_map(|listing| &listing.files))
            .filter(|file| file.mtime_ms >= span.oldest_mtime_ms)
            .map(|file| file.path.as_path())
            .collect();
        crate::history::resolve(
            store.state_dir(),
            cache.iter_mut().filter(|((path, format), _)| {
                *format == transcript::Format::Codex && allowed.contains(path.as_path())
            }),
            |at| aggregator.in_window(at),
            &mut refreshed.changed,
        );
    }
    let scanned: Vec<Scanned> = listed
        .iter()
        .map(|listed| collect(cache, listed, &refreshed.failed, &span, &mut aggregator))
        .collect();
    let mut sources = sum_sources(scanned, host_id, &mut aggregator, saved);
    if saved && !sources.iter().any(|source| source.refreshing == Some(true)) {
        return None;
    }
    let conversations = scan_antigravity(
        antigravity,
        resolved.antigravity.clone(),
        &span,
        &mut aggregator,
    );
    sources.extend(sum_sources(conversations, host_id, &mut aggregator, false));

    let buckets = aggregator.finish();

    if !saved {
        let removed = prune(cache, &listed);
        if let Some(store) = store {
            persist(store, cache, &refreshed.changed, &removed, workers);
        }
        coverage.update(
            &listed,
            span.oldest_mtime_ms,
            &refreshed.failed,
            store.as_ref(),
        );
    }
    let scan_duration_ms = started.elapsed().as_millis() as u64;
    tracing::debug!(
        scan_duration_ms,
        read = refreshed.changed.len(),
        failed = refreshed.failed.len(),
        kept = cache.len(),
        "read usage"
    );
    Some(UsageSummary {
        contract_version: CONTRACT_VERSION,
        read_at: aggregate::iso_instant(Timestamp::now().as_millisecond()),
        time_zone: input.time_zone.clone(),
        since_day: span.since_day,
        until_day: span.until_day,
        buckets,
        sources,
        pricing: prices.pricing(),
        scan_duration_ms,
        model_filter,
        access_requests: Some(resolved.access_requests.clone()),
    })
}

fn sum_sources(
    scanned: Vec<Scanned<'_>>,
    host_id: &str,
    aggregator: &mut Aggregator<'_>,
    saved: bool,
) -> Vec<UsageSource> {
    let shared = shared_sessions(&scanned);
    let mut sources = Vec::new();
    for Scanned {
        provider,
        dir,
        shares_sessions,
        files,
        unread,
    } in scanned
    {
        let source_path = dir.display().to_string();
        let mut scanned_files = 0;
        let mut skipped_files = 0;
        let mut malformed = 0;
        let mut counted = false;
        let mut sessions = HashSet::new();
        let missing = files.is_none();
        for file in files.into_iter().flatten() {
            malformed += file.malformed as u64;
            if file.records.is_empty() {
                skipped_files += 1;
                continue;
            }
            scanned_files += 1;
            let mut occurrences: HashMap<String, u64> = HashMap::new();
            for record in file.records {
                // A moved rollout leaves a copy of its session in each place: count the copy
                // once, but keep equal events that repeat within one file.
                let record = if shares_sessions && shared.contains(&record.session_id) {
                    let key = serde_json::json!([
                        record.provider,
                        record.session_id,
                        record.timestamp_ms,
                        record.model,
                        [
                            record.totals.uncached_input_tokens,
                            record.totals.cached_input_tokens,
                            record.totals.cache_creation_tokens,
                            record.totals.output_tokens,
                            record.totals.reasoning_tokens
                        ]
                    ])
                    .to_string();
                    let occurrence = occurrences.entry(key.clone()).or_default();
                    *occurrence += 1;
                    let mut record = record.into_owned();
                    record.dedupe_key = Some(format!("{key}:{occurrence}"));
                    Cow::Owned(record)
                } else {
                    record
                };
                let session_id = (!record.session_id.is_empty()
                    && !sessions.contains(&record.session_id))
                .then(|| record.session_id.clone());
                if aggregator.add(record, &source_path) {
                    counted = true;
                    if let Some(session_id) = session_id {
                        sessions.insert(session_id);
                    }
                }
            }
        }
        let mut result = source(
            host_id,
            provider,
            &dir,
            missing && scanned_files == 0,
            unread,
            SourceCounts {
                scanned_files,
                skipped_files,
                malformed,
                sessions: sessions.len() as u64,
            },
        );
        result.refreshing = (saved && counted).then_some(true);
        sources.push(result);
    }

    sources
}

/// What [`refresh`] did.
#[derive(Default)]
struct Refreshed {
    /// Transcripts that could not be read: they keep what they held at the last read.
    failed: HashSet<Key>,
    /// Transcripts read again, whose entries changed.
    changed: HashSet<Key>,
}

/// Reads the listed transcripts in the window that are new or changed since they were last
/// read, on up to `workers` threads, and keeps what they hold. Each is read from where the last
/// read stopped when it only grew.
fn refresh(
    cache: &mut HashMap<Key, Cached>,
    listed: &[Listed],
    span: &Span,
    workers: usize,
) -> Refreshed {
    struct Job<'a> {
        key: Key,
        file: &'a transcript::TranscriptFile,
        resume: Option<&'a transcript::Position>,
    }
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for Listed { folder, listing } in listed {
        for file in listing.iter().flat_map(|listing| &listing.files) {
            if file.mtime_ms < span.oldest_mtime_ms {
                continue;
            }
            let key = (file.path.clone(), folder.format);
            let previous = cache.get(&key);
            if previous
                .is_some_and(|entry| entry.size == file.size && entry.mtime_ms == file.mtime_ms)
                || !seen.insert(key.clone())
            {
                continue;
            }
            // Only a file that grew may go on; one the same size with a new time was rewritten.
            let resume = previous
                .filter(|entry| file.size > entry.size)
                .map(|entry| &entry.position);
            jobs.push(Job { key, file, resume });
        }
    }
    // The largest first, so one long file does not keep a thread busy after the others finish.
    jobs.sort_by_key(|job| std::cmp::Reverse(job.file.size));
    let parsed = parallel::map(workers, &jobs, |job| {
        transcript::read(&job.file.path, job.key.1, job.resume)
    });
    let jobs: Vec<_> = jobs
        .into_iter()
        .map(|job| (job.key, job.file.size, job.file.mtime_ms))
        .collect();

    let mut refreshed = Refreshed::default();
    for ((key, size, mtime_ms), parsed) in jobs.into_iter().zip(parsed) {
        let mut parsed = match parsed {
            Ok(parsed) => parsed,
            Err(error) => {
                tracing::debug!(path = %key.0.display(), %error, "could not read a transcript");
                refreshed.failed.insert(key);
                continue;
            }
        };
        if key.1 == transcript::Format::Codex
            && let Some(previous) = cache.get(&key)
        {
            crate::history::restore(previous, &mut parsed);
        }
        let mut records = match cache.remove(&key) {
            Some(previous) if parsed.resumed => previous.records,
            _ => Vec::new(),
        };
        records.extend(parsed.records);
        cache.insert(
            key.clone(),
            Cached {
                size,
                mtime_ms,
                records: dedupe_within_file(records),
                tail_records: parsed.tail_records,
                // The state a read goes on with already holds the earlier malformed records.
                malformed: parsed.malformed,
                position: parsed.position,
            },
        );
        refreshed.changed.insert(key);
    }
    refreshed
}

/// One folder's records in the window, borrowed from what its files held at their last read,
/// in listing order.
fn collect<'a>(
    cache: &'a HashMap<Key, Cached>,
    listed: &Listed,
    failed: &HashSet<Key>,
    span: &Span,
    aggregator: &mut Aggregator<'_>,
) -> Scanned<'a> {
    let format = listed.folder.format;
    let mut unread = 0;
    let files = listed.listing.as_ref().map(|listing| {
        unread = listing.failed;
        let mut files = Vec::new();
        for file in &listing.files {
            if file.mtime_ms < span.oldest_mtime_ms {
                continue;
            }
            let key = (file.path.clone(), format);
            if failed.contains(&key) {
                unread += 1;
            }
            let Some(entry) = cache.get(&key) else {
                continue;
            };
            // A keyed copy outside the window still claims its key, so a later copy is not
            // counted.
            let records: Vec<Cow<'a, Record>> = entry
                .records
                .iter()
                .chain(&entry.tail_records)
                .filter(|record| {
                    record.dedupe_key.is_some() || aggregator.in_window(record.timestamp_ms)
                })
                .map(Cow::Borrowed)
                .collect();
            let malformed = entry
                .malformed
                .iter()
                .filter(|at| aggregator.in_window(**at))
                .count();
            if !records.is_empty() || malformed > 0 {
                files.push(FileRecords { records, malformed });
            }
        }
        files
    });
    Scanned {
        provider: format.provider(),
        dir: listed.folder.dir.clone(),
        shares_sessions: format.shares_sessions_across_files(),
        files,
        unread: (unread > 0).then(|| {
            format!("{unread} transcript path(s) could not be read; usage may be incomplete.")
        }),
    }
}

/// Forgets the transcripts a folder no longer lists, and every one of a folder that went away,
/// and returns them.
fn prune(cache: &mut HashMap<Key, Cached>, listed: &[Listed]) -> Vec<Key> {
    let mut removed = Vec::new();
    for Listed { folder, listing } in listed {
        let present: Option<HashSet<&Path>> = listing.as_ref().map(|listing| {
            listing
                .files
                .iter()
                .map(|file| file.path.as_path())
                .collect()
        });
        cache.retain(|key, _| {
            let keep = key.1 != folder.format
                || !key.0.starts_with(&folder.dir)
                || present
                    .as_ref()
                    .is_some_and(|present| present.contains(key.0.as_path()));
            if !keep {
                removed.push(key.clone());
            }
            keep
        });
    }
    removed
}

/// Writes the entries a scan changed to disk, on up to `workers` threads, and removes the ones
/// it forgot.
fn persist(
    store: &Store,
    cache: &HashMap<Key, Cached>,
    changed: &HashSet<Key>,
    removed: &[Key],
    workers: usize,
) {
    for key in removed {
        store.remove(key);
    }
    let entries: Vec<_> = changed
        .iter()
        .filter_map(|key| cache.get_key_value(key))
        .collect();
    parallel::map(workers, &entries, |(key, cached)| store.save(key, cached));
}

/// Reads the Antigravity conversations folders together, since one call can be in databases
/// under several of them, and hands on each folder's records in the window.
fn scan_antigravity(
    cache: &mut antigravity::Cache,
    dirs: Vec<PathBuf>,
    span: &Span,
    aggregator: &mut Aggregator<'_>,
) -> Vec<Scanned<'static>> {
    if dirs.is_empty() {
        return Vec::new();
    }
    let read = antigravity::read(&dirs, span.oldest_mtime_ms, cache);
    dirs.into_iter()
        .zip(read)
        .map(|(dir, folder)| {
            let files = (dir.is_dir() || folder.failed).then(|| {
                folder
                    .files
                    .into_iter()
                    .map(|records| FileRecords {
                        records: records
                            .into_iter()
                            .filter(|record| {
                                record.dedupe_key.is_some()
                                    || aggregator.in_window(record.timestamp_ms)
                            })
                            .map(Cow::Owned)
                            .collect(),
                        malformed: 0,
                    })
                    // A database whose calls all count elsewhere is not a file of this folder.
                    .filter(|file| !file.records.is_empty())
                    .collect()
            });
            Scanned {
                provider: tern_protocol::usage::PROVIDER_ANTIGRAVITY,
                dir,
                shares_sessions: false,
                files,
                unread: folder
                    .failed
                    .then(|| "Some Antigravity history could not be read.".to_owned()),
            }
        })
        .collect()
}

/// `dedupeWithinFile`: copies of a keyed record in one file merge into the first.
fn dedupe_within_file(records: Vec<Record>) -> Vec<Record> {
    let mut kept: Vec<Record> = Vec::with_capacity(records.len());
    let mut first: HashMap<String, usize> = HashMap::new();
    for record in records {
        if let Some(key) = &record.dedupe_key {
            if let Some(index) = first.get(key) {
                merge_copies(&mut kept[*index], &record);
                continue;
            }
            first.insert(key.clone(), kept.len());
        }
        kept.push(record);
    }
    kept
}

/// `sharedSessions`: sessions of providers that move files whose records are in more than one
/// file.
fn shared_sessions(scanned: &[Scanned]) -> HashSet<String> {
    let mut first_file: HashMap<&str, usize> = HashMap::new();
    let mut shared = HashSet::new();
    let files = scanned
        .iter()
        .filter(|scanned| scanned.shares_sessions)
        .flat_map(|scanned| scanned.files.iter().flatten());
    for (index, file) in files.enumerate() {
        for record in &file.records {
            if record.session_id.is_empty() {
                continue;
            }
            match first_file.get(record.session_id.as_str()) {
                None => {
                    first_file.insert(&record.session_id, index);
                }
                Some(first) if *first != index => {
                    shared.insert(record.session_id.clone());
                }
                Some(_) => {}
            }
        }
    }
    shared
}

struct SourceCounts {
    scanned_files: u64,
    skipped_files: u64,
    malformed: u64,
    sessions: u64,
}

fn source(
    host_id: &str,
    provider: &str,
    dir: &Path,
    missing: bool,
    unread: Option<String>,
    counts: SourceCounts,
) -> UsageSource {
    let mut messages = Vec::new();
    if missing {
        messages.push("No transcript directory on this environment.".to_owned());
    }
    let partial = unread.is_some() || counts.malformed > 0;
    messages.extend(unread);
    if counts.malformed > 0 {
        messages.push(format!(
            "{} malformed or inconsistent usage record(s) were skipped; usage may be incomplete.",
            counts.malformed
        ));
    }
    let status = if missing {
        SOURCE_MISSING
    } else if partial {
        SOURCE_PARTIAL
    } else {
        SOURCE_OK
    };
    UsageSource {
        fingerprint: UsageSourceFingerprint {
            host_id: host_id.to_owned(),
            provider: provider.to_owned(),
            resolved_home_path: dir.display().to_string(),
            volume_id: volume_id(dir),
            physical_source_id: None,
        },
        status: status.into(),
        scanned_files: counts.scanned_files,
        skipped_files: counts.skipped_files,
        malformed_records: counts.malformed,
        distinct_sessions: counts.sessions,
        message: (!messages.is_empty()).then(|| messages.join(" ")),
        refreshing: None,
    }
}

/// The folder's `device:inode`, which tells apart two machines with one host name and path.
#[cfg(unix)]
fn volume_id(dir: &Path) -> String {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir)
        .map(|metadata| format!("{}:{}", metadata.dev(), metadata.ino()))
        .unwrap_or_default()
}

/// Windows has no inode to read here; the host id and path tell sources apart.
#[cfg(not(unix))]
fn volume_id(_dir: &Path) -> String {
    String::new()
}
