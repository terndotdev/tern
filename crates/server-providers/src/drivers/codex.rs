//! The Codex driver (`Drivers/CodexDriver.ts`): an instance on the user's own Codex (existing).
//! What Codex itself is asked and how the rows read is in `tern_server_codex::provider`; this
//! module puts it on the registry's traits.
//!
//! Beside the registry's own calls, an instance serves what Codex sessions and text generation
//! ask of it, through [`CodexInstance`]: an existing launch, the usage a session reads, a
//! folder's skills, and a text generation's launch.

pub mod catalog;
mod existing;
mod hooks;
mod text;

pub use hooks::{AdapterHooks, adapter_hooks};

use std::any::Any;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;
use serde_json::{Value, json};
use tern_server_codex::ExistingSpawn;
use tern_server_codex::provider::helper::Helper;
use tern_server_codex::provider::launch::{self, Existing as Resolved};
use tern_server_codex::provider::settings::{HomeLayout, Settings};
use tern_server_codex::provider::status::Identity;

use crate::driver::{CreateInput, Driver, Host, Instance, Metadata};
use crate::snapshot::ManagedSnapshot;
use crate::usage_limits::Report;

const KIND: &str = "codex";

/// What the Codex driver needs of the server besides the registry's host.
pub struct Services {
    /// The server's working directory, where checks run.
    pub cwd: PathBuf,
}

/// What every Codex instance shares.
pub(crate) struct Shared {
    services: Services,
    host: OnceLock<Arc<Host>>,
}

impl Shared {
    /// Keeps the registry's host for what asks outside a create (the adapter's refusal).
    fn init(&self, host: &Arc<Host>) {
        let _ = self.host.set(host.clone());
    }
}

pub struct CodexDriver {
    shared: Arc<Shared>,
}

impl CodexDriver {
    pub fn new(services: Services) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                services,
                host: OnceLock::new(),
            }),
        })
    }
}

/// A live Codex instance.
pub struct CodexInstance {
    snapshot: Arc<ManagedSnapshot>,
    existing: Arc<existing::Existing>,
}

/// The Codex instance behind a registry instance, if it is one.
pub fn codex_instance(instance: &Arc<dyn Instance>) -> Option<&CodexInstance> {
    instance.as_any().downcast_ref::<CodexInstance>()
}

/// What a text generation runs: the prepared request, and what its process holds while it runs.
pub struct TextLaunch {
    pub prepared: Value,
    pub guard: Option<Box<dyn Send>>,
}

impl CodexInstance {
    /// `codex.prepareExistingLaunch`: an existing instance's app-server command.
    pub fn prepare_existing(&self) -> BoxFuture<'static, Result<ExistingSpawn, String>> {
        self.existing.launch()
    }

    /// The usage and sign-in a session read on its own app-server (`apply_codex_patch` in
    /// `tern-server`): `{usageLimits?, auth?}`.
    pub fn account_patch(&self, patch: &Value) {
        self.snapshot.modify(|row| apply_account_patch(row, patch));
    }

    /// The windows a session's usage notification changed (`onUsageLimits`), merged window by
    /// window as upstream does.
    pub fn usage_update(&self, windows: Vec<Value>, checked_at: String) {
        self.snapshot.apply_usage_limits(&Report {
            windows,
            checked_at,
            auth_label: None,
            complete: false,
        });
    }

    /// `snapshotForCwd`: the row with `cwd`'s skills.
    pub fn snapshot_for_cwd(&self, cwd: &str) -> BoxFuture<'static, Result<Value, String>> {
        self.existing.skills(self.snapshot.get(), cwd.to_owned())
    }

    /// `textGeneration.prepare` for Codex: the launch of a text generation for `selection`
    /// (`{instanceId, model, options?}`), with the model the row lists for it.
    pub fn text_generation(
        &self,
        selection: &Value,
    ) -> BoxFuture<'static, Result<TextLaunch, String>> {
        let models = self.snapshot.get()["models"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let resolved = &self.existing.resolved;
        let launch_args = resolved.resolved_launch_args();
        let (mcp_list_args, exec_args) = text::existing_args(&launch_args);
        let env = launch::process_environment(&resolved.environment, resolved.home_path.as_deref());
        let prepared = text::prepared(
            selection,
            &models,
            &resolved.settings.custom_models,
            text::Parts {
                binary: &resolved.binary_path,
                env,
                mcp_list_args,
                exec_args,
            },
        );
        Box::pin(async move {
            Ok(TextLaunch {
                prepared,
                guard: None,
            })
        })
    }
}

/// `apply_codex_patch`: a session's live reading of its row's usage and sign-in. Reset credits
/// a notification leaves out stay; the sign-in keeps what a check found when it is the same
/// login.
fn apply_account_patch(row: &mut Value, patch: &Value) -> bool {
    if row["auth"]["subscriptionSharing"] == true {
        return false;
    }
    let mut changed = false;
    if let Some(limits) = patch
        .get("usageLimits")
        .filter(|limits| *limits != &row["usageLimits"])
    {
        let mut next = limits.clone();
        if next.get("resetCredits").is_none()
            && let Some(credits) = row["usageLimits"].get("resetCredits")
        {
            next["resetCredits"] = credits.clone();
        }
        row["usageLimits"] = next;
        changed = true;
    }
    if let Some(auth) = patch.get("auth") {
        let mut next = auth.clone();
        let same_login = ["status", "type", "email"]
            .iter()
            .all(|key| row["auth"][key] == next[key]);
        if same_login {
            for key in [
                "label",
                "canLogout",
                "action",
                "profileId",
                "workspaceId",
                "endpoint",
            ] {
                if let Some(value) = row["auth"].get(key) {
                    next[key] = value.clone();
                }
            }
        }
        if row["auth"] != next {
            row["auth"] = next;
            changed = true;
        }
    }
    changed
}

impl Instance for CodexInstance {
    fn snapshot(&self) -> &Arc<ManagedSnapshot> {
        &self.snapshot
    }

    fn invalidate_caches(&self) -> BoxFuture<'static, ()> {
        let existing = self.existing.clone();
        Box::pin(async move { existing.helper.invalidate_all().await })
    }

    fn close(&self) {
        let existing = self.existing.clone();
        tokio::spawn(async move { existing.helper.invalidate_all().await });
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Said of a managed instance until tern can install Codex and sign in to ChatGPT itself.
const MANAGED_UNAVAILABLE: &str =
    "Managed Codex instances are not available in this version of tern yet.";

impl Driver for CodexDriver {
    fn kind(&self) -> &'static str {
        KIND
    }

    fn metadata(&self) -> Metadata {
        Metadata {
            display_name: "Codex",
            snapshot_omits_display_name: false,
            has_default_instance: true,
            enabled_by_default: true,
        }
    }

    fn check_config(&self, config: &Value) -> Result<(), String> {
        Settings::decode(config).map(|_| ())
    }

    fn create(&self, input: CreateInput) -> BoxFuture<'static, Result<Arc<dyn Instance>, String>> {
        let shared = self.shared.clone();
        Box::pin(async move {
            shared.init(&input.host);
            let settings = Settings::decode(&input.config)?;
            if settings.managed {
                return Err(MANAGED_UNAVAILABLE.into());
            }
            let host = input.host.clone();
            let cwd = shared.services.cwd.clone();
            let host_environment = (host.environment)();
            let identity = |layout: &HomeLayout| Identity {
                instance_id: input.instance_id.clone(),
                display_name: input.display_name.clone(),
                accent_color: input.accent_color.clone(),
                continuation_key: layout.continuation_key.clone(),
            };
            let entry = json!({ "config": input.config, "environment": input.environment });
            let resolved = Resolved::resolve(&entry, &host_environment, &cwd)?;
            tern_server_codex::provider::home::materialize(&resolved.layout).await?;
            let existing = Arc::new(existing::Existing {
                identity: identity(&resolved.layout),
                enabled: input.enabled,
                resolved,
                helper: Helper::new(cwd.clone(), host.server_version.clone()),
                host: host.clone(),
                cwd,
            });
            let snapshot = ManagedSnapshot::new(
                &input.instance_id,
                Arc::new(existing::ExistingCheck(existing.clone())),
                host,
            );
            Ok(Arc::new(CodexInstance { snapshot, existing }) as Arc<dyn Instance>)
        })
    }
}

#[cfg(test)]
mod tests;
