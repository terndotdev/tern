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
use tern_protocol::server::ServerProvider;
use unicode_properties::{GeneralCategoryGroup, UnicodeGeneralCategory as _};

const CODEX: &str = "codex";
const ANTIGRAVITY: &str = "antigravity";
/// What a Codex account's name starts with, as upstream names it.
const CHATGPT_PREFIX: &str = "ChatGPT - ";
const GOOGLE_PREFIX: &str = "Google - ";
/// The longest provider instance id the server takes.
const MAX_ID: usize = 64;
/// The longest slug of a name in an id, so the driver fits before it.
const MAX_SLUG: usize = 48;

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
/// A Codex account is `ChatGPT - <name>`, with an id of a fresh UUID and
/// the server's own Codex, signed in with ChatGPT, as upstream's
/// `AddCodexAccountDialog`. A Google account is `Google - <name>`, with an
/// id made from the name as upstream's `deriveAvailableInstanceId`, or a
/// fresh one when the name has no Latin letters or digits.
pub fn new_account(service: Service, name: &str, saved: &Map<String, Value>) -> Option<NewAccount> {
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    let fresh = |driver: &str| format!("{driver}_{}", uuid::Uuid::new_v4());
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
            let id = available_id(ANTIGRAVITY, name, saved).unwrap_or_else(|| fresh(ANTIGRAVITY));
            // Without an explicit mode the desktop server uses the user's own agy.
            Some(NewAccount {
                id,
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

/// `name` as an id's part, as upstream's `slugifyLabel`: lowercase Latin
/// letters and digits, other runs as one `_`.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for char in name.trim().to_lowercase().chars() {
        if char.is_ascii_lowercase() || char.is_ascii_digit() {
            slug.push(char);
        } else if !slug.ends_with('_') {
            slug.push('_');
        }
    }
    let slug = slug.trim_matches('_');
    slug.chars()
        .take(MAX_SLUG)
        .collect::<String>()
        .trim_end_matches('_')
        .to_owned()
}

/// `<driver>_<slug>`, with `_2`, `_3` and on when it is taken, as upstream's
/// `deriveAvailableInstanceId`. `None` when the name gives no slug.
fn available_id(driver: &str, name: &str, saved: &Map<String, Value>) -> Option<String> {
    let slug = slug(name);
    if slug.is_empty() {
        return None;
    }
    let base = format!("{driver}_{slug}");
    if !saved.contains_key(&base) {
        return Some(base);
    }
    (2..).find_map(|suffix| {
        let suffix = format!("_{suffix}");
        let keep = MAX_ID.saturating_sub(suffix.len()).min(base.len());
        let candidate = format!("{}{suffix}", &base[..keep]);
        (!saved.contains_key(&candidate)).then_some(candidate)
    })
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
pub fn shows_badge<'a>(
    driver: Option<&str>,
    listed: impl IntoIterator<Item = Option<&'a str>>,
) -> bool {
    driver.is_some() && listed.into_iter().filter(|other| *other == driver).count() > 1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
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
        assert!(account.id.len() <= MAX_ID);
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
        assert_eq!(account.id, "antigravity_work_3");
        assert_eq!(account.display_name, "Google - Work");
        assert_eq!(account.settings["driver"], "antigravity");
        assert_eq!(account.settings["enabled"], true);
        assert_eq!(account.settings["config"]["setupMode"], "managed");
        let spaced = new_account(Service::Google, "My  Team!", &Map::new()).unwrap();
        assert_eq!(spaced.id, "antigravity_my_team");
        // Korean has no slug, so the id is fresh.
        let korean = new_account(Service::Google, "회사", &Map::new()).unwrap();
        assert!(korean.id.starts_with("antigravity_"));
        assert_eq!(korean.display_name, "Google - 회사");
        assert_eq!(korean.settings["config"]["setupMode"], "managed");
    }

    #[test]
    fn a_long_name_still_fits_an_id() {
        let long = "a".repeat(80);
        let mut taken = Map::new();
        let first = available_id("antigravity", &long, &taken).unwrap();
        assert_eq!(first.len(), "antigravity_".len() + MAX_SLUG);
        taken.insert(first.clone(), Value::Null);
        let second = available_id("antigravity", &long, &taken).unwrap();
        assert!(second.ends_with("_2") && second.len() <= MAX_ID);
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
    fn a_badge_only_when_an_agent_has_two_accounts() {
        let listed = [Some("codex"), Some("codex"), Some("claudeAgent")];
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
