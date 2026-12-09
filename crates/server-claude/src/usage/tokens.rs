//! What Claude's turns used: a turn's token usage from its result (`ClaudeTurnTokenUsage.ts`)
//! and the context a request filled from the stream (`claudeProviderTurnTokenUsage` in
//! `ClaudeAdapterV2.ts`).

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

/// `finiteNonNegativeInteger`: a count, rounded as `Math.round` does.
pub fn count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number.is_finite() && number >= 0.0).then(|| (number + 0.5).floor() as u64)
}

/// The usage fields a result bills.
const BILLED_FIELDS: [&str; 4] = [
    "input_tokens",
    "cache_read_input_tokens",
    "cache_creation_input_tokens",
    "output_tokens",
];

/// `addKnownCount`: the known counts summed, or the final value as it was when none is known.
fn add_known(final_count: &Value, earlier: impl Iterator<Item = Value>) -> Value {
    let counts: Vec<u64> = std::iter::once(final_count.clone())
        .chain(earlier)
        .filter_map(|value| count(&value))
        .collect();
    if counts.is_empty() {
        final_count.clone()
    } else {
        json!(counts.iter().sum::<u64>())
    }
}

/// `withEarlierSegmentUsage`: steering aborts the running segment, and each result reports only
/// its own segment's usage, so a steered turn adds the segments before it.
fn with_earlier_segments(usage: &Map<String, Value>, earlier: &[Value]) -> Map<String, Value> {
    if earlier.is_empty() {
        return usage.clone();
    }
    let segment = |value: &Value, field: &str| value.get(field).cloned().unwrap_or(Value::Null);
    let mut total = usage.clone();
    for field in BILLED_FIELDS {
        let summed = add_known(
            usage.get(field).unwrap_or(&Value::Null),
            earlier.iter().map(|value| segment(value, field)),
        );
        total.insert(field.into(), summed);
    }
    let mut details = usage
        .get("output_tokens_details")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let thinking = add_known(
        details.get("thinking_tokens").unwrap_or(&Value::Null),
        earlier.iter().map(|value| {
            value
                .get("output_tokens_details")
                .map_or(Value::Null, |details| segment(details, "thinking_tokens"))
        }),
    );
    details.insert("thinking_tokens".into(), thinking);
    total.insert("output_tokens_details".into(), Value::Object(details));
    total
}

/// One model's totals in the SDK's `modelUsage`, which grows for the life of one CLI process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerEntry {
    pub input: u64,
    pub output: u64,
}

/// Per-model totals (`ClaudeModelLedger`).
pub type ModelLedger = BTreeMap<String, LedgerEntry>;

/// Ledger growth (`ClaudeLedgerUsage`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LedgerUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// `claudeModelLedger`: unknown when absent or empty, since a process that did model work never
/// reports an empty ledger, and when a model lacks its counts.
pub fn model_ledger(model_usage: &Value) -> Option<ModelLedger> {
    let usage = model_usage.as_object().filter(|usage| !usage.is_empty())?;
    let mut ledger = ModelLedger::new();
    for (model, entry) in usage {
        let field = |name: &str| entry.get(name).and_then(count);
        let input = field("inputTokens")?;
        let output = field("outputTokens")?;
        let cache_read = field("cacheReadInputTokens").unwrap_or(0);
        let cache_write = field("cacheCreationInputTokens").unwrap_or(0);
        ledger.insert(
            model.clone(),
            LedgerEntry {
                input: input + cache_read + cache_write,
                output,
            },
        );
    }
    Some(ledger)
}

/// `claudeReportedContextWindows`: the window Claude Code measured each model against.
pub fn reported_context_windows(model_usage: &Value) -> BTreeMap<String, u64> {
    model_usage
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(model, entry)| {
            let window = entry.get("contextWindow").and_then(count)?;
            (window > 0).then(|| (model.clone(), window))
        })
        .collect()
}

/// `claudeLedgerDelta`: growth since `previous`, unknown without a baseline or when a counter
/// went backwards.
pub fn ledger_delta(
    previous: Option<&ModelLedger>,
    current: Option<&ModelLedger>,
) -> Option<LedgerUsage> {
    let (previous, current) = (previous?, current?);
    for (model, before) in previous {
        let after = current.get(model)?;
        if after.input < before.input || after.output < before.output {
            return None;
        }
    }
    let mut usage = LedgerUsage {
        input_tokens: 0,
        output_tokens: 0,
    };
    for (model, after) in current {
        let before = previous.get(model);
        usage.input_tokens += after.input - before.map_or(0, |before| before.input);
        usage.output_tokens += after.output - before.map_or(0, |before| before.output);
    }
    Some(usage)
}

/// `addClaudeLedgerUsage`.
pub fn add_ledger_usage(
    left: Option<LedgerUsage>,
    right: Option<LedgerUsage>,
) -> Option<LedgerUsage> {
    let (left, right) = (left?, right?);
    Some(LedgerUsage {
        input_tokens: left.input_tokens + right.input_tokens,
        output_tokens: left.output_tokens + right.output_tokens,
    })
}

/// What a turn observed besides its result (`ClaudeTurnObservations`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TurnObservations {
    /// Models on the turn's root assistant messages, in the order first seen.
    pub root_models: Vec<String>,
    /// Ledger growth across every result the turn consumed, steered segments included.
    pub ledger: Option<LedgerUsage>,
}

/// `normalizeClaudeTurnTokenUsage`: the turn's `TurnTokenUsage` from its result (`{subtype,
/// usage?, local_command?}`), the usage of the segments steering cut short, and what it
/// observed. `terminal_status` is the turn's state (`completed`, `failed`, ...).
pub fn turn_token_usage(
    result: Option<&Value>,
    has_subagents: bool,
    terminal_status: &str,
    earlier_segments: &[Value],
    observed: &TurnObservations,
) -> Value {
    let mut observed_fields = Map::new();
    if !observed.root_models.is_empty() {
        observed_fields.insert("models".into(), json!(observed.root_models));
    }
    if result
        .and_then(|result| result.get("local_command"))
        .and_then(Value::as_str)
        .is_some_and(|command| !command.is_empty())
    {
        observed_fields.insert("localCommand".into(), json!(true));
    }
    let subtype = result.and_then(|result| result["subtype"].as_str());
    let final_usage = result
        .and_then(|result| result.get("usage"))
        .and_then(Value::as_object);
    let usage = with_earlier_segments(&final_usage.cloned().unwrap_or_default(), earlier_segments);
    let field = |name: &str| usage.get(name).unwrap_or(&Value::Null);
    let uncached = count(field("input_tokens"));
    let cached = count(field("cache_read_input_tokens"));
    let creation = count(field("cache_creation_input_tokens"));
    let output = count(field("output_tokens"));
    let thinking = field("output_tokens_details")
        .get("thinking_tokens")
        .and_then(count);
    // `== null` counts as nothing; any other value that is not a count leaves input unknown.
    let contribution = |name: &str, known: Option<u64>| {
        if field(name).is_null() {
            Some(0)
        } else {
            known
        }
    };
    let input = match (
        uncached,
        contribution("cache_read_input_tokens", cached),
        contribution("cache_creation_input_tokens", creation),
    ) {
        (Some(uncached), Some(cached), Some(creation)) => Some(uncached + cached + creation),
        _ => None,
    };
    let known = uncached.is_some() || cached.is_some() || creation.is_some() || output.is_some();
    let positive =
        uncached.unwrap_or(0) + cached.unwrap_or(0) + creation.unwrap_or(0) + output.unwrap_or(0)
            > 0;

    if !known || (subtype != Some("success") && !positive) {
        let mut unavailable = Map::new();
        unavailable.insert("usageStatus".into(), json!("unavailable"));
        unavailable.insert("usageScope".into(), json!("main_agent"));
        unavailable.insert("hasSubagents".into(), json!(has_subagents));
        unavailable.extend(observed_fields);
        return Value::Object(unavailable);
    }

    // The result leaves out subagent and compaction work, which the process's ledger records.
    let other = match (observed.ledger, input, output) {
        (Some(ledger), Some(input), Some(output))
            if ledger.input_tokens >= input && ledger.output_tokens >= output =>
        {
            Some(json!({
                "inputTokens": ledger.input_tokens - input,
                "outputTokens": ledger.output_tokens - output,
            }))
        }
        _ => None,
    };
    let mut usage_out = observed_fields;
    if let Some(other) = other {
        usage_out.insert("otherUsage".into(), other);
    }
    usage_out.insert("usageScope".into(), json!("main_agent"));
    if let Some(cached) = cached {
        usage_out.insert("cachedInputTokens".into(), json!(cached));
    }
    if let Some(creation) = creation {
        usage_out.insert("cacheCreationTokens".into(), json!(creation));
    }
    if let (Some(thinking), Some(output)) = (thinking, output) {
        usage_out.insert("reasoningTokens".into(), json!(output.min(thinking)));
    }
    usage_out.insert("hasSubagents".into(), json!(has_subagents));

    let final_field = |name: &str| {
        final_usage
            .and_then(|usage| usage.get(name))
            .unwrap_or(&Value::Null)
    };
    let complete = terminal_status == "completed"
        && subtype == Some("success")
        && count(final_field("input_tokens")).is_some()
        && count(final_field("output_tokens")).is_some()
        && input.is_some()
        && output.is_some()
        && BILLED_FIELDS.iter().all(|name| {
            let value = final_field(name);
            value.is_null() || count(value).is_some()
        });
    if complete {
        usage_out.insert("usageStatus".into(), json!("complete"));
        usage_out.insert("inputTokens".into(), json!(input));
        usage_out.insert("outputTokens".into(), json!(output));
    } else {
        usage_out.insert("usageStatus".into(), json!("partial"));
        if let Some(input) = input {
            usage_out.insert("inputTokens".into(), json!(input));
        }
        if let Some(output) = output {
            usage_out.insert("outputTokens".into(), json!(output));
        }
    }
    Value::Object(usage_out)
}

// Claude caps the window at the model's context, so a setting at or above it never applies.
// Below that, Claude compacts this many tokens short of the window.
const AUTO_COMPACT_RESERVE_TOKENS: f64 = 33_000.0;

/// `claudePromptCacheTtlMs`: how long the request's prompt cache lives.
fn prompt_cache_ttl_ms(cache_creation: &Value) -> Option<i64> {
    let tokens = |name: &str| {
        cache_creation
            .get(name)
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    if !cache_creation.is_object() {
        None
    } else if tokens("ephemeral_1h_input_tokens") > 0.0 {
        Some(60 * 60_000)
    } else if tokens("ephemeral_5m_input_tokens") > 0.0 {
        Some(5 * 60_000)
    } else {
        None
    }
}

/// `claudeMessageInputTokens`.
pub fn message_input_tokens(usage: &Value) -> u64 {
    [
        "input_tokens",
        "cache_creation_input_tokens",
        "cache_read_input_tokens",
    ]
    .iter()
    .map(|name| usage.get(*name).and_then(count).unwrap_or(0))
    .sum()
}

/// `claudeProviderTurnTokenUsage`: the context one request filled, from its message usage.
/// `requested_at_ms` is when the request was sent, where the prompt cache's life starts.
pub fn provider_turn_token_usage(
    usage: &Value,
    max_tokens: Option<u64>,
    updated_at: &str,
    auto_compact_window: &str,
    requested_at_ms: Option<i64>,
) -> Value {
    // After an advisor call, the response totals can count the same context twice.
    let sample = usage["iterations"]
        .as_array()
        .and_then(|iterations| {
            iterations
                .iter()
                .rev()
                .find(|iteration| iteration["type"] == "message")
        })
        .unwrap_or(usage);
    let input = message_input_tokens(sample);
    let output = sample.get("output_tokens").and_then(count).unwrap_or(0);
    let cached = sample
        .get("cache_read_input_tokens")
        .and_then(count)
        .unwrap_or(0);
    let ttl = usage.get("cache_creation").and_then(prompt_cache_ttl_ms);
    let mut out = Map::new();
    out.insert("usedTokens".into(), json!(input + output));
    out.insert("maxTokens".into(), json!(max_tokens));
    out.insert("inputTokens".into(), json!(input));
    out.insert("cachedInputTokens".into(), json!(cached));
    out.insert("outputTokens".into(), json!(output));
    out.insert("reasoningOutputTokens".into(), json!(0));
    if let Some(ttl) = ttl {
        out.insert("promptCacheTtlMs".into(), json!(ttl));
    }
    insert_auto_compact_threshold(&mut out, auto_compact_window, max_tokens);
    if let (Some(ttl), Some(requested_at)) = (ttl, requested_at_ms) {
        out.insert(
            "promptCacheExpiresAt".into(),
            json!(tern_server_wire::time::iso(requested_at + ttl)),
        );
    }
    out.insert("updatedAt".into(), json!(updated_at));
    Value::Object(out)
}

/// `claudeAutoCompactThreshold`: where Claude compacts, when its window is set below the model's.
fn insert_auto_compact_threshold(
    out: &mut Map<String, Value>,
    auto_compact_window: &str,
    max_tokens: Option<u64>,
) {
    let window = tern_server_provider::js::number(auto_compact_window);
    if window > 0.0 && max_tokens.is_none_or(|max| window < max as f64) {
        out.insert(
            "autoCompactThreshold".into(),
            json!(js_number_value(window - AUTO_COMPACT_RESERVE_TOKENS)),
        );
    }
}

/// The context a compaction left, before a request measures it (`emitContextUsage` with a
/// count).
pub fn compacted_token_usage(
    used_tokens: u64,
    max_tokens: Option<u64>,
    updated_at: &str,
    auto_compact_window: &str,
) -> Value {
    let mut out = Map::new();
    out.insert("usedTokens".into(), json!(used_tokens));
    out.insert("maxTokens".into(), json!(max_tokens));
    insert_auto_compact_threshold(&mut out, auto_compact_window, max_tokens);
    out.insert("updatedAt".into(), json!(updated_at));
    Value::Object(out)
}

/// A number as JavaScript writes it in JSON: whole numbers without a fraction.
fn js_number_value(number: f64) -> Value {
    if number.fract() == 0.0 && number.abs() < 9_007_199_254_740_992.0 {
        json!(number as i64)
    } else {
        json!(number)
    }
}

/// `mergeClaudeStreamUsage`: `message_delta` usage is cumulative for its message, so a known
/// count replaces the one before it, and an absent or null one keeps it.
pub fn merge_stream_usage(current: &Value, delta: &Value) -> Value {
    let mut merged = current.as_object().cloned().unwrap_or_default();
    let pick = |name: &str| {
        delta
            .get(name)
            .and_then(count)
            .or_else(|| current.get(name).and_then(count))
    };
    match delta
        .get("iterations")
        .filter(|value| !value.is_null())
        .or_else(|| current.get("iterations"))
        .cloned()
    {
        Some(iterations) => merged.insert("iterations".into(), iterations),
        None => merged.remove("iterations"),
    };
    merged.insert(
        "input_tokens".into(),
        json!(pick("input_tokens").unwrap_or(0)),
    );
    merged.insert(
        "cache_creation_input_tokens".into(),
        json!(pick("cache_creation_input_tokens")),
    );
    merged.insert(
        "cache_read_input_tokens".into(),
        json!(pick("cache_read_input_tokens")),
    );
    merged.insert(
        "output_tokens".into(),
        json!(pick("output_tokens").unwrap_or(0)),
    );
    Value::Object(merged)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_completed_turn_counts_its_cache_reads_and_writes_as_input_and_adds_steered_segments() {
        let result = json!({
            "subtype": "success",
            "usage": {
                "input_tokens": 10,
                "cache_read_input_tokens": 100,
                "cache_creation_input_tokens": 5,
                "output_tokens": 20,
                "output_tokens_details": { "thinking_tokens": 30 },
            },
        });
        let earlier =
            [json!({ "input_tokens": 1, "output_tokens": 2, "cache_read_input_tokens": null })];
        let usage = turn_token_usage(
            Some(&result),
            true,
            "completed",
            &earlier,
            &TurnObservations {
                root_models: vec!["claude-opus-5-5".into()],
                ledger: Some(LedgerUsage {
                    input_tokens: 200,
                    output_tokens: 50,
                }),
            },
        );
        assert_eq!(
            usage.to_string(),
            json!({
                "models": ["claude-opus-5-5"],
                "otherUsage": { "inputTokens": 84, "outputTokens": 28 },
                "usageScope": "main_agent",
                "cachedInputTokens": 100,
                "cacheCreationTokens": 5,
                "reasoningTokens": 22,
                "hasSubagents": true,
                "usageStatus": "complete",
                "inputTokens": 116,
                "outputTokens": 22,
            })
            .to_string()
        );
    }

    #[test]
    fn a_failed_turn_with_no_usage_has_none_and_an_interrupted_one_is_partial() {
        let empty = turn_token_usage(
            Some(
                &json!({ "subtype": "error_during_execution", "usage": { "input_tokens": 0, "output_tokens": 0 } }),
            ),
            false,
            "failed",
            &[],
            &TurnObservations::default(),
        );
        assert_eq!(empty["usageStatus"], "unavailable");
        let partial = turn_token_usage(
            Some(
                &json!({ "subtype": "success", "usage": { "input_tokens": 3, "output_tokens": 4 }, "local_command": "/cost" }),
            ),
            false,
            "interrupted",
            &[],
            &TurnObservations::default(),
        );
        assert_eq!(partial["usageStatus"], "partial");
        assert_eq!(partial["inputTokens"], 3);
        assert_eq!(partial["localCommand"], true);
    }

    #[test]
    fn the_ledger_grows_per_model_and_a_counter_going_back_means_unknown() {
        let before = model_ledger(&json!({
            "opus": { "inputTokens": 10, "outputTokens": 5, "cacheReadInputTokens": 3 },
        }));
        let after = model_ledger(&json!({
            "opus": { "inputTokens": 20, "outputTokens": 9, "cacheReadInputTokens": 3, "contextWindow": 200000 },
            "haiku": { "inputTokens": 4, "outputTokens": 1 },
        }));
        assert_eq!(
            ledger_delta(before.as_ref(), after.as_ref()),
            Some(LedgerUsage {
                input_tokens: 14,
                output_tokens: 5
            })
        );
        assert_eq!(ledger_delta(after.as_ref(), before.as_ref()), None);
        assert_eq!(model_ledger(&json!({})), None);
        assert_eq!(model_ledger(&json!({ "opus": { "inputTokens": 1 } })), None);
        assert_eq!(
            reported_context_windows(
                &json!({ "opus": { "contextWindow": 200000 }, "x": { "contextWindow": 0 } })
            ),
            BTreeMap::from([("opus".to_owned(), 200_000)])
        );
    }

    #[test]
    fn a_request_s_context_takes_its_last_iteration_its_cache_life_and_the_compact_threshold() {
        let usage = json!({
            "input_tokens": 999,
            "iterations": [
                { "type": "message", "input_tokens": 50, "cache_read_input_tokens": 1000, "output_tokens": 7 },
                { "type": "advisor", "input_tokens": 1 },
            ],
            "cache_creation": { "ephemeral_1h_input_tokens": 0, "ephemeral_5m_input_tokens": 12 },
        });
        let context = provider_turn_token_usage(
            &usage,
            Some(200_000),
            "2026-12-09T00:00:00.000Z",
            "150000",
            Some(0),
        );
        assert_eq!(
            context.to_string(),
            json!({
                "usedTokens": 1057,
                "maxTokens": 200000,
                "inputTokens": 1050,
                "cachedInputTokens": 1000,
                "outputTokens": 7,
                "reasoningOutputTokens": 0,
                "promptCacheTtlMs": 300000,
                "autoCompactThreshold": 117000,
                "promptCacheExpiresAt": "1970-01-01T00:05:00.000Z",
                "updatedAt": "2026-12-09T00:00:00.000Z",
            })
            .to_string()
        );
        // A window at or above the model's never applies.
        let wide = provider_turn_token_usage(&json!({}), Some(200_000), "t", "200000", None);
        assert!(wide.get("autoCompactThreshold").is_none());
    }

    #[test]
    fn stream_usage_keeps_counts_a_delta_leaves_out() {
        let merged = merge_stream_usage(
            &json!({ "input_tokens": 10, "cache_read_input_tokens": 5, "output_tokens": 1 }),
            &json!({ "output_tokens": 8, "cache_read_input_tokens": null }),
        );
        assert_eq!(merged["input_tokens"], 10);
        assert_eq!(merged["cache_read_input_tokens"], 5);
        assert_eq!(merged["cache_creation_input_tokens"], Value::Null);
        assert_eq!(merged["output_tokens"], 8);
    }
}
