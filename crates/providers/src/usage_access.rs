//! Allowing a server to read a provider's usage: which instance may ask the
//! user, whether what they reviewed still stands when they agree, and what
//! came of it.

use serde_json::Value;
use tern_core::RpcError;
use tern_protocol::server::{ServerConfig, ServerProvider, ServerSettings, UpdateSettingsInput};

use crate::provider_settings::{Service, is_enabled};
use crate::usage_limits::{self, LimitsState};

/// Where the user is asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The thread panel's limits, for a provider that shows none without it.
    Thread,
    /// The Usage page, which requests transcript access independently of live
    /// limit reports.
    Page,
}

/// The provider instance a question is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub source: Source,
    pub instance: String,
    pub driver: String,
}

/// A question about one provider instance, with its settings as the user
/// reviews them.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    subject: Subject,
    saved: Option<Value>,
}

impl Ask {
    /// The question about `subject` on the server that sent `config`, or
    /// `None` when there is nothing to allow.
    pub fn new(subject: Subject, config: &ServerConfig) -> Option<Self> {
        let saved = config.settings.provider_instances.get(&subject.instance);
        let can_request = can_request(&subject.instance, &subject.driver, saved);
        let ask = Self {
            subject,
            saved: saved.cloned(),
        };
        (can_request && ask.still_needed(&config.providers)).then_some(ask)
    }

    /// Whether `providers` still have a reason to ask.
    pub fn still_needed(&self, providers: &[ServerProvider]) -> bool {
        match self.subject.source {
            Source::Thread => {
                still_needs_limits(providers, &self.subject.instance, &self.subject.driver)
            }
            Source::Page => true,
        }
    }

    /// Whether `settings` keep the instance as the user reviewed it.
    pub fn unchanged(&self, settings: &ServerSettings) -> bool {
        same_saved(settings, &self.subject.instance, self.saved.as_ref())
    }

    /// The change that allows it, only while the server keeps the instance as
    /// the user reviewed it.
    pub fn request(&self) -> UpdateSettingsInput {
        UpdateSettingsInput::allow_usage_access_if_unchanged(
            &self.subject.instance,
            &self.subject.driver,
            self.saved.as_ref(),
        )
    }
}

fn still_needs_limits(providers: &[ServerProvider], instance: &str, driver: &str) -> bool {
    usage_limits::providers(providers).iter().any(|item| {
        item.instance_id == instance
            && item.driver.unwrap_or(item.instance_id) == driver
            && matches!(item.state, LimitsState::NeedsAccess)
    })
}

fn same_saved(settings: &ServerSettings, instance: &str, saved: Option<&Value>) -> bool {
    settings.provider_instances.get(instance) == saved
}

fn can_request(instance: &str, driver: &str, saved: Option<&Value>) -> bool {
    is_enabled(saved, driver)
        && match saved {
            Some(entry) => entry["driver"] == driver && entry["usageAccess"].is_null(),
            None => Service::ALL
                .iter()
                .any(|s| s.default_instance() == instance && s.driver() == driver),
        }
}

/// Why access the user allowed may not be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    /// The instance's settings changed since the user reviewed them.
    Changed,
    /// The server is too old to save it.
    OldServer,
    /// The server's answer did not come, or was another failure.
    Unconfirmed,
}

/// Sends the confirmed grant with `write` and reads the settings again with
/// `refresh` when they had changed. Gives the settings to take in, unless
/// `revision` gives another one meanwhile, as newer ones came, and what to tell
/// the user.
///
/// Both calls are lazy and tied to the same session. A conflict consumes the
/// decision. Only a read may follow it, never an unconditional write.
pub async fn grant<Revision: PartialEq>(
    revision: impl Fn() -> Revision,
    write: impl Future<Output = Result<ServerSettings, RpcError>>,
    refresh: impl Future<Output = Result<ServerSettings, RpcError>>,
) -> (Option<ServerSettings>, Option<Notice>) {
    let mut before = revision();
    let (settings, notice) = match write.await {
        Ok(settings) => (Some(settings), None),
        Err(RpcError::Failed(error)) if error["_tag"] == "ProviderInstanceConflict" => {
            before = revision();
            (refresh.await.ok(), Some(Notice::Changed))
        }
        Err(RpcError::Failed(error))
            if error["_tag"] == "ServerSettingsError"
                && error["operation"] == "normalize"
                && error["cause"].as_str().is_some_and(|cause| {
                    cause.contains("unknown variant `allowUsageAccessIfUnchanged`")
                }) =>
        {
            return (None, Some(Notice::OldServer));
        }
        Err(_) => return (None, Some(Notice::Unconfirmed)),
    };
    // A subscription may have delivered a newer full snapshot during either RPC.
    (settings.filter(|_| before == revision()), notice)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use serde_json::json;

    use super::*;

    #[test]
    fn page_and_thread_review_only_an_eligible_entry() {
        let mut config: ServerConfig = serde_json::from_value(json!({
            "providers": [{"instanceId":"work", "driver":"codex", "enabled":true,
                "installed":true, "status":"ready", "models":[],
                "usageLimits":{"checkedAt":"2026-12-17T00:00:00Z","needsUsageAccess":true}}],
            "settings":{"providerInstances":{"work":{"driver":"codex","label":"selected"}}}
        }))
        .unwrap();
        let ask = |source, config: &ServerConfig, driver: &str| {
            let subject = Subject {
                source,
                instance: "work".into(),
                driver: driver.into(),
            };
            Ask::new(subject, config).is_some()
        };
        for source in [Source::Page, Source::Thread] {
            assert!(ask(source, &config, "codex"));
            assert!(!ask(source, &config, "claudeAgent"));
        }
        config.providers.clear();
        assert!(ask(Source::Page, &config, "codex"));
        assert!(!ask(Source::Thread, &config, "codex"));
        config.settings.provider_instances.clear();
        assert!(!ask(Source::Page, &config, "codex"));
    }

    async fn conflict() -> Result<ServerSettings, RpcError> {
        Err(RpcError::Failed(json!({"_tag":"ProviderInstanceConflict"})))
    }

    #[tokio::test]
    async fn conflict_reads_once_and_discards_a_refresh_overtaken_by_a_notification() {
        let revision = Cell::new(0);
        let refreshed: ServerSettings = serde_json::from_value(json!({
            "providerInstances":{"work":{"driver":"codex","label":"changed"}}
        }))
        .unwrap();
        let result = grant(|| revision.get(), conflict(), async {
            Ok(refreshed.clone())
        })
        .await;
        assert_eq!(result, (Some(refreshed.clone()), Some(Notice::Changed)));
        let late = grant(|| revision.get(), conflict(), async {
            revision.set(1);
            Ok(refreshed)
        })
        .await;
        assert_eq!(late, (None, Some(Notice::Changed)));
        let interrupted = grant(|| revision.get(), conflict(), async {
            Err(RpcError::Interrupted)
        })
        .await;
        assert_eq!(interrupted, (None, Some(Notice::Changed)));
    }

    #[tokio::test]
    async fn success_and_legacy_rejection_issue_no_follow_up_request() {
        let revision = Cell::new(0);
        let refresh = || async { panic!("unexpected refresh") };
        let success = grant(
            || revision.get(),
            async { Ok(ServerSettings::default()) },
            refresh(),
        )
        .await;
        assert_eq!(success, (Some(ServerSettings::default()), None));
        let legacy = RpcError::Failed(json!({
            "_tag":"ServerSettingsError","operation":"normalize",
            "settingsPath":"/fake/private/path",
            "cause":"unknown variant `allowUsageAccessIfUnchanged`, expected one of `create`, `upsert`, `remove`"
        }));
        let result = grant(|| revision.get(), async { Err(legacy) }, refresh()).await;
        assert_eq!(result, (None, Some(Notice::OldServer)));
        let lost = grant(
            || revision.get(),
            async { Err(RpcError::Closed("fake private detail".into())) },
            refresh(),
        )
        .await;
        assert_eq!(lost, (None, Some(Notice::Unconfirmed)));
    }

    #[test]
    fn limits_prompt_requires_the_same_eligible_provider() {
        let mut provider: ServerProvider = serde_json::from_value(json!({
            "instanceId":"shared", "driver":"codex", "enabled":true, "installed":true,
            "status":"ready", "models":[], "usageLimits":{"checkedAt":"2026-12-17T00:00:00Z","needsUsageAccess":true}
        })).unwrap();
        let valid =
            |p: &ServerProvider| still_needs_limits(std::slice::from_ref(p), "shared", "codex");
        assert!(valid(&provider));
        assert!(!still_needs_limits(&[], "shared", "codex"));
        assert!(!still_needs_limits(
            std::slice::from_ref(&provider),
            "shared",
            "claudeAgent"
        ));
        provider.installed = false;
        assert!(!valid(&provider));
        provider.installed = true;
        provider.usage_limits = None;
        assert!(!valid(&provider));
    }

    #[test]
    fn only_implicit_defaults_may_start_without_settings() {
        assert!(can_request("codex", "codex", None));
        assert!(!can_request("custom", "codex", None));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"claudeAgent"}))
        ));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"codex","enabled":false}))
        ));
        assert!(!can_request(
            "custom",
            "codex",
            Some(&json!({"driver":"codex","usageAccess":"denied"}))
        ));
    }

    #[test]
    fn settings_read_checks_only_the_prompted_entry() {
        let mut settings = ServerSettings::default();
        let saved = json!({"driver":"codex", "label":"first"});
        assert!(!same_saved(&settings, "shared", Some(&saved)));
        settings
            .provider_instances
            .insert("shared".into(), saved.clone());
        settings
            .provider_instances
            .insert("other".into(), json!({}));
        assert!(same_saved(&settings, "shared", Some(&saved)));
        assert!(!same_saved(&settings, "shared", None));
        settings.provider_instances["shared"]["label"] = json!("second");
        assert!(!same_saved(&settings, "shared", Some(&saved)));
    }
}
