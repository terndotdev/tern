//! A made-up answer for the page's example and a debug build's
//! `TERN_FAKE_USAGE`: Claude, Codex and Antigravity over any window, the
//! same numbers each time.

use tern_protocol::usage::{
    CONTRACT_VERSION, COST_UNPRICED, PRICING_UNAVAILABLE, SOURCE_OK, SOURCE_PARTIAL,
    UsageAccessRequest, UsageBucket, UsagePricing, UsageSource, UsageSourceFingerprint,
    UsageSummary, UsageSummaryInput, UsageTokenTotals,
};

use crate::period::{self, Slot};

/// What a fake read gives, as `TERN_FAKE_USAGE` names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fake {
    /// Three providers' tokens (`data`, the default).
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
            _ => Self::Data,
        })
    }
}

/// The models each provider used, with how many input tokens a busy day
/// gives each.
const MODELS: [(&str, &str, u64); 6] = [
    ("claude", "claude-opus-4-5", 52_000),
    ("claude", "claude-sonnet-4-5", 21_000),
    ("claude", "claude-haiku-4-5", 6_400),
    ("codex", "gpt-5.1-codex", 38_000),
    ("codex", "gpt-5.1-codex-mini", 9_500),
    ("antigravity", "gemini-3-pro", 14_000),
];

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
        for (provider, model, base) in MODELS {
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
            buckets.push(UsageBucket {
                day,
                hour_start,
                provider: provider.into(),
                model: model.into(),
                source_path: Some(format!("/Users/you/.{provider}")),
                totals: UsageTokenTotals {
                    uncached_input_tokens: input_tokens,
                    cached_input_tokens: input_tokens * 14,
                    cache_creation_tokens: input_tokens * 2,
                    output_tokens: input_tokens / 3,
                    reasoning_tokens: input_tokens / 9,
                },
                cost_usd: 0.0,
                cache_savings_usd: 0.0,
                category_cost_usd: None,
                fast_cost_usd: None,
                ultrafast_cost_usd: None,
                speed_premium_usd: None,
                cost_source: COST_UNPRICED.into(),
                records: scale * 4,
                unpriced_records: scale * 4,
                unpriced_tokens: None,
                sessions: scale,
            });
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
            status: PRICING_UNAVAILABLE.into(),
            source: "none".into(),
            fetched_at: None,
            known_models: 0,
        },
        scan_duration_ms: 12,
        model_filter: None,
        access_requests,
    }
}
