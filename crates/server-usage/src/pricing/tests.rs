use serde_json::json;
use tern_protocol::usage::{PROVIDER_CLAUDE, PROVIDER_CODEX};

use super::*;
use crate::price_catalog::Snapshot;
use crate::record::Record;

fn record(model: &str) -> Record {
    Record {
        provider: PROVIDER_CLAUDE,
        timestamp_ms: 0,
        model: model.into(),
        session_id: "".into(),
        totals: UsageTokenTotals {
            uncached_input_tokens: 10,
            cached_input_tokens: 20,
            cache_creation_tokens: 30,
            output_tokens: 40,
            reasoning_tokens: 20,
        },
        cache_creation_1h_tokens: 10,
        reported_cost_usd: None,
        speed: Speed::Standard,
        history: None,
        dedupe_key: None,
    }
}

fn price(pricing: &Pricing, record: &Record) -> Priced {
    let billed = Billed::of(record);
    pricing.price(record.provider, &record.model, false, &billed)
}

fn close(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-12, "{actual} != {expected}");
}

#[test]
fn a_custom_rate_uses_one_cache_write_price_and_a_case_sensitive_model_id() {
    let catalog = RateTable::default();
    let settings: UsageModelPrices = serde_json::from_value(json!({
        "usagePriceOverrides": {"Preview": {
            "inputCostPerMillionTokens": 1000, "outputCostPerMillionTokens": 2000,
            "cacheWriteCostPerMillionTokens": 3000
        }}
    }))
    .unwrap();
    let pricing = Pricing::new(&catalog, &settings);
    let mut request = record("Preview");
    request.speed = Speed::Ultrafast;
    let priced = price(&pricing, &request);
    let split = priced.categories.unwrap();
    close(split.cache_read, 0.020);
    close(split.cache_write, 0.090);
    close(priced.cost_usd.unwrap(), 0.200);
    close(priced.cache_savings_usd, 0.0);
    close(priced.speed_premium_usd, 0.0);
    assert_eq!(price(&pricing, &record("preview")).cost_usd, None);
}

#[test]
fn built_in_catalog_prices_supported_models_and_keeps_other_usage_unpriced() {
    let snapshot = Snapshot::BuiltIn;
    let rates = snapshot.rates().unwrap();
    let settings = UsageModelPrices::default();
    let pricing = Pricing::new(rates, &settings);
    let mut claude = record("claude-opus-5-5");
    claude.speed = Speed::Fast;
    close(price(&pricing, &claude).cost_usd.unwrap(), 0.002048);

    let mut codex = Record {
        provider: PROVIDER_CODEX,
        ..record("gpt-5.5")
    };
    close(price(&pricing, &codex).cost_usd.unwrap(), 0.001410);
    codex.reported_cost_usd = Some(0.0);
    assert_eq!(price(&pricing, &codex).cost_usd, Some(0.0));

    let antigravity = Record {
        provider: PROVIDER_ANTIGRAVITY,
        ..record("gemini-3-flash-agent")
    };
    close(price(&pricing, &antigravity).cost_usd.unwrap(), 0.000423);
    assert_eq!(price(&pricing, &record("unlisted-model")).cost_usd, None);
}

#[test]
fn prices_categories_speed_and_cache_savings_without_charging_reasoning_twice() {
    let rates = RateTable::parse(&json!({
        "anthropic/claude-example": {
            "input_cost_per_token": 0.001, "output_cost_per_token": 0.002,
            "cache_read_input_token_cost": 0.0001, "cache_creation_input_token_cost": 0.00125,
            "cache_creation_input_token_cost_above_1hr": 0.002,
            "provider_specific_entry": { "fast": 2 }
        }
    }));
    let settings = UsageModelPrices::default();
    let pricing = Pricing::new(&rates, &settings);
    let mut request = record(" CLAUDE-EXAMPLE[1m] ");
    request.speed = Speed::Fast;
    let fast = price(&pricing, &request);
    let split = fast.categories.unwrap();
    close(split.input, 0.020);
    close(split.cache_read, 0.004);
    close(split.cache_write, 0.090);
    close(split.output, 0.160);
    close(fast.cost_usd.unwrap(), 0.274);
    close(fast.speed_premium_usd, 0.137);
    close(fast.cache_savings_usd, 0.036);

    request.reported_cost_usd = Some(0.137);
    let reported = price(&pricing, &request);
    assert!(reported.reported);
    close(reported.cost_usd.unwrap(), 0.137);
    close(reported.categories.unwrap().output, 0.080);
    close(reported.speed_premium_usd, 0.0685);
    close(reported.cache_savings_usd, 0.036);

    request.reported_cost_usd = Some(-0.137);
    let credit = price(&pricing, &request);
    assert!(credit.reported);
    close(credit.cost_usd.unwrap(), -0.137);
    close(credit.categories.unwrap().output, -0.080);
}

#[test]
fn long_context_tier_has_a_strict_threshold_and_uses_the_base_speed_rate_if_missing() {
    let rates = RateTable::parse(&json!({
        "example": {
            "input_cost_per_token": 0.001, "output_cost_per_token": 0.002,
            "input_cost_per_token_above_1k_tokens": 0.003,
            "input_cost_per_token_ultrafast": 0.005, "output_cost_per_token_ultrafast": 0.006
        }
    }));
    let settings = UsageModelPrices::default();
    let pricing = Pricing::new(&rates, &settings);
    let mut request = record("example");
    request.totals.uncached_input_tokens = 950;
    close(price(&pricing, &request).categories.unwrap().input, 0.950);
    request.totals.uncached_input_tokens += 1;
    close(price(&pricing, &request).categories.unwrap().input, 2.853);
    request.speed = Speed::Ultrafast;
    let ultrafast = price(&pricing, &request);
    close(ultrafast.categories.unwrap().input, 4.755);
    close(ultrafast.speed_premium_usd, 2.162);
}

#[test]
fn keeps_exact_and_first_party_prices_and_leaves_conflicting_bare_names_unpriced() {
    let rates = RateTable::parse(&json!({
        "anthropic/claude-example": { "input_cost_per_token": 0.001, "output_cost_per_token": 0.002 },
        "bedrock/claude-example": { "input_cost_per_token": 0.003, "output_cost_per_token": 0.004 },
        "host-a/ambiguous": { "input_cost_per_token": 0.001, "output_cost_per_token": 0.002 },
        "host-b/ambiguous": { "input_cost_per_token": 0.003, "output_cost_per_token": 0.004 },
        "anthropic.sonnet": { "input_cost_per_token": 0, "output_cost_per_token": 0 },
        "free": { "input_cost_per_token": 0, "output_cost_per_token": 0 },
        "missing-output": { "input_cost_per_token": 0 },
        "gemini/gemini-3-flash-preview": { "input_cost_per_token": 0.001, "output_cost_per_token": 0 }
    }));
    let settings = UsageModelPrices::default();
    let pricing = Pricing::new(&rates, &settings);
    close(
        price(&pricing, &record("claude-example")).cost_usd.unwrap(),
        0.14,
    );
    close(
        price(&pricing, &record("bedrock/claude-example"))
            .cost_usd
            .unwrap(),
        0.34,
    );
    for name in ["ambiguous", "sonnet", "missing-output", "unknown"] {
        let mut request = record(name);
        assert_eq!(price(&pricing, &request).cost_usd, None, "{name}");
        request.reported_cost_usd = Some(0.0);
        assert_eq!(price(&pricing, &request).cost_usd, Some(0.0), "{name}");
        assert_eq!(price(&pricing, &request).categories, None, "{name}");
    }
    let free = price(&pricing, &record("free"));
    assert_eq!(free.cost_usd, Some(0.0));
    assert_eq!(free.categories, Some(UsageCategoryCost::default()));

    let antigravity = Record {
        provider: PROVIDER_ANTIGRAVITY,
        ..record("gemini-3-flash")
    };
    close(price(&pricing, &antigravity).cost_usd.unwrap(), 0.060);
}
