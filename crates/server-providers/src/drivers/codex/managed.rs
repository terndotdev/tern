//! An instance tern runs Codex for with a ChatGPT connection (`CodexManagedProvider.ts`): its
//! checks, a folder's skills and the launches of its processes, each with a token grant.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_codex::ManagedSpawn;
use tern_server_codex::provider::chatgpt::{self, Failure, Record};
use tern_server_codex::provider::managed::{Grant, Prepared, TokenGrant};
use tern_server_codex::provider::oauth::ChatGptAuth;
use tern_server_codex::provider::probe::{self, Discovery, Launch};
use tern_server_codex::provider::settings::{HomeLayout, Mode, Settings};
use tern_server_codex::provider::status::{self, CheckInput, Identity};
use tern_server_codex::provider::{launch, models};
use tern_server_provider::custom_skills;

use super::{Initialized, Shared};
use crate::auth::AuthFlow;
use crate::auth::flow::Stop;

const PROBE_TIMEOUT_MS: u64 = 20_000;
const SET_UP: &str = "Set up Codex to get started.";
const SIGN_IN: &str = "Sign in with ChatGPT to use Codex.";
const SHARING_OFF: &str = "Signed in with ChatGPT, but token sharing is disabled. Sign in again and enable token sharing, or use another provider.";
const CHECK_FAILED: &str =
    "Could not check Codex right now. Retry, or reconnect in provider settings.";
const CONNECTION_CHANGED: &str = "The ChatGPT connection changed while checking Codex. Retry.";

pub(super) struct Managed {
    pub(super) id: String,
    pub(super) identity: Identity,
    pub(super) enabled: bool,
    pub(super) settings: Settings,
    /// The instance's variables over the server's.
    pub(super) environment: HashMap<String, String>,
    pub(super) layout: HomeLayout,
    pub(super) oauth: Arc<ChatGptAuth>,
    /// Its sign-in, which admits what runs on the connection.
    pub(super) flow: Arc<AuthFlow>,
    pub(super) shared: Arc<Shared>,
    pub(super) initialized: Arc<Initialized>,
    /// Each session process's grant, by the lease id its adapter gave.
    pub(super) leases: Mutex<Leases>,
    pub(super) selection: tokio::sync::Mutex<u64>,
}

#[derive(Default)]
pub(super) struct Leases {
    live: HashMap<String, Grant>,
    /// Launches being prepared.
    pending: HashSet<String>,
    /// Leases released before their launch was ready, so the launch is dropped.
    ended: HashSet<String>,
}

fn now() -> String {
    tern_server_wire::time::format_iso(jiff::Timestamp::now())
}

/// For work a sign-in change needs not stop: its token requests fail once the profile changed.
fn nothing_to_stop() -> Stop {
    Arc::new(|| Box::pin(async {}))
}

/// The usage a managed row shows: ChatGPT's own page.
pub(super) fn usage_limits(checked_at: &str) -> Value {
    json!({
        "checkedAt": checked_at,
        "windows": [],
        "unavailable": {
            "reason": "unsupported",
            "message": "ChatGPT tracks subscription usage across connected apps. Open Usage settings with the account you connected to Codex.",
        },
        "externalUsage": { "label": "ChatGPT usage", "url": "https://chatgpt.com/#settings/Usage" },
    })
}

/// A lease id the adapter makes (`codex-<n>`).
fn valid_lease(lease: &str) -> bool {
    lease.strip_prefix("codex-").is_some_and(|number| {
        number.starts_with(|c: char| ('1'..='9').contains(&c))
            && number.bytes().all(|byte| byte.is_ascii_digit())
    })
}

impl Managed {
    fn runtime_paths(&self) -> Value {
        json!({
            "homePath": self.layout.shared.display().to_string(),
            "shadowHomePath": (self.layout.mode == Mode::AuthOverlay)
                .then(|| self.layout.account_home().display().to_string()),
        })
    }

    /// The row before the first check, and the base of every other.
    pub(super) fn pending(&self, checked_at: &str) -> Value {
        let mut draft = status::pending(self.enabled, &[], checked_at);
        draft["models"] = json!([]);
        draft["setup"] = json!({ "canAuthenticate": true, "canInstall": true });
        draft["runtimePaths"] = self.runtime_paths();
        self.identity.stamp(draft)
    }

    /// What the row says of the saved connection, when a check cannot use it.
    fn auth_of(record: Option<&Record>) -> Value {
        let shared = record.filter(|record| record.shares_tokens());
        let mut auth = json!({
            "status": if shared.is_some() { "authenticated" } else { "unauthenticated" },
            "label": "ChatGPT",
        });
        if let Some(record) = shared {
            auth["subscriptionSharing"] = json!(true);
            auth["profileId"] = json!(record.client_id);
        }
        if let Some(email) = record.and_then(Record::email) {
            auth["email"] = json!(email);
        }
        auth
    }

    /// Admits work on the current sign-in (`withAccess`): refused while it changes, and stopped
    /// with `stop` when it next does.
    fn admit(&self, stop: Stop) -> Result<Box<dyn Send>, Failure> {
        self.flow
            .access(stop)
            .map(|access| Box::new(access) as Box<dyn Send>)
            .map_err(|error| Failure::new("session", &error.detail))
    }

    /// What stops a session's app-server when the sign-in changes: the adapter's processes of
    /// this instance.
    fn session_stop(self: &Arc<Self>) -> Stop {
        let managed = Arc::downgrade(self);
        let id = self.id.clone();
        Arc::new(move || {
            let stop = managed.upgrade().and_then(|instance| {
                instance.revoke();
                instance.shared.stop_processes.get().cloned()
            });
            let id = id.clone();
            Box::pin(async move {
                if let Some(stop) = stop {
                    stop(id).await;
                }
            })
        })
    }

    /// `runtime.resolve` under the sign-in's admission, which the grant holds; `stop` is what a
    /// sign-in change stops.
    async fn prepare(&self, stop: Stop) -> Result<Prepared, Failure> {
        let admission = self.admit(stop)?;
        self.initialized
            .runtime
            .prepare(
                &self.id,
                &self.settings,
                &self.environment,
                &self.initialized.installs,
                Box::pin(self.oauth.access(None)),
                admission,
            )
            .await
    }

    /// The token the broker hands a process made for `profile_key`.
    pub(super) async fn token(&self, grant: TokenGrant) -> Result<String, Failure> {
        let _admitted = self.admit(nothing_to_stop())?;
        self.oauth.grant_token(grant).await
    }

    pub(super) fn revoke(&self) {
        let bindings: Vec<_> = self
            .leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .live
            .values()
            .map(|g| g.binding.clone())
            .collect();
        for binding in bindings {
            binding.revoke();
        }
    }

    pub(super) async fn select(
        self: &Arc<Self>,
        client: &str,
        snapshot: Arc<crate::snapshot::ManagedSnapshot>,
    ) -> Result<(), Failure> {
        let changed = || Failure::new("select", CONNECTION_CHANGED);
        if !self.enabled || self.flow.is_changing() {
            return Err(changed());
        }
        let admission = self.flow.access(nothing_to_stop()).map_err(|_| changed())?;
        let generation = *self.selection.lock().await;
        let candidate = match self
            .oauth
            .candidate(client, &self.shared.services.models_url)
            .await
        {
            Ok(candidate) => candidate,
            Err(error) => {
                // Renewal may have invalidated this registration.
                self.flow.refresh_methods().await;
                return Err(error);
            }
        };
        let (client, email) = candidate.identity();
        let mut auth = json!({"status":"authenticated","type":"chatgpt","label":"ChatGPT","subscriptionSharing":true,"profileId":client});
        if let Some(email) = email {
            auth["email"] = json!(email);
        }
        // Once local storage starts, finish publication even if the
        // requesting socket goes away. No network work under these locks.
        let this = self.clone();
        tokio::spawn(async move {
            {
                let mut active = this.selection.lock().await;
                let _idle = this.flow.idle_guard(&admission).ok_or_else(changed)?;
                if *active != generation {
                    return Err(changed());
                }
                if !this.oauth.activate(candidate).await? {
                    return Ok(());
                }
                *active = active.wrapping_add(1);
                for grant in this
                    .leases
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .live
                    .values()
                {
                    grant.binding.retire();
                }
                snapshot.selected_account(auth);
            }
            this.flow.refresh_methods().await;
            tokio::spawn(async move {
                snapshot.refresh().await;
            });
            Ok(())
        })
        .await
        .map_err(|_| changed())?
    }

    pub(super) async fn run_check(self: Arc<Self>) -> Value {
        let checked_at = now();
        let base = self.pending(&checked_at);
        if !self.enabled {
            return base;
        }
        let with = |mut row: Value, fields: Value| {
            for (key, value) in fields.as_object().into_iter().flatten() {
                row[key] = value.clone();
            }
            row
        };
        let executable = match self.initialized.installs.resolve().await {
            Ok((executable, _)) => executable,
            Err(_) => {
                return with(
                    base,
                    json!({ "installed": false, "models": [], "message": SET_UP,
                            "auth": { "status": "unauthenticated" } }),
                );
            }
        };
        let saved = self.oauth.store().read().await.ok().flatten();
        let Some(saved) = saved else {
            return with(
                base,
                json!({ "installed": true, "version": executable.version, "models": [],
                        "message": SIGN_IN, "auth": { "status": "unauthenticated" } }),
            );
        };
        if !saved.shares_tokens() {
            return with(
                base,
                json!({ "installed": true, "version": executable.version, "models": [],
                        "message": SHARING_OFF, "auth": Self::auth_of(Some(&saved)) }),
            );
        }
        let mut managed_auth = json!({
            "subscriptionSharing": true, "profileId": saved.client_id,
            "status": "authenticated", "type": "chatgpt", "label": "ChatGPT",
        });
        if let Some(email) = saved.email() {
            managed_auth["email"] = json!(email);
        }
        match self.checked(&saved, &managed_auth, &checked_at).await {
            Ok(mut draft) => {
                if draft["version"].is_null() {
                    draft["version"] = json!(executable.version);
                }
                draft["auth"] = managed_auth;
                draft["usageLimits"] = usage_limits(&checked_at);
                for model in draft["models"].as_array_mut().into_iter().flatten() {
                    if let Some(descriptors) =
                        model["capabilities"]["optionDescriptors"].as_array_mut()
                    {
                        descriptors.retain(|descriptor| descriptor["id"] != "serviceTier");
                    }
                }
                if let Some(commands) = draft["slashCommands"].as_array_mut() {
                    commands.retain(|command| command["name"] != "feedback");
                }
                draft["setup"] = json!({ "canAuthenticate": true, "canInstall": true });
                draft["runtimePaths"] = self.runtime_paths();
                self.identity.stamp(draft)
            }
            Err(failure) => {
                tracing::debug!(instance_id = %self.id, detail = %failure, "a managed Codex check failed");
                let current = self.oauth.store().read().await.ok().flatten();
                let mut fields = json!({
                    "installed": true, "version": executable.version, "models": [],
                    "auth": Self::auth_of(current.as_ref()), "message": CHECK_FAILED,
                });
                if current.as_ref().is_some_and(Record::shares_tokens) {
                    fields["usageLimits"] = usage_limits(&checked_at);
                }
                with(base, fields)
            }
        }
    }

    /// The check's probe on the managed launch, then the account's ChatGPT catalog.
    async fn checked(
        &self,
        saved: &Record,
        managed_auth: &Value,
        checked_at: &str,
    ) -> Result<Value, Failure> {
        // A sign-in change makes the probe's token requests fail on their own: their profile
        // no longer matches.
        let prepared = self.prepare(nothing_to_stop()).await?;
        let revision = prepared.profile_key.clone();
        let environment = launch::probe_environment(&prepared.environment);
        let timeout = launch::probe_timeout(PROBE_TIMEOUT_MS, &environment);
        let outcome = probe::run(
            Launch {
                binary_path: prepared.command.clone(),
                args: prepared.args.clone(),
                home_path: Some(prepared.home.display().to_string()),
                cwd: self.shared.services.cwd.clone(),
                environment,
                // The token grant lasts as long as the probe's process.
                guard: Some(Box::new(prepared.grant)),
                skill_roots: custom_skills::extra_roots(&self.initialized.host.state_dir),
            },
            Discovery {
                timeout,
                config_timeout: self.shared.services.waits.config,
                skip_native_usage: true,
            },
            &self.initialized.host.server_version,
        )
        .await;
        let mut draft = status::check(
            &CheckInput {
                enabled: true,
                checked_at,
                binary_path: &prepared.command,
                custom_models: &[],
                codex_home: None,
                managed_auth: Some(managed_auth),
            },
            outcome,
        );
        let credentials = self.oauth.access(None).await?;
        // Another sign-in may have replaced the profile while the probe ran: never show that
        // account's catalog under this launch's profile.
        if credentials.profile_key() != revision || saved.profile_key() != revision {
            return Err(Failure::new("models", CONNECTION_CHANGED));
        }
        let catalog = chatgpt::fetch_catalog(
            self.shared.services.models_url.clone(),
            credentials.access_token.clone(),
        )
        .await
        .map_err(|detail| Failure::new("models", &detail))?;
        let native = draft["models"].as_array().cloned().unwrap_or_default();
        let listed = models::chatgpt_models(&catalog, &native).ok_or_else(|| {
            Failure::new(
                "models",
                "ChatGPT returned a model catalog tern cannot read.",
            )
        })?;
        draft["models"] = Value::Array(listed);
        Ok(draft)
    }

    /// `codex.prepareManagedLaunch` for a session's process under `lease`.
    pub(super) fn launch(
        self: &Arc<Self>,
        lease: String,
    ) -> BoxFuture<'static, Result<ManagedSpawn, String>> {
        let this = self.clone();
        Box::pin(async move {
            {
                let mut leases = this.leases.lock().unwrap_or_else(PoisonError::into_inner);
                if !valid_lease(&lease)
                    || leases.live.contains_key(&lease)
                    || !leases.pending.insert(lease.clone())
                {
                    return Err("Invalid managed Codex lease.".to_owned());
                }
            }
            this.shared.own_lease(&lease, &this.id);
            let generation = *this.selection.lock().await;
            let prepared = this.prepare(this.session_stop()).await;
            let active = this.selection.lock().await;
            let mut leases = this.leases.lock().unwrap_or_else(PoisonError::into_inner);
            leases.pending.remove(&lease);
            let ended = leases.ended.remove(&lease);
            let prepared = match prepared {
                Ok(prepared) if !ended && generation == *active && !this.flow.is_changing() => {
                    prepared
                }
                Ok(_) => {
                    drop(leases);
                    this.shared.disown_lease(&lease);
                    return Err("The managed Codex lease ended.".to_owned());
                }
                Err(failure) => {
                    drop(leases);
                    this.shared.disown_lease(&lease);
                    return Err(failure.detail);
                }
            };
            let spawn = ManagedSpawn {
                binding: prepared.grant.binding.clone(),
                command: prepared.command,
                args: prepared.args,
                home: prepared.home.display().to_string(),
            };
            leases.live.insert(lease, prepared.grant);
            Ok(spawn)
        })
    }

    /// `codex.releaseManagedRuntime`: the process under `lease` stopped.
    pub(super) fn release(&self, lease: &str) {
        let mut leases = self.leases.lock().unwrap_or_else(PoisonError::into_inner);
        if leases.live.remove(lease).is_none() && leases.pending.contains(lease) {
            leases.ended.insert(lease.to_owned());
        }
    }

    /// `snapshotForCwd`: `cwd`'s skills on a fresh managed app-server. A signed-out instance has
    /// none to show, so its row stands.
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
            let prepared = match this.prepare(nothing_to_stop()).await {
                Ok(prepared) => prepared,
                Err(_) if row["auth"]["status"] == "unauthenticated" => return Ok(row),
                Err(_) => return Err(failed()),
            };
            let opened = probe::open(
                Launch {
                    binary_path: prepared.command,
                    args: prepared.args,
                    home_path: Some(prepared.home.display().to_string()),
                    cwd: this.shared.services.cwd.clone(),
                    environment: launch::probe_environment(&prepared.environment),
                    guard: Some(Box::new(prepared.grant)),
                    skill_roots: custom_skills::extra_roots(&this.initialized.host.state_dir),
                },
                &this.initialized.host.server_version,
            )
            .await
            .map_err(|_| failed())?;
            let response = opened
                .client()
                .request("skills/list", json!({ "cwds": [cwd] }))
                .await
                .map_err(|_| failed())?;
            let mut row = row;
            row["skills"] = Value::Array(probe::parse_skills(&response, &cwd));
            Ok(row)
        })
    }

    /// What a managed text generation runs with (`resolveRuntime` in the managed
    /// `CodexTextGeneration`), and the grant its process holds.
    pub(super) async fn text_runtime(&self) -> Result<Prepared, Failure> {
        self.prepare(nothing_to_stop()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_is_one_the_adapter_makes() {
        assert!(valid_lease("codex-1"));
        assert!(valid_lease("codex-120"));
        assert!(!valid_lease("codex-0"));
        assert!(!valid_lease("codex-"));
        assert!(!valid_lease("codex-1a"));
        assert!(!valid_lease("claude-1"));
    }
}
