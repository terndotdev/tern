//! One warm app-server per launch for the reads between checks (`makeCodexAppServerHelper`,
//! `probeCodexUsageLimits` and `makeCodexSkillsProbe` in `CodexProvider.ts`): a usage read and a
//! folder's skills reuse it, it stops after 30 idle seconds, and a launch that changed (another
//! binary, home, sign-in or arguments) retires the old one first.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tokio::time::Instant;

use super::launch;
use super::probe::{self, Launch, Opened, ProbeError, RateLimits};
use super::status;
use super::usage;

/// Long enough for a burst of folder switches; short, since it holds the user's binary open.
const IDLE: Duration = Duration::from_secs(30);
const DISCOVERY_MARGIN: Duration = Duration::from_millis(250);

/// What a warm app-server was started with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub binary_path: String,
    pub home_path: Option<String>,
    pub launch_args: String,
    /// The probe environment.
    pub environment: HashMap<String, String>,
}

struct Warm {
    identity: Identity,
    opened: Arc<Opened>,
    stamp: u64,
}

pub struct Helper {
    cwd: PathBuf,
    version: String,
    /// The skill folders its app-server gets beside its own (`crate::skill_roots`).
    skill_roots: Vec<PathBuf>,
    /// How long `config/read` may take ([`probe::Waits::config`]).
    pub config_timeout: Duration,
    warm: Arc<tokio::sync::Mutex<Option<Warm>>>,
    stamps: AtomicU64,
}

/// What a usage read found (`probeCodexUsageLimits`): the limits and the account they are for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UsageReading {
    pub limits: Value,
    pub email: Option<String>,
    pub workspace_id: Option<String>,
    pub label: Option<String>,
}

type Use<T> = Box<dyn Fn(Arc<Opened>) -> BoxFuture<'static, Result<T, crate::Error>> + Send + Sync>;

impl Helper {
    pub fn new(
        cwd: PathBuf,
        version: String,
        skill_roots: Vec<PathBuf>,
        config_timeout: Duration,
    ) -> Self {
        Self {
            cwd,
            version,
            skill_roots,
            config_timeout,
            warm: Arc::default(),
            stamps: AtomicU64::new(0),
        }
    }

    /// Retires the warm app-server, as a sign-in change on disk does.
    pub async fn invalidate_all(&self) {
        self.warm.lock().await.take();
    }

    async fn client(&self, identity: &Identity) -> Result<Arc<Opened>, ProbeError> {
        let mut warm = self.warm.lock().await;
        if warm.as_ref().is_some_and(|warm| warm.identity != *identity) {
            warm.take();
        }
        let stamp = self.stamps.fetch_add(1, Ordering::SeqCst) + 1;
        let opened = match warm.as_mut() {
            Some(current) => {
                current.stamp = stamp;
                current.opened.clone()
            }
            None => {
                let args = launch::resolve_app_server_args(
                    &identity.binary_path,
                    identity.home_path.as_deref(),
                    &identity.launch_args,
                    &self.cwd,
                    &identity.environment,
                )
                .await;
                let opened = Arc::new(
                    probe::open(
                        Launch {
                            binary_path: identity.binary_path.clone(),
                            args,
                            home_path: identity.home_path.clone(),
                            cwd: self.cwd.clone(),
                            environment: identity.environment.clone(),
                            guard: None,
                            skill_roots: self.skill_roots.clone(),
                        },
                        &self.version,
                    )
                    .await?,
                );
                *warm = Some(Warm {
                    identity: identity.clone(),
                    opened: opened.clone(),
                    stamp,
                });
                opened
            }
        };
        let slot = Arc::downgrade(&self.warm);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE).await;
            if let Some(slot) = slot.upgrade() {
                let mut warm = slot.lock().await;
                if warm.as_ref().is_some_and(|warm| warm.stamp == stamp) {
                    warm.take();
                }
            }
        });
        Ok(opened)
    }

    /// Runs `work` on the warm app-server for `identity`; a failure retires it and tries once
    /// more on a new one.
    async fn with_client<T: Send + 'static>(
        &self,
        identity: &Identity,
        work: Use<T>,
    ) -> Result<T, crate::Error> {
        let mut last = None;
        for _ in 0..2 {
            let opened = match self.client(identity).await {
                Ok(opened) => opened,
                Err(ProbeError::Spawn) => {
                    last = Some(crate::Error::Spawn(std::io::Error::other("spawn")));
                    self.invalidate_all().await;
                    continue;
                }
                Err(ProbeError::Failed(_)) => {
                    last = Some(crate::Error::Closed);
                    self.invalidate_all().await;
                    continue;
                }
            };
            match work(opened).await {
                Ok(value) => return Ok(value),
                Err(error) => {
                    self.invalidate_all().await;
                    last = Some(error);
                }
            }
        }
        Err(last.unwrap_or(crate::Error::Closed))
    }

    /// `probeCodexUsageLimits`: the login's usage, or none while it is signed out, which the full
    /// check reports.
    pub fn usage(
        &self,
        identity: Identity,
        timeout: Duration,
    ) -> BoxFuture<'_, Option<UsageReading>> {
        Box::pin(async move {
            let checked_at = tern_server_wire::time::format_iso(jiff::Timestamp::now());
            let deadline = Instant::now() + timeout.saturating_sub(DISCOVERY_MARGIN);
            let stamp = checked_at.clone();
            let config_timeout = self.config_timeout;
            let work: Use<Option<UsageReading>> = Box::new(move |opened| {
                let checked_at = stamp.clone();
                Box::pin(
                    async move { read_usage(&opened, &checked_at, deadline, config_timeout).await },
                )
            });
            let read = tokio::time::timeout(timeout, self.with_client(&identity, work)).await;
            let failed = |message: String| UsageReading {
                limits: usage::unavailable(&checked_at, "probeFailed", Some(&message)),
                ..UsageReading::default()
            };
            match read {
                Err(_) => Some(failed(usage::ReadFailure::Other.message())),
                Ok(Err(error)) => Some(failed(usage::ReadFailure::of(&error).message())),
                Ok(Ok(reading)) => reading,
            }
        })
    }

    /// `makeCodexSkillsProbe`: a folder's skills, read again from disk.
    pub fn skills(
        &self,
        identity: Identity,
        cwd: String,
    ) -> BoxFuture<'_, Result<Vec<Value>, crate::Error>> {
        Box::pin(async move {
            let work: Use<Vec<Value>> = Box::new(move |opened| {
                let cwd = cwd.clone();
                Box::pin(async move {
                    let response = opened
                        .client()
                        .request("skills/list", json!({ "cwds": [cwd], "forceReload": true }))
                        .await?;
                    Ok(probe::parse_skills(&response, &cwd))
                })
            });
            self.with_client(&identity, work).await
        })
    }
}

async fn read_usage(
    opened: &Opened,
    checked_at: &str,
    deadline: Instant,
    config_timeout: Duration,
) -> Result<Option<UsageReading>, crate::Error> {
    let client = opened.client();
    let remaining = deadline
        .saturating_duration_since(Instant::now())
        .min(config_timeout);
    let (account, config) = tokio::join!(
        client.request("account/read", json!({})),
        tokio::time::timeout(
            remaining,
            client.request("config/read", json!({ "includeLayers": false }))
        ),
    );
    let account = account?;
    if account["account"].is_null() && account["requiresOpenaiAuth"] == true {
        return Ok(None);
    }
    let email = status::account_email(&account["account"]);
    let reading = |limits: Value| UsageReading {
        limits,
        email: email.clone(),
        ..UsageReading::default()
    };
    let Some(config) = config.ok().and_then(Result::ok) else {
        return Ok(Some(reading(usage::unavailable(
            checked_at,
            "probeFailed",
            Some("Codex did not answer the config request."),
        ))));
    };
    if !usage::spends_native_quota(&account, &config["config"]) {
        return Ok(Some(reading(usage::unavailable(
            checked_at,
            "unsupported",
            None,
        ))));
    }
    match probe::read_rate_limits(client, deadline).await {
        RateLimits::Failed(message) => Ok(Some(reading(usage::unavailable(
            checked_at,
            "probeFailed",
            Some(&message),
        )))),
        RateLimits::Read(response) => Ok(Some(UsageReading {
            limits: usage::limits(&response, checked_at),
            email: email.clone(),
            workspace_id: response["accountId"]
                .as_str()
                .map(str::trim)
                .filter(|workspace| !workspace.is_empty())
                .map(str::to_owned),
            label: status::account_label(
                &account["account"],
                response["rateLimits"]["planType"].as_str(),
            )
            .map(str::to_owned),
        })),
    }
}
