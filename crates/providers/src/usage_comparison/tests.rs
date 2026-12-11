use serde_json::json;

use super::*;
use crate::claude_accounts::Accounts;

const CHECKED: &str = "2026-12-11T10:00:00Z";

fn provider(instance: &str, driver: &str, auth: &str) -> ServerProvider {
    serde_json::from_value(json!({
        "instanceId": instance,
        "driver": driver,
        "enabled": true,
        "installed": true,
        "status": "ready",
        "auth": { "status": auth },
        "models": [],
    }))
    .unwrap()
}

fn report() -> UsageLimits {
    serde_json::from_value(json!({
        "checkedAt": CHECKED,
        "windows": [
            { "id": "s", "kind": "session", "label": "Session", "usedPercent": 42,
              "resetsAt": "2026-12-11T11:00:00Z" },
            { "id": "w", "kind": "weekly", "label": "Weekly", "usedPercent": 83 },
            { "id": "opus", "kind": "weekly", "label": "Weekly", "modelIds": ["Opus"],
              "usedPercent": 100, "resetsAt": "2026-12-13T10:00:00Z" },
        ],
    }))
    .unwrap()
}

#[test]
fn compares_multiple_accounts_and_instances_without_inventing_usage() {
    let mut accounts: Accounts = serde_json::from_value(json!({
        "accounts": [
            { "id": "a", "label": "Studio", "oauthAccount": {} },
            { "id": "b", "label": "Personal", "oauthAccount": {}, "limits": {
                "checkedAt": "2026-12-10T10:00:00Z",
                "windows": [{ "id": "w", "kind": "weekly", "label": "Weekly", "usedPercent": 91 }]
            } },
            { "id": "c", "label": "Research", "oauthAccount": {} }
        ]
    }))
    .unwrap();
    let mut switched_away = report();
    switched_away.checked_at = "2026-12-10T12:00:00Z".into();
    assert!(accounts.record_comparison("b", &switched_away));
    let accounts: Accounts =
        serde_json::from_value(serde_json::to_value(&accounts).unwrap()).unwrap();

    let mut providers = [
        provider("claudeAgent", "claudeAgent", "authenticated"),
        provider("codex", "codex", "authenticated"),
        provider("codex-personal", "codex", "unauthenticated"),
        provider("google-work", "antigravity", "authenticated"),
        provider("google-other", "antigravity", "authenticated"),
    ];
    providers[3].display_name = Some("Google Work".into());
    let saved = json!({
        "codex-offline": { "driver": "codex", "displayName": "Offline", "enabled": false },
        "acp-google": { "driver": "acpRegistry", "config": { "agentId": "antigravity-acp" } }
    })
    .as_object()
    .unwrap()
    .clone();
    let needs_access = UsageLimits {
        needs_usage_access: Some(true),
        ..UsageLimits::default()
    };
    let failed = UsageLimits {
        unavailable: Some(tern_protocol::usage_limits::Unavailable {
            reason: UnavailableReason::ProbeFailed,
            message: None,
        }),
        ..report()
    };
    let reports = Reports::from([
        ("claudeAgent".into(), report()),
        ("codex".into(), failed),
        ("google-work".into(), report()),
        ("google-other".into(), needs_access),
    ]);
    let shown = sources(
        &providers,
        &saved,
        &reports,
        true,
        Claude {
            accounts: &accounts.accounts,
            active: Some("a"),
            shared: providers.first(),
        },
    );
    let get = |name: &str| shown.iter().find(|entry| entry.name == name).unwrap();
    assert_eq!(shown.len(), 9);
    assert_eq!(shown.iter().filter(|entry| entry.active).count(), 1);
    assert_eq!(
        shown
            .iter()
            .filter(|entry| entry.service == Service::Claude)
            .count(),
        3
    );
    let studio = get("Studio");
    assert!(studio.active);
    let current = studio.reading.as_ref().unwrap();
    assert!(!current.is_cached("2026-12-11T10:02:00Z".parse().unwrap()));
    assert!(current.is_cached("2026-12-11T10:05:00Z".parse().unwrap()));
    assert_eq!(current.windows.len(), 3);

    let personal = get("Personal").reading.as_ref().unwrap();
    assert!(personal.cached);
    assert_eq!(personal.checked_at, switched_away.checked_at);
    assert_eq!(
        usage_limits::scope(&personal.windows[2]).as_deref(),
        Some("Opus")
    );
    assert_eq!(
        personal.windows[2].resets_at,
        switched_away.windows[2].resets_at
    );
    assert_eq!(
        accounts.get("b").unwrap().used(CHECKED.parse().unwrap()),
        Some(91.)
    );

    assert_eq!(get("Research").availability, Availability::Missing);
    assert!(get("Research").reading.is_none());
    assert_eq!(get("codex").availability, Availability::Unavailable);
    assert!(get("codex").reading.as_ref().unwrap().cached);
    assert_eq!(get("codex-personal").availability, Availability::SignedOut);
    assert_eq!(get("Offline").availability, Availability::Disabled);
    assert_eq!(get("google-other").availability, Availability::NeedsAccess);
    assert_eq!(get("acp-google").availability, Availability::Missing);
    let google = get("Google Work").reading.as_ref().unwrap();
    assert_eq!(google.windows[1].used_percent, 83.);
}

#[test]
fn older_account_data_remains_visible_and_a_failed_read_keeps_the_saved_model_windows() {
    let mut accounts: Accounts = serde_json::from_value(json!({
        "accounts": [{ "id": "a", "oauthAccount": {}, "limits": {
            "checkedAt": CHECKED,
            "windows": [{ "id": "s", "kind": "session", "label": "Session", "usedPercent": 32 }]
        } }]
    }))
    .unwrap();
    let offline = |accounts: &Accounts| {
        sources(
            &[],
            &Map::new(),
            &Reports::new(),
            false,
            Claude {
                accounts: &accounts.accounts,
                active: None,
                shared: None,
            },
        )
        .pop()
        .unwrap()
        .reading
        .unwrap()
    };
    assert_eq!(offline(&accounts).windows[0].used_percent, 32.);
    assert!(accounts.record_comparison("a", &report()));
    let mut unread = report();
    unread.checked_at = "2026-12-11T10:04:00Z".into();
    unread.windows.clear();
    assert!(!accounts.record_comparison("a", &unread));
    unread = report();
    unread.checked_at = "2026-12-10T10:00:00Z".into();
    assert!(!accounts.record_comparison("a", &unread));
    assert_eq!(offline(&accounts).windows.len(), 3);
    assert_eq!(offline(&accounts).checked_at, CHECKED);
}

#[test]
fn a_report_from_an_unbound_claude_instance_stays_on_its_own_row() {
    let accounts: Accounts = serde_json::from_value(json!({
        "accounts": [{ "id": "local", "oauthAccount": {} }]
    }))
    .unwrap();
    let providers = [provider("claudeAgent", "claudeAgent", "authenticated")];
    let reports = Reports::from([("claudeAgent".into(), report())]);
    let shown = sources(
        &providers,
        &Map::new(),
        &reports,
        true,
        Claude {
            accounts: &accounts.accounts,
            active: Some("local"),
            shared: None,
        },
    );
    assert_eq!(shown.len(), 2);
    assert!(shown[0].active);
    assert!(shown[0].reading.is_none());
    assert!(!shown[1].active);
    assert_eq!(shown[1].reading.as_ref().unwrap().windows.len(), 3);
}
