//! An instance on a Codex the user installed and signed in to (`CodexDriver.create`): its
//! checks, usage reads, a folder's skills and its sessions' launch.

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_codex::ExistingSpawn;
use tern_server_codex::provider::helper::{Helper, Identity as HelperIdentity};
use tern_server_codex::provider::launch::{self, Existing as Resolved};
use tern_server_codex::provider::probe::{self, Discovery, Launch};
use tern_server_codex::provider::status::{self, CheckInput, Identity};
use tern_server_paths::programs;
use tern_server_provider::custom_skills;

use super::{catalog, reset};
use crate::driver::Host;
use crate::snapshot::{Check, ManagedSnapshot, UsageProbe};

/// How long a check or a usage read may take (`CODEX_AUTH_PROBE_TIMEOUT_MS`).
const PROBE_TIMEOUT_MS: u64 = 20_000;
/// How long a redemption may take, so a hung app-server does not hold the account.
const RESET_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
/// How long `auth.json`'s writes have to settle before the row is checked again.
const LOGIN_SETTLE: std::time::Duration = std::time::Duration::from_millis(250);

pub(super) struct Existing {
    pub(super) identity: Identity,
    pub(super) enabled: bool,
    pub(super) resolved: Resolved,
    pub(super) host: Arc<Host>,
    pub(super) cwd: PathBuf,
    pub(super) helper: Helper,
}

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

impl Existing {
    fn probe_environment(&self) -> std::collections::HashMap<String, String> {
        launch::probe_environment(&self.resolved.environment)
    }

    fn timeout(&self) -> std::time::Duration {
        launch::probe_timeout(PROBE_TIMEOUT_MS, &self.probe_environment())
    }

    /// The warm app-server's launch.
    fn helper_identity(&self) -> HelperIdentity {
        let environment = self.probe_environment();
        HelperIdentity {
            binary_path: self.resolved.binary_path.clone(),
            home_path: self.resolved.home_path.clone(),
            launch_args: launch::resolve_launch_args(&self.resolved.launch_args, &environment),
            environment,
        }
    }

    /// The row with the manifest's catalog and the instance's identity.
    fn publish(&self, mut draft: Value) -> Value {
        catalog::apply(&mut draft, self.host.manifest.catalog("codex").as_ref());
        self.identity.stamp(draft)
    }

    async fn run_check(self: Arc<Self>) -> Value {
        self.host.manifest.refresh_in_background();
        let checked_at = now();
        let settings = &self.resolved.settings;
        if !self.enabled {
            return self.publish(status::pending(false, &settings.custom_models, &checked_at));
        }
        let environment = self.probe_environment();
        let launch_args = launch::resolve_launch_args(&self.resolved.launch_args, &environment);
        let args = launch::resolve_app_server_args(
            &self.resolved.binary_path,
            self.resolved.home_path.as_deref(),
            &launch_args,
            &self.cwd,
            &environment,
        )
        .await;
        let outcome = probe::run(
            Launch {
                binary_path: self.resolved.binary_path.clone(),
                args,
                home_path: self.resolved.home_path.clone(),
                cwd: self.cwd.clone(),
                environment,
                guard: None,
                skill_roots: custom_skills::extra_roots(&self.host.state_dir),
            },
            Discovery {
                timeout: self.timeout(),
                config_timeout: self.helper.config_timeout,
                skip_native_usage: false,
            },
            &self.host.server_version,
        )
        .await;
        let home_dir =
            PathBuf::from(programs::home(&self.resolved.environment).unwrap_or_default());
        let codex_home = self.resolved.home_path.as_deref().map(|home| {
            tern_server_provider::instance_environment::expand_home_path(home, &home_dir)
        });
        let draft = status::check(
            &CheckInput {
                enabled: true,
                checked_at: &checked_at,
                binary_path: &self.resolved.binary_path,
                custom_models: &settings.custom_models,
                codex_home: codex_home.as_deref(),
                managed_auth: None,
            },
            outcome,
        );
        self.publish(draft)
    }

    /// `codex.prepareExistingLaunch`.
    pub(super) fn launch(self: &Arc<Self>) -> BoxFuture<'static, Result<ExistingSpawn, String>> {
        let this = self.clone();
        Box::pin(async move {
            this.resolved.spawn(&this.cwd).await.map_err(|detail| {
                tracing::warn!(%detail, "could not prepare a Codex launch");
                launch::EXISTING_LAUNCH_FAILED.to_owned()
            })
        })
    }

    /// The folder of the login's `auth.json`, which instances on the same login share.
    fn account_home(&self) -> PathBuf {
        let layout = &self.resolved.layout;
        layout
            .effective
            .clone()
            .unwrap_or_else(|| layout.shared.clone())
    }

    /// `consumeResetCredit`: redeems a banked reset on a fresh app-server, then checks the row
    /// until it shows the new limits. Answers `{outcome}`.
    pub(super) fn consume_reset_credit(
        self: &Arc<Self>,
        snapshot: Arc<ManagedSnapshot>,
    ) -> BoxFuture<'static, Result<Value, String>> {
        let this = self.clone();
        Box::pin(async move {
            if !this.enabled {
                return Err("This provider is disabled.".to_owned());
            }
            let account = this.account_home().display().to_string();
            let consumer = this.clone();
            let outcome = reset::redeem(&account, move |key| {
                Box::pin(async move {
                    tokio::time::timeout(RESET_TIMEOUT, consumer.consume(key))
                        .await
                        .ok()
                        .flatten()
                        .ok_or(())
                })
            })
            .await
            .map_err(|()| "Codex could not redeem the reset credit.".to_owned())?;
            if !reset::confirmed(&outcome, &snapshot).await {
                return Err(
                    "The reset was applied, but Codex could not confirm the new limits. Refresh to check."
                        .to_owned(),
                );
            }
            Ok(json!({ "outcome": outcome }))
        })
    }

    /// One redemption with `idempotency_key`, on an app-server of its own.
    async fn consume(&self, idempotency_key: String) -> Option<String> {
        let environment = self.probe_environment();
        let launch_args = launch::resolve_launch_args(&self.resolved.launch_args, &environment);
        let args = launch::resolve_app_server_args(
            &self.resolved.binary_path,
            self.resolved.home_path.as_deref(),
            &launch_args,
            &self.cwd,
            &environment,
        )
        .await;
        let opened = probe::open(
            Launch {
                binary_path: self.resolved.binary_path.clone(),
                args,
                home_path: self.resolved.home_path.clone(),
                cwd: self.cwd.clone(),
                environment,
                guard: None,
                skill_roots: Vec::new(),
            },
            &self.host.server_version,
        )
        .await
        .ok()?;
        let response = opened
            .client()
            .request(
                "account/rateLimitResetCredit/consume",
                json!({ "idempotencyKey": idempotency_key }),
            )
            .await
            .ok()?;
        response["outcome"].as_str().map(str::to_owned)
    }

    /// `codex login` and `codex logout` rewrite `auth.json` outside tern: the warm app-servers
    /// are let go and the row checked again, a moment after the writes settle. A folder that
    /// does not exist is not watched.
    pub(super) fn watch_login(
        self: &Arc<Self>,
        snapshot: &Arc<ManagedSnapshot>,
    ) -> Option<notify::RecommendedWatcher> {
        use notify::Watcher;
        if !self.enabled {
            return None;
        }
        let folder = self.account_home();
        let (sender, mut events) = tokio::sync::mpsc::unbounded_channel();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event
                    && event
                        .paths
                        .iter()
                        .any(|path| path.file_name().is_some_and(|name| name == "auth.json"))
                {
                    let _ = sender.send(());
                }
            })
            .ok()?;
        watcher
            .watch(&folder, notify::RecursiveMode::NonRecursive)
            .ok()?;
        let (existing, snapshot) = (Arc::downgrade(self), Arc::downgrade(snapshot));
        tokio::spawn(async move {
            while events.recv().await.is_some() {
                while let Ok(Some(())) = tokio::time::timeout(LOGIN_SETTLE, events.recv()).await {}
                let (Some(existing), Some(snapshot)) = (existing.upgrade(), snapshot.upgrade())
                else {
                    return;
                };
                existing.helper.invalidate_all().await;
                snapshot.refresh().await;
            }
        });
        Some(watcher)
    }

    /// `snapshotForCwd`: the machine row with `cwd`'s skills, read again from disk.
    pub(super) fn skills(
        self: &Arc<Self>,
        row: Value,
        cwd: String,
    ) -> BoxFuture<'static, Result<Value, String>> {
        let this = self.clone();
        Box::pin(async move {
            if !this.enabled {
                return Ok(row);
            }
            let failed = || format!("Failed to probe Codex skills for '{cwd}'");
            let skills = tokio::time::timeout(
                this.timeout(),
                this.helper.skills(this.helper_identity(), cwd.clone()),
            )
            .await
            .map_err(|_| failed())?
            .map_err(|_| failed())?;
            let mut row = row;
            row["skills"] = Value::Array(skills);
            Ok(row)
        })
    }
}

/// The checks of an existing instance.
pub(super) struct ExistingCheck(pub(super) Arc<Existing>);

impl Check for ExistingCheck {
    fn initial(&self) -> Value {
        let existing = &self.0;
        existing.publish(status::pending(
            existing.enabled,
            &existing.resolved.settings.custom_models,
            &now(),
        ))
    }

    fn check(&self, _defer_failure: bool) -> BoxFuture<'static, Value> {
        Box::pin(self.0.clone().run_check())
    }

    fn checks_usage(&self) -> bool {
        true
    }

    fn check_usage(&self) -> BoxFuture<'static, UsageProbe> {
        let existing = self.0.clone();
        Box::pin(async move {
            if !existing.enabled {
                return UsageProbe::default();
            }
            let reading = existing
                .helper
                .usage(existing.helper_identity(), existing.timeout())
                .await;
            reading.map_or_else(UsageProbe::default, |mut reading| {
                if reading.email.is_some() {
                    reading.limits["accountVerified"] = json!(true);
                }
                UsageProbe {
                    limits: Some(reading.limits),
                    email: reading.email,
                    workspace_id: reading.workspace_id,
                    label: reading.label,
                }
            })
        })
    }
}
