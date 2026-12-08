//! A turn's token usage from its prompts' `usage` (`addAcpUsage`, `acpPerTurnPromptUsage`), for
//! a flavor whose agent counts each prompt alone (`reportsPerTurnPromptUsage`). ACP leaves what
//! the counters mean open, so the generic flavor reports none.

use serde_json::{Map, Value, json};

const OPTIONAL: [&str; 3] = ["thoughtTokens", "cachedReadTokens", "cachedWriteTokens"];

fn count(usage: &Value, key: &str) -> Option<u64> {
    usage.get(key).and_then(Value::as_u64)
}

/// `addAcpUsage`: a prompt-steered turn spans several prompts, each with its own usage.
pub(crate) fn add_acp_usage(total: Option<Value>, usage: &Value) -> Option<Value> {
    if usage.is_null() {
        return total;
    }
    let Some(total) = total else {
        return Some(usage.clone());
    };
    let mut sum = Map::new();
    for key in ["totalTokens", "inputTokens", "outputTokens"] {
        let value = count(&total, key).unwrap_or(0) + count(usage, key).unwrap_or(0);
        sum.insert(key.into(), json!(value));
    }
    for key in OPTIONAL {
        if count(&total, key).is_none() && count(usage, key).is_none() {
            continue;
        }
        let value = count(&total, key).unwrap_or(0) + count(usage, key).unwrap_or(0);
        sum.insert(key.into(), json!(value));
    }
    Some(Value::Object(sum))
}

/// `acpPerTurnPromptUsage`: the turn's `TurnTokenUsage`. Input holds the cache's reads and
/// writes, and reasoning is part of output, so a counter over its parent is clamped. Gemini's
/// input leaves its cache reads out (`geminiPromptUsage`).
pub(crate) fn acp_per_turn_prompt_usage(
    usage: Option<&Value>,
    has_subagents: bool,
    terminal_status: &str,
    gemini: bool,
) -> Value {
    let Some(usage) = usage.filter(|usage| !usage.is_null()) else {
        return json!({
            "usageScope": "main_agent",
            "hasSubagents": has_subagents,
            "usageStatus": "unavailable",
        });
    };
    let cached_read = count(usage, "cachedReadTokens");
    let input_tokens = count(usage, "inputTokens").unwrap_or(0)
        + if gemini { cached_read.unwrap_or(0) } else { 0 };
    let output_tokens = count(usage, "outputTokens").unwrap_or(0);
    let cached_input = cached_read.map(|value| value.min(input_tokens));
    let cache_creation = count(usage, "cachedWriteTokens")
        .map(|value| value.min(input_tokens - cached_input.unwrap_or(0)));
    let reasoning = count(usage, "thoughtTokens").map(|value| value.min(output_tokens));
    let mut turn = json!({
        "usageScope": "main_agent",
        "usageStatus": if terminal_status == "completed" { "complete" } else { "partial" },
        "hasSubagents": has_subagents,
        "inputTokens": input_tokens,
        "outputTokens": output_tokens,
    });
    for (key, value) in [
        ("cachedInputTokens", cached_input),
        ("cacheCreationTokens", cache_creation),
        ("reasoningTokens", reasoning),
    ] {
        if let Some(value) = value {
            turn[key] = json!(value);
        }
    }
    turn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_of_one_turn_add_up() {
        let first = json!({ "totalTokens": 10, "inputTokens": 7, "outputTokens": 3 });
        let second = json!({
            "totalTokens": 5, "inputTokens": 4, "outputTokens": 1, "cachedReadTokens": 2,
        });
        let sum = add_acp_usage(add_acp_usage(None, &first), &second).unwrap();
        assert_eq!(
            sum,
            json!({
                "totalTokens": 15, "inputTokens": 11, "outputTokens": 4, "cachedReadTokens": 2,
            })
        );
        assert_eq!(
            add_acp_usage(Some(first.clone()), &Value::Null),
            Some(first)
        );
    }

    #[test]
    fn gemini_input_counts_its_cache_reads() {
        let usage = json!({
            "totalTokens": 0, "inputTokens": 100, "outputTokens": 40,
            "cachedReadTokens": 60, "thoughtTokens": 50,
        });
        let turn = acp_per_turn_prompt_usage(Some(&usage), false, "completed", true);
        assert_eq!(turn["inputTokens"], 160);
        assert_eq!(turn["cachedInputTokens"], 60);
        // Reasoning is part of output.
        assert_eq!(turn["reasoningTokens"], 40);
        assert_eq!(turn["usageStatus"], "complete");
        let plain = acp_per_turn_prompt_usage(Some(&usage), true, "failed", false);
        assert_eq!(plain["inputTokens"], 100);
        assert_eq!(plain["usageStatus"], "partial");
        assert_eq!(plain["hasSubagents"], true);
    }

    #[test]
    fn cache_writes_fit_in_what_reads_leave_of_input() {
        let usage = json!({
            "totalTokens": 0, "inputTokens": 10, "outputTokens": 0,
            "cachedReadTokens": 8, "cachedWriteTokens": 5,
        });
        let turn = acp_per_turn_prompt_usage(Some(&usage), false, "completed", false);
        assert_eq!(turn["cacheCreationTokens"], 2);
        assert!(turn.get("reasoningTokens").is_none());
        assert_eq!(
            acp_per_turn_prompt_usage(None, false, "completed", false)["usageStatus"],
            "unavailable"
        );
    }
}
