//! Starting a thread from its first message.
//!
//! Resolves a draft against the destination server’s settings and providers.

use jiff::Timestamp;
use tern_protocol::command::{CreationSource, InitialMessage, LaunchThread, WorkspaceStrategy};
use tern_protocol::ids::{CommandId, MessageId, ProjectId, ThreadId};
use tern_protocol::server::{ServerConfig, ServerProvider, ThreadEnvMode};
use tern_protocol::shell::{ModelSelection, ProjectShell, ThreadShell};
use uuid::Uuid;

use tern_core::Shell;
use tern_providers_interface::{modes, provider_status};

use crate::command::{Setting, Settings};

/// The modes a thread starts in when nothing suggests others, as on the web.
const DEFAULT_RUNTIME_MODE: &str = "full-access";
const DEFAULT_INTERACTION_MODE: &str = "default";

/// How long a title made from the first message may be, in characters.
const TITLE_LENGTH: usize = 50;

/// The most recently updated listed thread in the project, else on its server.
fn latest_thread<'a>(shell: &'a Shell, project: &ProjectId) -> Option<&'a ThreadShell> {
    let latest = |in_project: bool| {
        shell
            .threads
            .iter()
            .filter(|thread| thread.lineage.is_listed())
            .filter(|thread| !in_project || &thread.project_id == project)
            // The timestamps are UTC in one fixed-width format, so text order is time order.
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    };
    latest(true).or_else(|| latest(false))
}

fn provider_for<'a>(
    selection: &ModelSelection,
    providers: &'a [ServerProvider],
) -> Option<&'a ServerProvider> {
    let instance = provider_status::instance_of(selection)?;
    providers
        .iter()
        .find(|provider| provider.instance_id == instance)
}

fn exhausted(provider: &ServerProvider, model: &str, now: Timestamp) -> bool {
    let Some(limits) = &provider.usage_limits else {
        return false;
    };
    let plan_windows = provider.driver.as_deref() == Some("codex")
        && limits
            .windows
            .iter()
            .any(|window| matches!(window.id.as_str(), "primary" | "secondary"));
    let prefix = model.split('/').next().unwrap_or_default();
    limits.windows.iter().any(|window| {
        !(plan_windows && window.id == "individual")
            && window.used_percent >= 100.0
            && window
                .model_ids
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|id| id == model))
            && window
                .provider_ids
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|id| id == prefix))
            && window
                .resets_at
                .as_deref()
                .and_then(|at| at.parse::<Timestamp>().ok())
                .is_none_or(|at| at > now)
    })
}

/// A saved model may outlive the instance or the server's model catalog.
fn can_offer(selection: &ModelSelection, config: &ServerConfig) -> bool {
    let Some(provider) = provider_for(selection, &config.providers) else {
        return false;
    };
    let Some(model) = selection.0.get("model").and_then(|slug| slug.as_str()) else {
        return false;
    };
    let preferences = config
        .settings
        .provider_model_preferences
        .as_ref()
        .and_then(|all| all.get(&provider.instance_id));
    provider_status::is_usable(provider)
        && provider
            .models
            .iter()
            .any(|candidate| candidate.slug == model)
        && preferences.is_none_or(|prefs| !prefs.hidden_models.iter().any(|slug| slug == model))
}

fn available(selection: &ModelSelection, config: &ServerConfig, now: Timestamp) -> bool {
    can_offer(selection, config)
        && provider_for(selection, &config.providers).is_some_and(|provider| {
            let model = selection.0["model"].as_str().unwrap_or_default();
            !exhausted(provider, model, now)
        })
}

fn model(
    project: Option<&ProjectShell>,
    latest: Option<&ThreadShell>,
    config: Option<&ServerConfig>,
    restore: impl FnOnce(ModelSelection) -> ModelSelection,
    now: Timestamp,
) -> Option<ModelSelection> {
    let project_model = project.and_then(|project| project.default_model_selection.as_ref());
    let recent = latest.map(|thread| &thread.model_selection);
    let providers = config.map_or(&[][..], |config| config.providers.as_slice());
    if let Some(config) = config.filter(|config| config.supports_new_thread_defaults()) {
        let defaults = &config.settings.new_thread_defaults;
        let global = defaults
            .default_model_selection
            .as_ref()
            .and_then(Option::as_ref);
        let project_defaults = project.filter(|_| config.supports_project_thread_defaults());
        let fallback = project_defaults
            .and_then(|project| project.fallback_model_selection.as_ref())
            .or_else(|| {
                defaults
                    .fallback_model_selection
                    .as_ref()
                    .and_then(Option::as_ref)
            });
        if let Some(primary) = project_model.or(global).or(recent) {
            if !providers.is_empty()
                && !available(primary, config, now)
                && let Some(fallback) = fallback.filter(|model| available(model, config, now))
            {
                return Some(fallback.clone());
            }
            if project_defaults.is_some()
                && project_model.is_some()
                && (providers.is_empty() || can_offer(primary, config))
            {
                return Some(primary.clone());
            }
            if let Some(global) = global
                && (project_model.is_none() || !can_offer(primary, config))
                && (providers.is_empty() || can_offer(global, config))
            {
                return Some(global.clone());
            }
        }
        if project_defaults.is_some() && project_model.is_some() && !providers.is_empty() {
            // A removed project model may still have a usable provider.
            // Continue with recent threads if there is no usable saved model.
            let selection = recent
                .filter(|selection| can_offer(selection, config))
                .cloned();
            return selection
                .or_else(|| provider_status::first_usable(providers))
                .or_else(|| project_model.or(recent).cloned())
                .map(restore);
        }
    }
    provider_status::usable_or_first(project_model.or(recent).cloned(), providers).map(restore)
}

/// Where a draft works when its composer has not chosen a workspace.
pub fn default_workspace(
    project: Option<&ProjectShell>,
    config: Option<&ServerConfig>,
) -> Option<ThreadEnvMode> {
    let config = config?;
    project
        .filter(|_| config.supports_project_thread_defaults())
        .and_then(|project| project.default_thread_env_mode)
        .or_else(|| {
            config
                .supports_new_thread_defaults()
                .then_some(config.settings.new_thread_defaults.default_thread_env_mode)
                .flatten()
        })
}

/// A title for the thread until the server names it: the first message on
/// one line, cut short.
///
/// Ported from `deriveThreadTitleSeed` in
/// `upstream/packages/client-runtime/src/operations/threadTitle.ts`, without
/// the parts for attachments and mentions tern does not have.
pub fn title(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return "New thread".to_owned();
    }
    if line.chars().count() <= TITLE_LENGTH {
        return line;
    }
    let cut: String = line.chars().take(TITLE_LENGTH).collect();
    format!("{}...", cut.trim_end())
}

/// What the user chose for a new thread, over what it would take anyway.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides {
    pub model: Option<ModelSelection>,
    pub runtime_mode: Option<String>,
    pub interaction_mode: Option<String>,
}

impl Overrides {
    pub fn set(&mut self, setting: Setting) {
        match setting {
            Setting::Model(model) => self.model = Some(model),
            Setting::RuntimeMode(mode) => self.runtime_mode = Some(mode),
            Setting::InteractionMode(mode) => self.interaction_mode = Some(mode),
        }
    }
}

/// The model and modes of a draft. A composer choice wins. The server's
/// saved selections carry their own options, while Automatic uses the
/// client's remembered options for legacy project and recent choices.
pub fn resolve(
    shell: &Shell,
    project: &ProjectId,
    overrides: &Overrides,
    config: Option<&ServerConfig>,
    restore: impl FnOnce(ModelSelection) -> ModelSelection,
) -> Option<Settings> {
    resolve_at(shell, project, overrides, config, restore, Timestamp::now())
}

fn resolve_at(
    shell: &Shell,
    project: &ProjectId,
    overrides: &Overrides,
    config: Option<&ServerConfig>,
    restore: impl FnOnce(ModelSelection) -> ModelSelection,
    now: Timestamp,
) -> Option<Settings> {
    let latest = latest_thread(shell, project);
    let project = shell
        .projects
        .iter()
        .find(|candidate| &candidate.id == project);
    let model = overrides
        .model
        .clone()
        .or_else(|| model(project, latest, config, restore, now))?;
    let providers = config.map_or(&[][..], |config| config.providers.as_slice());
    let provider = provider_for(&model, providers);
    let inherited = latest.map_or(DEFAULT_RUNTIME_MODE, |thread| &thread.runtime_mode);
    let global = config
        .filter(|config| config.supports_new_thread_defaults())
        .and_then(|config| {
            config
                .settings
                .new_thread_defaults
                .default_runtime_mode
                .as_deref()
        });
    let saved = project
        .filter(|_| config.is_some_and(ServerConfig::supports_project_thread_defaults))
        .and_then(|project| project.default_runtime_mode.as_deref())
        .or(global);
    let requested = overrides
        .runtime_mode
        .as_deref()
        .or(saved)
        .unwrap_or(inherited);
    let runtime_mode = compatible_permissions(requested, provider);
    let interaction_mode = overrides
        .interaction_mode
        .as_deref()
        .or_else(|| latest.map(|thread| thread.interaction_mode.as_str()))
        .unwrap_or(DEFAULT_INTERACTION_MODE);
    let interaction_mode =
        if provider.is_some_and(|provider| provider.show_interaction_mode_toggle == Some(false)) {
            DEFAULT_INTERACTION_MODE
        } else {
            interaction_mode
        };
    Some((model, runtime_mode, interaction_mode.to_owned()))
}

/// Narrow a known mode when the provider cannot run it. An unsupported
/// request without a safe alternative will be refused at launch.
fn compatible_permissions(requested: &str, provider: Option<&ServerProvider>) -> String {
    let supported = provider.and_then(|provider| provider.supported_runtime_modes.as_deref());
    let ceiling = modes::RUNTIME_MODES
        .iter()
        .position(|mode| mode.id == requested);
    let Some(ceiling) = ceiling else {
        return requested.to_owned();
    };
    modes::RUNTIME_MODES[..=ceiling]
        .iter()
        .rev()
        .find(|mode| {
            supported.is_none_or(|ids| ids.is_empty() || ids.iter().any(|id| id == mode.id))
        })
        .map_or(requested, |mode| mode.id)
        .to_owned()
}

/// Whether a draft's permission mode can be sent without widening it.
pub fn permits_launch(
    selection: &ModelSelection,
    mode: &str,
    providers: &[ServerProvider],
) -> bool {
    modes::RUNTIME_MODES.iter().any(|spec| spec.id == mode)
        && provider_for(selection, providers)
            .and_then(|provider| provider.supported_runtime_modes.as_deref())
            .is_none_or(|ids| ids.is_empty() || ids.iter().any(|id| id == mode))
}

/// The request that starts a thread in `project` with `text`, working where
/// `workspace` says, or `None` when there is nothing to send.
pub fn launch(
    project: ProjectId,
    (model_selection, runtime_mode, interaction_mode): Settings,
    workspace: WorkspaceStrategy,
    text: &str,
    images: bool,
) -> Option<LaunchThread> {
    if text.trim().is_empty() && !images {
        return None;
    }
    Some(LaunchThread {
        command_id: CommandId(Uuid::new_v4().to_string()),
        creation_source: CreationSource::Web,
        thread_id: ThreadId(Uuid::new_v4().to_string()),
        project_id: project,
        title: title(text),
        generate_title: true,
        model_selection,
        runtime_mode,
        interaction_mode,
        workspace_strategy: workspace,
        initial_message: InitialMessage {
            message_id: MessageId(Uuid::new_v4().to_string()),
            text: text.to_owned(),
            attachments: Vec::new(),
            context: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{RelationshipToParent, ShellStreamItem};

    /// A project with two threads, as recorded from an upstream server.
    fn shell() -> Shell {
        let mut shell = Shell::default();
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = decode_frame(frame).unwrap();
        let [ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        shell.apply(serde_json::from_value::<ShellStreamItem>(values[0].clone()).unwrap());
        shell.threads[0].updated_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[1].updated_at = "2026-11-30T02:00:00.000Z".into();
        shell.threads[0].model_selection = model("old");
        shell.threads[1].model_selection = model("new");
        shell.threads[1].runtime_mode = "approval-required".into();
        shell
    }

    fn config(providers: &[ServerProvider]) -> ServerConfig {
        ServerConfig {
            providers: providers.to_vec(),
            ..ServerConfig::default()
        }
    }

    fn settings(
        shell: &Shell,
        project: &ProjectId,
        providers: &[ServerProvider],
    ) -> Option<Settings> {
        super::resolve(
            shell,
            project,
            &Overrides::default(),
            Some(&config(providers)),
            std::convert::identity,
        )
    }

    fn resolve(
        shell: &Shell,
        project: &ProjectId,
        overrides: &Overrides,
        providers: &[ServerProvider],
    ) -> Option<Settings> {
        super::resolve(
            shell,
            project,
            overrides,
            Some(&config(providers)),
            std::convert::identity,
        )
    }

    fn launch_draft(
        shell: &Shell,
        project: ProjectId,
        overrides: &Overrides,
        providers: &[ServerProvider],
        workspace: WorkspaceStrategy,
        text: &str,
        images: bool,
    ) -> Option<LaunchThread> {
        let settings = resolve(shell, &project, overrides, providers)?;
        launch(project, settings, workspace, text, images)
    }

    fn root() -> WorkspaceStrategy {
        WorkspaceStrategy::Root { branch: None }
    }

    fn model(name: &str) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "codex", "model": name }))
    }

    #[test]
    fn follows_the_projects_latest_thread() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, interaction) = settings(&shell, &project, &[]).unwrap();
        assert_eq!(model_selection, model("new"));
        assert_eq!(runtime, "approval-required");
        assert_eq!(interaction, "default");
    }

    #[test]
    fn the_projects_default_model_wins() {
        let mut shell = shell();
        shell.projects[0].default_model_selection = Some(model("default"));
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, _) = settings(&shell, &project, &[]).unwrap();
        assert_eq!(model_selection, model("default"));
        // The modes still come from the latest thread.
        assert_eq!(runtime, "approval-required");
    }

    #[test]
    fn a_project_without_threads_borrows_from_any_thread() {
        let shell = shell();
        let empty = ProjectId("empty".into());
        assert_eq!(settings(&shell, &empty, &[]).unwrap().0, model("new"));
    }

    #[test]
    fn subagents_are_not_threads_to_follow() {
        let mut shell = shell();
        shell.threads[1].lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
        let project = shell.projects[0].id.clone();
        assert_eq!(settings(&shell, &project, &[]).unwrap().0, model("old"));
    }

    #[test]
    fn nothing_to_follow_means_no_launch_draft() {
        let mut shell = shell();
        shell.threads.clear();
        let project = shell.projects[0].id.clone();
        assert_eq!(settings(&shell, &project, &[]), None);
        assert_eq!(
            launch_draft(
                &shell,
                project.clone(),
                &Overrides::default(),
                &[],
                root(),
                "hi",
                false
            ),
            None
        );

        // A model the user chose is enough, in the default modes.
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let launch = launch_draft(&shell, project, &chosen, &[], root(), "hi", false).unwrap();
        assert_eq!(launch.model_selection, model("chosen"));
        assert_eq!(launch.runtime_mode, "full-access");
    }

    #[test]
    fn a_chosen_model_keeps_the_latest_threads_modes() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let launch = launch_draft(&shell, project, &chosen, &[], root(), "hi", false).unwrap();
        assert_eq!(launch.model_selection, model("chosen"));
        assert_eq!(launch.runtime_mode, "approval-required");
    }

    #[test]
    fn chosen_modes_win() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            runtime_mode: Some("auto".into()),
            interaction_mode: Some("plan".into()),
            ..Default::default()
        };
        let (model_selection, runtime, interaction) =
            resolve(&shell, &project, &chosen, &[]).unwrap();
        assert_eq!(model_selection, model("new"));
        assert_eq!((runtime.as_str(), interaction.as_str()), ("auto", "plan"));
    }

    #[test]
    fn the_launch_works_where_the_user_chose() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let worktree = WorkspaceStrategy::Worktree {
            base_ref: "main".into(),
            branch: None,
        };
        let launch = launch_draft(
            &shell,
            project,
            &Overrides::default(),
            &[],
            worktree.clone(),
            "hi",
            false,
        )
        .unwrap();
        assert_eq!(launch.workspace_strategy, worktree);
    }

    #[test]
    fn blank_text_is_not_sent() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        assert_eq!(
            launch_draft(
                &shell,
                project,
                &Overrides::default(),
                &[],
                root(),
                " \n ",
                false
            ),
            None
        );
    }

    fn providers(codex: &str) -> Vec<ServerProvider> {
        let provider = |instance: &str, status: &str, auth: &str| {
            serde_json::from_value(json!({
                "instanceId": instance, "enabled": true, "installed": true,
                "status": status, "auth": { "status": auth },
                "models": [
                    { "slug": "small", "name": "Small" },
                    { "slug": "big", "name": "Big", "isDefault": true },
                ],
            }))
            .unwrap()
        };
        let codex = match codex {
            "ready" => provider("codex", "ready", "authenticated"),
            _ => provider("codex", "error", "unauthenticated"),
        };
        vec![codex, provider("claude", "ready", "authenticated")]
    }

    fn claude(name: &str) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "claude", "model": name }))
    }

    #[test]
    fn a_ready_provider_keeps_the_usual_order() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let ready = providers("ready");
        assert_eq!(settings(&shell, &project, &ready).unwrap().0, model("new"));
        shell.projects[0].default_model_selection = Some(model("default"));
        assert_eq!(
            settings(&shell, &project, &ready).unwrap().0,
            model("default")
        );
    }

    #[test]
    fn a_signed_out_provider_falls_back_to_the_first_ready_ones_default() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let signed_out = providers("signed out");
        // The latest thread's provider is signed out.
        let (model_selection, runtime, _) = settings(&shell, &project, &signed_out).unwrap();
        assert_eq!(model_selection, claude("big"));
        // The modes still come from that thread.
        assert_eq!(runtime, "approval-required");

        // So is the project's default.
        shell.projects[0].default_model_selection = Some(model("default"));
        assert_eq!(
            settings(&shell, &project, &signed_out).unwrap().0,
            claude("big")
        );

        // A default on a ready provider wins as before.
        shell.projects[0].default_model_selection = Some(claude("small"));
        assert_eq!(
            settings(&shell, &project, &signed_out).unwrap().0,
            claude("small")
        );
    }

    #[test]
    fn with_nothing_to_follow_the_first_ready_provider_starts_it() {
        let mut shell = shell();
        shell.threads.clear();
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, _) =
            settings(&shell, &project, &providers("signed out")).unwrap();
        assert_eq!(model_selection, claude("big"));
        assert_eq!(runtime, "full-access");
    }

    #[test]
    fn a_model_the_user_chose_is_kept() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let (model_selection, _, _) =
            resolve(&shell, &project, &chosen, &providers("signed out")).unwrap();
        assert_eq!(model_selection, model("chosen"));
    }

    fn with_defaults(providers: Vec<ServerProvider>) -> ServerConfig {
        use tern_protocol::server::{
            EnvironmentCapabilities, EnvironmentDescriptor, NewThreadDefaults,
        };

        let mut config = config(&providers);
        config.environment = Some(EnvironmentDescriptor {
            environment_id: "scratch".into(),
            label: None,
            platform: None,
            capabilities: EnvironmentCapabilities {
                new_thread_defaults: true,
                ..EnvironmentCapabilities::default()
            },
        });
        config.settings.new_thread_defaults = NewThreadDefaults {
            default_model_selection: Some(Some(ModelSelection(json!({
                "instanceId": "codex", "model": "big",
                "options": [{"id": "reasoningEffort", "value": "high"}, {"id": "fastMode", "value": true}],
            })))),
            fallback_model_selection: Some(Some(claude("small"))),
            default_runtime_mode: Some("auto-accept-edits".into()),
            ..NewThreadDefaults::default()
        };
        config
    }

    #[test]
    fn defaults_come_from_the_destination_and_preserve_saved_options() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let config = with_defaults(providers("ready"));
        let overrides = Overrides::default();
        let (selection, runtime, _) =
            super::resolve(&shell, &project, &overrides, Some(&config), |_| {
                panic!("saved defaults must keep their options");
            })
            .unwrap();
        assert_eq!(selection.0["model"], "big");
        assert_eq!(selection.0["options"][0]["value"], "high");
        assert_eq!(selection.0["options"][1]["value"], true);
        assert_eq!(runtime, "auto-accept-edits");

        let mut legacy = config.clone();
        legacy.environment = None;
        let (selection, runtime, _) = super::resolve(
            &shell,
            &project,
            &overrides,
            Some(&legacy),
            std::convert::identity,
        )
        .unwrap();
        assert_eq!(selection, model("new"));
        assert_eq!(runtime, "approval-required");

        shell.projects[0].default_model_selection = Some(model("small"));
        let (selection, _, _) = super::resolve(
            &shell,
            &project,
            &overrides,
            Some(&config),
            std::convert::identity,
        )
        .unwrap();
        assert_eq!(selection, model("small"));
    }

    #[test]
    fn project_defaults_override_global_defaults_and_reset_to_inheritance() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let mut duplicate = shell.projects[0].clone();
        duplicate.id = ProjectId("same-title".into());
        shell.projects.push(duplicate.clone());
        let mut config = with_defaults(providers("ready"));
        config
            .environment
            .as_mut()
            .unwrap()
            .capabilities
            .project_thread_defaults = true;
        config.settings.new_thread_defaults.default_thread_env_mode = Some(ThreadEnvMode::Worktree);
        let saved = ModelSelection(json!({
            "instanceId": "codex", "model": "small",
            "options": [{"id": "reasoningEffort", "value": "low"}],
        }));
        shell.projects[0].default_model_selection = Some(saved.clone());
        shell.projects[0].default_runtime_mode = Some("approval-required".into());
        shell.projects[0].default_thread_env_mode = Some(ThreadEnvMode::Local);
        let resolve =
            |shell: &Shell, project: &ProjectId, config: &ServerConfig, overrides: &Overrides| {
                super::resolve(
                    shell,
                    project,
                    overrides,
                    Some(config),
                    std::convert::identity,
                )
                .unwrap()
            };
        let automatic = Overrides::default();
        let (model, permissions, _) =
            super::resolve(&shell, &project, &automatic, Some(&config), |_| {
                panic!("the project model must keep its settings")
            })
            .unwrap();
        assert_eq!(model, saved);
        assert_eq!(permissions, "approval-required");
        assert_eq!(
            default_workspace(Some(&shell.projects[0]), Some(&config)),
            Some(ThreadEnvMode::Local)
        );
        let (global, permissions, _) = resolve(&shell, &duplicate.id, &config, &automatic);
        assert_eq!(global.0["model"], "big");
        assert_eq!(permissions, "auto-accept-edits");
        assert_eq!(
            default_workspace(Some(&duplicate), Some(&config)),
            Some(ThreadEnvMode::Worktree)
        );

        let explicit = Overrides {
            model: Some(claude("small")),
            runtime_mode: Some("full-access".into()),
            ..Overrides::default()
        };
        let (model, permissions, _) = resolve(&shell, &project, &config, &explicit);
        assert_eq!(model, claude("small"));
        assert_eq!(permissions, "full-access");

        config
            .environment
            .as_mut()
            .unwrap()
            .capabilities
            .project_thread_defaults = false;
        let (model, permissions, _) = resolve(&shell, &project, &config, &automatic);
        assert_eq!(model.0["model"], "small");
        assert_eq!(permissions, "auto-accept-edits");
        assert_eq!(
            default_workspace(Some(&shell.projects[0]), Some(&config)),
            Some(ThreadEnvMode::Worktree)
        );
        config
            .environment
            .as_mut()
            .unwrap()
            .capabilities
            .project_thread_defaults = true;

        shell.projects[0].default_model_selection = None;
        shell.projects[0].default_runtime_mode = None;
        shell.projects[0].default_thread_env_mode = None;
        let (model, permissions, _) = resolve(&shell, &project, &config, &automatic);
        assert_eq!(model, global);
        assert_eq!(permissions, "auto-accept-edits");
        assert_eq!(
            default_workspace(Some(&shell.projects[0]), Some(&config)),
            Some(ThreadEnvMode::Worktree)
        );

        config.settings.new_thread_defaults.default_model_selection = Some(None);
        config.settings.new_thread_defaults.default_runtime_mode = None;
        config.settings.new_thread_defaults.default_thread_env_mode = None;
        shell.threads[1].model_selection = claude("big");
        let (model, permissions, _) = resolve(&shell, &project, &config, &automatic);
        assert_eq!(model, claude("big"));
        assert_eq!(permissions, "approval-required");
        assert_eq!(
            default_workspace(Some(&shell.projects[0]), Some(&config)),
            None
        );
    }

    #[test]
    fn a_project_fallback_replaces_the_global_one_until_reset() {
        let mut shell = shell();
        let mut config = with_defaults(providers("signed out"));
        config
            .environment
            .as_mut()
            .unwrap()
            .capabilities
            .project_thread_defaults = true;
        let project = shell.projects[0].id.clone();
        let resolve = |shell: &Shell| {
            super::resolve(
                shell,
                &project,
                &Overrides::default(),
                Some(&config),
                std::convert::identity,
            )
            .unwrap()
            .0
        };
        shell.projects[0].fallback_model_selection = Some(claude("big"));
        assert_eq!(resolve(&shell), claude("big"));
        shell.projects[0].fallback_model_selection = None;
        assert_eq!(resolve(&shell), claude("small"));
    }

    #[test]
    fn a_signed_out_or_removed_default_uses_the_saved_fallback() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        for providers in [providers("signed out"), providers("ready").split_off(1)] {
            let config = with_defaults(providers);
            let (selection, _, _) = super::resolve(
                &shell,
                &project,
                &Overrides::default(),
                Some(&config),
                std::convert::identity,
            )
            .unwrap();
            assert_eq!(selection, claude("small"));
        }
    }

    #[test]
    fn a_live_model_limit_routes_to_the_fallback_until_reset() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let mut config = with_defaults(providers("ready"));
        config.providers[0].usage_limits = Some(serde_json::from_value(json!({
            "checkedAt": "2026-12-12T00:00:00Z",
            "windows": [
                {"id": "other", "kind": "weekly", "label": "Other models", "usedPercent": 100, "modelIds": ["small"]},
                {"id": "current", "kind": "session", "label": "Session", "usedPercent": 100, "modelIds": ["big"], "resetsAt": "2026-12-12T01:00:00Z"}
            ],
        })).unwrap());
        let resolve = |overrides: &Overrides, time: &str| {
            resolve_at(
                &shell,
                &project,
                overrides,
                Some(&config),
                std::convert::identity,
                time.parse().unwrap(),
            )
            .unwrap()
            .0
        };
        let overrides = Overrides::default();
        assert_eq!(resolve(&overrides, "2026-12-12T00:59:00Z"), claude("small"));
        assert_eq!(
            resolve(&overrides, "2026-12-12T01:00:00Z").0["model"],
            "big"
        );
        let explicit = Overrides {
            model: Some(model("big")),
            ..Overrides::default()
        };
        assert_eq!(resolve(&explicit, "2026-12-12T00:59:00Z"), model("big"));
    }

    #[test]
    fn fallback_permissions_never_gain_access() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let mut config = with_defaults(providers("signed out"));
        let resolve = |config: &ServerConfig| {
            super::resolve(
                &shell,
                &project,
                &Overrides::default(),
                Some(config),
                std::convert::identity,
            )
            .unwrap()
        };
        config.providers[1].supported_runtime_modes =
            Some(vec!["approval-required".into(), "full-access".into()]);
        let (model, runtime, _) = resolve(&config);
        assert_eq!(model, claude("small"));
        assert_eq!(runtime, "approval-required");
        assert!(permits_launch(&model, &runtime, &config.providers));

        config.providers[1].supported_runtime_modes = Some(vec!["full-access".into()]);
        let (model, runtime, _) = resolve(&config);
        assert_eq!(runtime, "auto-accept-edits");
        assert!(!permits_launch(&model, &runtime, &config.providers));
    }

    #[test]
    fn automatic_permissions_preserve_inheritance_after_a_server_upgrade() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let mut config = with_defaults(providers("ready"));
        let runtime = |config: &ServerConfig| {
            super::resolve(
                &shell,
                &project,
                &Overrides::default(),
                Some(config),
                std::convert::identity,
            )
            .unwrap()
            .1
        };
        config.settings.new_thread_defaults.default_runtime_mode = None;
        assert_eq!(runtime(&config), "approval-required");
        config.settings.new_thread_defaults.default_runtime_mode = Some("full-access".into());
        assert_eq!(runtime(&config), "full-access");
    }

    #[test]
    fn the_title_is_the_first_message_on_one_line() {
        assert_eq!(title("  fix the\n\n  build  "), "fix the build");
        assert_eq!(title(""), "New thread");
        let long = "word ".repeat(20);
        let cut = title(&long);
        assert!(cut.ends_with("..."));
        assert_eq!(cut.chars().count(), 49 + 3);
    }
}
