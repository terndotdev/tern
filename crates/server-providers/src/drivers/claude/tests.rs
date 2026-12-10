use serde_json::{Value, json};

use super::probe::Capabilities;
use super::{models, status, usage};

#[test]
fn a_usage_read_lists_windows_spend_and_the_overage_bucket() {
    let response = json!({ "rate_limits_available": true, "rate_limits": {
        "five_hour": { "utilization": 12.5, "resets_at": "2099-01-01T00:00:00Z" },
        "seven_day": { "utilization": 140, "resets_at": null },
        "model_scoped": [
            { "display_name": "Opus 5.5", "utilization": 80, "resets_at": "2099-01-02T00:00:00Z" },
            { "display_name": "Sonnet", "utilization": null },
        ],
        "extra_usage": { "is_enabled": true, "used_credits": 25, "monthly_limit": 100 },
    } });
    let (limits, names) = usage::limits(&response, "2026-12-10T00:00:00.000Z");
    assert_eq!(
        limits,
        json!({ "checkedAt": "2026-12-10T00:00:00.000Z", "windows": [
            { "id": "five_hour", "kind": "session", "label": "Session", "windowDurationMins": 300,
              "usedPercent": 12.5, "resetsAt": "2099-01-01T00:00:00.000Z" },
            { "id": "seven_day", "kind": "weekly", "label": "Weekly", "windowDurationMins": 10080,
              "usedPercent": 100 },
            { "id": "seven_day_opus_5_5", "kind": "weekly", "label": "Weekly · Opus 5.5",
              "windowDurationMins": 10080, "usedPercent": 80, "resetsAt": "2099-01-02T00:00:00.000Z" },
            { "id": "monthly_spend", "kind": "monthly", "label": "Monthly spend", "usedPercent": 25 },
        ] })
    );
    assert_eq!(names.overage_included.as_deref(), Some("Opus 5.5"));

    let capped = json!({ "rate_limits_available": true, "rate_limits": {
        "extra_usage": { "is_enabled": true, "monthly_limit": 0, "utilization": 3 },
    } });
    let (limits, _) = usage::limits(&capped, "t");
    assert_eq!(limits["zeroSpendCap"], true);
    assert_eq!(limits["windows"][0]["usedPercent"], 3);

    let reason = |response: Value| usage::limits(&response, "t").0["unavailable"]["reason"].clone();
    assert_eq!(reason(json!({})), "unsupported");
    assert_eq!(
        reason(json!({ "rate_limits_available": true })),
        "probeFailed"
    );
}

#[test]
fn the_auth_label_names_the_way_in_and_the_plan() {
    let label = status::subscription_auth_label;
    assert_eq!(label("max"), "Claude Max Subscription");
    assert_eq!(
        label("claude_max20x_subscription"),
        "Claude Ultra Subscription"
    );
    assert_eq!(label("claude_enterprise"), "Claude Enterprise Subscription");
    assert_eq!(label("some new-plan"), "Claude Some New Plan Subscription");

    let metadata = |capabilities: Capabilities, endpoint: Option<&str>| {
        Value::Object(status::auth_metadata(&capabilities, endpoint))
    };
    let plan = Capabilities {
        subscription_type: Some("pro".into()),
        ..Capabilities::default()
    };
    assert_eq!(
        metadata(plan.clone(), None),
        json!({ "type": "pro", "label": "Claude Pro Subscription" })
    );
    let key = Capabilities {
        token_source: Some("ANTHROPIC_API_KEY".into()),
        ..plan.clone()
    };
    assert_eq!(metadata(key, None)["type"], "apiKey");
    let endpoint = status::custom_endpoint(Some(" https://proxy.example.com/v1 "));
    assert_eq!(
        metadata(plan.clone(), endpoint.as_deref()),
        json!({ "type": "customEndpoint", "label": "Custom API endpoint", "endpoint": "https://proxy.example.com" })
    );
    assert_eq!(
        status::custom_endpoint(Some("https://api.anthropic.com")),
        None
    );
    let bedrock = Capabilities {
        api_provider: Some("bedrock".into()),
        token_source: Some("none".into()),
        ..Capabilities::default()
    };
    assert_eq!(
        metadata(bedrock.clone(), endpoint.as_deref())["type"],
        "bedrock"
    );

    // Only a token source of `none` with nothing else says the CLI is signed out.
    assert!(status::signed_in(&Capabilities::default()));
    assert!(status::signed_in(&bedrock));
    let none = Capabilities {
        token_source: Some("none".into()),
        ..Capabilities::default()
    };
    assert!(!status::signed_in(&none));
    assert!(status::signed_in(&Capabilities {
        email: Some("me@example.com".into()),
        ..none
    }));
}

#[test]
fn models_follow_the_cli_version_its_reports_and_its_effort_caps() {
    let dir = tempfile::tempdir().unwrap();
    let host = crate::testing::host(dir.path(), &json!({}));
    let catalog = models::resolve(&host.manifest);
    assert!(catalog.models_for_version(None).iter().all(|model| {
        let slug = model["slug"].as_str().unwrap();
        catalog
            .models
            .iter()
            .any(|entry| entry.model["slug"] == slug && entry.min_version.is_none())
    }));
    assert!(catalog.update_required(None).is_empty());
    assert_eq!(
        catalog.upgrade_message(None).unwrap(),
        "Claude Code the installed version is too old for Claude Opus 4.7. Upgrade to v2.1.111 or newer to access it."
    );

    // Ultracode becomes a toggle beside the effort it ran at.
    let opus = &catalog.models[0].model;
    let descriptors = opus["capabilities"]["optionDescriptors"]
        .as_array()
        .unwrap();
    assert_eq!(
        descriptors[1],
        json!({ "id": "ultracode", "label": "Ultracode", "type": "boolean" })
    );
    assert!(
        !descriptors[0]["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option["id"] == "ultracode")
    );

    let custom =
        models::custom_models(&json!([" gateway-x ", { "slug": "gateway-x" }, { "slug": "" }]));
    assert_eq!(custom.len(), 1);
    let reported = [
        json!({ "value": "opus", "displayName": "Opus", "resolvedModel": "claude-opus-5-5" }),
        json!({ "value": "gateway-x", "displayName": "X" }),
        json!({ "value": "gateway-y", "displayName": " ", "supportsEffort": true, "supportedEffortLevels": ["low", "max"] }),
    ];
    let found = models::reported_models(&catalog, &custom, Some(&reported));
    assert!(found.has_non_catalog_models);
    assert_eq!(found.models.len(), 1);
    assert_eq!(found.models[0]["name"], "gateway-y");
    assert_eq!(
        found.models[0]["capabilities"]["optionDescriptors"][0]["options"][2],
        json!({ "id": "max", "label": "Max" })
    );

    let caps = models::effort_caps(&json!({ "sources": [
        { "settings": { "maxEffortLevel": "max" } },
        { "settings": { "modelSettings": { "opus": { "maxEffortLevel": "high" } } } },
    ] }))
    .unwrap();
    let capped = models::cap_effort(&catalog, vec![opus.clone()], &caps);
    let labels: Vec<&str> = capped[0]["capabilities"]["optionDescriptors"][0]["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| option["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            "Low",
            "Medium",
            "High",
            "Extra High (capped to High)",
            "Max (capped to High)",
            "Ultrathink"
        ]
    );
}
