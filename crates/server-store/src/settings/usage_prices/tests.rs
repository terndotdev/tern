use serde_json::{Value, json};
use tempfile::tempdir;

use crate::settings::Settings;

fn rate(input: u32) -> Value {
    json!({ "inputCostPerMillionTokens": input, "outputCostPerMillionTokens": 4 })
}

#[tokio::test]
async fn merges_and_resets_model_entries_per_server_and_after_restart() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        r#"{"promptSuggestionsEnabled": true, "extraPreference": 42}"#,
    )
    .unwrap();
    let other = Settings::open(dir.path().join("other/settings.json"));
    let settings = Settings::open(&path);
    let old = settings.current();
    assert_eq!(old["usagePriceOverrides"], json!({}));
    assert_eq!(old["usageModelAliases"], json!({}));

    settings
        .update(&json!({ "patch": {
            "usagePriceOverrides": { " catalog ": rate(2), "old": rate(3) },
            "usageModelAliases": { "preview": "alias", " alias ": " catalog " }
        }}))
        .await
        .unwrap();
    let saved = settings
        .update(&json!({ "patch": {
            "usagePriceOverrides": { "old": null, "next": rate(5) },
            "usageModelAliases": { "extra": "catalog" }
        }}))
        .await
        .unwrap();
    let raw = serde_json::from_str::<Value>(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["extraPreference"], 42);
    assert_eq!(
        raw["usagePriceOverrides"],
        json!({"catalog": rate(2), "next": rate(5)})
    );
    assert_eq!(
        raw["usageModelAliases"],
        json!({"alias": "catalog", "preview": "alias", "extra": "catalog"})
    );
    assert_eq!(saved, Settings::open(&path).current());
    assert_eq!(
        Settings::usage_pricing(&saved).usage_model_aliases["preview"],
        "catalog"
    );
    assert_eq!(other.current()["usagePriceOverrides"], json!({}));
    assert_eq!(other.current()["usageModelAliases"], json!({}));

    drop(settings);
    let reopened = Settings::open(&path);
    let reset = reopened
        .update(&json!({ "patch": {
            "usagePriceOverrides": { "catalog": null, "next": null },
            "usageModelAliases": { "alias": null, "preview": null, "extra": null }
        }}))
        .await
        .unwrap();
    assert_eq!(reset["usagePriceOverrides"], json!({}));
    assert_eq!(reset["usageModelAliases"], json!({}));
    assert_eq!(reset, Settings::open(&path).current());
}

#[tokio::test]
async fn rejects_invalid_or_duplicate_rows_and_cycles_without_saving_any_change() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    let settings = Settings::open(&path);
    settings
        .update(&json!({ "patch": {
            "usagePriceOverrides": { "held": rate(1) },
            "usageModelAliases": { "preview": "held" }
        }}))
        .await
        .unwrap();
    let before = std::fs::read(&path).unwrap();
    let mut changes = settings.subscribe();
    assert!(settings.update_rpc("[]").await.is_err());
    for bad_patch in [
        r#""usagePriceOverrides":{"":null}"#,
        r#""usagePriceOverrides":{"\uFEFF":null}"#,
        r#""usagePriceOverrides":{" ":"price"}"#,
        r#""usagePriceOverrides":{"held":null,"held":null}"#,
        r#""usageModelAliases":{"held":"a"," held ":"b"}"#,
        r#""usagePriceOverrides":[]"#,
        r#""usagePriceOverrides":null"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":1}}"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":"1","outputCostPerMillionTokens":4}}"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":-1,"outputCostPerMillionTokens":4}}"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":1e400,"outputCostPerMillionTokens":4}}"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":1,"outputCostPerMillionTokens":4,"cacheReadCostPerMillionTokens":null}}"#,
        r#""usagePriceOverrides":{"held":{"inputCostPerMillionTokens":1,"outputCostPerMillionTokens":4,"cacheWriteCostPerMillionTokens":-1}}"#,
        r#""usageModelAliases":{"held":"  "}"#,
        r#""usageModelAliases":{"held":false}"#,
        r#""usageModelAliases":{"preview":"preview"}"#,
        r#""usageModelAliases":{"held":"preview"}"#,
    ] {
        let raw = format!(r#"{{"patch":{{"promptSuggestionsEnabled":true,{bad_patch}}}}}"#);
        let error = settings.update_rpc(&raw).await.expect_err(bad_patch);
        assert_eq!(error["_tag"], "ServerSettingsError", "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(settings.current()["usagePriceOverrides"]["held"], rate(1));
        assert!(changes.try_recv().is_err());
    }
    // Validate the resulting graph, so a single save can reverse a mapping.
    let reversed = settings
        .update(&json!({ "patch": {
            "usageModelAliases": { "preview": null, "held": "preview" }
        }}))
        .await
        .unwrap();
    assert_eq!(reversed["usageModelAliases"], json!({"held": "preview"}));
}

#[tokio::test]
async fn legacy_cycles_and_invalid_rows_do_not_hide_valid_prices() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("settings.json");
    std::fs::write(
        &path,
        json!({
            "usagePriceOverrides": { "held": rate(1), "invalid": -1 },
            "usageModelAliases": { "a": "b", "b": "a", "c": "a", "valid": "held" },
        })
        .to_string(),
    )
    .unwrap();
    let settings = Settings::open(path);
    let current = settings.current();
    assert_eq!(current["usagePriceOverrides"], json!({ "held": rate(1) }));
    assert_eq!(
        Settings::usage_pricing(&current).usage_model_aliases,
        [("valid".into(), "held".into())].into()
    );
    let fixed = settings
        .update(&json!({
            "patch": { "usageModelAliases": { "b": null } }
        }))
        .await
        .unwrap();
    assert_eq!(
        Settings::usage_pricing(&fixed).usage_model_aliases["c"],
        "b"
    );
}
