use super::*;

#[test]
fn codex_quota_survives_initial_and_older_registry_snapshots() {
    let providers = Providers::new();
    assert!(providers.codex.set(Weak::new()).is_ok());
    let instance = "fixture-codex";
    let usage = |time: &str, percent: u32| {
        json!({
            "checkedAt": time,
            "windows": [{"usedPercent": percent}],
        })
    };
    let latest = usage("2026-01-02T00:00:00Z", 38);
    let older = usage("2026-01-01T00:00:00Z", 34);
    providers.update_codex_account(instance, json!({"usageLimits": latest}));
    let snapshot = |email: &str| {
        json!([{
            "instanceId": instance,
            "driver": "codex",
            "auth": {"status": "authenticated", "type": "chatgpt", "email": email},
            "usageLimits": older,
        }])
    };
    providers.publish_list(snapshot("one@example.test"));
    assert_eq!(providers.current()[0]["usageLimits"], latest);
    providers.publish_list(snapshot("one@example.test"));
    assert_eq!(providers.current()[0]["usageLimits"], latest);
    providers.publish_list(snapshot("two@example.test"));
    assert_eq!(providers.current()[0]["usageLimits"], older);
}
