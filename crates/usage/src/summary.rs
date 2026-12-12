//! The numbers the page draws from one server's answer, summed as upstream's
//! `mergeUsage` sums one environment's: the totals, the providers, the
//! models, each day or hour, and what the server could not read. Costs are
//! left out; the page shows tokens.

use std::collections::{BTreeMap, HashMap};

use tern_protocol::usage::{
    CONTRACT_VERSION, MERGE_COMPATIBLE_SINCE, SOURCE_FAILED, SOURCE_MISSING, SOURCE_PARTIAL,
    UsageSummary, UsageSummaryInput, UsageTokenTotals,
};

use crate::period::{self, Slot};
use crate::providers::{self, Picker};

/// A provider's row beside the total.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub provider: String,
    pub tokens: u64,
    /// Its tokens' share of the total shown.
    pub share: f64,
    pub sessions: u64,
}

/// A model's row in the model table.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub tokens: u64,
    pub share: f64,
}

/// A day's or an hour's tokens: the chart's column and the day table's row.
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodRow {
    pub slot: Slot,
    pub total: u64,
    /// Each of [`Overview::providers`]' tokens, in that order.
    pub by_provider: Vec<u64>,
}

/// Something the server could not read, which may leave the totals short.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// Some of a provider's files or folders could not be read.
    Unread { provider: String },
    /// Records were skipped as malformed or inconsistent, across providers.
    Malformed(u64),
}

/// What the page draws from an answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Overview {
    pub tokens: UsageTokenTotals,
    pub total: u64,
    pub sessions: u64,
    /// The providers with tokens, the most first.
    pub providers: Vec<ProviderRow>,
    /// The models with tokens, the most first.
    pub models: Vec<ModelRow>,
    /// Every day or hour of the window, oldest first, with no tokens where
    /// the answer had none.
    pub periods: Vec<PeriodRow>,
    pub notes: Vec<Note>,
}

impl Overview {
    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// The days or hours that had tokens, newest first, as the day table
    /// lists them.
    pub fn active_periods(&self) -> impl Iterator<Item = &PeriodRow> {
        self.periods.iter().rev().filter(|row| row.total > 0)
    }

    /// The largest model's tokens, which a model row's bar is measured
    /// against.
    pub fn model_peak(&self) -> u64 {
        self.models.iter().map(|m| m.tokens).max().unwrap_or(0)
    }
}

/// Whether an answer of `version` sums as this client's do, as upstream's
/// `isCompatibleUsageContractVersion`.
pub fn compatible(version: u32) -> bool {
    (MERGE_COMPATIBLE_SINCE..=CONTRACT_VERSION).contains(&version)
}

/// Sums `summary`, the answer to `input`, for the providers `picker` shows.
pub fn overview(summary: &UsageSummary, input: &UsageSummaryInput, picker: &Picker) -> Overview {
    let mut overview = Overview::default();
    let mut by_provider: BTreeMap<&str, u64> = BTreeMap::new();
    let mut by_model: HashMap<(&str, &str), u64> = HashMap::new();
    let mut by_slot: HashMap<Slot, HashMap<&str, u64>> = HashMap::new();

    for bucket in summary
        .buckets
        .iter()
        .filter(|bucket| picker.shows(&bucket.provider))
    {
        let tokens = bucket.totals.total();
        overview.tokens.add(&bucket.totals);
        *by_provider.entry(&bucket.provider).or_default() += tokens;
        *by_model
            .entry((&bucket.provider, &bucket.model))
            .or_default() += tokens;
        if let Some(slot) = period::slot_of(input, &bucket.day, bucket.hour_start.as_deref()) {
            *by_slot
                .entry(slot)
                .or_default()
                .entry(&bucket.provider)
                .or_default() += tokens;
        }
    }
    overview.total = overview.tokens.total();
    let share = |tokens: u64| match overview.total {
        0 => 0.0,
        total => tokens as f64 / total as f64,
    };

    // A session spans days and models, so sessions come from each folder's
    // own count; a folder that is not there read nothing.
    let mut sessions: HashMap<&str, u64> = HashMap::new();
    for source in summary.sources.iter().filter(|source| {
        source.status != SOURCE_MISSING && picker.shows(&source.fingerprint.provider)
    }) {
        *sessions.entry(&source.fingerprint.provider).or_default() += source.distinct_sessions;
    }
    overview.sessions = sessions.values().sum();

    let mut providers: Vec<ProviderRow> = by_provider
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .map(|(provider, tokens)| ProviderRow {
            provider: provider.to_owned(),
            tokens,
            share: share(tokens),
            sessions: sessions.get(provider).copied().unwrap_or(0),
        })
        .collect();
    // The most tokens first; a tie keeps upstream's order.
    let order = providers::ordered(providers.iter().map(|row| row.provider.as_str()));
    let place = |provider: &str| order.iter().position(|p| p == provider);
    providers.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| place(&a.provider).cmp(&place(&b.provider)))
    });

    let mut models: Vec<ModelRow> = by_model
        .into_iter()
        .filter(|(_, tokens)| *tokens > 0)
        .map(|((provider, model), tokens)| ModelRow {
            provider: provider.to_owned(),
            model: model.to_owned(),
            tokens,
            share: share(tokens),
        })
        .collect();
    models.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.model.cmp(&b.model))
            .then_with(|| a.provider.cmp(&b.provider))
    });

    overview.periods = period::slots(input)
        .into_iter()
        .map(|slot| {
            let tokens = by_slot.get(&slot);
            let by_provider: Vec<u64> = providers
                .iter()
                .map(|row| {
                    tokens
                        .and_then(|t| t.get(row.provider.as_str()))
                        .copied()
                        .unwrap_or(0)
                })
                .collect();
            PeriodRow {
                slot,
                total: by_provider.iter().sum(),
                by_provider,
            }
        })
        .collect();
    overview.providers = providers;
    overview.models = models;
    overview.notes = notes(summary, picker);
    overview
}

/// What the server could not read for the providers shown, once each.
fn notes(summary: &UsageSummary, picker: &Picker) -> Vec<Note> {
    let mut notes = Vec::new();
    let mut malformed = 0;
    for source in summary
        .sources
        .iter()
        .filter(|source| picker.shows(&source.fingerprint.provider))
    {
        malformed += source.malformed_records;
        let unread = source.status == SOURCE_FAILED
            || (source.status == SOURCE_PARTIAL
                && (source.malformed_records == 0 || source.skipped_files > 0));
        let note = Note::Unread {
            provider: source.fingerprint.provider.clone(),
        };
        if unread && !notes.contains(&note) {
            notes.push(note);
        }
    }
    if malformed > 0 {
        notes.push(Note::Malformed(malformed));
    }
    notes
}

#[cfg(test)]
mod tests {
    use jiff::Timestamp;
    use jiff::tz::TimeZone;
    use tern_protocol::usage::{
        COST_UNPRICED, PRICING_UNAVAILABLE, SOURCE_OK, UsageBucket, UsagePricing, UsageSource,
        UsageSourceFingerprint,
    };

    use super::*;
    use crate::period::{Period, window};

    fn bucket(
        day: &str,
        hour: Option<&str>,
        provider: &str,
        model: &str,
        input: u64,
    ) -> UsageBucket {
        UsageBucket {
            day: day.into(),
            hour_start: hour.map(Into::into),
            provider: provider.into(),
            model: model.into(),
            source_path: None,
            totals: UsageTokenTotals {
                uncached_input_tokens: input,
                cached_input_tokens: input * 10,
                cache_creation_tokens: input * 2,
                output_tokens: input / 2,
                reasoning_tokens: input / 4,
            },
            cost_usd: 0.0,
            cache_savings_usd: 0.0,
            category_cost_usd: None,
            fast_cost_usd: None,
            ultrafast_cost_usd: None,
            speed_premium_usd: None,
            cost_source: COST_UNPRICED.into(),
            records: 1,
            unpriced_records: 1,
            unpriced_tokens: None,
            sessions: 1,
        }
    }

    fn source(provider: &str, status: &str, sessions: u64, malformed: u64) -> UsageSource {
        UsageSource {
            fingerprint: UsageSourceFingerprint {
                host_id: "host".into(),
                provider: provider.into(),
                resolved_home_path: format!("/home/{provider}"),
                volume_id: "1:2".into(),
                physical_source_id: None,
            },
            status: status.into(),
            scanned_files: 3,
            skipped_files: 0,
            malformed_records: malformed,
            distinct_sessions: sessions,
            message: None,
            refreshing: None,
        }
    }

    fn summary(buckets: Vec<UsageBucket>, sources: Vec<UsageSource>) -> UsageSummary {
        UsageSummary {
            contract_version: CONTRACT_VERSION,
            read_at: "2026-12-12T03:00:00.000Z".into(),
            time_zone: "UTC".into(),
            since_day: "2026-12-06".into(),
            until_day: "2026-12-12".into(),
            buckets,
            sources,
            pricing: UsagePricing {
                status: PRICING_UNAVAILABLE.into(),
                source: "none".into(),
                fetched_at: None,
                known_models: 0,
            },
            scan_duration_ms: 4,
            model_filter: None,
            access_requests: None,
        }
    }

    fn week() -> UsageSummaryInput {
        let now: Timestamp = "2026-12-12T03:00:00Z".parse().unwrap();
        window(Period::Week, now, &TimeZone::UTC, "UTC")
    }

    #[test]
    fn totals_providers_and_models_sum_the_buckets_shown() {
        let answer = summary(
            vec![
                bucket("2026-12-10", None, "claude", "claude-opus", 100),
                bucket("2026-12-12", None, "claude", "claude-sonnet", 20),
                bucket("2026-12-12", None, "codex", "gpt-5", 300),
                bucket("2026-12-11", None, "claude", "claude-opus", 100),
            ],
            vec![
                source("claude", SOURCE_OK, 4, 0),
                source("codex", SOURCE_OK, 2, 0),
                source("antigravity", SOURCE_MISSING, 9, 0),
            ],
        );
        let overview = overview(&answer, &week(), &Picker::default());

        // 13.5 tokens per input token, halved output rounding down.
        assert_eq!(overview.tokens.uncached_input_tokens, 520);
        assert_eq!(overview.tokens.cached_input_tokens, 5200);
        assert_eq!(overview.tokens.cache_creation_tokens, 1040);
        assert_eq!(overview.tokens.output_tokens, 50 + 10 + 150 + 50);
        assert_eq!(overview.total, 520 + 5200 + 1040 + 260);
        // A missing folder's count is not a session.
        assert_eq!(overview.sessions, 6);

        let providers: Vec<(&str, u64, u64)> = overview
            .providers
            .iter()
            .map(|row| (row.provider.as_str(), row.tokens, row.sessions))
            .collect();
        assert_eq!(providers, [("codex", 4050, 2), ("claude", 2970, 4)]);
        let shares: f64 = overview.providers.iter().map(|row| row.share).sum();
        assert!((shares - 1.0).abs() < 1e-9);

        let models: Vec<(&str, u64)> = overview
            .models
            .iter()
            .map(|row| (row.model.as_str(), row.tokens))
            .collect();
        assert_eq!(
            models,
            [
                ("gpt-5", 4050),
                ("claude-opus", 2700),
                ("claude-sonnet", 270)
            ]
        );
        assert_eq!(overview.model_peak(), 4050);
    }

    #[test]
    fn every_day_of_the_window_is_a_column_and_the_table_lists_active_days_newest_first() {
        let answer = summary(
            vec![
                bucket("2026-12-10", None, "claude", "claude-opus", 100),
                bucket("2026-12-12", None, "codex", "gpt-5", 300),
                bucket("2026-12-12", None, "claude", "claude-opus", 20),
                // Outside the window asked: not a column.
                bucket("2026-11-01", None, "claude", "claude-opus", 5),
            ],
            vec![],
        );
        let overview = overview(&answer, &week(), &Picker::default());
        assert_eq!(overview.periods.len(), 7);
        let last = overview.periods.last().unwrap();
        // The providers' order: codex has the most.
        assert_eq!(last.by_provider, [4050, 270]);
        assert_eq!(last.total, 4320);
        let days: Vec<String> = overview
            .active_periods()
            .map(|row| match row.slot {
                Slot::Day(day) => day.to_string(),
                Slot::Hour(_) => unreachable!(),
            })
            .collect();
        assert_eq!(days, ["2026-12-12", "2026-12-10"]);
    }

    #[test]
    fn an_hourly_answer_falls_in_hours() {
        let now: Timestamp = "2026-12-12T03:04:00Z".parse().unwrap();
        let input = window(Period::Day, now, &TimeZone::UTC, "UTC");
        let answer = summary(
            vec![
                bucket(
                    "2026-12-12",
                    Some("2026-12-12T02:04:00.000Z"),
                    "claude",
                    "claude-opus",
                    10,
                ),
                bucket(
                    "2026-12-11",
                    Some("2026-12-11T03:04:00.000Z"),
                    "claude",
                    "claude-opus",
                    10,
                ),
            ],
            vec![],
        );
        let overview = overview(&answer, &input, &Picker::default());
        assert_eq!(overview.periods.len(), 24);
        assert!(overview.periods[0].total > 0);
        assert!(overview.periods[23].total > 0);
        assert_eq!(overview.active_periods().count(), 2);
    }

    #[test]
    fn hidden_providers_leave_the_totals_sessions_and_notes() {
        let answer = summary(
            vec![
                bucket("2026-12-12", None, "claude", "claude-opus", 100),
                bucket("2026-12-12", None, "codex", "gpt-5", 300),
            ],
            vec![
                source("claude", SOURCE_OK, 4, 0),
                source("codex", SOURCE_PARTIAL, 2, 3),
            ],
        );
        let mut picker = Picker::default();
        picker.toggle("codex");
        let overview = overview(&answer, &week(), &picker);
        assert_eq!(overview.total, 1350);
        assert_eq!(overview.sessions, 4);
        assert_eq!(overview.providers.len(), 1);
        assert_eq!(overview.providers[0].share, 1.0);
        assert!(overview.notes.is_empty());

        picker.toggle("claude");
        let none = super::overview(&answer, &week(), &picker);
        assert!(none.is_empty());
        assert!(none.providers.is_empty());
        assert_eq!(none.periods.len(), 7);
    }

    #[test]
    fn unread_folders_and_malformed_records_are_noted_once() {
        let mut skipped = source("claude", SOURCE_PARTIAL, 1, 2);
        skipped.skipped_files = 1;
        let answer = summary(
            vec![],
            vec![
                skipped,
                source("claude", SOURCE_FAILED, 0, 0),
                // Only malformed records: the count says it.
                source("codex", SOURCE_PARTIAL, 1, 5),
                source("antigravity", SOURCE_PARTIAL, 1, 0),
                source("antigravity", SOURCE_MISSING, 0, 0),
            ],
        );
        let overview = overview(&answer, &week(), &Picker::default());
        assert_eq!(
            overview.notes,
            [
                Note::Unread {
                    provider: "claude".into()
                },
                Note::Unread {
                    provider: "antigravity".into()
                },
                Note::Malformed(7),
            ]
        );
    }

    #[test]
    fn only_answers_this_client_sums_alike_are_compatible() {
        assert!(compatible(CONTRACT_VERSION));
        assert!(compatible(MERGE_COMPATIBLE_SINCE));
        assert!(!compatible(MERGE_COMPATIBLE_SINCE - 1));
        assert!(!compatible(CONTRACT_VERSION + 1));
    }
}
