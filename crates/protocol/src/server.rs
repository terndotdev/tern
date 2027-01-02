//! What a server says about itself, such as the providers it can run.
//!
//! Ported from `ServerConfig` in `upstream/packages/contracts/src/server.ts`.
//! Only the fields tern reads are here.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;

use serde::{Deserialize, Serialize};

use crate::hooks::{CustomHook, ProviderHook};
use crate::mcp::McpServerConfig;
use crate::shell::ModelSelection;
use crate::skills::CustomSkill;
use crate::source_control::{SourceControlHosts, WriterModel, WritingStyle};
use crate::usage::{UsageModelPrices, UsageModelPricesPatch};
use crate::usage_limits::{self, UsageLimits};

/// Returns a [`ServerConfig`].
pub const GET_CONFIG: &str = "server.getConfig";

/// Takes an empty object and returns the redacted [`ServerSettings`].
pub const GET_SETTINGS: &str = "server.getSettings";

/// Streams [`ConfigStreamEvent`]s, starting with the whole config.
pub const SUBSCRIBE_SERVER_CONFIG: &str = "subscribeServerConfig";

/// One item of the config stream. Kinds tern does not read are skipped.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ConfigStreamEvent {
    Snapshot {
        config: Box<ServerConfig>,
    },
    /// Every provider, as the server checked them again.
    ProviderStatuses {
        payload: ProvidersPayload,
    },
    SettingsUpdated {
        payload: Box<SettingsPayload>,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ProvidersPayload {
    pub providers: Vec<ServerProvider>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SettingsPayload {
    pub settings: ServerSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct ServerConfig {
    pub providers: Vec<ServerProvider>,
    #[serde(default)]
    pub settings: ServerSettings,
    /// The folder the server started in, where a terminal not tied to a
    /// project starts, as upstream's onboarding terminal does.
    #[serde(default)]
    pub cwd: Option<String>,
    /// The machine the server runs on.
    #[serde(default)]
    pub environment: Option<EnvironmentDescriptor>,
    /// The ids of the editors the server can open files in, in its order
    /// (`crate::editor::EDITORS`). Ids tern does not know are kept here
    /// and skipped where they show.
    #[serde(default, rename = "availableEditors")]
    pub available_editors: Vec<String>,
    /// Whether the file manager can show a file in its folder
    /// (`reveal` in `crate::editor::LaunchEditorInput`).
    #[serde(default, rename = "shellRevealInFileManager")]
    pub reveal_in_file_manager: bool,
    /// The folder of the server's No project, whose threads each work in a
    /// folder of their own in it (`crate::project::ENSURE_SCRATCH`). `None` on a
    /// server that cannot start threads without a project, such as an older one
    /// or one whose data folder is inside a Git repository.
    #[serde(default, rename = "scratchWorkspaceRoot")]
    pub scratch_workspace_root: Option<String>,
}

impl ServerConfig {
    pub fn supports_new_thread_defaults(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.new_thread_defaults)
    }

    pub fn supports_project_thread_defaults(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.project_thread_defaults)
    }

    pub fn supports_project_folder_change(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.project_folder_change)
    }

    pub fn supports_turn_into_project(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.thread_project_from_scratch)
    }

    pub fn supports_custom_skills(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.custom_skills)
    }

    pub fn supports_global_skills(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.global_skills)
    }

    pub fn supports_custom_hooks(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.custom_hooks)
    }

    pub fn supports_workflows(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.workflows)
    }

    /// Whether it also has the methods of definitions, and says of each
    /// template what a start gives it.
    pub fn supports_workflow_definitions(&self) -> bool {
        self.supports_workflows()
            && self
                .environment
                .as_ref()
                .is_some_and(|environment| environment.capabilities.workflow_definitions)
    }

    /// Whether it also pins, renames and deletes the runs of its workflows.
    pub fn supports_workflow_run_editing(&self) -> bool {
        self.supports_workflows()
            && self
                .environment
                .as_ref()
                .is_some_and(|environment| environment.capabilities.workflow_run_editing)
    }

    /// Whether it takes a change of the numbers that older servers only say.
    pub fn supports_limit_settings(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.limit_settings)
    }

    pub fn supports_coordination(&self) -> bool {
        self.environment
            .as_ref()
            .is_some_and(|environment| environment.capabilities.coordination)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentDescriptor {
    /// Names the machine in references, such as a thread attached to a
    /// message.
    pub environment_id: String,
    /// What the machine calls itself, such as its host name.
    #[serde(default)]
    pub label: Option<String>,
    /// The machine's system. `None` from a server that does not say.
    #[serde(default)]
    pub platform: Option<EnvironmentPlatform>,
    #[serde(default)]
    pub capabilities: EnvironmentCapabilities,
}

/// The system a server runs on (`ExecutionEnvironmentPlatform`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EnvironmentPlatform {
    /// `darwin`, `linux`, `windows` or `unknown`.
    pub os: String,
}

/// What the server can do beyond the protocol's core. Only the ones tern
/// reads are here; a server that leaves one out cannot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnvironmentCapabilities {
    /// Whether it forks side chats (`thread.fork` with `sideChat`). A server
    /// without them forks an ordinary thread, or refuses the fork.
    #[serde(default)]
    pub side_chats: bool,
    /// Whether all global new-thread settings are writable, including an
    /// automatic workspace, which is omitted from the settings response.
    #[serde(default)]
    pub new_thread_defaults: bool,
    #[serde(default)]
    pub project_thread_defaults: bool,
    /// Whether it points a project at the folder it was moved to
    /// (`crate::project::ProjectMutation::ChangeFolder`).
    #[serde(default)]
    pub project_folder_change: bool,
    #[serde(default)]
    pub usage_price_overrides: bool,
    #[serde(default)]
    pub usage_model_aliases: bool,
    /// Whether it keeps the skills the user writes in tern (`customSkills`
    /// in its settings) and hands them to its agents.
    #[serde(default)]
    pub custom_skills: bool,
    /// Whether it reads and changes its agents' own global skills
    /// (`crate::global_skills`), those of the providers that say
    /// `managesGlobalSkills`.
    #[serde(default)]
    pub global_skills: bool,
    /// Whether it keeps the hooks the user writes in tern (`customHooks` in
    /// its settings) and hands them to its agents.
    #[serde(default)]
    pub custom_hooks: bool,
    /// Whether it runs workflows and answers their methods (`crate::workflow`).
    #[serde(default)]
    pub workflows: bool,
    /// Whether people and agents can define workflows on it
    /// (`crate::workflow::READ_WORKFLOW_DEFINITION`).
    #[serde(default)]
    pub workflow_definitions: bool,
    /// Whether a person can pin, rename and delete the runs of its workflows
    /// (`crate::workflow::PIN_WORKFLOW_RUN`).
    #[serde(default)]
    pub workflow_run_editing: bool,
    /// Whether it streams the threads its agents started, with what each is at
    /// (`crate::coordination`).
    #[serde(default)]
    pub coordination: bool,
    /// Whether the numbers that upstream's settings have too can be changed
    /// (`sidebarAutoSettleAfterDays`, `providerHealthRefreshInterval` and
    /// `automaticGitFetchInterval`). Older servers say what they are, and
    /// refuse a change.
    #[serde(default)]
    pub limit_settings: bool,
    /// Whether `projects.createFromThread` turns a No project thread's folder
    /// into a project in place.
    #[serde(default)]
    pub thread_project_from_scratch: bool,
}

/// When the server may prevent idle sleep during active agent work.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PreventSleep {
    Off,
    #[default]
    PluggedIn,
    Always,
}

/// When a workflow asks a person before it publishes a pull request, from the
/// strictest on.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ConfirmPublishing {
    /// Each time.
    #[default]
    Always,
    /// Each time but for a pull request that is a draft on GitHub.
    ExceptDrafts,
    Never,
}

impl ConfirmPublishing {
    /// Whether a person confirms a pull request, which is a `draft` on GitHub
    /// or not.
    pub fn asks(self, draft: bool) -> bool {
        match self {
            Self::Always => true,
            Self::ExceptDrafts => !draft,
            Self::Never => false,
        }
    }
}

/// How far a workflow that publishes something goes without a person. It is
/// only ever about definitions a person approved: a draft of one starts
/// nothing, whatever this says. What it leaves out is as strict as it can be.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowAutonomy {
    /// Whether agents start and resume one, within what their own threads may
    /// do.
    pub agents_start: bool,
    /// Whether schedules and GitHub start one.
    pub triggers_start: bool,
    pub confirm_publishing: ConfirmPublishing,
}

/// What to change of the [`WorkflowAutonomy`]. A field left `None` stays as it
/// is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct WorkflowAutonomyPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents_start: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub triggers_start: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_publishing: Option<ConfirmPublishing>,
}

/// How many agent steps of workflows a server lets work at once, across all its
/// runs. The most is what a workflow definition can ask for (`max`).
pub const WORKFLOW_AGENT_LIMITS: RangeInclusive<u32> = 1..=20;

/// The limit until the user sets another.
pub const DEFAULT_WORKFLOW_AGENT_LIMIT: u32 = 2;

/// The server's settings. Only the ones tern shows are here.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerSettings {
    /// Absent on servers that cannot apply this policy.
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub prevent_sleep: Option<PreventSleep>,
    /// Whether providers that can predict the user's next prompt do so after
    /// each turn.
    #[serde(default)]
    pub prompt_suggestions_enabled: bool,
    /// Whether a run a usage limit stopped resumes on its own once the limit
    /// resets.
    #[serde(default)]
    pub auto_resume_limited_threads: bool,
    /// Whether a thread a usage limit stopped is snoozed until the limit
    /// resets.
    #[serde(default)]
    pub snooze_limited_threads: bool,
    /// Whether agents and clients may see and drive the window the Mac app
    /// tab mirrors (`crate::mac_app::SETTING`, tern's own).
    #[serde(default)]
    pub enable_agent_mac_app_access: bool,
    /// Whether the server starts and goes on with workflow runs. While it is
    /// off they stay as they are.
    #[serde(default)]
    pub workflows_enabled: bool,
    /// `None` on servers where only a person starts and confirms what
    /// publishes something.
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub workflow_autonomy: Option<WorkflowAutonomy>,
    /// How many agent steps of workflows work at once
    /// ([`WORKFLOW_AGENT_LIMITS`]). `None` on servers where it cannot be set.
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub workflow_agent_limit: Option<u32>,
    /// After how many days without activity a thread settles by itself
    /// ([`crate::limits::SETTLE_AFTER_DAYS`]), `Some(None)` for never. `None`
    /// until a server says it in a form tern can read.
    #[serde(default, deserialize_with = "number_or_off")]
    pub sidebar_auto_settle_after_days: Option<Option<u32>>,
    /// How often the server checks its providers, in milliseconds
    /// ([`crate::limits::PROVIDER_CHECK_MINUTES`]), 0 for never. It is what
    /// the server goes by, whichever of its settings says so.
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub provider_health_refresh_interval: Option<u32>,
    /// Whether the server fetches from the remote before it reads a
    /// repository's status: 0 for no, any other for yes. Upstream fetches
    /// every so many milliseconds, which tern's server does not.
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub automatic_git_fetch_interval: Option<u32>,
    /// How many minutes after its turn ended an agent is stopped
    /// ([`crate::limits::IDLE_AGENT_MINUTES`]), `Some(None)` for never. `None`
    /// on servers where it cannot be set, as the five below.
    #[serde(default, deserialize_with = "number_or_off")]
    pub idle_agent_release_minutes: Option<Option<u32>>,
    /// How long a failing turn of Claude goes on
    /// ([`crate::limits::CLAUDE_RETRY_MINUTES`]).
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub claude_retry_limit_minutes: Option<u32>,
    /// How long a silent turn of Antigravity goes on
    /// ([`crate::limits::ANTIGRAVITY_SILENCE_MINUTES`]).
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub antigravity_silence_limit_minutes: Option<u32>,
    /// When a conversation says that its agent does not answer
    /// ([`crate::limits::SILENCE_NOTICE_MINUTES`]).
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub agent_silence_notice_minutes: Option<u32>,
    /// How many wakes by comments alone end a pull request's watch
    /// ([`crate::limits::WATCH_COMMENT_WAKES`]).
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub pull_request_watch_comment_limit: Option<u32>,
    /// How many lines a terminal keeps
    /// ([`crate::limits::TERMINAL_LINES`]).
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub terminal_scrollback_lines: Option<u32>,
    /// Each provider instance's saved settings, by instance id, kept whole
    /// so a change to one field can send the rest back as they were.
    #[serde(default)]
    pub provider_instances: serde_json::Map<String, serde_json::Value>,
    /// The models the user starred, in the order they starred them. `None`
    /// until the server took them over from an older client's own settings.
    #[serde(default)]
    pub favorites: Option<Vec<ModelFavorite>>,
    /// The options the user last chose for each model, by provider instance
    /// and then by model slug, which threads agents start take (tern's
    /// own). `None` on a server that does not keep them.
    #[serde(default)]
    pub model_options_by_model: Option<serde_json::Value>,
    /// Each provider instance's hidden models and model order, by instance
    /// id.
    #[serde(default)]
    pub provider_model_preferences: Option<BTreeMap<String, ModelPreferences>>,
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub source_control_hosts: SourceControlHosts,
    #[serde(default)]
    pub source_control_writing_style: WritingStyle,
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub source_control_writer_model_selection: Option<WriterModel>,
    #[serde(default, deserialize_with = "crate::source_control::setting")]
    pub text_generation_model_selection: Option<WriterModel>,
    /// The MCP servers added to every agent session, by name.
    #[serde(default, deserialize_with = "crate::mcp::mcp_servers")]
    pub mcp_servers: BTreeMap<String, McpServerConfig>,
    /// The skills the user wrote in tern, by name, which the server hands to
    /// every agent that reads skills (tern's own).
    #[serde(default, deserialize_with = "crate::skills::custom_skills")]
    pub custom_skills: BTreeMap<String, CustomSkill>,
    /// The hooks the user wrote in tern, by id, which the server hands to
    /// every agent that runs them (tern's own).
    #[serde(default, deserialize_with = "crate::hooks::custom_hooks")]
    pub custom_hooks: BTreeMap<String, CustomHook>,
    #[serde(flatten)]
    pub new_thread_defaults: NewThreadDefaults,
    #[serde(flatten)]
    pub usage_prices: UsageModelPrices,
}

/// A server's defaults for ordinary new threads. A missing model key and
/// a null model have different meanings: unavailable and Automatic.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewThreadDefaults {
    #[serde(default, deserialize_with = "present")]
    pub default_model_selection: Option<Option<ModelSelection>>,
    #[serde(default, deserialize_with = "present")]
    pub fallback_model_selection: Option<Option<ModelSelection>>,
    pub default_runtime_mode: Option<String>,
    pub default_thread_env_mode: Option<ThreadEnvMode>,
    /// Whether threads agents launch take these defaults even when the agent names a model.
    /// `None` when the server cannot hold agents to them.
    pub enforce_new_thread_defaults_for_agents: Option<bool>,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    value: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(value).map(Some)
}

/// A number, or `null` for off. One tern cannot read counts as not said, so
/// the rest of the settings are read all the same.
fn number_or_off<'de, D: serde::Deserializer<'de>>(
    value: D,
) -> Result<Option<Option<u32>>, D::Error> {
    let value = serde_json::Value::deserialize(value)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ThreadEnvMode {
    Local,
    Worktree,
    #[serde(other)]
    Unknown,
}

/// A starred model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelFavorite {
    /// The provider instance's id.
    pub provider: String,
    pub model: String,
}

/// How the user arranged one provider's models.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelPreferences {
    #[serde(default)]
    pub hidden_models: Vec<String>,
    /// Slugs in the order to list them. Models it leaves out follow, in the
    /// server's order.
    #[serde(default)]
    pub model_order: Vec<String>,
}

/// Takes an [`UpdateSettingsInput`] and returns the [`ServerSettings`] after
/// the change.
pub const UPDATE_SETTINGS: &str = "server.updateSettings";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSettingsInput {
    pub patch: SettingsPatch,
    /// Replaces one provider instance's saved settings.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_instance_mutation: Option<serde_json::Value>,
}

impl UpdateSettingsInput {
    pub fn patch(patch: SettingsPatch) -> Self {
        Self {
            patch,
            provider_instance_mutation: None,
        }
    }

    /// Grant access only for the entry the client reviewed. An implicit
    /// default has no saved entry. Older servers reject the new operation,
    /// so callers must surface that failure and never retry as an upsert.
    pub fn allow_usage_access_if_unchanged(
        instance_id: &str,
        driver: &str,
        expected: Option<&serde_json::Value>,
    ) -> Self {
        Self {
            patch: SettingsPatch::default(),
            provider_instance_mutation: Some(serde_json::json!({
                "operation": "allowUsageAccessIfUnchanged",
                "instanceId": instance_id,
                "driver": driver,
                "expected": expected,
            })),
        }
    }

    /// Saves `instance` as one provider instance's settings, whole.
    pub fn upsert_instance(instance_id: &str, instance: serde_json::Value) -> Self {
        Self {
            patch: SettingsPatch::default(),
            provider_instance_mutation: Some(serde_json::json!({
                "operation": "upsert",
                "instanceId": instance_id,
                "instance": instance,
            })),
        }
    }

    /// Forgets one provider instance's settings, so a default instance goes
    /// back to its defaults and an added one goes away.
    pub fn remove_instance(instance_id: &str) -> Self {
        Self {
            patch: SettingsPatch::default(),
            provider_instance_mutation: Some(serde_json::json!({
                "operation": "remove",
                "instanceId": instance_id,
            })),
        }
    }
}

/// The settings to change. A field left `None` stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prevent_sleep: Option<PreventSleep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_suggestions_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_resume_limited_threads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snooze_limited_threads: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_agent_mac_app_access: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflows_enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_autonomy: Option<WorkflowAutonomyPatch>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workflow_agent_limit: Option<u32>,
    /// `Some(None)` turns it off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sidebar_auto_settle_after_days: Option<Option<u32>>,
    /// In milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_health_refresh_interval: Option<u32>,
    /// 0, or [`crate::limits::GIT_FETCH_MILLIS`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub automatic_git_fetch_interval: Option<u32>,
    /// `Some(None)` turns it off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub idle_agent_release_minutes: Option<Option<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub claude_retry_limit_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub antigravity_silence_limit_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_silence_notice_minutes: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request_watch_comment_limit: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_scrollback_lines: Option<u32>,
    /// Stars or unstars models. Each change says the state it wants, so two
    /// clients starring the same model do not undo each other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_model_favorites: Option<Vec<FavoriteChange>>,
    /// The options last chosen for models. Each selection replaces its
    /// model's options whole, and one without options forgets them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub set_model_options: Option<Vec<ModelSelection>>,
    /// Each entry replaces one MCP server whole, and `None` removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_servers: Option<BTreeMap<String, Option<McpServerConfig>>>,
    /// Each entry replaces one skill whole, and `None` removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_skills: Option<BTreeMap<String, Option<CustomSkill>>>,
    /// Each entry replaces one hook whole, and `None` removes it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub custom_hooks: Option<BTreeMap<String, Option<CustomHook>>>,
    #[serde(flatten)]
    pub new_thread_defaults: NewThreadDefaultsPatch,
    #[serde(flatten)]
    pub usage_prices: UsageModelPricesPatch,
}

/// A missing field stays as it was. A null clears the saved value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewThreadDefaultsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model_selection: Option<Option<ModelSelection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_model_selection: Option<Option<ModelSelection>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_runtime_mode: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_thread_env_mode: Option<Option<ThreadEnvMode>>,
    /// Server settings only: projects have no override of it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enforce_new_thread_defaults_for_agents: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FavoriteChange {
    pub provider: String,
    pub model: String,
    pub favorite: bool,
}

/// One provider instance, such as Codex or Claude.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProvider {
    pub instance_id: String,
    /// The kind of provider, such as `claudeAgent` or `codex`.
    #[serde(default)]
    pub driver: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    pub enabled: bool,
    pub installed: bool,
    /// The version of the provider's CLI or runtime, as it reports it.
    #[serde(default)]
    pub version: Option<String>,
    /// The CLI the server runs for the provider: the path the user set, the
    /// bare name when it is on the server's `PATH`, or the full path of the
    /// one it found elsewhere. Only tern's server says it, for Claude Code.
    #[serde(default)]
    pub binary_path: Option<String>,
    pub status: ProviderStatus,
    #[serde(default)]
    pub auth: Option<ProviderAuth>,
    /// Why the provider is not ready, in the server's words, such as how to
    /// sign in again.
    #[serde(default)]
    pub message: Option<String>,
    /// `Some("unavailable")` when the provider cannot run here at all.
    #[serde(default)]
    pub availability: Option<String>,
    #[serde(default)]
    pub supports_text_generation: Option<bool>,
    /// `Some(true)` when the server hands the provider the skills written in
    /// its settings (`customSkills`). Only tern's server says it.
    #[serde(default)]
    pub receives_custom_skills: Option<bool>,
    /// `Some(true)` when the server reads and changes the provider's own
    /// global skills (`crate::global_skills`). Only tern's server says it.
    #[serde(default)]
    pub manages_global_skills: Option<bool>,
    /// `Some(true)` when the server hands the provider the hooks written in
    /// its settings (`customHooks`), those of the events it has
    /// (`crate::hooks::AGENTS`). Only tern's server says it.
    #[serde(default)]
    pub receives_custom_hooks: Option<bool>,
    /// How much of its plan is used, for providers that report it.
    #[serde(default, deserialize_with = "usage_limits::lenient")]
    pub usage_limits: Option<UsageLimits>,
    pub models: Vec<ProviderModel>,
    /// What the server can set up for the provider itself. `None` from a
    /// server too old to set providers up.
    #[serde(default)]
    pub setup: Option<ProviderSetup>,
    /// The effective setup mode, when the provider reports it separately from saved settings.
    #[serde(default)]
    pub setup_mode: Option<String>,
    /// The runtime modes the provider can run in. `None` or empty means all.
    #[serde(default)]
    pub supported_runtime_modes: Option<Vec<String>>,
    /// Whether the provider has a plan mode to switch to.
    #[serde(default)]
    pub show_interaction_mode_toggle: Option<bool>,
    /// `Some(false)` when the provider cannot rewind a conversation.
    #[serde(default)]
    pub supports_conversation_rollback: Option<bool>,
    /// The provider's own slash commands, such as `/compact`.
    #[serde(default)]
    pub slash_commands: Vec<ProviderSlashCommand>,
    /// The skills the provider found on the machine.
    #[serde(default)]
    pub skills: Vec<ProviderSkill>,
    /// The hooks the provider runs from its own files, for every folder.
    /// Only tern's server lists them.
    #[serde(default)]
    pub hooks: Vec<ProviderHook>,
    /// The commands and skills of the folders the provider scanned, which
    /// replace the machine's for a thread in that folder.
    #[serde(default)]
    pub workspace_snapshots: Option<Vec<ProviderWorkspaceSnapshot>>,
}

/// A slash command a provider runs itself.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input: Option<ProviderSlashCommandInput>,
}

/// What a slash command takes after its name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ProviderSlashCommandInput {
    pub hint: String,
}

/// A skill a provider can run, which `$name` in a message invokes.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSkill {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub scope: Option<String>,
    pub enabled: bool,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub short_description: Option<String>,
    /// `Some(false)` for a skill only the agent may start.
    #[serde(default)]
    pub user_invocable: Option<bool>,
}

/// The commands and skills a provider found in one folder.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderWorkspaceSnapshot {
    pub cwd: String,
    #[serde(default)]
    pub slash_commands: Vec<ProviderSlashCommand>,
    #[serde(default)]
    pub skills: Vec<ProviderSkill>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderAuth {
    pub status: AuthStatus,
    /// How it is signed in, such as `oauth-personal`, or a plan name.
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    /// The plan or sign-in to show, such as "Claude Max Subscription".
    #[serde(default)]
    pub label: Option<String>,
    /// The account signed in.
    #[serde(default)]
    pub email: Option<String>,
    /// Whether the server can sign it out.
    #[serde(default)]
    pub can_logout: Option<bool>,
}

/// What the server can set up for a provider itself, rather than leaving
/// it to the provider's own CLI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSetup {
    /// Whether it signs in through `provider.auth.*`.
    pub can_authenticate: bool,
    /// Whether it installs through `provider.install.*`.
    pub can_install: bool,
    /// The provider's own setup guide.
    #[serde(default)]
    pub documentation_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AuthStatus {
    Authenticated,
    Unauthenticated,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderStatus {
    Ready,
    Warning,
    Error,
    Disabled,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderModel {
    /// What a model selection names it by.
    pub slug: String,
    pub name: String,
    /// A shorter name for tight places, such as `Opus 5.5`.
    #[serde(default)]
    pub short_name: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
    /// An older model, which the picker lists under Show More.
    #[serde(default)]
    pub is_legacy: Option<bool>,
    #[serde(default)]
    pub capabilities: Option<ModelCapabilities>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCapabilities {
    /// The options a model selection may set for this model, such as the
    /// reasoning effort.
    #[serde(default)]
    pub option_descriptors: Vec<OptionDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OptionDescriptor {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    /// The value the provider uses when a selection leaves the option out:
    /// a choice's id, or a flag.
    #[serde(default)]
    pub current_value: Option<serde_json::Value>,
    /// `reasoning` marks an agent's own reasoning control.
    #[serde(default)]
    pub role: Option<String>,
    #[serde(flatten)]
    pub kind: OptionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OptionKind {
    /// One of several choices.
    Select {
        options: Vec<OptionChoice>,
        /// Choices only the prompt sets, such as Ultrathink, which pickers
        /// do not offer.
        #[serde(default, rename = "promptInjectedValues")]
        prompt_injected_values: Vec<String>,
    },
    /// On or off.
    Boolean,
    /// A kind a newer server added. tern does not offer it.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OptionChoice {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub is_default: Option<bool>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn usage_confirmation_requires_a_distinct_operation_even_for_defaults() {
        // Older servers decode the operation before applying the request.
        #[derive(serde::Deserialize)]
        #[serde(tag = "operation", rename_all = "camelCase")]
        enum LegacyMutation {
            Create,
            Upsert,
            Remove,
        }
        let saved = json!({"driver":"codex"});
        for expected in [None, Some(&saved)] {
            let input =
                UpdateSettingsInput::allow_usage_access_if_unchanged("codex", "codex", expected);
            let wire = serde_json::to_value(input).unwrap();
            assert_eq!(
                wire,
                json!({"patch": {}, "providerInstanceMutation": {
                    "operation": "allowUsageAccessIfUnchanged", "instanceId": "codex",
                    "driver": "codex", "expected": expected
                }})
            );
            assert!(
                serde_json::from_value::<LegacyMutation>(wire["providerInstanceMutation"].clone())
                    .is_err()
            );
        }
        for input in [
            UpdateSettingsInput::upsert_instance("codex", saved),
            UpdateSettingsInput::remove_instance("codex"),
        ] {
            serde_json::from_value::<LegacyMutation>(input.provider_instance_mutation.unwrap())
                .unwrap();
        }
    }

    #[test]
    fn sleep_policy_is_optional_and_round_trips_as_a_single_patch() {
        for value in [json!({}), json!({"preventSleep": "future"})] {
            assert_eq!(
                serde_json::from_value::<ServerSettings>(value)
                    .unwrap()
                    .prevent_sleep,
                None
            );
        }
        for (choice, key) in [
            (PreventSleep::Off, "off"),
            (PreventSleep::PluggedIn, "pluggedIn"),
            (PreventSleep::Always, "always"),
        ] {
            let patch = SettingsPatch {
                prevent_sleep: Some(choice),
                ..Default::default()
            };
            let value = serde_json::to_value(patch).unwrap();
            assert_eq!(value, json!({"preventSleep": key}));
            assert_eq!(
                serde_json::from_value::<ServerSettings>(value)
                    .unwrap()
                    .prevent_sleep,
                Some(choice)
            );
        }
    }

    #[test]
    fn workflows_publish_only_as_far_as_the_settings_say() {
        let read = |value| {
            let settings: ServerSettings = serde_json::from_value(value).unwrap();
            settings.workflow_autonomy
        };
        // An older server has none, and what cannot be read allows nothing.
        assert_eq!(read(json!({})), None);
        let newer = json!({ "workflowAutonomy": { "confirmPublishing": "sometimes" } });
        assert_eq!(read(newer), None);
        let strict = read(json!({ "workflowAutonomy": {} })).unwrap();
        assert_eq!(strict, WorkflowAutonomy::default());
        assert!(!strict.agents_start && !strict.triggers_start);

        for (confirm, wire, asks) in [
            (ConfirmPublishing::Always, "always", [true, true]),
            (
                ConfirmPublishing::ExceptDrafts,
                "exceptDrafts",
                [false, true],
            ),
            (ConfirmPublishing::Never, "never", [false, false]),
        ] {
            let patch = SettingsPatch {
                workflow_autonomy: Some(WorkflowAutonomyPatch {
                    confirm_publishing: Some(confirm),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let sent = serde_json::to_value(patch).unwrap();
            assert_eq!(
                sent,
                json!({ "workflowAutonomy": { "confirmPublishing": wire } })
            );
            let confirm = read(sent).unwrap().confirm_publishing;
            assert_eq!(
                [true, false].map(|draft| confirm.asks(draft)),
                asks,
                "{wire}"
            );
        }
    }

    #[test]
    fn missing_settings_and_automatic_are_distinct() {
        let old: ServerSettings = serde_json::from_value(json!({})).unwrap();
        assert_eq!(old.new_thread_defaults, NewThreadDefaults::default());
        let current: ServerSettings = serde_json::from_value(json!({
            "defaultModelSelection": null,
            "fallbackModelSelection": {"instanceId": "codex", "model": "gpt"},
        }))
        .unwrap();
        assert_eq!(
            current.new_thread_defaults.default_model_selection,
            Some(None)
        );
        assert!(matches!(
            current.new_thread_defaults.fallback_model_selection,
            Some(Some(_))
        ));
    }

    #[test]
    fn a_reset_sends_null_for_only_the_given_setting() {
        let patch = SettingsPatch {
            new_thread_defaults: NewThreadDefaultsPatch {
                default_model_selection: Some(None),
                default_runtime_mode: Some(None),
                default_thread_env_mode: Some(None),
                ..NewThreadDefaultsPatch::default()
            },
            ..SettingsPatch::default()
        };
        assert_eq!(
            serde_json::to_value(UpdateSettingsInput::patch(patch)).unwrap(),
            json!({"patch": {"defaultModelSelection": null, "defaultRuntimeMode": null, "defaultThreadEnvMode": null}})
        );
    }
}
