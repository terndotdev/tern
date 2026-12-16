//! Whether a provider can run a thread now, and what the composer says when
//! the thread's provider cannot.
//!
//! Ported from `getProviderStatusBannerKey` and `getProviderStatusMessage` in
//! `upstream/apps/web/src/components/chat/ProviderStatusBanner.tsx`, and from
//! `isProviderInstancePickerReady` and `resolveSelectableProviderInstanceEntry`
//! in `upstream/apps/web/src/providerInstances.ts`, without the parts for
//! provider setup, sub-providers and version advisories tern does not have.

use serde_json::json;
use tern_protocol::server::{AuthStatus, ProviderStatus, ServerProvider};
use tern_protocol::shell::ModelSelection;

/// How ready a provider the user turned on is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    /// It runs, but the server warns about something, such as a late model
    /// list.
    Limited,
    /// Its CLI is not signed in.
    SignedOut,
    /// Its CLI is not on the server's computer.
    NotInstalled,
    /// Its check failed, or it cannot run on this server at all.
    Unavailable,
    /// Claude Code, whose server has no Claude Agent SDK yet. A message to
    /// it waits while the app asks to install the SDK, so it can be picked
    /// and sent to.
    NeedsSdk,
}

impl Readiness {
    /// Whether a thread can be sent to it.
    pub fn is_usable(self) -> bool {
        matches!(self, Self::Ready | Self::Limited | Self::NeedsSdk)
    }
}

/// How the server's message for a Claude instance without the Claude Agent
/// SDK starts (`SDK_MISSING_MESSAGE` in `tern-server-claude`).
pub const CLAUDE_SDK_MISSING: &str = "The Claude Agent SDK is not installed.";

/// Whether `provider` is a Claude instance whose server says it has no
/// Claude Agent SDK.
pub fn lacks_claude_sdk(provider: &ServerProvider) -> bool {
    provider.status == ProviderStatus::Error
        && provider
            .message
            .as_deref()
            .is_some_and(|message| message.trim_start().starts_with(CLAUDE_SDK_MISSING))
}

/// How the server's message for a Claude instance whose Claude Code CLI it
/// cannot find starts (`version_failure` in `tern-server-providers`).
pub const CLAUDE_CLI_MISSING: &str = "Claude Agent CLI (`claude`) was not found";

/// Whether `provider` is a Claude instance whose server looked for Claude
/// Code's CLI and did not find it. The Claude Agent SDK does not bring it.
pub fn lacks_claude_cli(provider: &ServerProvider) -> bool {
    provider.status == ProviderStatus::Error
        && !provider.installed
        && provider
            .message
            .as_deref()
            .is_some_and(|message| message.trim_start().starts_with(CLAUDE_CLI_MISSING))
}

/// How ready `provider` is, or `None` when the user turned it off, so the
/// app neither offers it nor speaks of it.
pub fn readiness(provider: &ServerProvider) -> Option<Readiness> {
    if !provider.enabled || provider.status == ProviderStatus::Disabled {
        return None;
    }
    let signed_out = provider
        .auth
        .as_ref()
        .is_some_and(|auth| auth.status == AuthStatus::Unauthenticated);
    Some(if provider.availability.as_deref() == Some("unavailable") {
        Readiness::Unavailable
    } else if !provider.installed {
        Readiness::NotInstalled
    } else if signed_out {
        Readiness::SignedOut
    } else if lacks_claude_sdk(provider) {
        Readiness::NeedsSdk
    } else {
        match provider.status {
            ProviderStatus::Ready => Readiness::Ready,
            ProviderStatus::Warning => Readiness::Limited,
            _ => Readiness::Unavailable,
        }
    })
}

/// Whether `provider` can run a thread now.
pub fn is_usable(provider: &ServerProvider) -> bool {
    readiness(provider).is_some_and(Readiness::is_usable)
}

/// The provider a model selection names.
pub fn instance_of(selection: &ModelSelection) -> Option<&str> {
    selection.0.get("instanceId")?.as_str()
}

/// What a provider goes by: its display name, else its instance id.
pub fn name(provider: &ServerProvider) -> &str {
    provider
        .display_name
        .as_deref()
        .unwrap_or(&provider.instance_id)
}

/// The model to start with on the first provider that can run, in the
/// server's order: its default model, else its first. `None` when no
/// provider can run or none lists a model.
pub fn first_usable(providers: &[ServerProvider]) -> Option<ModelSelection> {
    providers
        .iter()
        .filter(|provider| is_usable(provider))
        .find_map(|provider| {
            let model = provider
                .models
                .iter()
                .find(|model| model.is_default == Some(true))
                .or(provider.models.first())?;
            Some(ModelSelection(json!({
                "instanceId": provider.instance_id,
                "model": model.slug,
            })))
        })
}

/// `selection` when its provider can run, else the first provider's model
/// that can, as upstream picks a new thread's model. `selection` stays when
/// the server has not listed its providers yet or none can run, so the
/// composer still names it and says why.
pub fn usable_or_first(
    selection: Option<ModelSelection>,
    providers: &[ServerProvider],
) -> Option<ModelSelection> {
    if providers.is_empty() {
        return selection;
    }
    let usable = selection.as_ref().is_some_and(|selection| {
        instance_of(selection).is_some_and(|instance| {
            providers
                .iter()
                .any(|provider| provider.instance_id == instance && is_usable(provider))
        })
    });
    if usable {
        return selection;
    }
    first_usable(providers).or(selection)
}

/// What the notice above the composer says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    SignedOut,
    NotInstalled,
    Unavailable,
    Limited,
    /// No provider can run, for a new thread.
    NoneReady,
}

/// The notice above the composer about the provider it sends to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    /// The provider to check again, or `None` to check them all.
    pub instance_id: Option<String>,
    /// What the provider goes by.
    pub provider: String,
    /// The server's own reason, for a failed check.
    pub detail: Option<String>,
}

/// The notice for a composer sending to `selection`, or `None` when its
/// provider is ready or the server has not listed providers yet.
///
/// A new thread (`new_thread`) whose model no provider can run says that
/// none can, since its model was already moved to any that could.
pub fn notice(
    providers: &[ServerProvider],
    selection: Option<&ModelSelection>,
    new_thread: bool,
) -> Option<Notice> {
    if providers.is_empty() {
        return None;
    }
    let none_ready = || Notice {
        kind: NoticeKind::NoneReady,
        instance_id: None,
        provider: String::new(),
        detail: None,
    };
    let Some(instance) = selection.and_then(instance_of) else {
        return (new_thread && !providers.iter().any(is_usable)).then(none_ready);
    };
    let provider = providers
        .iter()
        .find(|provider| provider.instance_id == instance);
    let readiness = provider.and_then(readiness);
    // A new thread's model moved to any provider that could run it already.
    if new_thread && !providers.iter().any(is_usable) {
        return Some(none_ready());
    }
    let kind = match readiness {
        // Sending asks to install the SDK, which says all there is to say.
        Some(Readiness::Ready | Readiness::NeedsSdk) => return None,
        Some(Readiness::Limited) => NoticeKind::Limited,
        Some(Readiness::SignedOut) => NoticeKind::SignedOut,
        Some(Readiness::NotInstalled) => NoticeKind::NotInstalled,
        // Turned off, or gone from the server.
        Some(Readiness::Unavailable) | None => NoticeKind::Unavailable,
    };
    Some(Notice {
        kind,
        instance_id: Some(instance.to_owned()),
        provider: provider.map_or(instance, name).to_owned(),
        detail: provider
            .and_then(|provider| provider.message.clone())
            .filter(|message| !message.trim().is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn provider(instance: &str, fields: Value) -> ServerProvider {
        let mut value = json!({
            "instanceId": instance, "displayName": instance.to_uppercase(),
            "enabled": true, "installed": true, "status": "ready",
            "auth": { "status": "authenticated" },
            "models": [
                { "slug": "small", "name": "Small" },
                { "slug": "big", "name": "Big", "isDefault": true },
            ],
        });
        for (key, field) in fields.as_object().unwrap() {
            value[key] = field.clone();
        }
        serde_json::from_value(value).unwrap()
    }

    fn signed_out(instance: &str) -> ServerProvider {
        provider(
            instance,
            json!({
                "status": "error", "auth": { "status": "unauthenticated" }, "models": [],
                "message": "Codex CLI is not authenticated. Run `codex login` and try again.",
            }),
        )
    }

    fn model(instance: &str, slug: &str) -> ModelSelection {
        ModelSelection(json!({ "instanceId": instance, "model": slug }))
    }

    #[test]
    fn readiness_follows_the_providers_status() {
        assert_eq!(readiness(&provider("a", json!({}))), Some(Readiness::Ready));
        assert_eq!(readiness(&signed_out("a")), Some(Readiness::SignedOut));
        assert_eq!(
            readiness(&provider(
                "a",
                json!({ "installed": false, "status": "error" })
            )),
            Some(Readiness::NotInstalled)
        );
        assert_eq!(
            readiness(&provider("a", json!({ "status": "error" }))),
            Some(Readiness::Unavailable)
        );
        assert_eq!(
            readiness(&provider("a", json!({ "availability": "unavailable" }))),
            Some(Readiness::Unavailable)
        );
        assert_eq!(
            readiness(&provider("a", json!({ "status": "warning" }))),
            Some(Readiness::Limited)
        );
        // One the user turned off is neither offered nor spoken of.
        assert_eq!(readiness(&provider("a", json!({ "enabled": false }))), None);
        assert_eq!(
            readiness(&provider("a", json!({ "status": "disabled" }))),
            None
        );
    }

    #[test]
    fn claude_without_its_sdk_can_be_picked_and_sent_to() {
        let missing = provider(
            "claudeAgent",
            json!({
                "status": "error", "auth": { "status": "unknown" },
                "message": "The Claude Agent SDK is not installed. Install it from Claude Code in tern's settings.",
            }),
        );
        assert_eq!(readiness(&missing), Some(Readiness::NeedsSdk));
        assert!(is_usable(&missing));
        // The composer says nothing: sending asks to install it.
        let selection = model("claudeAgent", "big");
        assert_eq!(
            notice(std::slice::from_ref(&missing), Some(&selection), false),
            None
        );
        assert_eq!(
            usable_or_first(Some(selection.clone()), &[missing]),
            Some(selection)
        );
    }

    #[test]
    fn only_ready_or_limited_providers_can_run() {
        assert!(is_usable(&provider("a", json!({}))));
        assert!(is_usable(&provider("a", json!({ "status": "warning" }))));
        assert!(!is_usable(&signed_out("a")));
        assert!(!is_usable(&provider("a", json!({ "installed": false }))));
        assert!(!is_usable(&provider("a", json!({ "status": "error" }))));
        assert!(!is_usable(&provider("a", json!({ "enabled": false }))));
    }

    #[test]
    fn a_model_whose_provider_cannot_run_moves_to_the_first_that_can() {
        let providers = [signed_out("codex"), provider("claude", json!({}))];
        assert_eq!(
            usable_or_first(Some(model("codex", "gpt-5")), &providers),
            Some(model("claude", "big"))
        );
        // One that can run stays.
        assert_eq!(
            usable_or_first(Some(model("claude", "small")), &providers),
            Some(model("claude", "small"))
        );
        // A provider the server no longer lists cannot run.
        assert_eq!(
            usable_or_first(Some(model("gone", "x")), &providers),
            Some(model("claude", "big"))
        );
        // Nothing named a model: the first that can run.
        assert_eq!(
            usable_or_first(None, &providers),
            Some(model("claude", "big"))
        );
    }

    #[test]
    fn the_first_usable_provider_without_a_default_starts_on_its_first_model() {
        let providers = [
            provider("off", json!({ "enabled": false })),
            provider(
                "plain",
                json!({ "models": [{ "slug": "only", "name": "Only" }] }),
            ),
        ];
        assert_eq!(first_usable(&providers), Some(model("plain", "only")));
    }

    #[test]
    fn the_model_stays_when_nothing_can_run_or_nothing_is_known() {
        let none_ready = [signed_out("codex")];
        assert_eq!(
            usable_or_first(Some(model("codex", "gpt-5")), &none_ready),
            Some(model("codex", "gpt-5"))
        );
        assert_eq!(usable_or_first(None, &none_ready), None);
        // The server has not listed its providers yet.
        assert_eq!(
            usable_or_first(Some(model("codex", "gpt-5")), &[]),
            Some(model("codex", "gpt-5"))
        );
    }

    fn kind(
        providers: &[ServerProvider],
        selection: Option<ModelSelection>,
        new: bool,
    ) -> Option<NoticeKind> {
        notice(providers, selection.as_ref(), new).map(|notice| notice.kind)
    }

    #[test]
    fn the_notice_says_why_the_threads_provider_cannot_run() {
        let providers = [
            signed_out("codex"),
            provider("claude", json!({})),
            provider("cursor", json!({ "installed": false })),
            provider("broken", json!({ "status": "error" })),
            provider("slow", json!({ "status": "warning" })),
            provider("off", json!({ "enabled": false })),
        ];
        let notice_for = |instance: &str| kind(&providers, Some(model(instance, "m")), false);
        assert_eq!(notice_for("claude"), None);
        assert_eq!(notice_for("codex"), Some(NoticeKind::SignedOut));
        assert_eq!(notice_for("cursor"), Some(NoticeKind::NotInstalled));
        assert_eq!(notice_for("broken"), Some(NoticeKind::Unavailable));
        assert_eq!(notice_for("slow"), Some(NoticeKind::Limited));
        assert_eq!(notice_for("off"), Some(NoticeKind::Unavailable));
        assert_eq!(notice_for("gone"), Some(NoticeKind::Unavailable));
    }

    #[test]
    fn the_notice_names_the_provider_and_keeps_the_servers_reason() {
        let providers = [signed_out("codex")];
        let notice = notice(&providers, Some(&model("codex", "gpt-5")), false).unwrap();
        assert_eq!(notice.instance_id.as_deref(), Some("codex"));
        assert_eq!(notice.provider, "CODEX");
        assert!(notice.detail.unwrap().contains("codex login"));
    }

    #[test]
    fn a_new_thread_says_when_no_provider_can_run() {
        let none_ready = [
            signed_out("codex"),
            provider("cursor", json!({ "installed": false })),
        ];
        assert_eq!(
            kind(&none_ready, Some(model("codex", "gpt-5")), true),
            Some(NoticeKind::NoneReady)
        );
        assert_eq!(kind(&none_ready, None, true), Some(NoticeKind::NoneReady));
        // A thread that exists still says why its own provider cannot run.
        assert_eq!(
            kind(&none_ready, Some(model("codex", "gpt-5")), false),
            Some(NoticeKind::SignedOut)
        );
        // A new thread with a provider that can run says nothing.
        let ready = [signed_out("codex"), provider("claude", json!({}))];
        assert_eq!(kind(&ready, Some(model("claude", "big")), true), None);
    }

    #[test]
    fn no_notice_before_the_server_lists_providers() {
        assert_eq!(kind(&[], Some(model("codex", "gpt-5")), false), None);
        assert_eq!(kind(&[], None, true), None);
    }
}
