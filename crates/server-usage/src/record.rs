//! One billed request as a transcript reports it (`UsageRecord` in upstream's
//! `provider-core/src/server/usage.ts`).

use serde_json::Value;
use tern_protocol::usage::UsageTokenTotals;

/// The speed a request was billed at, which pricing reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    /// One of `tern_protocol::usage::PROVIDER_*`.
    pub provider: &'static str,
    pub timestamp_ms: i64,
    pub model: String,
    /// Empty when the transcript does not say.
    pub session_id: String,
    pub totals: UsageTokenTotals,
    /// The part of `totals.cache_creation_tokens` written with a one-hour lifetime.
    pub cache_creation_1h_tokens: u64,
    /// What the provider said the request cost, when it says.
    pub reported_cost_usd: Option<f64>,
    pub speed: Speed,
    /// Copies of one billed message share a key and are counted once.
    pub dedupe_key: Option<String>,
}

/// `tokenCount`: a positive finite number, truncated; anything else is 0.
pub fn token_count(value: &Value) -> u64 {
    match value.as_f64() {
        Some(number) if number.is_finite() && number > 0.0 => number.trunc() as u64,
        _ => 0,
    }
}

/// `parseTimestampMs`: an ISO 8601 instant as epoch milliseconds.
pub fn timestamp_ms(value: &Value) -> Option<i64> {
    parse_instant(value.as_str()?)
}

/// An ISO 8601 instant, with an offset or `Z`, as epoch milliseconds.
pub fn parse_instant(text: &str) -> Option<i64> {
    text.parse::<jiff::Timestamp>()
        .ok()
        .map(|timestamp| timestamp.as_millisecond())
}

/// `mergeUsageCopies`: partial copies of one billed message keep each token channel's maximum
/// and the larger reported cost, and the first copy's time, model, session and speed, so it
/// stays in the bucket the first copy chose.
pub fn merge_copies(held: &mut Record, copy: &Record) {
    let a = &mut held.totals;
    let b = &copy.totals;
    a.uncached_input_tokens = a.uncached_input_tokens.max(b.uncached_input_tokens);
    a.cached_input_tokens = a.cached_input_tokens.max(b.cached_input_tokens);
    a.cache_creation_tokens = a.cache_creation_tokens.max(b.cache_creation_tokens);
    a.output_tokens = a.output_tokens.max(b.output_tokens);
    a.reasoning_tokens = a.reasoning_tokens.max(b.reasoning_tokens);
    held.cache_creation_1h_tokens = held
        .cache_creation_1h_tokens
        .max(copy.cache_creation_1h_tokens);
    held.reported_cost_usd = match (held.reported_cost_usd, copy.reported_cost_usd) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    };
}
