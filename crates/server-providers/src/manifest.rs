//! The model manifest (`provider/ModelManifest.ts`): which models each driver offers, which is
//! the default, and which provider versions work with this server. A copy ships with tern
//! (`baseline/model-manifest.json`, recorded with the baseline); a newer one is fetched from
//! upstream's repository at most hourly and kept in `<stateDir>/model-manifest.json`, so new
//! models appear without a tern release.

pub mod catalog;
pub mod compatibility;
mod validate;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};

pub use catalog::{Catalog, CatalogModel};

/// Where the newer manifest is published.
pub const URL: &str = "https://raw.githubusercontent.com/pingdotgg/t3code/main/apps/server/src/provider/model-manifest.json";

/// A fetched manifest is fresh this long.
const TTL: Duration = Duration::from_secs(60 * 60);
/// When someone is looking at the model list; the raw CDN caches about this long.
const ON_DEMAND_TTL: Duration = Duration::from_secs(5 * 60);
/// After any attempt, so offline checks do not each wait on the network.
const RETRY: Duration = Duration::from_secs(5 * 60);
/// How long a fetch may take.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const BUNDLED_JSON: &str = include_str!("baseline/model-manifest.json");

/// The manifest tern ships with, checked once.
pub fn bundled() -> &'static Arc<Value> {
    static BUNDLED: OnceLock<Arc<Value>> = OnceLock::new();
    BUNDLED.get_or_init(|| {
        #[expect(
            clippy::expect_used,
            reason = "the checked-in BUNDLED_JSON is parsed and schema-checked by bundled_manifest_matches_the_schema"
        )]
        let value: Value = serde_json::from_str(BUNDLED_JSON)
            .expect("the bundled model manifest is JSON");
        assert!(
            validate::manifest(&value),
            "the bundled model manifest is valid"
        );
        Arc::new(value)
    })
}

/// `manifestUpdatedAtMs`: when `manifest` was last edited, 0 when it does not say.
fn updated_at(manifest: &Value) -> i64 {
    manifest["updatedAt"]
        .as_str()
        .and_then(tern_server_wire::time::parse_millis)
        .unwrap_or(0)
}

/// Fetches the published manifest: its JSON, or `None` on any failure.
pub type Fetch = Arc<dyn Fn() -> BoxFuture<'static, Option<Value>> + Send + Sync>;

/// Fetches [`URL`] over HTTPS, within [`FETCH_TIMEOUT`].
pub fn fetch_published() -> Fetch {
    Arc::new(|| {
        Box::pin(async {
            let fetched = tokio::task::spawn_blocking(|| {
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .https_only(true)
                    .timeout_global(Some(FETCH_TIMEOUT))
                    .build()
                    .into();
                let mut response = agent.get(URL).call().ok()?;
                let text = response.body_mut().read_to_string().ok()?;
                serde_json::from_str::<Value>(&text).ok()
            });
            fetched.await.ok().flatten()
        })
    })
}

/// What a refresh may skip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refresh {
    /// Unless fetched within the hour (`refresh`).
    Hourly,
    /// Unless fetched within five minutes, for a person opening the model list
    /// (`refreshOnDemand`).
    OnDemand,
    /// Always (`forceRefresh`).
    Force,
}

struct State {
    manifest: Arc<Value>,
    fetched_at: Option<i64>,
    attempted_at: Option<i64>,
    loaded: bool,
}

pub struct Manifest {
    /// `<stateDir>/model-manifest.json`.
    cache: PathBuf,
    fetch: Fetch,
    /// Whether the settings let tern look for updates (`enableProviderUpdateChecks`).
    allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    state: Mutex<State>,
    /// One refresh at a time; [`Manifest::current`] never waits on it.
    refreshing: tokio::sync::Mutex<()>,
}

fn now_millis() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

/// `isWithin`: a time after now, from a clock set back, counts as long ago.
fn within(since: Option<i64>, window: Duration, now: i64) -> bool {
    since.is_some_and(|since| now >= since && now - since < window.as_millis() as i64)
}

impl Manifest {
    pub fn new(
        state_dir: PathBuf,
        fetch: Fetch,
        allowed: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Arc<Self> {
        Arc::new(Self {
            cache: state_dir.join("model-manifest.json"),
            fetch,
            allowed,
            state: Mutex::new(State {
                manifest: bundled().clone(),
                fetched_at: None,
                attempted_at: None,
                loaded: false,
            }),
            refreshing: tokio::sync::Mutex::new(()),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the saved manifest once, unless it is older than the bundled one.
    fn load(&self) {
        let mut state = self.state();
        if state.loaded {
            return;
        }
        state.loaded = true;
        let Some(saved) = std::fs::read_to_string(&self.cache)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            return;
        };
        let (Some(fetched_at), Some(manifest)) =
            (saved["fetchedAtMs"].as_f64(), saved.get("manifest"))
        else {
            return;
        };
        if !validate::manifest(manifest) || updated_at(bundled()) > updated_at(manifest) {
            return;
        }
        state.manifest = Arc::new(manifest.clone());
        state.fetched_at = Some(fetched_at as i64);
    }

    /// The manifest now, without waiting on the network.
    pub fn current(&self) -> Arc<Value> {
        self.load();
        self.state().manifest.clone()
    }

    /// Fetches the published manifest unless `mode` lets the one held stand; answers the manifest
    /// after. A fetched manifest older than the one held is not taken, so a stale copy never
    /// lowers the version gates.
    pub async fn refresh(&self, mode: Refresh) -> Arc<Value> {
        let _refreshing = self.refreshing.lock().await;
        self.load();
        let now = now_millis();
        {
            let state = self.state();
            let ttl = if mode == Refresh::OnDemand {
                ON_DEMAND_TTL
            } else {
                TTL
            };
            if mode != Refresh::Force
                && (within(state.fetched_at, ttl, now) || within(state.attempted_at, RETRY, now))
            {
                return state.manifest.clone();
            }
        }
        if !(self.allowed)() {
            return self.current();
        }
        self.state().attempted_at = Some(now);
        let fetched = tokio::time::timeout(FETCH_TIMEOUT, (self.fetch)())
            .await
            .ok()
            .flatten()
            .filter(validate::manifest);
        let mut state = self.state();
        let Some(fetched) =
            fetched.filter(|fetched| updated_at(fetched) >= updated_at(&state.manifest))
        else {
            return state.manifest.clone();
        };
        state.manifest = Arc::new(fetched);
        state.fetched_at = Some(now);
        let manifest = state.manifest.clone();
        drop(state);
        self.save(&manifest, now);
        manifest
    }

    /// Fetches in the background, if the hour is up.
    pub fn refresh_in_background(self: &Arc<Self>) {
        let this = self.clone();
        tokio::spawn(async move {
            this.refresh(Refresh::Hourly).await;
        });
    }

    fn save(&self, manifest: &Value, fetched_at: i64) {
        let text = json!({ "fetchedAtMs": fetched_at, "manifest": manifest }).to_string();
        let written = (|| -> std::io::Result<()> {
            let dir = self.cache.parent().unwrap_or(std::path::Path::new("."));
            std::fs::create_dir_all(dir)?;
            let temporary = dir.join(format!(".model-manifest.json.{}.tmp", std::process::id()));
            std::fs::write(&temporary, text)?;
            std::fs::rename(&temporary, &self.cache)
        })();
        if let Err(error) = written {
            tracing::warn!(path = %self.cache.display(), %error, "could not save the model manifest");
        }
    }

    /// `ModelCatalog.current`: `driver`'s catalog in the manifest now.
    pub fn catalog(&self, driver: &str) -> Option<Catalog> {
        catalog::resolve(&self.current(), driver, now_millis())
    }

    /// `ModelCatalog.bundled`: `driver`'s catalog in the manifest tern ships with.
    pub fn bundled_catalog(&self, driver: &str) -> Option<Catalog> {
        catalog::resolve(bundled(), driver, now_millis())
    }

    /// `providerCompatibility`: how this server rates `driver` at `version`, by the manifest
    /// now, else by the bundled one.
    pub fn compatibility(&self, driver: &str, version: Option<&str>) -> Option<Value> {
        compatibility::resolve(&self.current()["compatibility"], driver, version)
            .or_else(|| compatibility::resolve(&bundled()["compatibility"], driver, version))
    }
}

#[cfg(test)]
mod tests;
