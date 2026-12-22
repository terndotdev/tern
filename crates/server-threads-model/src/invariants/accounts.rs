//! Invariants for `turns::switch`'s account switches: a message starts fresh only between two
//! accounts of one provider, Codex's isolated ones or Google's; a switch that may be one but
//! cannot be verified is refused; a scheduled message never switches a Google account; and no
//! turn resumes on another account.

use serde_json::{Map, Value, json};

use super::{CASES, Draw};
use crate::turns::switch::{AccountSwitch, account_switch, handoff_refusal};

const INSTANCES: &[&str] = &[
    "codex", "shadow-1", "shadow-2", "google-1", "google-2", "claude", "",
];
const DRIVERS: &[Option<&str>] = &[
    Some("codex"),
    Some("codex"),
    Some("antigravity"),
    Some("antigravity"),
    Some("claudeAgent"),
    None,
];

/// Stands in for the id check that needs `uuid`.
fn shadow(id: &str) -> bool {
    id.starts_with("shadow")
}

#[test]
fn invariant_a_message_starts_fresh_only_between_two_verified_accounts_of_one_provider() {
    let mut draw = Draw::new(0x5EED_4831);
    let (mut fresh, mut refused) = (0, 0);
    for _ in 0..CASES * 4 {
        let source = *draw.pick(INSTANCES);
        let target = *draw.pick(&INSTANCES[..6]);
        let (driver, target_driver, now) = (
            *draw.pick(DRIVERS),
            *draw.pick(DRIVERS),
            *draw.pick(DRIVERS),
        );
        let manual = draw.below(2) == 0;
        let mut active: Map<String, Value> = Map::new();
        if draw.below(8) != 0 {
            active.insert("providerInstanceId".into(), json!(source));
        }
        active.insert("driver".into(), json!(driver));
        let source = active
            .get("providerInstanceId")
            .and_then(Value::as_str)
            .filter(|source| !source.is_empty());
        let decided = account_switch(&active, target, target_driver, manual, shadow, |asked| {
            assert_eq!(Some(asked), source);
            now.map(str::to_owned)
        });
        let label = format!("{active:?} {target} {target_driver:?} {now:?} {manual} {decided:?}");

        // A handoff prepared for the change is refused exactly when the message would not take it.
        if source != Some(target)
            && let Some(target_driver) = target_driver
        {
            let refusal = handoff_refusal(&active, target, target_driver, manual, shadow, |_| {
                now.map(str::to_owned)
            });
            assert_eq!(refusal.is_some(), decided != Ok(None), "{label}");
        }

        let isolated = shadow(target) || source.is_some_and(shadow);
        let google = manual && [driver, target_driver].contains(&Some("antigravity"));
        match decided {
            Ok(Some(change)) => {
                fresh += 1;
                assert_eq!(
                    (Some(&*change.source), &*change.target),
                    (source, target),
                    "{label}"
                );
                assert_ne!(change.source, change.target, "{label}");
                assert_eq!(driver, target_driver, "{label}");
                let one = if change.codex { "codex" } else { "antigravity" };
                assert_eq!(driver, Some(one), "{label}");
                // A Codex home counts only when isolated, and as the settings have it now.
                assert!(!change.codex || isolated && now == driver, "{label}");
                assert!(change.codex || manual, "{label}");
            }
            Err(why) => {
                refused += 1;
                assert!(source != Some(target) && (isolated || google), "{label}");
                assert!(why.contains("Could not verify"), "{label}");
            }
            Ok(None) => {
                let same = source == Some(target);
                let one = driver.is_some() && driver == target_driver && source.is_some();
                assert!(
                    same || !one || !(isolated && driver == Some("codex")),
                    "{label}"
                );
                assert!(same || !one || !(google && !isolated), "{label}");
                // A switch that could be between accounts is never let through unverified.
                let unknown = source.is_none() || driver.is_none() || target_driver.is_none();
                assert!(same || !(unknown && (isolated || google)), "{label}");
                assert!(
                    same || !isolated
                        || (now == driver
                            && (!source.is_some_and(shadow) || driver == Some("codex"))
                            && (!shadow(target) || target_driver == Some("codex"))),
                    "{label}"
                );
            }
        }
    }
    assert!(fresh > 0 && refused > 0, "{fresh} fresh, {refused} refused");
}

#[test]
fn invariant_no_turn_resumes_on_another_account_and_each_provider_is_named() {
    let switch = |codex| AccountSwitch {
        codex,
        source: "a".into(),
        target: "b".into(),
    };
    for (codex, name) in [(true, "Codex"), (false, "Google")] {
        assert_eq!(switch(codex).refusal(false), None);
        assert!(switch(codex).refusal(true).unwrap().contains(name));
        assert!(switch(codex).changed().contains(name));
    }
}
