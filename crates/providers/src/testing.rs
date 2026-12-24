//! Fakes of a server's providers and of the Claude accounts tern keeps, for
//! tests and examples that run without a server. Behind the `testing`
//! feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::json;
use tern_protocol::ids::ProjectId;
use tern_protocol::server::{
    AuthStatus, EnvironmentCapabilities, EnvironmentDescriptor, ModelCapabilities, ModelFavorite,
    NewThreadDefaults, OptionChoice, OptionDescriptor, OptionKind, ProviderAuth, ProviderModel,
    ProviderStatus, ServerConfig, ServerProvider, ServerSettings, ThreadEnvMode,
};
use tern_protocol::shell::{ModelSelection, ProjectShell};
use tern_protocol::usage_limits::UsageLimits;

use crate::claude_accounts::{Account, Home, KnownLimits, KnownWindow};
use crate::models::{self, OptionValue};

/// A server's providers: Codex and Claude Code signed in and ready, each
/// with a few models, and the Antigravity runtime not installed.
pub fn providers() -> Vec<ServerProvider> {
    let provider = |id: &str, display_name: &str| ServerProvider {
        instance_id: id.into(),
        driver: Some(id.into()),
        display_name: Some(display_name.into()),
        enabled: false,
        installed: false,
        version: None,
        binary_path: None,
        status: ProviderStatus::Disabled,
        auth: None,
        message: None,
        availability: None,
        supports_text_generation: None,
        receives_custom_skills: None,
        manages_global_skills: None,
        receives_custom_hooks: None,
        usage_limits: None,
        models: Vec::new(),
        setup: None,
        setup_mode: None,
        supported_runtime_modes: None,
        show_interaction_mode_toggle: None,
        supports_conversation_rollback: None,
        slash_commands: Vec::new(),
        skills: Vec::new(),
        hooks: Vec::new(),
        workspace_snapshots: None,
    };
    let model = |slug: &str, name: &str, short_name: Option<&str>, is_default| ProviderModel {
        slug: slug.into(),
        name: name.into(),
        short_name: short_name.map(str::to_owned),
        is_default,
        is_legacy: None,
        capabilities: None,
    };

    vec![
        ServerProvider {
            enabled: true,
            installed: true,
            version: Some("0.98.0".into()),
            binary_path: None,
            status: ProviderStatus::Ready,
            auth: Some(ProviderAuth {
                status: AuthStatus::Authenticated,
                kind: Some("chatgpt".into()),
                label: None,
                email: Some("dev@example.com".into()),
                can_logout: None,
            }),
            models: vec![
                model("gpt-5.5", "GPT-5.5", None, Some(true)),
                model("gpt-5.5-mini", "GPT-5.5 Mini", None, None),
            ],
            ..provider("codex", "Codex")
        },
        ServerProvider {
            enabled: true,
            installed: true,
            version: Some("2.4.1".into()),
            binary_path: None,
            status: ProviderStatus::Ready,
            auth: Some(ProviderAuth {
                status: AuthStatus::Authenticated,
                kind: None,
                label: Some("Claude Max Subscription".into()),
                email: None,
                can_logout: None,
            }),
            models: vec![
                model(
                    "claude-opus-5-5",
                    "Claude Opus 5.5",
                    Some("Opus 5.5"),
                    Some(true),
                ),
                model(
                    "claude-sonnet-5-5",
                    "Claude Sonnet 5.5",
                    Some("Sonnet 5.5"),
                    None,
                ),
            ],
            ..provider("claudeAgent", "Claude Code")
        },
        provider("antigravity", "Antigravity"),
    ]
}

/// Managed Google accounts for settings and model picker previews.
pub fn google_account_config() -> ServerConfig {
    let rows = [
        (
            "antigravity",
            "Google - Personal",
            "personal@example.invalid",
            Some("Google AI Pro"),
            true,
        ),
        (
            "antigravity_work",
            "Google - Work",
            "work@example.invalid",
            None,
            true,
        ),
        (
            "antigravity_studio",
            "Google - Studio",
            "studio@example.invalid",
            None,
            false,
        ),
    ];
    let providers = rows
        .iter()
        .map(|&(id, name, email, plan, signed_in)| {
            json!({
                "instanceId": id, "driver": "antigravity", "displayName": name,
                "enabled": true, "installed": true, "setupMode": "managed",
                "status": if signed_in { "ready" } else { "warning" },
                "auth": {
                    "status": if signed_in { "authenticated" } else { "unauthenticated" },
                    "type": "oauth-personal",
                    "email": signed_in.then_some(email), "label": plan,
                    "canLogout": signed_in,
                },
                "setup": { "canAuthenticate": true, "canInstall": true },
                "models": if signed_in {
                    json!([{ "slug": "gemini-pro", "name": "Gemini Pro" }])
                } else {
                    json!([])
                },
            })
        })
        .collect::<Vec<_>>();
    let saved = rows
        .into_iter()
        .map(|(id, name, ..)| {
            (
                id.to_owned(),
                json!({
                    "driver": "antigravity", "displayName": name, "enabled": true,
                    "config": { "setupMode": "managed" },
                }),
            )
        })
        .collect::<serde_json::Map<_, _>>();
    serde_json::from_value(json!({
        "providers": providers,
        "settings": { "providerInstances": saved },
    }))
    .unwrap_or_default()
}

/// Providers with rich model options (reasoning effort, speed, Ultracode, and
/// a legacy model) for the standalone `model_picker` example and tests.
pub fn model_picker_providers() -> Vec<ServerProvider> {
    let choice = |id: &str, label: &str, is_default| OptionChoice {
        id: id.into(),
        label: label.into(),
        is_default,
        description: None,
    };
    let select = |id: &str, label: &str, options: Vec<OptionChoice>| OptionDescriptor {
        id: id.into(),
        label: label.into(),
        kind: OptionKind::Select {
            options,
            prompt_injected_values: Vec::new(),
        },
        description: None,
        current_value: None,
        role: None,
    };
    let flag = |id: &str, label: &str| OptionDescriptor {
        id: id.into(),
        label: label.into(),
        kind: OptionKind::Boolean,
        description: None,
        current_value: None,
        role: None,
    };

    let mut list = providers();
    if let Some(codex) = list.iter_mut().find(|p| p.instance_id == "codex") {
        if let Some(gpt) = codex.models.iter_mut().find(|m| m.slug == "gpt-5.5") {
            gpt.capabilities = Some(ModelCapabilities {
                option_descriptors: vec![
                    select(
                        "effort",
                        "Reasoning Effort",
                        vec![
                            choice("low", "Low", None),
                            choice("medium", "Medium", Some(true)),
                            choice("high", "High", None),
                            choice("xhigh", "Extra High", None),
                        ],
                    ),
                    select(
                        "serviceTier",
                        "Service Tier",
                        vec![
                            choice("default", "Standard", Some(true)),
                            choice("fast", "Fast", None),
                        ],
                    ),
                ],
            });
        }
        codex.models.push(ProviderModel {
            slug: "gpt-5.1".into(),
            name: "GPT-5.1".into(),
            short_name: Some("GPT-5.1".into()),
            is_default: None,
            is_legacy: Some(true),
            capabilities: None,
        });
    }
    if let Some(claude) = list.iter_mut().find(|p| p.instance_id == "claudeAgent")
        && let Some(opus) = claude
            .models
            .iter_mut()
            .find(|m| m.slug == "claude-opus-5-5")
    {
        opus.capabilities = Some(ModelCapabilities {
            option_descriptors: vec![
                select(
                    "effort",
                    "Effort",
                    vec![
                        choice("low", "Low", None),
                        choice("medium", "Medium", None),
                        choice("high", "High", Some(true)),
                        choice("max", "Max", None),
                    ],
                ),
                flag("fastMode", "Fast Mode"),
                flag("ultracode", "Ultracode"),
            ],
        });
    }
    list
}

/// Default starred models matching [`model_picker_providers`].
pub fn model_picker_favorites() -> Vec<ModelFavorite> {
    vec![
        ModelFavorite {
            provider: "codex".into(),
            model: "gpt-5.5".into(),
        },
        ModelFavorite {
            provider: "claudeAgent".into(),
            model: "claude-opus-5-5".into(),
        },
    ]
}

/// A server that keeps new-thread defaults for itself and its projects, on
/// the [`model_picker_providers`]: new threads start on Claude Opus with high
/// effort, fall back to GPT-5.5, work in a new worktree and accept edits on
/// their own, and agents' threads may pick their own model.
pub fn new_thread_config() -> ServerConfig {
    let opus = ModelSelection(json!({ "instanceId": "claudeAgent", "model": "claude-opus-5-5" }));
    let gpt = ModelSelection(json!({ "instanceId": "codex", "model": "gpt-5.5" }));
    ServerConfig {
        providers: model_picker_providers(),
        settings: ServerSettings {
            new_thread_defaults: NewThreadDefaults {
                default_model_selection: Some(Some(models::with_option(
                    &opus,
                    "effort",
                    OptionValue::Choice("high".into()),
                ))),
                fallback_model_selection: Some(Some(gpt)),
                default_runtime_mode: Some("auto-accept-edits".into()),
                default_thread_env_mode: Some(ThreadEnvMode::Worktree),
                enforce_new_thread_defaults_for_agents: Some(false),
            },
            ..ServerSettings::default()
        },
        environment: Some(EnvironmentDescriptor {
            environment_id: "studio".into(),
            label: Some("Studio Mac".into()),
            platform: None,
            capabilities: EnvironmentCapabilities {
                new_thread_defaults: true,
                project_thread_defaults: true,
                ..EnvironmentCapabilities::default()
            },
        }),
        ..ServerConfig::default()
    }
}

/// A project on [`new_thread_config`]'s server whose new threads work in its
/// own folder and start on GPT-5.5, and take the rest from the server.
pub fn new_thread_project() -> ProjectShell {
    ProjectShell {
        id: ProjectId("project-demo".into()),
        title: "demo".into(),
        workspace_root: "/Users/me/Projects/demo".into(),
        archived_at: None,
        default_model_selection: Some(ModelSelection(
            json!({ "instanceId": "codex", "model": "gpt-5.5" }),
        )),
        default_thread_env_mode: Some(ThreadEnvMode::Local),
        fallback_model_selection: None,
        default_runtime_mode: None,
        repository_identity: None,
        created_at: "2026-12-01T09:00:00.000Z".into(),
        updated_at: "2026-12-01T09:00:00.000Z".into(),
    }
}

/// A server's providers with usage limits read three minutes before `now`,
/// for the thread panel's limits section: Codex near its session limit,
/// with a banked reset and a usage page; Claude Code with three windows;
/// and Antigravity, which needs the user to allow usage access first. Its
/// model groups, which each keep their own quotas, are in
/// [`antigravity_limits`].
pub fn usage_limits_providers(now: Timestamp) -> Vec<ServerProvider> {
    let at = |minutes: i64| (now + minutes.minutes()).to_string();
    let window = |id: &str, kind: &str, label: &str, used: f64, minutes: i64, duration: u32| {
        serde_json::json!({
            "id": id, "kind": kind, "label": label, "usedPercent": used,
            "resetsAt": at(minutes), "windowDurationMins": duration,
        })
    };
    let limits = |more: serde_json::Value| {
        let mut limits = serde_json::json!({ "checkedAt": at(-3), "windows": [] });
        if let (Some(limits), Some(more)) = (limits.as_object_mut(), more.as_object()) {
            limits.extend(more.clone());
        }
        serde_json::from_value(limits).ok()
    };
    let mut providers = providers();
    for provider in &mut providers {
        provider.usage_limits = match provider.instance_id.as_str() {
            "codex" => limits(serde_json::json!({
                "windows": [
                    window("primary", "session", "Session", 95., 42, 300),
                    window("secondary", "weekly", "Weekly", 63., 9 * 24 * 60, 10080),
                ],
                "resetCredits": { "availableCount": 1, "nextExpiresAt": at(4 * 24 * 60 + 90) },
                "externalUsage": { "label": "Usage dashboard", "url": "https://example.com/usage" },
            })),
            "claudeAgent" => limits(serde_json::json!({
                "windows": [
                    window("seven_day_fable", "weekly", "Weekly · Fable", 12., 3 * 24 * 60 + 200, 10080),
                    window("seven_day", "weekly", "Weekly", 41., 3 * 24 * 60 + 200, 10080),
                    window("five_hour", "session", "Session", 28.4, 130, 300),
                ],
            })),
            "antigravity" => {
                provider.enabled = true;
                provider.installed = true;
                provider.status = ProviderStatus::Ready;
                limits(serde_json::json!({ "needsUsageAccess": true }))
            }
            _ => None,
        };
    }
    providers
}

/// Antigravity's limits once the user allowed usage access, read at
/// `now`: its model groups, each with its own session and weekly quotas.
pub fn antigravity_limits(now: Timestamp) -> Option<UsageLimits> {
    let at = |minutes: i64| (now + minutes.minutes()).to_string();
    let window = |id: &str, kind: &str, label: &str, used: f64, minutes: i64, duration: u32| {
        serde_json::json!({
            "id": id, "kind": kind, "label": label, "usedPercent": used,
            "resetsAt": at(minutes), "windowDurationMins": duration,
        })
    };
    serde_json::from_value(serde_json::json!({
        "checkedAt": now.to_string(),
        "windows": [
            window("gemini_pro_5h", "session", "Session · Gemini Pro", 48., 165, 300),
            window("gemini_pro_weekly", "weekly", "Weekly · Gemini Pro", 82., 4 * 24 * 60 + 180, 10080),
            window("gemini_flash_5h", "session", "Session · Gemini Flash", 15., 250, 300),
        ],
    }))
    .ok()
}

/// The id of the fake account the CLI is signed in to.
pub const SIGNED_IN: &str = "account-1";

/// Four Claude accounts around `now`: the one in use, in the default home,
/// half used; one the user named, in a folder of its own, whose weekly
/// window is nearly full and resets in two days; one at its limit for
/// another hour; and one kept from before accounts had folders, which needs
/// a sign-in and whose limits tern has not seen.
pub fn claude_accounts(now: Timestamp) -> Vec<Account> {
    let account = |id: &str, email: &str| Account {
        id: id.into(),
        label: None,
        email: Some(email.into()),
        organization: None,
        home: Home::SignedOut,
        limits: None,
        comparison_limits: None,
        plan: None,
    };
    let profile = |folder: &str| Home::Profile {
        folder: folder.into(),
    };
    let checked_at = now.to_string();
    let limits = |windows| KnownLimits {
        checked_at: checked_at.clone(),
        windows,
    };
    let window = |id: &str, kind: &str, label: &str, used_percent, hours: i64| KnownWindow {
        id: id.into(),
        kind: kind.into(),
        label: label.into(),
        used_percent,
        resets_at: Some((now + hours.hours()).to_string()),
        burn: None,
        checked_at: None,
    };
    let session = |used, hours| window("five_hour", "session", "Session", used, hours);
    let weekly = |used, hours| window("seven_day", "weekly", "Weekly", used, hours);

    vec![
        Account {
            limits: Some(limits(vec![session(48., 3), weekly(31., 100)])),
            home: Home::Default,
            ..account(SIGNED_IN, "work@example.com")
        },
        Account {
            label: Some("Personal".into()),
            limits: Some(limits(vec![weekly(92., 48)])),
            home: profile("account-2"),
            ..account("account-2", "me@example.com")
        },
        Account {
            limits: Some(limits(vec![session(100., 1)])),
            home: profile("account-3"),
            ..account("account-3", "jiwoo.lee@example.com")
        },
        Account {
            organization: Some("Example Studio".into()),
            ..account("account-4", "studio@example.org")
        },
    ]
}
