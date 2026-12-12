//! The usage behind a model row, using the same answer and window as the page.

use tern_protocol::usage::{UsageSummary, UsageSummaryInput};

use crate::metric::Figure;
use crate::summary::{self, ModelRow, Overview};

#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    /// Keeps the row's shares of the page totals.
    pub row: ModelRow,
    /// Totals, cost breakdown and time series restricted to this model.
    pub usage: Overview,
}

impl Details {
    pub fn new(summary: &UsageSummary, input: &UsageSummaryInput, row: &ModelRow) -> Self {
        Self {
            usage: summary::overview_for(
                summary,
                input,
                |provider| provider == row.provider,
                Some(&row.model),
            ),
            row: row.clone(),
        }
    }

    /// Unpriced models have a token trend even when the page is showing cost.
    pub fn figure(&self, requested: Figure) -> Figure {
        if self.row.cost_unknown() {
            Figure::Tokens
        } else {
            requested
        }
    }

    /// Cache reads divided by input. Writes still process the full input.
    pub fn cache_hit_rate(&self) -> Option<f64> {
        let tokens = self.usage.tokens;
        let input = tokens.cached_input_tokens as f64
            + tokens.uncached_input_tokens as f64
            + tokens.cache_creation_tokens as f64;
        (input > 0.0).then(|| tokens.cached_input_tokens as f64 / input)
    }

    /// Effective USD per million priced tokens.
    pub fn cost_per_million(&self) -> Option<f64> {
        let priced = self.row.tokens as f64 - self.row.unpriced_tokens;
        (priced > 0.0 && !self.row.cost_unknown()).then(|| self.row.cost / priced * 1_000_000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::period::{self, Period};
    use crate::providers::Picker;
    use crate::testing::{self, Fake};
    use jiff::{Timestamp, tz::TimeZone};
    use tern_protocol::usage::{UsageBucket, UsageCategoryCost, UsageTokenTotals};

    fn fixture(period: Period) -> (UsageSummaryInput, UsageSummary) {
        let now: Timestamp = "2026-12-12T12:30:00Z".parse().unwrap();
        let input = period::window(period, now, &TimeZone::UTC, "UTC");
        let mut summary = testing::summary(&input, Fake::Data);
        summary.buckets.truncate(1);
        let bucket = &mut summary.buckets[0];
        bucket.provider = "codex".into();
        bucket.model = "shared-name".into();
        bucket.totals = UsageTokenTotals {
            uncached_input_tokens: 200_000,
            cached_input_tokens: 600_000,
            cache_creation_tokens: 200_000,
            output_tokens: 200_000,
            reasoning_tokens: 100_000,
        };
        bucket.cost_usd = 5.0;
        bucket.category_cost_usd = Some(UsageCategoryCost {
            input: 0.5,
            cache_read: 0.25,
            cache_write: 1.25,
            output: 2.0,
        });
        bucket.fast_cost_usd = Some(2.0);
        bucket.ultrafast_cost_usd = Some(1.0);
        bucket.speed_premium_usd = Some(1.5);
        bucket.records = 4;
        bucket.unpriced_records = 1;
        bucket.unpriced_tokens = Some(200_000);
        (input, summary)
    }

    fn details(summary: &UsageSummary, input: &UsageSummaryInput) -> Details {
        let overview = summary::overview(summary, input, &Picker::default());
        let row = overview
            .models
            .iter()
            .find(|row| row.provider == "codex" && row.model == "shared-name")
            .unwrap();
        Details::new(summary, input, row)
    }

    fn unprice(bucket: &mut UsageBucket) {
        bucket.cost_usd = 0.0;
        bucket.category_cost_usd = None;
        bucket.fast_cost_usd = None;
        bucket.ultrafast_cost_usd = None;
        bucket.speed_premium_usd = None;
        bucket.unpriced_records = bucket.records;
        bucket.unpriced_tokens = Some(bucket.totals.total());
    }

    #[test]
    fn uses_both_provider_and_model_and_keeps_page_shares() {
        let (input, mut summary) = fixture(Period::Week);
        let bucket = &summary.buckets[0];
        summary.buckets.extend([
            UsageBucket {
                provider: "claude".into(),
                ..bucket.clone()
            },
            UsageBucket {
                model: "another-model".into(),
                ..bucket.clone()
            },
            bucket.clone(),
        ]);

        let detail = details(&summary, &input);
        assert_eq!(detail.row.share(Figure::Cost), Some(0.5));
        assert_eq!(detail.row.share(Figure::Tokens), Some(0.5));
        assert_eq!(detail.usage.total, 2_400_000);
        assert_eq!(detail.usage.tokens.cached_input_tokens, 1_200_000);
        assert_eq!(detail.usage.cost, 10.0);
        assert_eq!(detail.usage.costs.by_type.output, 4.0);
        assert_eq!(detail.usage.costs.by_type.other, 2.0);
        assert_eq!(detail.usage.costs.by_speed.standard, 4.0);
        assert_eq!(detail.usage.costs.by_speed.fast, 4.0);
        assert_eq!(detail.usage.costs.by_speed.ultrafast, 2.0);
        assert_eq!(detail.usage.costs.by_speed.premium, 3.0);
        assert_eq!(detail.cache_hit_rate(), Some(0.6));
        assert_eq!(detail.cost_per_million(), Some(5.0));
    }

    #[test]
    fn fills_empty_days_and_hours_in_the_answer_window() {
        for period in [Period::Week, Period::Day] {
            let (input, mut summary) = fixture(period);
            let last = testing::summary(&input, Fake::Data).buckets.pop().unwrap();
            let bucket = &summary.buckets[0];
            summary.buckets.push(UsageBucket {
                day: last.day,
                hour_start: last.hour_start,
                ..bucket.clone()
            });
            let detail = details(&summary, &input);
            let periods = &detail.usage.periods;
            assert_eq!(
                periods.iter().map(|row| row.slot).collect::<Vec<_>>(),
                period::slots(&input)
            );
            for (index, row) in periods.iter().enumerate() {
                let has_data = index == 0 || index == periods.len() - 1;
                assert_eq!(row.total, if has_data { 1_200_000 } else { 0 });
                assert_eq!(row.cost, if has_data { 5.0 } else { 0.0 });
            }
            assert_eq!(detail.figure(Figure::Cost), Figure::Cost);
            assert_eq!(detail.figure(Figure::Tokens), Figure::Tokens);
        }
    }

    #[test]
    fn unknown_cost_keeps_token_shares_and_uses_a_token_trend() {
        let (input, mut summary) = fixture(Period::Week);
        unprice(&mut summary.buckets[0]);

        let detail = details(&summary, &input);
        assert!(detail.row.cost_unknown());
        assert_eq!(detail.row.share(Figure::Cost), None);
        assert_eq!(detail.row.share(Figure::Tokens), Some(1.0));
        assert_eq!(detail.figure(Figure::Cost), Figure::Tokens);
        assert_eq!(detail.cost_per_million(), None);
        assert_eq!(detail.cache_hit_rate(), Some(0.6));
    }

    #[test]
    fn empty_denominators_are_unavailable_and_old_answers_estimate_unpriced_tokens() {
        let (input, mut summary) = fixture(Period::Week);
        let bucket = &mut summary.buckets[0];
        bucket.totals = UsageTokenTotals {
            output_tokens: 1_000_000,
            ..UsageTokenTotals::default()
        };
        bucket.unpriced_tokens = None;
        let detail = details(&summary, &input);
        assert_eq!(detail.cache_hit_rate(), None);
        assert_eq!(detail.row.unpriced_tokens, 250_000.0);
        assert_eq!(detail.cost_per_million(), Some(5.0 / 0.75));

        summary.buckets[0].unpriced_tokens = Some(1_000_000);
        let detail = details(&summary, &input);
        assert!(!detail.row.cost_unknown());
        assert_eq!(detail.cost_per_million(), None);
    }
}
