//! Saved prices and mappings affect the next socket summary on the server that owns them.

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use tern_protocol::server::{GET_SETTINGS, SettingsPatch, UPDATE_SETTINGS, UpdateSettingsInput};
use tern_protocol::usage::{GET_SUMMARY, UsageModelPricesPatch, UsageSummary};
use tern_server::{bridge, own::Own};

use crate::common::{self, Socket, TestResult, call, open};

async fn fixture(base: &Path, home: &Path) -> TestResult<(Arc<Own>, String)> {
    let state = base.join("userdata");
    let projects = home.join("claude/projects");
    fs::create_dir_all(&projects)?;
    fs::create_dir_all(&state)?;
    fs::write(
        projects.join("fixture.jsonl"),
        format!(
            "{}\n",
            json!({
                "type": "assistant", "timestamp": "2026-12-10T01:00:00Z",
                "sessionId": "synthetic-session", "requestId": "synthetic-request",
                "message": {
                    "id": "synthetic-message", "model": "fixture-preview",
                    "usage": {"input_tokens": 1000, "cache_read_input_tokens": 500, "output_tokens": 100}
                },
            })
        ),
    )?;
    fs::write(
        state.join("settings.json"),
        json!({"providerInstances": {
            "claudeAgent": {"driver": "claudeAgent", "usageAccess": "allowed",
                "config": {"homePath": home.join("claude"), "binaryPath": home.join("missing-claude")}},
            "codex": {"driver": "codex", "enabled": false},
            "antigravity": {"driver": "antigravity", "enabled": false}
        }}).to_string(),
    )?;
    // Fresh synthetic catalog so the test never tries a live price source.
    fs::write(
        state.join("usage-model-rates.json"),
        json!({
            "fetchedAtMs": jiff::Timestamp::now().as_millisecond(),
            "document": {"fixture-model": {"input_cost_per_token": 0.001, "output_cost_per_token": 0.002}}
        }).to_string(),
    )?;
    let (own, address) = common::start_own_with(base, common::scratch_tools(home)).await?;
    let mut command = bridge::Command::new(home.join("missing-node"))
        .env("HOME", home)
        .env("PATH", home)
        .env("TERN_KEYCHAIN", "off");
    command.clear_env = true;
    own.attach_bridge(command);
    Ok((own, address))
}

async fn summary(socket: &mut Socket, id: u64) -> TestResult<UsageSummary> {
    let exit = call(
        socket,
        id,
        GET_SUMMARY,
        &json!({
            "sinceDay": "2026-12-10", "untilDay": "2026-12-10", "timeZone": "UTC"
        }),
    )
    .await?;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    Ok(serde_json::from_value(exit["value"].clone())?)
}

#[tokio::test]
async fn an_update_recalculates_usage_on_its_own_server() -> TestResult {
    let temp = tempfile::tempdir().unwrap();
    let (_own, address) = fixture(&temp.path().join("first"), &temp.path().join("home-a")).await?;
    let (_other, other) = fixture(&temp.path().join("second"), &temp.path().join("home-b")).await?;
    let mut socket = open(&address).await?;
    let mut other_socket = open(&other).await?;
    let baseline = summary(&mut socket, 1).await?;
    assert_eq!(baseline.buckets.len(), 1);
    assert_eq!(baseline.buckets[0].model, "fixture-preview");
    assert_eq!(baseline.buckets[0].unpriced_records, 1);
    let price = serde_json::from_value(json!({
        "inputCostPerMillionTokens": 2000, "outputCostPerMillionTokens": 4000,
        "cacheReadCostPerMillionTokens": 0
    }))
    .unwrap();
    let change = |target, rate| {
        serde_json::to_value(UpdateSettingsInput::patch(SettingsPatch {
            usage_prices: UsageModelPricesPatch {
                usage_price_overrides: Some([("fixture-model".into(), rate)].into()),
                usage_model_aliases: Some([("fixture-preview".into(), target)].into()),
            },
            ..SettingsPatch::default()
        }))
        .unwrap()
    };
    let saved = call(
        &mut socket,
        2,
        UPDATE_SETTINGS,
        &change(Some("fixture-model".into()), Some(price)),
    )
    .await?;
    assert_eq!(saved["_tag"], "Success", "{saved}");
    assert_eq!(
        saved["value"]["usageModelAliases"]["fixture-preview"],
        "fixture-model"
    );

    let priced = summary(&mut socket, 3).await?;
    assert_eq!(priced.buckets[0].model, "fixture-model");
    assert_eq!(priced.buckets[0].unpriced_records, 0);
    assert!((priced.buckets[0].cost_usd - 2.4).abs() < 1e-12);
    assert!((priced.buckets[0].cache_savings_usd - 1.0).abs() < 1e-12);
    let isolated = summary(&mut other_socket, 1).await?;
    assert_eq!(isolated.buckets[0].model, "fixture-preview");
    assert_eq!(isolated.buckets[0].unpriced_records, 1);
    let read = call(&mut other_socket, 2, GET_SETTINGS, &json!({})).await?;
    assert_eq!(read["value"]["usagePriceOverrides"], json!({}));
    assert_eq!(read["value"]["usageModelAliases"], json!({}));

    let reset = call(&mut socket, 4, UPDATE_SETTINGS, &change(None, None)).await?;
    assert_eq!(reset["_tag"], "Success", "{reset}");
    assert_eq!(summary(&mut socket, 5).await?.buckets, baseline.buckets);
    Ok(())
}
