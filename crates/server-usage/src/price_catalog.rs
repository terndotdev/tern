//! The public LiteLLM price list. HTTP requests have fixed destinations and contain no
//! usage data. A failed download leaves the last usable catalog available offline.

use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Empty, Limited};
use hyper::Request;
use hyper::header;
use hyper_rustls::HttpsConnectorBuilder;
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_protocol::usage::{PRICING_CACHED, PRICING_FRESH, PRICING_UNAVAILABLE, UsagePricing};
use tokio::sync::Mutex;

use crate::aggregate::iso_instant;
use crate::pricing::RateTable;

mod baseline;

const SOURCE: &str =
    "https://raw.githubusercontent.com/BerriAI/litellm/main/model_prices_and_context_window.json";
const FALLBACK: &str = "https://api.github.com/repos/BerriAI/litellm/contents/model_prices_and_context_window.json?ref=main";
const FILE: &str = "usage-model-rates.json";
const TTL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Catalog(Mutex<State>);

#[derive(Default)]
struct State {
    loaded_from: Option<std::path::PathBuf>,
    entry: Option<Arc<Entry>>,
    last_failure: Option<Instant>,
    fresh: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Saved {
    fetched_at_ms: i64,
    document: Value,
}

pub(crate) struct Entry {
    fetched_at_ms: i64,
    pub rates: RateTable,
}

#[derive(Default, Clone)]
pub(crate) enum Snapshot {
    #[default]
    Unavailable,
    BuiltIn,
    Catalog {
        entry: Arc<Entry>,
        fresh: bool,
    },
}

impl Snapshot {
    pub fn rates(&self) -> Option<&RateTable> {
        match self {
            Self::Unavailable => None,
            Self::BuiltIn => Some(&baseline::RATES),
            Self::Catalog { entry, .. } => Some(&entry.rates),
        }
    }

    pub fn pricing(&self) -> UsagePricing {
        let (status, source, fetched_at) = match self {
            Self::Unavailable => (PRICING_UNAVAILABLE, SOURCE, None),
            // The v6 contract has one offline status. The pinned source and absent fetch
            // time identify the built-in snapshot without reporting a successful download.
            Self::BuiltIn => (PRICING_CACHED, baseline::SOURCE, None),
            Self::Catalog { entry, fresh } => (
                if *fresh {
                    PRICING_FRESH
                } else {
                    PRICING_CACHED
                },
                SOURCE,
                Some(iso_instant(entry.fetched_at_ms)),
            ),
        };
        UsagePricing {
            status: status.into(),
            source: source.into(),
            fetched_at,
            known_models: self.rates().map_or(0, |rates| rates.len() as u64),
        }
    }

    #[cfg(test)]
    pub(crate) fn synthetic(document: Value) -> Self {
        Self::Catalog {
            entry: Arc::new(Entry {
                fetched_at_ms: 0,
                rates: RateTable::parse(&document),
            }),
            fresh: true,
        }
    }
}

impl Catalog {
    /// A provisional read never waits for the public price list to download.
    pub async fn saved(&self, state_dir: &Path) -> Snapshot {
        if let Ok(state) = self.0.try_lock()
            && state.loaded_from.as_deref() == Some(state_dir)
            && let Some(entry) = &state.entry
        {
            return Snapshot::Catalog {
                entry: entry.clone(),
                fresh: state.fresh,
            };
        }
        let path = state_dir.join(FILE);
        tokio::task::spawn_blocking(move || read_saved(&path))
            .await
            .ok()
            .flatten()
            .map_or(Snapshot::BuiltIn, |entry| Snapshot::Catalog {
                entry: Arc::new(entry),
                fresh: false,
            })
    }

    pub async fn read(&self, state_dir: &Path) -> Snapshot {
        self.read_with(state_dir, Instant::now, fetch()).await
    }

    /// Reads the time from `clock` as it asks whether to try again, and as a download fails.
    async fn read_with(
        &self,
        state_dir: &Path,
        clock: impl Fn() -> Instant,
        download: impl Future<Output = Option<(Saved, Entry)>>,
    ) -> Snapshot {
        let mut state = self.0.lock().await;
        let path = state_dir.join(FILE);
        if state.loaded_from.as_deref() != Some(state_dir) {
            *state = State::default();
            let path = path.clone();
            state.entry = tokio::task::spawn_blocking(move || read_saved(&path))
                .await
                .ok()
                .flatten()
                .map(Arc::new);
            state.loaded_from = Some(state_dir.to_owned());
        }
        let now = Timestamp::now().as_millisecond();
        let recent = state.entry.as_ref().is_some_and(|entry| {
            (0..TTL.as_millis() as i64).contains(&(now - entry.fetched_at_ms))
        });
        let backoff = state
            .last_failure
            .is_some_and(|last| clock().saturating_duration_since(last) < RETRY);
        if !recent && !backoff {
            if let Some((saved, entry)) = download.await {
                let result = tokio::task::spawn_blocking(move || write_saved(&path, &saved)).await;
                if !matches!(result, Ok(Ok(()))) {
                    tracing::warn!("could not save the usage price catalog");
                }
                state.entry = Some(Arc::new(entry));
                state.fresh = true;
                state.last_failure = None;
            } else {
                state.fresh = false;
                state.last_failure = Some(clock());
            }
        }
        match &state.entry {
            Some(entry) => Snapshot::Catalog {
                entry: entry.clone(),
                fresh: state.fresh,
            },
            None => Snapshot::BuiltIn,
        }
    }
}

fn entry(saved: &Saved) -> Option<Entry> {
    Timestamp::from_millisecond(saved.fetched_at_ms).ok()?;
    let rates = RateTable::parse(&saved.document);
    (rates.len() > 0).then_some(Entry {
        fetched_at_ms: saved.fetched_at_ms,
        rates,
    })
}

fn read_saved(path: &Path) -> Option<Entry> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_BYTES {
        return None;
    }
    entry(&serde_json::from_slice(&bytes).ok()?)
}

fn write_saved(path: &Path, saved: &Saved) -> std::io::Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "missing price cache directory",
        )
    })?)?;
    serde_json::to_writer(file.as_file_mut(), saved)?;
    file.flush()?;
    file.persist(path)?;
    Ok(())
}

fn parse_download(bytes: &[u8]) -> Option<(Saved, Entry)> {
    let saved = Saved {
        fetched_at_ms: Timestamp::now().as_millisecond(),
        document: serde_json::from_slice(bytes).ok()?,
    };
    let entry = entry(&saved)?;
    Some((saved, entry))
}

async fn fetch() -> Option<(Saved, Entry)> {
    let transport = HttpsConnectorBuilder::new()
        .with_provider_and_webpki_roots(rustls::crypto::aws_lc_rs::default_provider())
        .ok()?
        .https_only()
        .enable_http1()
        .build();
    let client = Client::builder(TokioExecutor::new()).build(transport);

    for (url, accept) in [
        (SOURCE, "application/json"),
        (FALLBACK, "application/vnd.github.raw+json"),
    ] {
        let request = Request::get(url)
            .header(header::ACCEPT, accept)
            .header(header::USER_AGENT, "tern")
            .body(Empty::<Bytes>::new())
            .ok()?;
        let downloaded = tokio::time::timeout(TIMEOUT, async {
            let response = client.request(request).await.ok()?;
            if !response.status().is_success() {
                return None;
            }
            let body = Limited::new(response.into_body(), MAX_BYTES);
            Some(body.collect().await.ok()?.to_bytes())
        })
        .await
        .ok()
        .flatten();
        if let Some(bytes) = downloaded
            && let Ok(Some(result)) =
                tokio::task::spawn_blocking(move || parse_download(&bytes)).await
        {
            return Some(result);
        }
    }
    None
}

#[cfg(test)]
mod tests;
