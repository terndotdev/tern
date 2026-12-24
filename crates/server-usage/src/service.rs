//! `server.getUsageSummary` (`UsageService.ts`): reads the allowed folders' transcripts,
//! several at a time, keeping what each file held on disk ([`crate::cache`]), so the next read,
//! after a restart too, only stats unchanged files and reads grown ones from where it stopped,
//! and sums them for the window asked for, a batch at a time.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use jiff::Timestamp;
use tern_protocol::usage::{
    CONTRACT_VERSION, READ_INVALID_WINDOW, READ_SCAN_FAILED, UsageModelPrices, UsageReadError,
    UsageResolution, UsageSummary, UsageSummaryInput,
};
use tokio::sync::Mutex;

use crate::aggregate::{self, Aggregator, Days, Window};
use crate::antigravity;
use crate::cache::{Key, Store};
use crate::history;
use crate::parallel;
use crate::price_catalog::{Catalog, Snapshot};
use crate::pricing::{Pricing, RateTable};
use crate::sources::{Folder, Resolved};
use crate::transcript::{self, Listing, TranscriptFile};

mod coverage;
mod inflight;
mod tally;
mod transcripts;
use inflight::{Inflight, Request};
use tally::Tally;
use transcripts::{Reads, Transcripts};

/// Transcripts written up to a day and a half before the window's first midnight in UTC can
/// still hold its records: the zone can be ahead of UTC, and a file's mtime is its last line.
const MTIME_SLACK_MS: i64 = 36 * aggregate::HOUR_MS;
const MAX_HOURLY_WINDOW_MS: i64 = 24 * aggregate::HOUR_MS;

/// The file naming this machine in usage answers, beside the server's other state.
const HOST_ID_FILE: &str = "usage-host-id";

/// What the reads keep between scans.
#[derive(Default)]
struct Kept {
    transcripts: Transcripts,
    coverage: coverage::Coverage,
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

/// Indexes the transcripts kept in `state_dir` the first time a scan names it, leaving what
/// this process read since alone.
fn open_store(kept: &mut Kept, state_dir: &Path, workers: usize) {
    if let Some(store) = kept.transcripts.store() {
        if store.is_in(state_dir) {
            return;
        }
        *kept = Kept::default();
    }
    let started = Instant::now();
    let store = Store::new(state_dir);
    let coverage = coverage::Coverage::load(&store);
    kept.antigravity = antigravity::Cache::in_dir(store.conversations_dir());
    // A damaged entry could have been part of any directory's saved scan.
    if kept.transcripts.open(store, workers) {
        kept.coverage = coverage;
    }
    tracing::debug!(
        files = kept.transcripts.len(),
        load_ms = started.elapsed().as_millis() as u64,
        "indexed the usage cache"
    );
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

/// One transcripts folder as it was listed, before its files are read.
struct Listed {
    folder: Folder,
    /// `None` when the folder is not there.
    listing: Option<Listing>,
}

impl Listed {
    /// The transcripts that can hold records of `span`'s window, in walk order.
    fn files(&self, span: &Span) -> impl Iterator<Item = &TranscriptFile> {
        let oldest_mtime_ms = span.oldest_mtime_ms;
        self.listing
            .iter()
            .flat_map(|listing| &listing.files)
            .filter(move |file| file.mtime_ms >= oldest_mtime_ms)
    }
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

    let Kept {
        transcripts,
        coverage,
        antigravity,
    } = kept;
    let listed: Vec<Listed> = if saved {
        coverage.listings(&resolved.folders, span.oldest_mtime_ms, transcripts)?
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
    let mut reads = if saved {
        Reads::provisional()
    } else {
        transcripts.refresh(&listed, &span, workers)
    };
    let shared = transcripts.shared_sessions(&listed, &span);

    let mut sources = Vec::new();
    for entry in &listed {
        let Folder { format, dir } = &entry.folder;
        let mut tally = Tally::new(dir);
        transcripts.for_each(entry, &span, workers, &mut reads, |cached, selections| {
            let filled = *format == transcript::Format::Codex
                && !selections.is_empty()
                && history::resolve(Arc::make_mut(cached), selections, |at| {
                    aggregator.in_window(at)
                });
            tally.add(
                cached.all_records(),
                &cached.malformed,
                &shared,
                &mut aggregator,
            );
            filled
        })?;
        let unread = entry.listing.as_ref().map_or(0, |listing| listing.failed)
            + entry
                .files(&span)
                .filter(|file| reads.failed.contains(&(file.path.clone(), *format)))
                .count() as u64;
        let mut source = tally.source(
            host_id,
            format.provider(),
            entry.listing.is_none(),
            (unread > 0).then(|| {
                format!("{unread} transcript path(s) could not be read; usage may be incomplete.")
            }),
        );
        source.refreshing = (saved && tally.counted()).then_some(true);
        sources.push(source);
    }
    if saved && !sources.iter().any(|source| source.refreshing == Some(true)) {
        return None;
    }
    let conversations = antigravity::read(&resolved.antigravity, span.oldest_mtime_ms, antigravity);
    for (dir, folder) in resolved.antigravity.iter().zip(conversations) {
        let mut tally = Tally::new(dir);
        for records in &folder.files {
            tally.add(records.iter(), &[], &HashSet::new(), &mut aggregator);
        }
        sources.push(
            tally.source(
                host_id,
                tern_protocol::usage::PROVIDER_ANTIGRAVITY,
                !dir.is_dir() && !folder.failed,
                folder
                    .failed
                    .then(|| "Some Antigravity history could not be read.".to_owned()),
            ),
        );
    }

    let buckets = aggregator.finish();

    if !saved {
        transcripts.prune(&listed);
        coverage.update(
            &listed,
            span.oldest_mtime_ms,
            &reads.failed,
            transcripts.store(),
        );
    }
    let scan_duration_ms = started.elapsed().as_millis() as u64;
    tracing::debug!(
        scan_duration_ms,
        read = reads.count,
        failed = reads.failed.len(),
        kept = transcripts.len(),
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
