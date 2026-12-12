//! Token usage read from the providers' transcripts and summed by day or hour, for the Usage
//! page.
//!
//! Ported from `upstream/packages/contracts/src/usage.ts`, field for field, so an answer from
//! tern's server and one from an upstream server merge alike. A provider, cost source or status
//! this version does not know stays a string rather than failing the whole answer.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Number, Value};

/// Takes a [`UsageSummaryInput`] and returns a [`UsageSummary`], or fails with a
/// [`UsageReadError`]. Needs the `diagnostics:read` scope.
pub const GET_SUMMARY: &str = "server.getUsageSummary";

/// The custom pricing settings of the server that reads the usage.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelPrices {
    #[serde(default)]
    pub usage_price_overrides: BTreeMap<String, UsageModelPriceOverride>,
    #[serde(default)]
    pub usage_model_aliases: BTreeMap<String, String>,
}

/// Changes by model ID. An omitted model stays as it was, and a null entry removes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelPricesPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_price_overrides: Option<BTreeMap<String, Option<UsageModelPriceOverride>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_model_aliases: Option<BTreeMap<String, Option<String>>>,
}

/// USD per million tokens. Omitted cache rates use the input rate.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageModelPriceOverride {
    #[serde(deserialize_with = "token_price")]
    pub input_cost_per_million_tokens: Number,
    #[serde(deserialize_with = "token_price")]
    pub output_cost_per_million_tokens: Number,
    #[serde(
        default,
        deserialize_with = "present_token_price",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_read_cost_per_million_tokens: Option<Number>,
    #[serde(
        default,
        deserialize_with = "present_token_price",
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_write_cost_per_million_tokens: Option<Number>,
}

fn token_price<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Number, D::Error> {
    let price = Number::deserialize(deserializer)?;
    if price
        .as_f64()
        .is_some_and(|price| price.is_finite() && price >= 0.0)
    {
        Ok(price)
    } else {
        Err(serde::de::Error::custom(
            "Use a finite non-negative number for a token price.",
        ))
    }
}

fn present_token_price<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Number>, D::Error> {
    token_price(deserializer).map(Some)
}

/// `USAGE_CONTRACT_VERSION`: bumped for incompatible [`UsageSummary`] changes.
pub const CONTRACT_VERSION: u32 = 6;

/// `USAGE_MERGE_COMPATIBLE_SINCE`: the oldest contract version whose answers still merge with
/// this one's.
pub const MERGE_COMPATIBLE_SINCE: u32 = 4;

/// Providers whose usage a server reads, as [`UsageBucket::provider`] names them.
pub const PROVIDER_CLAUDE: &str = "claude";
pub const PROVIDER_CODEX: &str = "codex";
pub const PROVIDER_ANTIGRAVITY: &str = "antigravity";

/// `UsageResolution`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageResolution {
    #[default]
    Day,
    Hour,
}

/// `UsageCostSource`: where a bucket's cost came from.
pub const COST_PROVIDER_REPORTED: &str = "providerReported";
pub const COST_MODEL_PRICED: &str = "modelPriced";
/// No price is known for the bucket's records, so its cost is 0 and says nothing.
pub const COST_UNPRICED: &str = "unpriced";

/// `UsageTokenTotals`. Input is uncached input, cache reads and cache writes together;
/// reasoning is already part of output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageTokenTotals {
    pub uncached_input_tokens: u64,
    pub cached_input_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
}

impl UsageTokenTotals {
    /// Every token processed: reasoning is inside output, so it is not added again.
    pub fn total(&self) -> u64 {
        self.uncached_input_tokens
            + self.cached_input_tokens
            + self.cache_creation_tokens
            + self.output_tokens
    }

    pub fn add(&mut self, other: &Self) {
        self.uncached_input_tokens += other.uncached_input_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.output_tokens += other.output_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
    }
}

/// `UsageCategoryCost`: a bucket's cost by token type, in US dollars.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCategoryCost {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
}

/// `UsageBucket`: one day (or hour), provider, model and source's usage.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageBucket {
    /// `YYYY-MM-DD` in the summary's time zone.
    pub day: String,
    /// The hour's start as an ISO 8601 instant, in hourly answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hour_start: Option<String>,
    /// One of the `PROVIDER_*` names, or a provider this version does not know.
    pub provider: String,
    pub model: String,
    /// The transcript folder the usage was read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_path: Option<String>,
    pub totals: UsageTokenTotals,
    pub cost_usd: f64,
    pub cache_savings_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_cost_usd: Option<UsageCategoryCost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fast_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ultrafast_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed_premium_usd: Option<f64>,
    /// One of the `COST_*` sources.
    pub cost_source: String,
    pub records: u64,
    pub unpriced_records: u64,
    /// Absent from older servers; a merge then estimates it from the unpriced record share.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unpriced_tokens: Option<u64>,
    /// Sessions in this bucket. A session spans days and models, so totals come from
    /// [`UsageSource::distinct_sessions`] instead.
    pub sessions: u64,
}

/// `UsageSourceFingerprint`: which machine and folder a source is, so answers from several
/// servers reading one folder are counted once.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSourceFingerprint {
    pub host_id: String,
    pub provider: String,
    pub resolved_home_path: String,
    /// The folder's `device:inode`, which tells apart machines that share a host name and path.
    pub volume_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub physical_source_id: Option<String>,
}

/// `UsageSourceStatus`.
pub const SOURCE_OK: &str = "ok";
/// The folder is not on this machine.
pub const SOURCE_MISSING: &str = "missing";
/// Some files or records could not be read; the totals may be short.
pub const SOURCE_PARTIAL: &str = "partial";
pub const SOURCE_FAILED: &str = "failed";

/// `UsageSource`: one transcript folder a server read.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSource {
    pub fingerprint: UsageSourceFingerprint,
    /// One of the `SOURCE_*` statuses.
    pub status: String,
    pub scanned_files: u64,
    pub skipped_files: u64,
    pub malformed_records: u64,
    /// Sessions in the window; total this rather than the buckets' counts.
    pub distinct_sessions: u64,
    /// What went wrong, in English.
    pub message: Option<String>,
    /// The answer came from the last scan while a new one runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refreshing: Option<bool>,
}

/// `UsagePricingStatus`.
pub const PRICING_FRESH: &str = "fresh";
pub const PRICING_CACHED: &str = "cached";
/// The server has no price table, so only provider-reported costs are known.
pub const PRICING_UNAVAILABLE: &str = "unavailable";

/// `UsagePricing`: the price table the costs came from.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsagePricing {
    /// One of the `PRICING_*` statuses.
    pub status: String,
    pub source: String,
    pub fetched_at: Option<String>,
    pub known_models: u64,
}

/// `UsageModelSelector`: a provider's own model id, before aliases. No provider matches any.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
pub struct UsageModelSelector {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    pub model: String,
}

/// `UsageModelFilter`: keeps the records matching `include` (all when absent) and not matching
/// `exclude`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct UsageModelFilter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include: Option<Vec<UsageModelSelector>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclude: Option<Vec<UsageModelSelector>>,
}

/// `UsageSummaryInput`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummaryInput {
    /// The first day, `YYYY-MM-DD`, in `time_zone`.
    pub since_day: String,
    /// The last day, inclusive.
    pub until_day: String,
    /// An IANA zone the days and hours are cut in.
    pub time_zone: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<UsageResolution>,
    /// The hourly window's start, an ISO 8601 instant, with `resolution: hour`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_time: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub await_refresh: Option<bool>,
    /// An answer from the last scan is fine; its sources are marked refreshing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisional: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_filter: Option<UsageModelFilter>,
}

/// `UsageAccessRequest`: an enabled provider whose usage files the user has not yet let the
/// server read. Nothing was read.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageAccessRequest {
    pub instance_id: String,
    pub driver: String,
    pub provider: String,
    /// The folders allowing it would let the server read.
    pub paths: Vec<String>,
}

/// `UsageSummary`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub contract_version: u32,
    /// When the server read it, an ISO 8601 instant.
    pub read_at: String,
    pub time_zone: String,
    pub since_day: String,
    pub until_day: String,
    pub buckets: Vec<UsageBucket>,
    pub sources: Vec<UsageSource>,
    pub pricing: UsagePricing,
    pub scan_duration_ms: u64,
    /// The filter the server applied; absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_filter: Option<UsageModelFilter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access_requests: Option<Vec<UsageAccessRequest>>,
}

/// `UsageReadError`'s reasons.
pub const READ_SCAN_FAILED: &str = "scanFailed";
/// The days or times asked for do not make a window.
pub const READ_INVALID_WINDOW: &str = "invalidWindow";

/// `UsageReadError`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct UsageReadError {
    /// Always `UsageReadError`.
    #[serde(rename = "_tag")]
    pub tag: String,
    /// One of the `READ_*` reasons.
    pub reason: String,
    /// What went wrong, in English.
    pub detail: String,
}

impl UsageReadError {
    pub fn new(reason: &str, detail: impl Into<String>) -> Self {
        Self {
            tag: "UsageReadError".into(),
            reason: reason.into(),
            detail: detail.into(),
        }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}
