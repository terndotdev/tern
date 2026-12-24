//! LiteLLM's per-token rates and the API estimate for one usage record.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;
use tern_protocol::usage::{
    PROVIDER_ANTIGRAVITY, UsageCategoryCost, UsageModelPriceOverride, UsageModelPrices,
    UsageTokenTotals,
};

use crate::antigravity;
use crate::record::{Billed, Speed};

#[derive(Clone, Copy, PartialEq)]
struct TokenRates {
    input: f64,
    output: f64,
    read: f64,
    write: f64,
    write_1h: f64,
}

impl TokenRates {
    fn scale(self, multiple: f64) -> Self {
        Self {
            input: self.input * multiple,
            output: self.output * multiple,
            read: self.read * multiple,
            write: self.write * multiple,
            write_1h: self.write_1h * multiple,
        }
    }
}

#[derive(Clone, Copy)]
struct SpeedRates {
    standard: TokenRates,
    fast: Option<TokenRates>,
    ultrafast: Option<TokenRates>,
}

impl SpeedRates {
    fn at(self, speed: Speed) -> Option<TokenRates> {
        match speed {
            Speed::Standard => Some(self.standard),
            Speed::Fast => self.fast,
            Speed::Ultrafast => self.ultrafast,
        }
    }

    fn merge(self, other: Self) -> Option<Self> {
        fn merge_optional(
            a: Option<TokenRates>,
            b: Option<TokenRates>,
        ) -> Option<Option<TokenRates>> {
            match (a, b) {
                (Some(a), Some(b)) if a != b => None,
                _ => Some(a.or(b)),
            }
        }
        (self.standard == other.standard).then_some(())?;
        Some(Self {
            standard: self.standard,
            fast: merge_optional(self.fast, other.fast)?,
            ultrafast: merge_optional(self.ultrafast, other.ultrafast)?,
        })
    }
}

#[derive(Clone)]
struct ModelRates {
    base: SpeedRates,
    // Descending thresholds in tokens. All tokens in the request use the selected tier.
    tiers: Vec<(u64, SpeedRates)>,
}

impl ModelRates {
    fn custom(price: &UsageModelPriceOverride) -> Option<Self> {
        let input = price.input_cost_per_million_tokens.as_f64()? / 1_000_000.0;
        let output = price.output_cost_per_million_tokens.as_f64()? / 1_000_000.0;
        let custom_cache = |price: &Option<serde_json::Number>| {
            price
                .as_ref()
                .and_then(serde_json::Number::as_f64)
                .map_or(input, |price| price / 1_000_000.0)
        };
        let write = custom_cache(&price.cache_write_cost_per_million_tokens);
        Some(Self {
            base: SpeedRates {
                standard: TokenRates {
                    input,
                    output,
                    read: custom_cache(&price.cache_read_cost_per_million_tokens),
                    write,
                    write_1h: write,
                },
                fast: None,
                ultrafast: None,
            },
            tiers: Vec::new(),
        })
    }

    fn at(&self, speed: Speed, totals: &UsageTokenTotals) -> TokenRates {
        let prompt = totals
            .uncached_input_tokens
            .saturating_add(totals.cached_input_tokens)
            .saturating_add(totals.cache_creation_tokens);
        let tier = self.tiers.iter().find(|(threshold, _)| prompt > *threshold);
        tier.and_then(|(_, rates)| rates.at(speed))
            .or_else(|| self.base.at(speed))
            .unwrap_or_else(|| tier.map_or(self.base.standard, |(_, rates)| rates.standard))
    }

    fn merge(&self, other: &Self) -> Option<Self> {
        let base = self.base.merge(other.base)?;
        let tiers = match (self.tiers.is_empty(), other.tiers.is_empty()) {
            (true, _) => other.tiers.clone(),
            (_, true) => self.tiers.clone(),
            _ if self.tiers.len() != other.tiers.len() => return None,
            _ => self
                .tiers
                .iter()
                .zip(&other.tiers)
                .map(|((threshold, rates), (other_threshold, other_rates))| {
                    (threshold == other_threshold).then_some(())?;
                    Some((*threshold, rates.merge(*other_rates)?))
                })
                .collect::<Option<_>>()?,
        };
        Some(Self { base, tiers })
    }
}

fn nonnegative(number: f64) -> Option<f64> {
    (number.is_finite() && number >= 0.0).then_some(number)
}

fn field(entry: &Value, name: &str) -> Option<f64> {
    nonnegative(entry.get(name)?.as_f64()?)
}

fn token_rates(
    entry: &Value,
    suffix: &str,
    standard: Option<TokenRates>,
    output_fallback: Option<f64>,
) -> Option<TokenRates> {
    let input = field(entry, &format!("input_cost_per_token{suffix}"))?;
    let output = field(entry, &format!("output_cost_per_token{suffix}")).or(output_fallback)?;
    let cache = |key, base: fn(TokenRates) -> f64, fallback| {
        field(entry, &format!("{key}{suffix}"))
            .or_else(|| {
                let standard = standard.filter(|rate| rate.input > 0.0)?;
                nonnegative(base(standard) / standard.input * input)
            })
            .unwrap_or(fallback)
    };
    let write = cache("cache_creation_input_token_cost", |rate| rate.write, input);
    Some(TokenRates {
        input,
        output,
        read: cache("cache_read_input_token_cost", |rate| rate.read, input),
        write,
        write_1h: cache(
            "cache_creation_input_token_cost_above_1hr",
            |rate| rate.write_1h,
            write,
        ),
    })
}

fn speed_rates(entry: &Value, suffix: &str, standard: TokenRates) -> SpeedRates {
    let fast = field(&entry["provider_specific_entry"], "fast")
        .filter(|&rate| rate > 0.0)
        .map(|multiple| standard.scale(multiple))
        .or_else(|| token_rates(entry, &format!("{suffix}_priority"), Some(standard), None));
    let ultrafast = token_rates(entry, &format!("{suffix}_ultrafast"), Some(standard), None);
    SpeedRates {
        standard,
        fast,
        ultrafast,
    }
}

#[expect(
    clippy::expect_used,
    reason = "fixed ASCII range with a bounded repetition of 1 to 7 digits and balanced groups"
)]
static TIER_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^input_cost_per_token_above_([0-9]{1,7})k_tokens(?:_priority|_ultrafast)?$")
        .expect("valid context tier field pattern")
});

fn model_rates(entry: &Value) -> Option<ModelRates> {
    let standard = token_rates(entry, "", None, None)?;
    let mut tiers: Vec<_> = entry
        .as_object()?
        .keys()
        .filter_map(|key| {
            TIER_KEY
                .captures(key)
                .and_then(|found| found.get(1))
                .map(|digits| digits.as_str())
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .filter_map(|key| {
            let threshold = key.parse::<u64>().ok()? * 1_000;
            let suffix = format!("_above_{key}k_tokens");
            let tier = token_rates(entry, &suffix, Some(standard), Some(standard.output))
                .unwrap_or(standard);
            Some((threshold, speed_rates(entry, &suffix, tier)))
        })
        .collect();
    tiers.sort_by_key(|tier| Reverse(tier.0));
    Some(ModelRates {
        base: speed_rates(entry, "", standard),
        tiers,
    })
}

#[derive(Default)]
pub(crate) struct RateTable(HashMap<String, ModelRates>);

impl RateTable {
    pub(crate) fn parse(document: &Value) -> Self {
        let mut table: HashMap<_, _> = document
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(name, entry)| {
                let name = name.trim().to_lowercase();
                (!name.is_empty()).then_some(())?;
                Some((name, model_rates(entry)?))
            })
            .collect();

        // An exact entry wins. For inferred aliases prefer first-party pricing and
        // omit ambiguous aliases at the same precedence.
        let mut aliases: HashMap<&str, (bool, Option<ModelRates>)> = HashMap::new();
        for (key, rate) in &table {
            let (alias, first_party) = match key.split_once('/') {
                Some((prefix, _)) => (
                    bare_name(key),
                    matches!(
                        prefix,
                        "anthropic" | "deepseek" | "gemini" | "meta" | "mistral" | "openai" | "xai"
                    ),
                ),
                None => (key.strip_prefix("anthropic.").unwrap_or(key), false),
            };
            if alias.is_empty() || alias == key || table.contains_key(alias) {
                continue;
            }
            aliases
                .entry(alias)
                .and_modify(|(held_party, held)| {
                    if first_party && !*held_party {
                        *held_party = true;
                        *held = Some(rate.clone());
                    } else if first_party == *held_party {
                        *held = held.as_ref().and_then(|held| held.merge(rate));
                    }
                })
                .or_insert_with(|| (first_party, Some(rate.clone())));
        }
        let aliases: Vec<_> = aliases
            .into_iter()
            .filter_map(|(key, (_, rate))| Some((key.to_owned(), rate?)))
            .collect();
        table.extend(aliases);
        Self(table)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    fn lookup(&self, model: &str) -> Option<&ModelRates> {
        let key = model.trim().to_lowercase();
        let key = key.split_once('[').map_or(key.as_str(), |(base, _)| base);
        if matches!(
            bare_name(key),
            "" | "<synthetic>" | "synthetic" | "opus" | "sonnet" | "haiku" | "fable"
        ) {
            return None;
        }
        self.0.get(key)
    }

    fn for_model(&self, provider: &str, model: &str, mapped: bool) -> Option<&ModelRates> {
        let exact = || self.lookup(model);
        if provider != PROVIDER_ANTIGRAVITY {
            return exact();
        }
        let provider = || self.lookup(&antigravity::rate_model(model));
        // A mapping deliberately names a different model. Prefer its own catalog entry.
        if mapped {
            exact().or_else(provider)
        } else {
            provider().or_else(exact)
        }
    }
}

/// Price each summary from the current settings, even if the records were already cached.
pub(crate) struct Pricing<'a> {
    catalog: &'a RateTable,
    overrides: HashMap<&'a str, ModelRates>,
    aliases: &'a BTreeMap<String, String>,
}

impl<'a> Pricing<'a> {
    pub(crate) fn new(catalog: &'a RateTable, settings: &'a UsageModelPrices) -> Self {
        Self {
            catalog,
            overrides: settings
                .usage_price_overrides
                .iter()
                .filter_map(|(model, price)| Some((model.as_str(), ModelRates::custom(price)?)))
                .collect(),
            aliases: &settings.usage_model_aliases,
        }
    }

    /// The model the settings count `model` as, when they name one.
    pub(crate) fn mapped_model(&self, model: &str) -> Option<&'a str> {
        self.aliases.get(model).map(String::as_str)
    }

    /// Prices a request to `provider`'s `model`; `mapped` when the settings chose the model.
    pub(crate) fn price(
        &self,
        provider: &str,
        model: &str,
        mapped: bool,
        billed: &Billed,
    ) -> Priced {
        let custom = self.overrides.get(model.trim());
        let reported = billed
            .reported_cost_usd
            .filter(|cost| custom.is_none() && cost.is_finite());
        let unsplit = Priced {
            cost_usd: reported,
            reported: reported.is_some(),
            ..Priced::default()
        };
        let rate = custom.or_else(|| self.catalog.for_model(provider, model, mapped));
        let Some(rate) = rate else {
            return unsplit;
        };

        let rates = rate.at(billed.speed, &billed.totals);
        let mut categories = categories(billed, rates);
        let total = sum(&categories);
        if !total.is_finite() {
            return unsplit;
        }
        let savings = billed.totals.cached_input_tokens as f64 * (rates.input - rates.read);
        let premium = if billed.speed == Speed::Standard {
            0.0
        } else {
            total
                - sum(&self::categories(
                    billed,
                    rate.at(Speed::Standard, &billed.totals),
                ))
        };
        let mut priced = Priced {
            cost_usd: Some(reported.unwrap_or(total)),
            cache_savings_usd: if savings.is_finite() { savings } else { 0.0 },
            ..unsplit
        };
        if let Some(reported) = reported {
            if total <= 0.0 {
                return priced;
            }
            categories.input = categories.input / total * reported;
            categories.cache_read = categories.cache_read / total * reported;
            categories.cache_write = categories.cache_write / total * reported;
            categories.output = categories.output / total * reported;
            priced.speed_premium_usd = premium / total * reported;
        } else {
            priced.speed_premium_usd = premium;
        }
        if !priced.speed_premium_usd.is_finite() {
            priced.speed_premium_usd = 0.0;
        }
        priced.categories = Some(categories);
        priced
    }
}

fn bare_name(key: &str) -> &str {
    key.rsplit('/').next().unwrap_or_default()
}

#[derive(Default)]
pub(crate) struct Priced {
    pub cost_usd: Option<f64>,
    pub reported: bool,
    pub cache_savings_usd: f64,
    pub speed_premium_usd: f64,
    pub categories: Option<UsageCategoryCost>,
}

fn categories(billed: &Billed, rates: TokenRates) -> UsageCategoryCost {
    let totals = &billed.totals;
    let one_hour = billed
        .cache_creation_1h_tokens
        .min(totals.cache_creation_tokens);
    UsageCategoryCost {
        input: totals.uncached_input_tokens as f64 * rates.input,
        cache_read: totals.cached_input_tokens as f64 * rates.read,
        cache_write: (totals.cache_creation_tokens - one_hour) as f64 * rates.write
            + one_hour as f64 * rates.write_1h,
        // Reasoning is already part of output.
        output: totals.output_tokens as f64 * rates.output,
    }
}

fn sum(cost: &UsageCategoryCost) -> f64 {
    cost.input + cost.cache_read + cost.cache_write + cost.output
}

#[cfg(test)]
mod tests;

#[test]
fn tier_keys_capture_only_the_bounded_decimal_threshold() {
    for suffix in ["", "_priority", "_ultrafast"] {
        let key = format!("input_cost_per_token_above_1234567k_tokens{suffix}");
        assert_eq!(&TIER_KEY.captures(&key).unwrap()[1], "1234567");
    }
    for invalid in ["", "-1", "12345678", "１２"] {
        assert!(!TIER_KEY.is_match(&format!("input_cost_per_token_above_{invalid}k_tokens")));
    }
}
