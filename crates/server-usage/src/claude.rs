//! Claude Code's transcripts, `<home>/projects/**/*.jsonl` (`claudeUsage.ts`): each assistant
//! message carries the usage the API reported for it.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_protocol::usage::{PROVIDER_CLAUDE, UsageTokenTotals};

use crate::record::{Record, Speed, timestamp_ms, token_count};

/// The model Claude Code names local placeholders that never reached the API.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// What Claude's lines leave for the ones after them: only the lines that could not be read.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    /// When each unreadable usage line was written, as far as its text says.
    pub malformed: Vec<i64>,
}

/// Lines without this cannot carry usage, so they are not decoded at all.
pub const MARKERS: &[&str] = &["\"usage\""];

/// The records one line reports. Claude Code writes an assistant message once per content
/// block with the same `message.id` and `requestId`, so they share a key and count once.
///
/// A line that names usage but is not JSON was cut short or damaged. Upstream drops it without
/// a word; tern counts it as malformed when its text still says when it was written, so the
/// page can say the totals may be short.
pub fn parse_line(line: &str, state: &mut State, out: &mut Vec<Record>) {
    match serde_json::from_str::<Value>(line) {
        Ok(value) => parse_value(&value, out),
        Err(_) => {
            if let Some(at) = written_at(line) {
                state.malformed.push(at);
            }
        }
    }
}

/// The `"timestamp"` a broken line still carries.
fn written_at(line: &str) -> Option<i64> {
    const KEY: &str = "\"timestamp\":\"";
    let start = line.find(KEY)? + KEY.len();
    let rest = &line[start..];
    crate::record::parse_instant(&rest[..rest.find('"')?])
}

fn parse_value(record: &Value, out: &mut Vec<Record>) {
    if record["type"] != "assistant" {
        return;
    }
    let message = &record["message"];
    let usage = &message["usage"];
    if !message.is_object() || !usage.is_object() {
        return;
    }
    let Some(timestamp_ms) = timestamp_ms(&record["timestamp"]) else {
        return;
    };
    let model = message["model"].as_str().unwrap_or_default();
    if model.is_empty() || model == SYNTHETIC_MODEL {
        return;
    }
    let message_id = message["id"].as_str();
    let request_id = record["requestId"].as_str();
    let dedupe_key = (message_id.is_some() || request_id.is_some()).then(|| {
        format!(
            "{}:{}",
            message_id.unwrap_or_default(),
            request_id.unwrap_or_default()
        )
    });
    let speed = if usage["speed"] == "fast" {
        Speed::Fast
    } else {
        Speed::Standard
    };
    let session_id = record["sessionId"].as_str().unwrap_or_default().to_owned();
    out.push(Record {
        provider: PROVIDER_CLAUDE,
        timestamp_ms,
        model: model.to_owned(),
        session_id: session_id.clone(),
        totals: totals(usage),
        cache_creation_1h_tokens: cache_creation_1h(usage),
        reported_cost_usd: record["costUSD"].as_f64().filter(|cost| cost.is_finite()),
        speed,
        history: None,
        dedupe_key: dedupe_key.clone(),
    });

    // The top-level usage is the executor's alone. Advisor calls run on another model and are
    // reported only in `iterations`, each a record of its own under that model.
    for (index, advisor) in usage["iterations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if advisor["type"] != "advisor_message" {
            continue;
        }
        let model = advisor["model"].as_str().unwrap_or_default();
        if model.is_empty() || model == SYNTHETIC_MODEL {
            continue;
        }
        out.push(Record {
            provider: PROVIDER_CLAUDE,
            timestamp_ms,
            model: model.to_owned(),
            session_id: session_id.clone(),
            totals: totals(advisor),
            cache_creation_1h_tokens: cache_creation_1h(advisor),
            reported_cost_usd: None,
            speed,
            history: None,
            dedupe_key: dedupe_key
                .as_ref()
                .map(|key| format!("{key}:advisor:{index}")),
        });
    }
}

fn totals(usage: &Value) -> UsageTokenTotals {
    UsageTokenTotals {
        uncached_input_tokens: token_count(&usage["input_tokens"]),
        cached_input_tokens: token_count(&usage["cache_read_input_tokens"]),
        cache_creation_tokens: token_count(&usage["cache_creation_input_tokens"]),
        output_tokens: token_count(&usage["output_tokens"]),
        // Anthropic folds thinking into output and does not break it out.
        reasoning_tokens: 0,
    }
}

fn cache_creation_1h(usage: &Value) -> u64 {
    token_count(&usage["cache_creation"]["ephemeral_1h_input_tokens"])
}
