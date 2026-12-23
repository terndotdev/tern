use serde_json::json;

use super::*;

fn window(id: &str, used: f64) -> Value {
    json!({ "id": id, "kind": "session", "label": "Session", "usedPercent": used })
}

#[test]
fn an_update_keeps_the_reset_it_leaves_out_and_the_credits() {
    let previous = json!({
        "checkedAt": "2026-12-10T00:00:00.000Z",
        "windows": [{ "id": "five_hour", "kind": "session", "label": "Session",
            "usedPercent": 10, "resetsAt": "2026-12-10T05:00:00.000Z", "windowDurationMins": 300 }],
        "resetCredits": { "availableCount": 1 },
    });
    let next = apply_update(
        Some(&previous),
        &[window("five_hour", 140.0)],
        "2026-12-10T01:00:00.000Z",
    )
    .unwrap();
    assert_eq!(next["windows"][0]["usedPercent"], 100);
    assert_eq!(next["windows"][0]["resetsAt"], "2026-12-10T05:00:00.000Z");
    assert_eq!(next["windows"][0]["windowDurationMins"], 300);
    assert_eq!(next["resetCredits"], json!({ "availableCount": 1 }));
    assert_eq!(next["checkedAt"], "2026-12-10T01:00:00.000Z");
    assert!(next.get("unavailable").is_none());
}

#[test]
fn an_update_that_changes_nothing_publishes_nothing() {
    let previous = json!({ "checkedAt": "t", "windows": [window("five_hour", 10.0)] });
    assert_eq!(
        apply_update(Some(&previous), &[window("five_hour", 10.0)], "t2"),
        None
    );
    assert_eq!(apply_update(Some(&previous), &[], "t2"), None);
    let unsupported = make_unavailable("t", Unavailable::Unsupported, None);
    assert_eq!(
        apply_update(Some(&unsupported), &[window("five_hour", 1.0)], "t2"),
        None
    );
}

#[test]
fn a_first_partial_update_counts_as_a_failed_probe() {
    let next = apply_update(
        None,
        &[window("seven_day", 3.0), window("five_hour", 1.0)],
        "t",
    )
    .unwrap();
    assert_eq!(next["unavailable"], json!({ "reason": "probeFailed" }));
    let ids: Vec<_> = next["windows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["id"].clone())
        .collect();
    assert_eq!(ids, [json!("five_hour"), json!("seven_day")]);
}

#[test]
fn a_failed_probe_keeps_the_good_reading_and_a_newer_push_keeps_its_windows() {
    let published =
        json!({ "checkedAt": "2026-12-10T02:00:00.000Z", "windows": [window("a", 5.0)] });
    let failed = make_unavailable("2026-12-10T03:00:00.000Z", Unavailable::ProbeFailed, None);
    assert_eq!(
        resolve_after_probe(Some(&published), Some(&failed)),
        Some(published.clone())
    );
    let older = json!({ "checkedAt": "2026-12-10T01:00:00.000Z", "windows": [window("a", 1.0)],
        "resetCredits": { "availableCount": 2 }, "accountVerified": true });
    let kept = resolve_after_probe(Some(&published), Some(&older)).unwrap();
    assert_eq!(kept["windows"], published["windows"]);
    assert!(kept.get("accountVerified").is_none());
    assert_eq!(kept["checkedAt"], published["checkedAt"]);
    assert_eq!(kept["resetCredits"], json!({ "availableCount": 2 }));
    assert_eq!(resolve_after_probe(Some(&published), None), None);
}

#[test]
fn the_next_reset_is_the_soonest_one_still_ahead() {
    let limits = json!({ "windows": [
        { "resetsAt": "2026-12-10T05:00:00.000Z" },
        { "resetsAt": "2026-12-10T01:00:00.000Z" },
        { "resetsAt": "2026-12-09T00:00:00.000Z" },
        {},
    ] });
    let now = tern_server_wire::time::parse_millis("2026-12-10T00:30:00.000Z").unwrap();
    assert_eq!(
        next_reset(&limits, now),
        tern_server_wire::time::parse_millis("2026-12-10T01:00:00.000Z")
    );
    assert_eq!(next_reset(&limits, now + 10 * 3_600_000), None);
}
