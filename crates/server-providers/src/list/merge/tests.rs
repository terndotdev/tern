use serde_json::json;

use super::*;

fn model(slug: &str) -> Value {
    json!({ "slug": slug, "name": slug, "isCustom": false, "capabilities": null })
}

fn row(driver: &str, status: &str, models: Vec<Value>) -> Value {
    json!({
        "instanceId": driver, "driver": driver, "enabled": true, "installed": true,
        "status": status, "auth": { "status": "authenticated" }, "checkedAt": "t1",
        "models": models, "slashCommands": [], "skills": [],
    })
}

#[test]
fn a_failed_check_after_a_ready_one_keeps_its_models_offered() {
    let previous = row("codex", "ready", vec![model("gpt-5"), model("gpt-5-mini")]);
    let mut failed = row("codex", "error", vec![]);
    failed["checkedAt"] = json!("t2");
    let merged = merge(Some(&previous), &failed);
    assert_eq!(merged["models"], previous["models"]);
    assert_eq!(merged["modelsRetained"], true);
    // A usage republish of the same failed check keeps the mark; a later check drops it.
    assert_eq!(merge(Some(&merged), &failed)["modelsRetained"], true);
    let mut later = failed.clone();
    later["checkedAt"] = json!("t3");
    assert!(merge(Some(&merged), &later).get("modelsRetained").is_none());
}

#[test]
fn a_ready_list_is_complete_but_keeps_what_it_left_undescribed() {
    let mut described = model("gpt-5");
    described["capabilities"] = json!({ "optionDescriptors": [{ "id": "effort" }] });
    described["isDefault"] = json!(true);
    described["aliases"] = json!(["fast"]);
    let previous = row("codex", "ready", vec![described.clone(), model("old")]);
    let next = row("codex", "ready", vec![model("gpt-5")]);
    let merged = merge(Some(&previous), &next);
    assert_eq!(merged["models"].as_array().unwrap().len(), 1);
    assert_eq!(
        merged["models"][0]["capabilities"],
        described["capabilities"]
    );
    assert_eq!(merged["models"][0]["isDefault"], true);
    assert_eq!(merged["models"][0]["aliases"], json!(["fast"]));
}

#[test]
fn a_signed_out_check_drops_the_old_models() {
    let previous = row("codex", "ready", vec![model("gpt-5")]);
    let mut signed_out = row("codex", "error", vec![]);
    signed_out["auth"] = json!({ "status": "unauthenticated" });
    assert_eq!(merge(Some(&previous), &signed_out)["models"], json!([]));
}

#[test]
fn claude_keeps_models_a_ready_check_may_have_missed() {
    let previous = row(
        "claudeAgent",
        "ready",
        vec![model("gateway-model"), model("opus")],
    );
    let mut next = row("claudeAgent", "ready", vec![model("opus")]);
    next["modelsIncomplete"] = json!(true);
    let slugs: Vec<_> = merge(Some(&previous), &next)["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| model["slug"].clone())
        .collect();
    assert_eq!(slugs, [json!("opus"), json!("gateway-model")]);
}

#[test]
fn antigravity_keeps_the_signed_in_account_its_check_cannot_see() {
    let mut previous = row("antigravity", "ready", vec![]);
    previous["auth"] = json!({ "status": "authenticated", "type": "google", "email": "a@b.c" });
    let mut next = row("antigravity", "warning", vec![]);
    next["auth"] = json!({ "status": "unknown" });
    next["message"] = json!("Sign in to check.");
    let merged = merge(Some(&previous), &next);
    assert_eq!(merged["auth"], previous["auth"]);
    assert_eq!(merged["status"], "ready");
    assert!(merged.get("message").is_none());
}

#[test]
fn folder_snapshots_from_sessions_join_the_old_ones() {
    let mut previous = row("antigravity", "ready", vec![]);
    previous["workspaceSnapshots"] = json!([{ "cwd": "/a" }, { "cwd": "/b" }]);
    let mut next = previous.clone();
    next["workspaceSnapshots"] = json!([{ "cwd": "/b", "skills": [1] }]);
    assert_eq!(
        merge(Some(&previous), &next)["workspaceSnapshots"],
        json!([{ "cwd": "/a" }, { "cwd": "/b", "skills": [1] }])
    );
}
