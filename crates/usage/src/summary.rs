//! The numbers the page draws from one server's answer, summed as upstream's
//! `mergeUsage` sums one environment's: the totals and their cost, the
//! providers, the models, each day or hour, and what the server could not
//! read. The server prices the records; the page only adds its figures up.

use std::collections::{BTreeMap, HashMap};

use tern_protocol::usage::{
    CONTRACT_VERSION, MERGE_COMPATIBLE_SINCE, SOURCE_FAILED, SOURCE_MISSING, SOURCE_PARTIAL,
    UsageBucket, UsageSummary, UsageSummaryInput, UsageTokenTotals,
};

use crate::metric::Figure;
use crate::period::{self, Slot};
use crate::providers::{self, Picker};

/// Cost left over from the parts upstream still draws, in US dollars: under
/// half a cent reads as nothing.
const SMALLEST_PART: f64 = 0.005;

/// A provider's row beside the total.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderRow {
    pub provider: String,
    pub tokens: u64,
    /// Its tokens' share of the total shown.
    pub token_share: f64,
    /// Its estimated cost in US dollars.
    pub cost: f64,
    /// Its cost's share of the total cost shown.
    pub cost_share: f64,
    pub sessions: u64,
}

impl ProviderRow {
    /// Its figure in `figure`, which ranks it.
    pub fn value(&self, figure: Figure) -> f64 {
        match figure {
            Figure::Cost => self.cost,
            Figure::Tokens => self.tokens as f64,
        }
    }

    /// Its share of the total in `figure`.
    pub fn share(&self, figure: Figure) -> f64 {
        match figure {
            Figure::Cost => self.cost_share,
            Figure::Tokens => self.token_share,
        }
    }
}

/// A model's row in the model table.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRow {
    pub provider: String,
    pub model: String,
    pub tokens: u64,
    pub token_share: f64,
    pub cost: f64,
    pub cost_share: f64,
    pub records: u64,
    /// The records no price was known for, which add nothing to its cost.
    pub unpriced_records: u64,
    /// The tokens of those records, estimated from their share of the
    /// records when the server does not say.
    pub unpriced_tokens: f64,
}

impl ModelRow {
    /// Whether no record had a price, so its cost is not known rather than
    /// zero, as upstream's `isModelCostUnknown`.
    pub fn cost_unknown(&self) -> bool {
        self.records > 0 && self.unpriced_records >= self.records
    }

    /// Its figure in `figure`: the bar's length and its rank.
    pub fn value(&self, figure: Figure) -> f64 {
        match figure {
            Figure::Cost => self.cost,
            Figure::Tokens => self.tokens as f64,
        }
    }

    /// Its share in `figure`, or `None` for a cost that is not known, as
    /// upstream's `modelShare`.
    pub fn share(&self, figure: Figure) -> Option<f64> {
        match figure {
            Figure::Tokens => Some(self.token_share),
            Figure::Cost if self.cost_unknown() => None,
            Figure::Cost => Some(self.cost_share),
        }
    }
}

/// A day's or an hour's figures: the chart's column and the day table's row.
#[derive(Debug, Clone, PartialEq)]
pub struct PeriodRow {
    pub slot: Slot,
    pub total: u64,
    /// Each of [`Overview::providers`]' tokens, in that order.
    pub by_provider: Vec<u64>,
    /// The cost of the providers shown.
    pub cost: f64,
    /// Each of [`Overview::providers`]' cost, in that order.
    pub cost_by_provider: Vec<f64>,
}

impl PeriodRow {
    /// Each provider's figure in `figure`, in [`Overview::providers`]' order.
    pub fn values(&self, figure: Figure) -> Vec<f64> {
        match figure {
            Figure::Cost => self.cost_by_provider.clone(),
            Figure::Tokens => self.by_provider.iter().map(|&t| t as f64).collect(),
        }
    }

    /// The providers' figures together in `figure`.
    pub fn total_in(&self, figure: Figure) -> f64 {
        match figure {
            Figure::Cost => self.cost,
            Figure::Tokens => self.total as f64,
        }
    }
}

/// The cost by token type, as upstream's `CategoryCost`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct TypeCost {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
    /// Cost the server did not split by type, such as a provider's own
    /// figure; none when under half a cent.
    pub other: f64,
}

/// The cost by speed, as upstream's `SpeedCost`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SpeedCost {
    pub standard: f64,
    pub fast: f64,
    pub ultrafast: f64,
    /// What the faster speeds cost over standard.
    pub premium: f64,
}

impl SpeedCost {
    /// Whether any cost ran at a faster speed, which is when upstream shows
    /// the cost by speed.
    pub fn any_faster(&self) -> bool {
        self.fast + self.ultrafast > 0.0
    }
}

/// What the cost is made of and what it leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Costs {
    /// The share of records no price was known for, which the estimate
    /// leaves out.
    pub unpriced_share: f64,
    /// What reading from the cache saved over reading the input again.
    pub cache_savings: f64,
    pub by_type: TypeCost,
    pub by_speed: SpeedCost,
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
    /// The estimated cost in US dollars.
    pub cost: f64,
    pub costs: Costs,
    pub sessions: u64,
    /// The providers with tokens, the most first.
    pub providers: Vec<ProviderRow>,
    /// The models with tokens, the most first.
    pub models: Vec<ModelRow>,
    /// Every day or hour of the window, oldest first, with nothing where
    /// the answer had nothing.
    pub periods: Vec<PeriodRow>,
    pub notes: Vec<Note>,
}

impl Overview {
    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.total == 0
    }

    /// The days or hours that had tokens or cost, newest first, as the day
    /// table lists them.
    pub fn active_periods(&self) -> impl Iterator<Item = &PeriodRow> {
        self.periods
            .iter()
            .rev()
            .filter(|row| row.total > 0 || row.cost > 0.0)
    }

    /// The providers beside the total, the most in `figure` first, as
    /// upstream's `rankProvidersByMetric`: a tie keeps upstream's order.
    /// The chart and the day table keep [`Overview::providers`]' order.
    pub fn ranked_providers(&self, figure: Figure) -> Vec<&ProviderRow> {
        let order = providers::ordered(self.providers.iter().map(|row| row.provider.as_str()));
        let place = |provider: &str| order.iter().position(|p| p == provider);
        let mut rows: Vec<&ProviderRow> = self.providers.iter().collect();
        rows.sort_by(|a, b| {
            b.value(figure)
                .total_cmp(&a.value(figure))
                .then_with(|| place(&a.provider).cmp(&place(&b.provider)))
        });
        rows
    }

    /// The models in the model table, the most in `figure` first, then the
    /// most in the other, as upstream's `mergeUsage` and
    /// `sortModelsByTokens`.
    pub fn ranked_models(&self, figure: Figure) -> Vec<&ModelRow> {
        let mut rows: Vec<&ModelRow> = self.models.iter().collect();
        rows.sort_by(|a, b| {
            let (first, second) = match figure {
                Figure::Cost => (Figure::Cost, Figure::Tokens),
                Figure::Tokens => (Figure::Tokens, Figure::Cost),
            };
            b.value(first)
                .total_cmp(&a.value(first))
                .then_with(|| b.value(second).total_cmp(&a.value(second)))
                .then_with(|| a.model.cmp(&b.model))
                .then_with(|| a.provider.cmp(&b.provider))
        });
        rows
    }

    /// The largest model's figure in `figure`, which a model row's bar is
    /// measured against.
    pub fn model_peak(&self, figure: Figure) -> f64 {
        self.models
            .iter()
            .map(|model| model.value(figure))
            .fold(0.0, f64::max)
    }

    /// The total in `figure`.
    pub fn total_in(&self, figure: Figure) -> f64 {
        match figure {
            Figure::Cost => self.cost,
            Figure::Tokens => self.total as f64,
        }
    }
}

/// Whether an answer of `version` sums as this client's do, as upstream's
/// `isCompatibleUsageContractVersion`.
pub fn compatible(version: u32) -> bool {
    (MERGE_COMPATIBLE_SINCE..=CONTRACT_VERSION).contains(&version)
}

/// A provider's or a day's tokens and cost.
#[derive(Debug, Clone, Copy, Default)]
struct Sum {
    tokens: u64,
    cost: f64,
}

impl Sum {
    fn add(&mut self, bucket: &UsageBucket) {
        self.tokens += bucket.totals.total();
        self.cost += finite(bucket.cost_usd);
    }
}

/// A model's figures as they add up.
#[derive(Debug, Clone, Copy, Default)]
struct ModelSum {
    sum: Sum,
    records: u64,
    unpriced_records: u64,
    unpriced_tokens: f64,
}

/// A figure from the server, with one that is not a number read as none.
fn finite(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// The share `part` is of `whole`, or none of nothing.
fn share_of(part: f64, whole: f64) -> f64 {
    if whole > 0.0 { part / whole } else { 0.0 }
}

/// Sums `summary`, the answer to `input`, for the providers `picker` shows.
pub fn overview(summary: &UsageSummary, input: &UsageSummaryInput, picker: &Picker) -> Overview {
    overview_for(summary, input, |provider| picker.shows(provider), None)
}

pub(crate) fn overview_for(
    summary: &UsageSummary,
    input: &UsageSummaryInput,
    shows_provider: impl Fn(&str) -> bool,
    model: Option<&str>,
) -> Overview {
    let mut overview = Overview::default();
    let mut by_provider: BTreeMap<&str, Sum> = BTreeMap::new();
    let mut by_model: HashMap<(&str, &str), ModelSum> = HashMap::new();
    let mut by_slot: HashMap<Slot, HashMap<&str, Sum>> = HashMap::new();
    let mut records = 0;
    let mut unpriced_records = 0;
    let mut by_type = TypeCost::default();
    let mut by_speed = SpeedCost::default();

    for bucket in summary.buckets.iter().filter(|bucket| {
        shows_provider(&bucket.provider) && model.is_none_or(|model| bucket.model == model)
    }) {
        overview.tokens.add(&bucket.totals);
        overview.cost += finite(bucket.cost_usd);
        overview.costs.cache_savings += finite(bucket.cache_savings_usd);
        records += bucket.records;
        unpriced_records += bucket.unpriced_records;
        if let Some(cost) = &bucket.category_cost_usd {
            by_type.input += finite(cost.input);
            by_type.cache_read += finite(cost.cache_read);
            by_type.cache_write += finite(cost.cache_write);
            by_type.output += finite(cost.output);
        }
        by_speed.fast += bucket.fast_cost_usd.map_or(0.0, finite);
        by_speed.ultrafast += bucket.ultrafast_cost_usd.map_or(0.0, finite);
        by_speed.premium += bucket.speed_premium_usd.map_or(0.0, finite);

        by_provider.entry(&bucket.provider).or_default().add(bucket);
        let model = by_model
            .entry((&bucket.provider, &bucket.model))
            .or_default();
        model.sum.add(bucket);
        model.records += bucket.records;
        model.unpriced_records += bucket.unpriced_records;
        model.unpriced_tokens += match bucket.unpriced_tokens {
            Some(tokens) => tokens as f64,
            // An older server does not say, so its unpriced records are
            // taken to hold their share of the tokens.
            None if bucket.records > 0 => {
                bucket.totals.total() as f64 * bucket.unpriced_records as f64
                    / bucket.records as f64
            }
            None => 0.0,
        };
        if let Some(slot) = period::slot_of(input, &bucket.day, bucket.hour_start.as_deref()) {
            by_slot
                .entry(slot)
                .or_default()
                .entry(&bucket.provider)
                .or_default()
                .add(bucket);
        }
    }
    overview.total = overview.tokens.total();
    let (total, cost) = (overview.total as f64, overview.cost);
    by_type.other =
        (cost - by_type.input - by_type.cache_read - by_type.cache_write - by_type.output).max(0.0);
    if by_type.other < SMALLEST_PART {
        by_type.other = 0.0;
    }
    by_speed.standard = (cost - by_speed.fast - by_speed.ultrafast).max(0.0);
    overview.costs.by_type = by_type;
    overview.costs.by_speed = by_speed;
    overview.costs.unpriced_share = share_of(unpriced_records as f64, records as f64);

    // A session spans days and models, so sessions come from each folder's
    // own count; a folder that is not there read nothing.
    let mut sessions: HashMap<&str, u64> = HashMap::new();
    for source in summary.sources.iter().filter(|source| {
        source.status != SOURCE_MISSING && shows_provider(&source.fingerprint.provider)
    }) {
        *sessions.entry(&source.fingerprint.provider).or_default() += source.distinct_sessions;
    }
    overview.sessions = sessions.values().sum();

    let mut providers: Vec<ProviderRow> = by_provider
        .into_iter()
        .filter(|(_, sum)| sum.tokens > 0)
        .map(|(provider, sum)| ProviderRow {
            provider: provider.to_owned(),
            tokens: sum.tokens,
            token_share: share_of(sum.tokens as f64, total),
            cost: sum.cost,
            cost_share: share_of(sum.cost, cost),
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
        .filter(|(_, model)| model.sum.tokens > 0)
        .map(|((provider, model), sum)| ModelRow {
            provider: provider.to_owned(),
            model: model.to_owned(),
            tokens: sum.sum.tokens,
            token_share: share_of(sum.sum.tokens as f64, total),
            cost: sum.sum.cost,
            cost_share: share_of(sum.sum.cost, cost),
            records: sum.records,
            unpriced_records: sum.unpriced_records,
            unpriced_tokens: sum.unpriced_tokens,
        })
        .collect();
    models.sort_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| b.cost.total_cmp(&a.cost))
            .then_with(|| a.model.cmp(&b.model))
            .then_with(|| a.provider.cmp(&b.provider))
    });

    overview.periods = period::slots(input)
        .into_iter()
        .map(|slot| {
            let sums = by_slot.get(&slot);
            let of = |row: &ProviderRow| {
                sums.and_then(|s| s.get(row.provider.as_str()))
                    .copied()
                    .unwrap_or_default()
            };
            let by_provider: Vec<u64> = providers.iter().map(|row| of(row).tokens).collect();
            let cost_by_provider: Vec<f64> = providers.iter().map(|row| of(row).cost).collect();
            PeriodRow {
                slot,
                total: by_provider.iter().sum(),
                by_provider,
                cost: cost_by_provider.iter().sum(),
                cost_by_provider,
            }
        })
        .collect();
    overview.providers = providers;
    overview.models = models;
    overview.notes = notes(summary, shows_provider);
    overview
}

/// What the server could not read for the providers shown, once each.
fn notes(summary: &UsageSummary, shows_provider: impl Fn(&str) -> bool) -> Vec<Note> {
    let mut notes = Vec::new();
    let mut malformed = 0;
    for source in summary
        .sources
        .iter()
        .filter(|source| shows_provider(&source.fingerprint.provider))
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
        COST_MODEL_PRICED, COST_PROVIDER_REPORTED, COST_UNPRICED, PRICING_UNAVAILABLE, SOURCE_OK,
        UsageCategoryCost, UsagePricing, UsageSource, UsageSourceFingerprint,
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
        let shares: f64 = overview.providers.iter().map(|row| row.token_share).sum();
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
        assert_eq!(overview.model_peak(Figure::Tokens), 4050.0);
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
        assert_eq!(overview.providers[0].token_share, 1.0);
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

    /// A bucket priced as the server prices it: `cost` split by type into
    /// input, cache reads, cache writes and output as 1, 2, 3 and 4 tenths,
    /// so whatever is left of the cost is not split.
    fn priced(day: &str, provider: &str, model: &str, input: u64, cost: f64) -> UsageBucket {
        UsageBucket {
            cost_usd: cost,
            cache_savings_usd: cost / 2.0,
            category_cost_usd: Some(UsageCategoryCost {
                input: cost * 0.1,
                cache_read: cost * 0.2,
                cache_write: cost * 0.3,
                output: cost * 0.4,
            }),
            cost_source: COST_MODEL_PRICED.into(),
            unpriced_records: 0,
            ..bucket(day, None, provider, model, input)
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn the_cost_adds_up_by_provider_model_day_and_type() {
        let mut reported = priced("2026-12-11", "codex", "gpt-5", 100, 2.0);
        // A provider's own figure, not split by type.
        reported.category_cost_usd = None;
        reported.cost_source = COST_PROVIDER_REPORTED.into();
        let answer = summary(
            vec![
                priced("2026-12-12", "claude", "claude-opus", 100, 6.0),
                priced("2026-12-11", "claude", "claude-opus", 10, 1.0),
                priced("2026-12-12", "codex", "gpt-5", 300, 1.0),
                reported,
            ],
            vec![],
        );
        let overview = overview(&answer, &week(), &Picker::default());
        assert!(close(overview.cost, 10.0));
        assert!(close(overview.costs.cache_savings, 5.0));
        assert_eq!(overview.costs.unpriced_share, 0.0);
        let by_type = overview.costs.by_type;
        assert!(close(by_type.input, 0.8));
        assert!(close(by_type.cache_read, 1.6));
        assert!(close(by_type.cache_write, 2.4));
        assert!(close(by_type.output, 3.2));
        assert!(close(by_type.other, 2.0));

        // Codex has the most tokens, Claude the most cost.
        let tokens: Vec<&str> = overview
            .ranked_providers(Figure::Tokens)
            .iter()
            .map(|row| row.provider.as_str())
            .collect();
        assert_eq!(tokens, ["codex", "claude"]);
        let cost: Vec<(&str, f64)> = overview
            .ranked_providers(Figure::Cost)
            .iter()
            .map(|row| (row.provider.as_str(), row.cost_share))
            .collect();
        assert_eq!(cost, [("claude", 0.7), ("codex", 0.3)]);

        let models: Vec<&str> = overview
            .ranked_models(Figure::Cost)
            .iter()
            .map(|row| row.model.as_str())
            .collect();
        assert_eq!(models, ["claude-opus", "gpt-5"]);
        assert!(close(overview.model_peak(Figure::Cost), 7.0));

        // The chart and the day table keep the providers' order: codex first.
        let last = overview.periods.last().unwrap();
        assert_eq!(last.cost_by_provider, [1.0, 6.0]);
        assert_eq!(last.values(Figure::Cost), [1.0, 6.0]);
        assert!(close(last.total_in(Figure::Cost), 7.0));
        let before = &overview.periods[overview.periods.len() - 2];
        assert!(close(before.cost, 3.0));
    }

    #[test]
    fn a_tiny_leftover_is_not_another_type() {
        let mut bucket = priced("2026-12-12", "claude", "claude-opus", 100, 1.0);
        bucket.category_cost_usd = Some(UsageCategoryCost {
            input: 0.1,
            cache_read: 0.2,
            cache_write: 0.3,
            output: 0.396,
        });
        let overview = overview(&summary(vec![bucket], vec![]), &week(), &Picker::default());
        assert_eq!(overview.costs.by_type.other, 0.0);
    }

    #[test]
    fn faster_speeds_split_the_cost_from_standard() {
        let mut fast = priced("2026-12-12", "codex", "gpt-5", 100, 4.0);
        fast.fast_cost_usd = Some(1.5);
        fast.ultrafast_cost_usd = Some(0.5);
        fast.speed_premium_usd = Some(1.0);
        let standard = priced("2026-12-12", "claude", "claude-opus", 100, 6.0);

        let only_standard = overview(
            &summary(vec![standard.clone()], vec![]),
            &week(),
            &Picker::default(),
        );
        assert!(!only_standard.costs.by_speed.any_faster());
        assert!(close(only_standard.costs.by_speed.standard, 6.0));

        let both = overview(
            &summary(vec![fast, standard], vec![]),
            &week(),
            &Picker::default(),
        );
        let speed = both.costs.by_speed;
        assert!(speed.any_faster());
        assert!(close(speed.standard, 8.0));
        assert!(close(speed.fast, 1.5));
        assert!(close(speed.ultrafast, 0.5));
        assert!(close(speed.premium, 1.0));
    }

    #[test]
    fn a_model_without_a_price_is_unknown_not_free() {
        // `bucket` is unpriced: every record without a price.
        let answer = summary(
            vec![
                priced("2026-12-12", "claude", "claude-opus", 10, 3.0),
                bucket("2026-12-12", None, "antigravity", "gemini-3-pro", 1000),
            ],
            vec![],
        );
        let overview = overview(&answer, &week(), &Picker::default());
        assert!(close(overview.cost, 3.0));
        assert_eq!(overview.costs.unpriced_share, 0.5);

        let gemini = &overview.ranked_models(Figure::Tokens)[0];
        assert_eq!(gemini.model, "gemini-3-pro");
        assert!(gemini.cost_unknown());
        assert_eq!(gemini.share(Figure::Cost), None);
        assert!(gemini.share(Figure::Tokens).unwrap() > 0.9);
        // Ranked by cost, the unpriced model goes last.
        assert_eq!(
            overview.ranked_models(Figure::Cost)[1].model,
            "gemini-3-pro"
        );
        let opus = &overview.ranked_models(Figure::Cost)[0];
        assert!(!opus.cost_unknown());
        assert_eq!(opus.share(Figure::Cost), Some(1.0));
    }

    #[test]
    fn a_partly_priced_model_counts_its_unpriced_tokens() {
        let mut said = priced("2026-12-12", "codex", "gpt-5", 100, 2.0);
        said.records = 4;
        said.unpriced_records = 1;
        said.unpriced_tokens = Some(500);
        // An older server leaves the tokens out: a quarter of the records
        // is taken as a quarter of the tokens.
        let mut estimated = priced("2026-12-11", "codex", "gpt-5", 100, 2.0);
        estimated.records = 4;
        estimated.unpriced_records = 1;
        let overview = overview(
            &summary(vec![said, estimated], vec![]),
            &week(),
            &Picker::default(),
        );
        let model = &overview.models[0];
        assert!(!model.cost_unknown());
        assert_eq!(model.records, 8);
        assert_eq!(model.unpriced_records, 2);
        assert!(close(model.unpriced_tokens, 500.0 + 1350.0 / 4.0));
        assert_eq!(overview.costs.unpriced_share, 0.25);
    }

    #[test]
    fn hidden_providers_leave_the_cost() {
        let answer = summary(
            vec![
                priced("2026-12-12", "claude", "claude-opus", 100, 6.0),
                priced("2026-12-12", "codex", "gpt-5", 100, 4.0),
            ],
            vec![],
        );
        let mut picker = Picker::default();
        picker.toggle("claude");
        let overview = overview(&answer, &week(), &picker);
        assert!(close(overview.cost, 4.0));
        assert!(close(overview.costs.cache_savings, 2.0));
        assert_eq!(overview.providers[0].cost_share, 1.0);
    }

    #[test]
    fn only_answers_this_client_sums_alike_are_compatible() {
        assert!(compatible(CONTRACT_VERSION));
        assert!(compatible(MERGE_COMPATIBLE_SINCE));
        assert!(!compatible(MERGE_COMPATIBLE_SINCE - 1));
        assert!(!compatible(CONTRACT_VERSION + 1));
    }
}
