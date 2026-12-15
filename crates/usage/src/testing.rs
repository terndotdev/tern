//! A made-up answer for the page's example and a debug build's
//! `TERN_FAKE_USAGE`: Claude, Codex and Antigravity over any window, priced
//! but for Antigravity's model, the same numbers each time.

use tern_protocol::usage::{
    CONTRACT_VERSION, COST_MODEL_PRICED, COST_UNPRICED, PRICING_FRESH, SOURCE_OK, SOURCE_PARTIAL,
    UsageAccessRequest, UsageBucket, UsageCategoryCost, UsagePricing, UsageSource,
    UsageSourceFingerprint, UsageSummary, UsageSummaryInput, UsageTokenTotals,
};

use crate::period::{self, Slot};
use crate::read::Problem;
use crate::servers::{Link, Listed};

/// What a fake read gives, as `TERN_FAKE_USAGE` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fake {
    /// Three providers' tokens and cost, one model unpriced (`data`, the
    /// default).
    Data,
    /// No tokens in any window (`empty`).
    Empty,
    /// The server fails the read (`failed`).
    Failed,
    /// The server does not know the method (`unsupported`).
    Unsupported,
    /// The read never ends (`loading`).
    Loading,
    /// Codex's usage is not allowed yet (`access`), with Claude's tokens.
    Access,
    /// Several servers in every state ([`servers`]): two with data that
    /// share Claude's folder, one that fails, one in an old format and one
    /// whose read never ends (`servers`).
    Servers,
}

impl Fake {
    /// The fake `TERN_FAKE_USAGE` names, or `None` when it is unset.
    pub fn from_env() -> Option<Self> {
        let value = std::env::var("TERN_FAKE_USAGE").ok()?;
        Some(match value.as_str() {
            "empty" => Self::Empty,
            "failed" => Self::Failed,
            "unsupported" => Self::Unsupported,
            "loading" => Self::Loading,
            "access" => Self::Access,
            "servers" => Self::Servers,
            _ => Self::Data,
        })
    }
}

/// A model's made-up prices in US dollars per million tokens: input, cache
/// reads, cache writes and output.
type Rates = [f64; 4];

/// The models each provider used, with how many input tokens a busy day
/// gives each and their prices. Gemini has none, so it shows unpriced.
const MODELS: [(&str, &str, u64, Option<Rates>); 6] = [
    (
        "claude",
        "claude-opus-4-5",
        52_000,
        Some([5.0, 0.5, 6.25, 25.0]),
    ),
    (
        "claude",
        "claude-sonnet-4-5",
        21_000,
        Some([3.0, 0.3, 3.75, 15.0]),
    ),
    (
        "claude",
        "claude-haiku-4-5",
        6_400,
        Some([1.0, 0.1, 1.25, 5.0]),
    ),
    (
        "codex",
        "gpt-5.1-codex",
        38_000,
        Some([1.25, 0.125, 1.25, 10.0]),
    ),
    (
        "codex",
        "gpt-5.1-codex-mini",
        9_500,
        Some([0.25, 0.025, 0.25, 2.0]),
    ),
    ("antigravity", "gemini-3-pro", 14_000, None),
];

/// The share of Codex's cost run at the fast speed, which costs twice the
/// standard rate.
const CODEX_FAST: f64 = 0.3;

/// How busy the `index`th slot is, 0 to 9, in a pattern that repeats.
fn busy(index: usize, provider: &str) -> u64 {
    const WEEK: [u64; 7] = [6, 9, 7, 8, 3, 1, 5];
    let offset = match provider {
        "claude" => 0,
        "codex" => 2,
        _ => 4,
    };
    WEEK[(index + offset) % WEEK.len()]
}

/// The fake answer to `input`.
pub fn summary(input: &UsageSummaryInput, fake: Fake) -> UsageSummary {
    let mut buckets = Vec::new();
    let slots = period::slots(input);
    let hourly = period::is_hourly(input);
    for (index, slot) in slots.iter().enumerate() {
        if fake == Fake::Empty {
            break;
        }
        for (provider, model, base, rates) in MODELS {
            if fake == Fake::Access && provider == "codex" {
                continue;
            }
            // Antigravity only in the last third of the window.
            if provider == "antigravity" && index < slots.len() * 2 / 3 {
                continue;
            }
            let scale = busy(index, provider);
            if scale == 0 {
                continue;
            }
            let input_tokens = base * scale / if hourly { 12 } else { 1 };
            let (day, hour_start) = match slot {
                Slot::Day(day) => (day.to_string(), None),
                Slot::Hour(at) => (
                    at.to_zoned_datetime(jiff::tz::TimeZone::UTC)
                        .date()
                        .to_string(),
                    Some(period::iso(*at)),
                ),
            };
            let totals = UsageTokenTotals {
                uncached_input_tokens: input_tokens,
                cached_input_tokens: input_tokens * 14,
                cache_creation_tokens: input_tokens * 2,
                output_tokens: input_tokens / 3,
                reasoning_tokens: input_tokens / 9,
            };
            let records = scale * 4;
            let mut bucket = UsageBucket {
                day,
                hour_start,
                provider: provider.into(),
                model: model.into(),
                source_path: Some(format!("/Users/you/.{provider}")),
                totals,
                cost_usd: 0.0,
                cache_savings_usd: 0.0,
                category_cost_usd: None,
                fast_cost_usd: None,
                ultrafast_cost_usd: None,
                speed_premium_usd: None,
                cost_source: COST_UNPRICED.into(),
                records,
                unpriced_records: records,
                unpriced_tokens: Some(totals.total()),
                sessions: scale,
            };
            if let Some(rates) = rates {
                price(&mut bucket, rates);
            }
            buckets.push(bucket);
        }
    }
    let days = slots.len() as u64;
    let source = |provider: &str, sessions: u64, status: &str, malformed: u64| UsageSource {
        fingerprint: UsageSourceFingerprint {
            host_id: "fake".into(),
            provider: provider.into(),
            resolved_home_path: format!("/Users/you/.{provider}"),
            volume_id: "1:1".into(),
            physical_source_id: None,
        },
        status: status.into(),
        scanned_files: sessions,
        skipped_files: 0,
        malformed_records: malformed,
        distinct_sessions: if fake == Fake::Empty { 0 } else { sessions },
        message: None,
        refreshing: None,
    };
    let mut sources = vec![source("claude", days * 3 + 4, SOURCE_OK, 0)];
    let mut access_requests = None;
    if fake == Fake::Access {
        access_requests = Some(vec![UsageAccessRequest {
            instance_id: "codex".into(),
            driver: "codex".into(),
            provider: "codex".into(),
            paths: vec!["/Users/you/.codex/sessions".into()],
        }]);
    } else {
        sources.push(source("codex", days * 2 + 1, SOURCE_PARTIAL, 3));
    }
    sources.push(source("antigravity", days / 3 + 1, SOURCE_OK, 0));
    UsageSummary {
        contract_version: CONTRACT_VERSION,
        read_at: "2026-12-12T03:00:00.000Z".into(),
        time_zone: input.time_zone.clone(),
        since_day: input.since_day.clone(),
        until_day: input.until_day.clone(),
        buckets,
        sources,
        pricing: UsagePricing {
            status: PRICING_FRESH.into(),
            source: "fake".into(),
            fetched_at: Some("2026-12-12T00:00:00.000Z".into()),
            known_models: 5,
        },
        scan_duration_ms: 12,
        model_filter: None,
        access_requests,
    }
}

/// The servers [`Fake::Servers`] lists.
pub fn servers() -> Vec<Listed> {
    [
        ("mac", "This Mac", Link::Connected),
        ("studio", "Mac Studio", Link::Connected),
        ("vps", "vps.example.com", Link::Connected),
        ("old", "old-mini.local", Link::Connected),
        ("laptop", "MacBook Air", Link::Connected),
    ]
    .into_iter()
    .map(|(key, label, link)| Listed {
        key: key.into(),
        label: label.into(),
        link,
    })
    .collect()
}

/// What [`Fake::Servers`]' server `key` answers to `input`, or `None` for
/// the read that never ends.
pub fn server_answer(
    key: &str,
    input: &UsageSummaryInput,
) -> Option<Result<UsageSummary, Problem>> {
    let mut summary = summary(input, Fake::Data);
    match key {
        "vps" => {
            return Some(Err(Problem::Failed(
                "Could not list /home/you/.codex/sessions: permission denied.".into(),
            )));
        }
        "laptop" => return None,
        "old" => summary.contract_version = CONTRACT_VERSION - 3,
        // Codex and Antigravity are its own; Claude's folder is the Mac's,
        // shared, so it counts once.
        "studio" => {
            for source in &mut summary.sources {
                if source.fingerprint.provider != "claude" {
                    source.fingerprint.host_id = "studio".into();
                }
            }
        }
        _ => {}
    }
    Some(Ok(summary))
}

/// Prices `bucket` at `rates`, as the server prices a model it knows: by
/// token type, with what the cache saved and, for Codex, a fast share.
fn price(bucket: &mut UsageBucket, [input, cache_read, cache_write, output]: Rates) {
    let totals = &bucket.totals;
    let per_million = |tokens: u64, rate: f64| tokens as f64 * rate / 1_000_000.0;
    let mut cost = UsageCategoryCost {
        input: per_million(totals.uncached_input_tokens, input),
        cache_read: per_million(totals.cached_input_tokens, cache_read),
        cache_write: per_million(totals.cache_creation_tokens, cache_write),
        output: per_million(totals.output_tokens, output),
    };
    let standard = cost.input + cost.cache_read + cost.cache_write + cost.output;
    let mut total = standard;
    if bucket.provider == "codex" {
        // The fast share costs twice as much; the premium is what it adds.
        let premium = standard * CODEX_FAST;
        total += premium;
        let grow = total / standard;
        cost.input *= grow;
        cost.cache_read *= grow;
        cost.cache_write *= grow;
        cost.output *= grow;
        bucket.fast_cost_usd = Some(premium * 2.0);
        bucket.speed_premium_usd = Some(premium);
    }
    bucket.cost_usd = total;
    bucket.cache_savings_usd = per_million(totals.cached_input_tokens, input - cache_read);
    bucket.category_cost_usd = Some(cost);
    bucket.cost_source = COST_MODEL_PRICED.into();
    bucket.unpriced_records = 0;
    bucket.unpriced_tokens = Some(0);
}
