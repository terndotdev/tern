//! One billed request as a transcript reports it (`UsageRecord` in upstream's
//! `provider-core/src/server/usage.ts`).

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use tern_protocol::usage::{
    PROVIDER_ANTIGRAVITY, PROVIDER_CLAUDE, PROVIDER_CODEX, UsageTokenTotals,
};

/// The speed a request was billed at, which pricing reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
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
    /// Only OpenAI requests before the first explicit settings event need history.
    pub history: Option<HistoricalTurn>,
    /// Copies of one billed message share a key and are counted once.
    pub dedupe_key: Option<String>,
}

/// Keep the turn identity after resolution so a re-read can reuse the corrected price
/// without confusing equal requests from different turns.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoricalTurn {
    pub id: String,
    pub resolved: bool,
}

/// A record as the usage cache keeps it on disk: a list without field names, since a large
/// transcript holds thousands.
type Stored<Text, Turn> = (
    Text,
    i64,
    Text,
    Text,
    [u64; 5],
    u64,
    Option<f64>,
    Speed,
    Option<Text>,
    Option<Turn>,
);

impl Serialize for Record {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let totals = &self.totals;
        let stored: Stored<&str, &HistoricalTurn> = (
            self.provider,
            self.timestamp_ms,
            &self.model,
            &self.session_id,
            [
                totals.uncached_input_tokens,
                totals.cached_input_tokens,
                totals.cache_creation_tokens,
                totals.output_tokens,
                totals.reasoning_tokens,
            ],
            self.cache_creation_1h_tokens,
            self.reported_cost_usd,
            self.speed,
            self.dedupe_key.as_deref(),
            self.history.as_ref(),
        );
        stored.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Record {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (
            provider,
            timestamp_ms,
            model,
            session_id,
            [uncached, cached, created, output, reasoning],
            cache_creation_1h_tokens,
            reported_cost_usd,
            speed,
            dedupe_key,
            history,
        ): Stored<String, HistoricalTurn> = Deserialize::deserialize(deserializer)?;
        let provider = [PROVIDER_CLAUDE, PROVIDER_CODEX, PROVIDER_ANTIGRAVITY]
            .into_iter()
            .find(|known| *known == provider)
            .ok_or_else(|| D::Error::custom(format!("unknown usage provider '{provider}'")))?;
        Ok(Self {
            provider,
            timestamp_ms,
            model,
            session_id,
            totals: UsageTokenTotals {
                uncached_input_tokens: uncached,
                cached_input_tokens: cached,
                cache_creation_tokens: created,
                output_tokens: output,
                reasoning_tokens: reasoning,
            },
            cache_creation_1h_tokens,
            reported_cost_usd,
            speed,
            dedupe_key,
            history,
        })
    }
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

/// What a request is billed by, besides its provider and model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Billed {
    pub totals: UsageTokenTotals,
    pub cache_creation_1h_tokens: u64,
    pub reported_cost_usd: Option<f64>,
    pub speed: Speed,
}

impl Billed {
    pub fn of(record: &Record) -> Self {
        Self {
            totals: record.totals,
            cache_creation_1h_tokens: record.cache_creation_1h_tokens,
            reported_cost_usd: record.reported_cost_usd,
            speed: record.speed,
        }
    }

    /// `mergeUsageCopies`: partial copies of one billed message keep each token channel's
    /// maximum and the larger reported cost, and the first copy's speed.
    pub fn merge(&mut self, copy: &Self) {
        let a = &mut self.totals;
        let b = &copy.totals;
        a.uncached_input_tokens = a.uncached_input_tokens.max(b.uncached_input_tokens);
        a.cached_input_tokens = a.cached_input_tokens.max(b.cached_input_tokens);
        a.cache_creation_tokens = a.cache_creation_tokens.max(b.cache_creation_tokens);
        a.output_tokens = a.output_tokens.max(b.output_tokens);
        a.reasoning_tokens = a.reasoning_tokens.max(b.reasoning_tokens);
        self.cache_creation_1h_tokens = self
            .cache_creation_1h_tokens
            .max(copy.cache_creation_1h_tokens);
        self.reported_cost_usd = match (self.reported_cost_usd, copy.reported_cost_usd) {
            (Some(left), Some(right)) => Some(left.max(right)),
            (left, right) => left.or(right),
        };
    }
}

/// [`Billed::merge`] for whole records: the first copy's time, model and session stay too, so
/// it stays in the bucket the first copy chose.
pub fn merge_copies(held: &mut Record, copy: &Record) {
    let mut billed = Billed::of(held);
    billed.merge(&Billed::of(copy));
    held.totals = billed.totals;
    held.cache_creation_1h_tokens = billed.cache_creation_1h_tokens;
    held.reported_cost_usd = billed.reported_cost_usd;
}
