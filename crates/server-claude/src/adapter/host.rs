//! What the server lends the adapter.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use serde_json::Value;
use tern_server_provider::mcp_sessions::McpSessions;

use crate::homes::Homes;
use crate::model::ModelCatalog;
use crate::pipe::ClaudeSdk;
use crate::usage::limits::ScopedLimitNames;

/// What the server lends the Claude adapter. `tern-server` builds it from its own state, so this
/// crate stays free of it.
pub trait ClaudeHost: Send + Sync {
    /// A provider instance's settings entry (`providerInstances[id]`, secrets materialized), read
    /// when a session opens.
    fn instance(&self, instance_id: &str) -> Option<Value>;

    /// The environment the server's agents start from (tern-server's, with what the login shell sets).
    fn environment(&self) -> HashMap<String, String>;

    /// The Claude agent SDK, run by the Node program `bridge/src/claude`.
    fn sdk(&self) -> Arc<dyn ClaudeSdk>;

    /// What runs in each Claude home, which the provider registry's probes share.
    fn homes(&self) -> Arc<Homes>;

    /// The threads' MCP sessions.
    fn mcp(&self) -> Arc<dyn McpSessions>;

    /// The instance's model catalog, its custom models included, as last read. The provider
    /// registry keeps it until step 18o.
    fn model_catalog(&self, instance_id: &str) -> ModelCatalog;

    /// `loadModelCatalog`: reads the instance's catalog again, as a session opening, a turn and
    /// a steer do, so a downloaded model manifest applies without a release. A catalog that
    /// cannot be read leaves the last one.
    fn reload_model_catalog(&self, _instance_id: &str) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    /// `onUsageLimits`: the limits a `rate_limit_event` reported (`ProviderUsageLimitsReport`),
    /// for the instance's provider snapshot.
    fn usage_limits(&self, _instance_id: &str, _report: Value) {}

    /// The model-scoped weekly allowance the instance's last usage read named, so a streamed
    /// update of that bucket targets the same row (`scopedLimitNames`, which the provider
    /// registry records).
    fn scoped_limit_names(&self, _instance_id: &str) -> ScopedLimitNames {
        ScopedLimitNames::default()
    }

    /// `serverConfig.attachmentsDir`.
    fn attachments_dir(&self) -> PathBuf;

    /// The folder of the skills the user writes in tern
    /// (`tern_server_provider::custom_skills::root`), which a session takes as an additional
    /// directory while it holds one. `None` where there is none.
    fn custom_skills_root(&self) -> Option<PathBuf> {
        None
    }

    /// The folder of the hooks the user writes in tern
    /// (`tern_server_provider::custom_hooks::root`), whose Claude hooks every query starts with.
    /// `None` where there is none.
    fn custom_hooks_root(&self) -> Option<PathBuf> {
        None
    }

    /// `resolveAttachmentPath`: a saved attachment's file, or `None` when its id does not
    /// resolve inside the attachments folder.
    fn resolve_attachment_path(&self, attachment: &Value) -> Option<String>;

    /// The skills Claude has for `cwd` (`ServerProviderSkill`s): the instance's snapshot for that
    /// folder when the provider registry keeps one, else the machine's. The registry discovers
    /// them until step 18o.
    fn skills(&self, instance_id: &str, cwd: Option<&str>) -> Vec<Value>;

    /// `resolveIdleCompaction`: the instance's idle compaction mode (`off`, `onReturn` or
    /// `beforeCacheExpires`), its own or the server's.
    fn idle_compaction(&self, instance_id: &str) -> String;

    /// How long a turn may only retry, or wait on a request nothing answers, before it is stopped
    /// as failed (`PROVIDER_RETRY_BUDGET_MS`). Read as such a wait starts.
    fn retry_budget(&self) -> Duration;
}
