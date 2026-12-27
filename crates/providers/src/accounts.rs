//! Several accounts of one agent, as upstream keeps them: each account is a
//! provider instance of its own, with its own home and sign-in. Codex
//! accounts are ChatGPT accounts, ported from `AddCodexAccountDialog.tsx`;
//! Google accounts are Antigravity instances, as upstream's Antigravity
//! guide adds one per Google account. Claude's accounts are not instances:
//! tern swaps the sign-in within one config folder (`claude_add`).
//!
//! Also the badge that tells accounts of one agent apart in the model
//! picker, from upstream's `providerInstanceDisplay.ts`.

pub mod order;

use crate::provider_settings::{self as settings, GoogleVia, Instance, Service};
use serde_json::{Map, Value, json};
use tern_protocol::server::{AuthStatus, ServerProvider};
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory as _};

const CODEX: &str = "codex";
const ANTIGRAVITY: &str = "antigravity";
/// What a Codex account's name starts with, as upstream names it.
const CHATGPT_PREFIX: &str = "ChatGPT - ";
const GOOGLE_PREFIX: &str = "Google - ";

/// Whether `service` adds an account as an instance of its own.
pub fn adds_instances(service: Service) -> bool {
    matches!(service, Service::Codex | Service::Google)
}

/// The instances of `service` the settings show, each an account: the one
/// [`settings::instance`] picks first, then the other saved instances of
/// its driver in the order of their names.
pub fn instances(
    service: Service,
    providers: &[ServerProvider],
    saved: &Map<String, Value>,
) -> Vec<Instance> {
    let first = settings::instance(service, providers, saved);
    let mut all: Vec<Instance> = first.iter().cloned().collect();
    if !adds_instances(service) {
        return all;
    }
    let driver = service.driver();
    let mut others: Vec<(String, String)> = saved
        .iter()
        .filter(|(id, value)| {
            driver_of(value) == Some(driver) && first.as_ref().is_none_or(|first| first.id != **id)
        })
        .map(|(id, value)| {
            let name =
                name(Some(value), settings::provider(providers, id)).unwrap_or_else(|| id.clone());
            (name.to_lowercase(), id.clone())
        })
        .collect();
    others.sort();
    all.extend(others.into_iter().map(|(_, id)| Instance {
        id,
        via: (service == Service::Google).then_some(GoogleVia::Antigravity),
    }));
    all
}

/// Whether `instance` is an account added beside the agent's first one,
/// which the settings can remove.
pub fn is_added(service: Service, instance: &str) -> bool {
    adds_instances(service) && instance != service.default_instance()
}

fn driver_of(value: &Value) -> Option<&str> {
    value.get("driver")?.as_str()
}

/// The name the user gave an instance, saved or as the server reports it.
pub fn name(saved: Option<&Value>, provider: Option<&ServerProvider>) -> Option<String> {
    saved
        .and_then(|saved| saved.get("displayName")?.as_str())
        .or_else(|| provider?.display_name.as_deref())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
}

/// The account metadata the Antigravity server reports for a signed-in instance.
#[derive(Debug, PartialEq, Eq)]
pub struct GoogleIdentity<'a> {
    pub email: Option<&'a str>,
    pub plan: Option<&'a str>,
}

pub fn google_identity(provider: &ServerProvider) -> Option<GoogleIdentity<'_>> {
    let auth = provider.auth.as_ref().filter(|auth| {
        provider.driver.as_deref() == Some(ANTIGRAVITY) && auth.status == AuthStatus::Authenticated
    })?;
    let email = auth
        .email
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // Older servers put the sign-in method here, including after authentication.
    let plan = auth.label.as_deref().map(str::trim).filter(|label| {
        !label.is_empty()
            && !auth
                .kind
                .as_deref()
                .is_some_and(|kind| kind.eq_ignore_ascii_case(label))
            && ![
                "Google account",
                "Gemini Enterprise",
                "Gemini API key",
                "Agent Platform",
            ]
            .iter()
            .any(|legacy| legacy.eq_ignore_ascii_case(label))
    });
    Some(GoogleIdentity { email, plan })
}

/// Use the effective mode when an older saved row leaves the mode unset.
pub fn removes_google_profile(
    instance: &str,
    saved: Option<&Value>,
    effective_mode: Option<&str>,
) -> bool {
    is_added(Service::Google, instance)
        && saved.is_some_and(|row| {
            driver_of(row) == Some(ANTIGRAVITY)
                && row["config"]["setupMode"].as_str().or(effective_mode) == Some("managed")
                && row["config"]["authMethod"]
                    .as_str()
                    .unwrap_or("oauth-personal")
                    == "oauth-personal"
        })
}

/// An account to add: the instance id, the name it shows, and the settings
/// to save for it.
#[derive(Debug, Clone, PartialEq)]
pub struct NewAccount {
    pub id: String,
    pub display_name: String,
    pub settings: Value,
}

/// The account `name` of `service` to add, beside the instances in
/// `saved`. `None` for a blank name or a service that does not add
/// instances.
///
/// Both services get a fresh UUID. An instance ID selects its profile on disk,
/// which can outlive the settings entry even when its name is reused.
pub fn new_account(service: Service, name: &str, saved: &Map<String, Value>) -> Option<NewAccount> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let fresh = |driver: &str| loop {
        let id = format!("{driver}_{}", uuid::Uuid::new_v4());
        if !saved.contains_key(&id) {
            break id;
        }
    };
    match service {
        Service::Codex => {
            let display_name = format!("{CHATGPT_PREFIX}{name}");
            Some(NewAccount {
                id: fresh(CODEX),
                settings: json!({
                    "driver": CODEX,
                    "displayName": display_name,
                    "enabled": true,
                    "config": { "enabled": true, "setupMode": "managed" },
                }),
                display_name,
            })
        }
        Service::Google => {
            let display_name = format!("{GOOGLE_PREFIX}{name}");
            // Without an explicit mode the desktop server uses the user's own agy.
            Some(NewAccount {
                id: fresh(ANTIGRAVITY),
                settings: json!({
                    "driver": ANTIGRAVITY,
                    "displayName": display_name,
                    "enabled": true,
                    "config": { "setupMode": "managed" },
                }),
                display_name,
            })
        }
        Service::Claude => None,
    }
}

/// The letters a badge shows for an account named `label`, as upstream's
/// `providerInstanceInitials`: the first letter of its first two words, or
/// the first two letters of a single word. Punctuation separates words, an
/// apostrophe inside a word does not, and a single camel-case word splits
/// at its humps.
pub fn initials(label: &str) -> String {
    let spaced: String = label
        .chars()
        .map(|char| {
            let punctuation = char.general_category_group() == GeneralCategoryGroup::Punctuation;
            if punctuation && char != '\'' && char != '’' {
                ' '
            } else {
                char
            }
        })
        .collect();
    let words = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .map(|word| word.trim_matches(['\'', '’']).to_owned())
            .filter(|word| !word.is_empty())
            .collect()
    };
    let mut found = words(&spaced);
    if found.len() == 1 {
        found = words(&split_humps(&found[0]));
    }
    match found.as_slice() {
        [] => String::new(),
        [word] => glyphs(word)
            .into_iter()
            .take(2)
            .collect::<String>()
            .to_uppercase(),
        [first, second, ..] => [first, second]
            .iter()
            .filter_map(|word| glyphs(word).into_iter().next())
            .collect::<String>()
            .to_uppercase(),
    }
}

/// `word` with a space where a lowercase letter meets an uppercase one.
fn split_humps(word: &str) -> String {
    let mut split = String::new();
    let mut last_lower = false;
    for char in word.chars() {
        if last_lower && char.is_uppercase() {
            split.push(' ');
        }
        last_lower = char.is_lowercase();
        split.push(char);
    }
    split
}

/// A word's letters, each with the combining marks after it.
fn glyphs(word: &str) -> Vec<String> {
    let mut glyphs: Vec<String> = Vec::new();
    for char in word.chars() {
        match glyphs.last_mut() {
            Some(last) if char.general_category_group() == GeneralCategoryGroup::Mark => {
                last.push(char)
            }
            _ => glyphs.push(char.to_string()),
        }
    }
    glyphs
}

/// Whether the model picker marks `driver`'s instance with its account's
/// initials, as upstream's `shouldShowInstanceBadge`: when another of the
/// instances listed, given by their drivers, runs on the same driver.
/// Local ACP programs share a generic icon even when only one is set up.
pub fn shows_badge<'a>(
    driver: Option<&str>,
    listed: impl IntoIterator<Item = Option<&'a str>>,
) -> bool {
    driver == Some("acpRegistry")
        || (driver.is_some() && listed.into_iter().filter(|other| *other == driver).count() > 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn google_identity_uses_authenticated_server_metadata_only() {
        let provider = |driver: &str, status: &str, kind: &str, label: Option<&str>| {
            serde_json::from_value(json!({
                "instanceId": "antigravity_work", "driver": driver,
                "models": [], "enabled": true, "installed": true, "status": "ready",
                "auth": {
                    "status": status, "type": kind, "label": label,
                    "email": " work@example.invalid ",
                },
            }))
            .unwrap()
        };
        let known = provider(
            ANTIGRAVITY,
            "authenticated",
            "oauth-personal",
            Some(" Google AI Pro "),
        );
        assert_eq!(
            google_identity(&known),
            Some(GoogleIdentity {
                email: Some("work@example.invalid"),
                plan: Some("Google AI Pro"),
            })
        );
        for label in [
            None,
            Some(" "),
            Some("Google account"),
            Some("oauth-personal"),
        ] {
            let provider = provider(ANTIGRAVITY, "authenticated", "oauth-personal", label);
            assert_eq!(
                google_identity(&provider),
                Some(GoogleIdentity {
                    email: Some("work@example.invalid"),
                    plan: None,
                })
            );
        }
        for (kind, label) in [
            ("oauth-business", "Gemini Enterprise"),
            ("gemini-api-key", "Gemini API key"),
            ("agent-platform", "Agent Platform"),
        ] {
            let provider = provider(ANTIGRAVITY, "authenticated", kind, Some(label));
            assert_eq!(google_identity(&provider).unwrap().plan, None);
        }
        for status in ["unauthenticated", "unknown"] {
            assert_eq!(
                google_identity(&provider(
                    ANTIGRAVITY,
                    status,
                    "oauth-personal",
                    Some("Google AI Pro")
                )),
                None
            );
        }
        assert_eq!(
            google_identity(&provider(CODEX, "authenticated", "chatgpt", Some("Pro"))),
            None
        );
    }

    #[test]
    fn only_managed_additional_google_accounts_remove_a_profile() {
        let legacy = json!({"driver":"antigravity"});
        assert!(removes_google_profile(
            "work",
            Some(&legacy),
            Some("managed")
        ));
        assert!(!removes_google_profile(
            "work",
            Some(&legacy),
            Some("existing")
        ));
        let managed = json!({"driver": "antigravity", "config": {"setupMode": "managed"}});
        assert!(removes_google_profile(
            "antigravity_work",
            Some(&managed),
            None
        ));
        assert!(!removes_google_profile("antigravity", Some(&managed), None));
        for row in [
            json!({"driver": "antigravity", "config": {"setupMode": "existing"}}),
            json!({"driver": "antigravity"}),
            json!({"driver": "antigravity", "config": {"setupMode": "managed", "authMethod": "oauth-business"}}),
            json!({"driver": "codex", "config": {"setupMode": "managed"}}),
        ] {
            assert!(!removes_google_profile(
                "antigravity_work",
                Some(&row),
                None
            ));
        }
        assert!(!removes_google_profile("antigravity_work", None, None));
    }

    #[test]
    fn codex_accounts_follow_the_first_by_name() {
        let saved = saved(json!({
            "codex_b": { "driver": "codex", "displayName": "ChatGPT - Work" },
            "codex_a": { "driver": "codex", "displayName": "ChatGPT - Personal" },
            "claudeAgent": { "driver": "claudeAgent" },
            "antigravity_x": { "driver": "antigravity" },
        }));
        let ids: Vec<String> = instances(Service::Codex, &[], &saved)
            .into_iter()
            .map(|instance| instance.id)
            .collect();
        assert_eq!(ids, ["codex", "codex_a", "codex_b"]);
        let claude = instances(Service::Claude, &[], &saved);
        assert_eq!(claude.len(), 1);
    }

    #[test]
    fn google_has_accounts_once_added() {
        let none = saved(json!({ "antigravity_work": { "driver": "antigravity" } }));
        let ids: Vec<String> = instances(Service::Google, &[], &none)
            .into_iter()
            .map(|instance| instance.id)
            .collect();
        // The first Google instance is the one saved first.
        assert_eq!(ids.len(), 1);
        let both = saved(json!({
            "antigravity": { "driver": "antigravity" },
            "antigravity_work": { "driver": "antigravity", "displayName": "Google - Work" },
        }));
        let ids: Vec<String> = instances(Service::Google, &[], &both)
            .into_iter()
            .map(|instance| instance.id)
            .collect();
        assert_eq!(ids, ["antigravity", "antigravity_work"]);
        assert!(is_added(Service::Google, "antigravity_work"));
        assert!(!is_added(Service::Google, "antigravity"));
        assert!(!is_added(Service::Claude, "claudeAgent"));
    }

    #[test]
    fn a_codex_account_runs_its_own_codex_signed_in_with_chatgpt() {
        let account = new_account(Service::Codex, "  Work ", &Map::new()).unwrap();
        assert!(account.id.starts_with("codex_"));
        assert!(account.id.len() <= 64);
        assert_eq!(account.display_name, "ChatGPT - Work");
        assert_eq!(
            account.settings,
            json!({
                "driver": "codex",
                "displayName": "ChatGPT - Work",
                "enabled": true,
                "config": { "enabled": true, "setupMode": "managed" },
            })
        );
        let again = new_account(Service::Codex, "Work", &Map::new()).unwrap();
        assert_ne!(account.id, again.id);
        assert_eq!(new_account(Service::Codex, "  ", &Map::new()), None);
        assert_eq!(new_account(Service::Claude, "Work", &Map::new()), None);
    }

    #[test]
    fn an_added_google_account_has_its_own_managed_profile() {
        let taken = saved(json!({
            "antigravity": { "driver": "antigravity", "config": { "setupMode": "existing" } },
            "antigravity_work": { "driver": "antigravity" },
            "antigravity_work_2": { "driver": "antigravity" },
        }));
        let account = new_account(Service::Google, "Work", &taken).unwrap();
        assert!(!taken.contains_key(&account.id));
        assert_eq!(account.display_name, "Google - Work");
        assert_eq!(account.settings["driver"], "antigravity");
        assert_eq!(account.settings["enabled"], true);
        assert_eq!(account.settings["config"]["setupMode"], "managed");
        let korean = new_account(Service::Google, "회사", &Map::new()).unwrap();
        assert!(korean.id.starts_with("antigravity_"));
        assert_eq!(korean.display_name, "Google - 회사");
        assert_eq!(korean.settings["config"]["setupMode"], "managed");
    }

    #[test]
    fn readding_a_google_account_does_not_reopen_the_removed_profile() {
        for name in ["Work", "My  Team!", "회사", &"a".repeat(80)] {
            let add = || new_account(Service::Google, name, &Map::new()).unwrap();
            let first = add();
            let second = add();
            assert_ne!(first.id, second.id);
            assert_eq!(first.display_name, second.display_name);
            assert!(first.id.len() <= 64);
            assert!(uuid::Uuid::parse_str(first.id.strip_prefix("antigravity_").unwrap()).is_ok());
        }
    }

    #[test]
    fn initials_as_upstream_makes_them() {
        assert_eq!(initials("ChatGPT - Work"), "CW");
        assert_eq!(initials("ChatGPT - Personal"), "CP");
        assert_eq!(initials("Codex"), "CO");
        assert_eq!(initials("Codex (hub)"), "CH");
        assert_eq!(initials("Theo's Codex"), "TC");
        assert_eq!(initials("Codex 'hub'"), "CH");
        assert_eq!(initials("ClaudeProx"), "CP");
        assert_eq!(initials("ClaudeProx Work"), "CW");
        assert_eq!(initials("Google - 회사"), "G회");
        assert_eq!(initials("  "), "");
    }

    #[test]
    fn a_badge_identifies_an_acp_program_or_one_of_several_accounts() {
        let listed = [Some("codex"), Some("codex"), Some("claudeAgent")];
        assert!(shows_badge(Some("acpRegistry"), [Some("acpRegistry")]));
        assert!(shows_badge(Some("codex"), listed));
        assert!(!shows_badge(Some("claudeAgent"), listed));
        assert!(!shows_badge(None, [None, None]));
    }

    #[test]
    fn a_name_saved_wins_over_the_servers() {
        let value = json!({ "displayName": " Mine " });
        assert_eq!(name(Some(&value), None), Some("Mine".into()));
        assert_eq!(name(Some(&json!({})), None), None);
    }
}
