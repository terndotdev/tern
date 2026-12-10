//! An instance on a Codex the user installed and signed in to (`CodexDriver.create`): its
//! checks, usage reads, a folder's skills and its sessions' launch.

use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_codex::ExistingSpawn;
use tern_server_codex::provider::helper::{Helper, Identity as HelperIdentity};
use tern_server_codex::provider::launch::{self, Existing as Resolved};
use tern_server_codex::provider::probe::{self, Discovery, Launch};
use tern_server_codex::provider::status::{self, CheckInput, Identity};

use super::catalog;
use crate::driver::Host;
use crate::snapshot::{Check, UsageProbe};

/// How long a check or a usage read may take (`CODEX_AUTH_PROBE_TIMEOUT_MS`).
const PROBE_TIMEOUT_MS: u64 = 20_000;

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
            },
            Discovery {
                timeout: self.timeout(),
                skip_native_usage: false,
            },
            &self.host.server_version,
        )
        .await;
        let home_dir = self
            .resolved
            .environment
            .get("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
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
            reading.map_or_else(UsageProbe::default, |reading| UsageProbe {
                limits: Some(reading.limits),
                email: reading.email,
                workspace_id: reading.workspace_id,
                label: reading.label,
            })
        })
    }
}
