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
    loaded: bool,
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

#[derive(Default)]
pub(crate) struct Snapshot {
    entry: Option<Arc<Entry>>,
    fresh: bool,
}

impl Snapshot {
    pub fn rates(&self) -> Option<&RateTable> {
        self.entry.as_ref().map(|entry| &entry.rates)
    }

    pub fn pricing(&self) -> UsagePricing {
        UsagePricing {
            status: match (&self.entry, self.fresh) {
                (None, _) => PRICING_UNAVAILABLE,
                (Some(_), true) => PRICING_FRESH,
                (Some(_), false) => PRICING_CACHED,
            }
            .into(),
            source: SOURCE.into(),
            fetched_at: self
                .entry
                .as_ref()
                .map(|entry| iso_instant(entry.fetched_at_ms)),
            known_models: self.rates().map_or(0, |rates| rates.len() as u64),
        }
    }

    #[cfg(test)]
    pub(crate) fn synthetic(document: Value) -> Self {
        Self {
            entry: Some(Arc::new(Entry {
                fetched_at_ms: 0,
                rates: RateTable::parse(&document),
            })),
            fresh: true,
        }
    }
}

impl Catalog {
    pub async fn read(&self, state_dir: &Path) -> Snapshot {
        self.read_with(state_dir, fetch()).await
    }

    async fn read_with(
        &self,
        state_dir: &Path,
        download: impl Future<Output = Option<(Saved, Entry)>>,
    ) -> Snapshot {
        let mut state = self.0.lock().await;
        let path = state_dir.join(FILE);
        if !state.loaded {
            let path = path.clone();
            state.entry = tokio::task::spawn_blocking(move || read_saved(&path))
                .await
                .ok()
                .flatten()
                .map(Arc::new);
            state.loaded = true;
        }
        let now = Timestamp::now().as_millisecond();
        let recent = state.entry.as_ref().is_some_and(|entry| {
            (0..TTL.as_millis() as i64).contains(&(now - entry.fetched_at_ms))
        });
        let backoff = state
            .last_failure
            .is_some_and(|last| last.elapsed() < RETRY);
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
                state.last_failure = Some(Instant::now());
            }
        }
        Snapshot {
            entry: state.entry.clone(),
            fresh: state.fresh,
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
    let mut file = tempfile::NamedTempFile::new_in(path.parent().expect("price cache parent"))?;
    serde_json::to_writer(file.as_file_mut(), saved)?;
    file.flush()?;
    file.persist(path)?;
    Ok(())
}

async fn fetch() -> Option<(Saved, Entry)> {
    let transport = HttpsConnectorBuilder::new()
        .with_webpki_roots()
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
            && let Ok(Some(result)) = tokio::task::spawn_blocking(move || {
                let saved = Saved {
                    fetched_at_ms: Timestamp::now().as_millisecond(),
                    document: serde_json::from_slice(&bytes).ok()?,
                };
                let entry = entry(&saved)?;
                Some((saved, entry))
            })
            .await
        {
            return Some(result);
        }
    }
    None
}

#[cfg(test)]
mod tests;
