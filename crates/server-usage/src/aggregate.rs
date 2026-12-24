//! Summing records into day (or hour), provider, model and source buckets
//! (`usageAggregation.ts`). Duplicate records are combined before pricing.

use std::collections::hash_map::RandomState;
use std::collections::{HashMap, HashSet};
use std::hash::BuildHasher;
use std::num::NonZeroUsize;

use jiff::Timestamp;
use jiff::tz::TimeZone;
use tern_protocol::usage::{
    COST_MODEL_PRICED, COST_PROVIDER_REPORTED, COST_UNPRICED, UsageBucket, UsageCategoryCost,
    UsageModelFilter, UsageModelSelector, UsageTokenTotals,
};

use crate::pricing::{Priced, Pricing};
use crate::record::{Billed, Record, Speed};

const QUARTER_HOUR_MS: i64 = 15 * 60 * 1000;
pub const HOUR_MS: i64 = 60 * 60 * 1000;

/// The day an instant falls on in a zone, `YYYY-MM-DD`.
pub struct Days {
    zone: TimeZone,
    /// Quarter hours that lie in one day, so most records skip the zone lookup. A slot a
    /// fixed-offset midnight splits is `None` and looked up exactly.
    slots: HashMap<i64, Option<String>>,
}

impl Days {
    /// `zone` as IANA names it; an unknown name cuts days in UTC, as upstream does.
    pub fn new(zone: &str) -> Self {
        Self {
            zone: TimeZone::get(zone).unwrap_or(TimeZone::UTC),
            slots: HashMap::new(),
        }
    }

    fn format(&self, timestamp_ms: i64) -> String {
        Timestamp::from_millisecond(timestamp_ms)
            .map(|at| self.zone.to_datetime(at).date().to_string())
            .unwrap_or_default()
    }

    pub fn day(&mut self, timestamp_ms: i64) -> String {
        let slot = timestamp_ms.div_euclid(QUARTER_HOUR_MS);
        if let Some(day) = self.slots.get(&slot) {
            return day.clone().unwrap_or_else(|| self.format(timestamp_ms));
        }
        let first = self.format(slot * QUARTER_HOUR_MS);
        let last = self.format((slot + 1) * QUARTER_HOUR_MS - 1);
        let day = (first == last).then_some(first);
        self.slots.insert(slot, day.clone());
        day.unwrap_or_else(|| self.format(timestamp_ms))
    }
}

/// The window a summary covers: whole days in a zone, or an exact span of at most a day cut
/// into hours.
pub struct Window {
    pub days: Days,
    pub since_day: String,
    pub until_day: String,
    /// `[since, until)` in epoch milliseconds, for an hourly summary.
    pub hourly: Option<(i64, i64)>,
}

impl Window {
    /// Whether an instant is inside, as `usageTimestampFilter` decides.
    pub fn contains(&mut self, timestamp_ms: i64) -> bool {
        if let Some((since, until)) = self.hourly {
            return timestamp_ms >= since && timestamp_ms < until;
        }
        let day = self.days.day(timestamp_ms);
        day >= self.since_day && day <= self.until_day
    }
}

/// `keepsUsageRecord`: the filter matches the provider's own model id.
fn keeps(filter: Option<&UsageModelFilter>, record: &Record) -> bool {
    let Some(filter) = filter else { return true };
    let model = record.model.trim();
    let matches = |selector: &UsageModelSelector| {
        selector.model == model
            && selector
                .provider
                .as_deref()
                .is_none_or(|provider| provider == record.provider)
    };
    filter
        .include
        .as_ref()
        .is_none_or(|include| include.iter().any(matches))
        && !filter
            .exclude
            .as_ref()
            .is_some_and(|exclude| exclude.iter().any(matches))
}

/// `canonicalModelFilter`: one form for equal filters, sorted and without repeats, so clients
/// can compare the filter the server echoes.
pub fn canonical_filter(filter: Option<UsageModelFilter>) -> Option<UsageModelFilter> {
    let filter = filter?;
    let canonical = |selectors: Vec<UsageModelSelector>| {
        let mut selectors = selectors;
        selectors.sort();
        selectors.dedup();
        selectors
    };
    let exclude = filter
        .exclude
        .filter(|exclude| !exclude.is_empty())
        .map(canonical);
    if filter.include.is_none() && exclude.is_none() {
        return None;
    }
    Some(UsageModelFilter {
        include: filter.include.map(canonical),
        exclude,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Key {
    day: String,
    hour_start: Option<String>,
    provider: &'static str,
    model: String,
    source: String,
}

#[derive(Default)]
struct Bucket {
    totals: UsageTokenTotals,
    cost_usd: f64,
    cache_savings_usd: f64,
    category_cost_usd: Option<UsageCategoryCost>,
    fast_cost_usd: Option<f64>,
    ultrafast_cost_usd: Option<f64>,
    speed_premium_usd: Option<f64>,
    records: u64,
    unpriced_records: u64,
    unpriced_tokens: u64,
    provider_reported_records: u64,
    sessions: HashSet<String>,
}

impl Bucket {
    fn accumulate(&mut self, billed: &Billed, priced: Priced) {
        self.totals.add(&billed.totals);
        self.records += 1;
        let Some(cost) = priced.cost_usd else {
            self.unpriced_records += 1;
            self.unpriced_tokens += billed.totals.total();
            return;
        };
        self.cost_usd += cost;
        self.cache_savings_usd += priced.cache_savings_usd;
        self.provider_reported_records += u64::from(priced.reported);
        match billed.speed {
            Speed::Fast => *self.fast_cost_usd.get_or_insert(0.0) += cost,
            Speed::Ultrafast => *self.ultrafast_cost_usd.get_or_insert(0.0) += cost,
            Speed::Standard => {}
        }
        if let Some(categories) = priced.categories {
            let held = self
                .category_cost_usd
                .get_or_insert_with(UsageCategoryCost::default);
            held.input += categories.input;
            held.cache_read += categories.cache_read;
            held.cache_write += categories.cache_write;
            held.output += categories.output;
            if billed.speed != Speed::Standard {
                *self.speed_premium_usd.get_or_insert(0.0) += priced.speed_premium_usd;
            }
        }
    }

    fn cost_source(&self) -> &'static str {
        if self.unpriced_records == self.records {
            COST_UNPRICED
        } else if self.provider_reported_records == self.records {
            COST_PROVIDER_REPORTED
        } else {
            COST_MODEL_PRICED
        }
    }
}

/// A keyed record held until every copy of it is read. Its bucket names the provider and the
/// model, so the hundreds of thousands of records in a long window hold no text.
struct Held {
    billed: Billed,
    bucket: usize,
    mapped: bool,
}

/// A record's key as the aggregator holds it: two hashes, each under a random seed of its own.
/// At 128 bits, two of a billion different keys meet less than once in 10^20 scans.
type CopyKey = (u64, u64);

/// `UsageAggregator`: deduplicates across the whole scan, since Claude copies records into
/// resumed and forked transcripts.
pub struct Aggregator<'a> {
    window: Window,
    filter: Option<UsageModelFilter>,
    pricing: Pricing<'a>,
    keys: HashMap<Key, usize>,
    buckets: Vec<(Key, Bucket)>,
    seeds: [RandomState; 2],
    /// Which of `held`, counted from one, each keyed record is; `None` when its first copy fell
    /// outside the window, so later copies are not counted either.
    copies: HashMap<CopyKey, Option<NonZeroUsize>>,
    held: Vec<Held>,
}

impl<'a> Aggregator<'a> {
    pub(crate) fn new(
        window: Window,
        filter: Option<UsageModelFilter>,
        pricing: Pricing<'a>,
    ) -> Self {
        Self {
            window,
            filter,
            pricing,
            keys: HashMap::new(),
            buckets: Vec::new(),
            seeds: Default::default(),
            copies: HashMap::new(),
            held: Vec::new(),
        }
    }

    /// Whether an instant is in the summary's window.
    pub fn in_window(&mut self, timestamp_ms: i64) -> bool {
        self.window.contains(timestamp_ms)
    }

    /// Adds a record read from `source`, with the `key` its copies share, and says whether it
    /// counted: a record the filter leaves out, a later copy of a keyed record, or one outside
    /// the window does not.
    pub fn add(&mut self, record: &Record, key: Option<&str>, source: &str) -> bool {
        if !keeps(self.filter.as_ref(), record) {
            return false;
        }
        let key: Option<CopyKey> =
            key.map(|key| (self.seeds[0].hash_one(key), self.seeds[1].hash_one(key)));
        if let Some(copy) = key.and_then(|key| self.copies.get(&key)) {
            if let Some(held) = copy.and_then(|nth| self.held.get_mut(nth.get() - 1)) {
                held.billed.merge(&Billed::of(record));
            }
            return false;
        }
        let Some(slot) = self.slot(record.timestamp_ms) else {
            // The first copy claims its key even outside the window.
            if let Some(key) = key {
                self.copies.insert(key, None);
            }
            return false;
        };
        let mapped = self.pricing.mapped_model(&record.model);
        let model = mapped.unwrap_or(&record.model);
        let bucket = self.place(slot, record.provider, model, source);
        let sessions = &mut self.buckets[bucket].1.sessions;
        if !record.session_id.is_empty() && !sessions.contains(&record.session_id) {
            sessions.insert(record.session_id.clone());
        }
        let held = Held {
            billed: Billed::of(record),
            bucket,
            mapped: mapped.is_some(),
        };
        if let Some(key) = key {
            // Keyed usage is counted in `finish`, once all its copies are merged.
            self.held.push(held);
            self.copies.insert(key, NonZeroUsize::new(self.held.len()));
        } else {
            self.count(&held);
        }
        true
    }

    /// Prices a record, its copies merged, and adds it to its bucket.
    fn count(&mut self, held: &Held) {
        let (key, bucket) = &mut self.buckets[held.bucket];
        let priced = self
            .pricing
            .price(key.provider, &key.model, held.mapped, &held.billed);
        bucket.accumulate(&held.billed, priced);
    }

    /// The day, and for an hourly summary the hour, an instant counts in; `None` outside the
    /// window, as [`Window::contains`] decides.
    fn slot(&mut self, timestamp_ms: i64) -> Option<(String, Option<String>)> {
        let hour_start = match self.window.hourly {
            Some((since, until)) => {
                if timestamp_ms < since || timestamp_ms >= until {
                    return None;
                }
                let index = (timestamp_ms - since).div_euclid(HOUR_MS);
                Some(iso_instant(since + index * HOUR_MS))
            }
            None => None,
        };
        let day = self.window.days.day(timestamp_ms);
        if hour_start.is_none() && (day < self.window.since_day || day > self.window.until_day) {
            return None;
        }
        Some((day, hour_start))
    }

    /// The bucket a record in `slot` goes to, made the first time.
    fn place(
        &mut self,
        (day, hour_start): (String, Option<String>),
        provider: &'static str,
        model: &str,
        source: &str,
    ) -> usize {
        let key = Key {
            day,
            hour_start,
            provider,
            model: model.to_owned(),
            source: source.to_owned(),
        };
        if let Some(index) = self.keys.get(&key) {
            return *index;
        }
        let index = self.buckets.len();
        self.keys.insert(key.clone(), index);
        self.buckets.push((key, Bucket::default()));
        index
    }

    /// The buckets, ordered by day, hour, provider and model.
    pub fn finish(mut self) -> Vec<UsageBucket> {
        for held in std::mem::take(&mut self.held) {
            self.count(&held);
        }
        let mut buckets: Vec<UsageBucket> = self
            .buckets
            .into_iter()
            .map(|(key, bucket)| UsageBucket {
                day: key.day,
                hour_start: key.hour_start,
                provider: key.provider.to_owned(),
                model: key.model,
                source_path: Some(key.source).filter(|source| !source.is_empty()),
                totals: bucket.totals,
                cost_usd: bucket.cost_usd,
                cache_savings_usd: bucket.cache_savings_usd,
                category_cost_usd: bucket.category_cost_usd.map(|cost| UsageCategoryCost {
                    input: round_usd(cost.input),
                    cache_read: round_usd(cost.cache_read),
                    cache_write: round_usd(cost.cache_write),
                    output: round_usd(cost.output),
                }),
                fast_cost_usd: bucket.fast_cost_usd.map(round_usd),
                ultrafast_cost_usd: bucket.ultrafast_cost_usd.map(round_usd),
                speed_premium_usd: bucket.speed_premium_usd.map(round_usd),
                cost_source: bucket.cost_source().to_owned(),
                records: bucket.records,
                unpriced_records: bucket.unpriced_records,
                unpriced_tokens: Some(bucket.unpriced_tokens),
                sessions: bucket.sessions.len() as u64,
            })
            .collect();
        buckets.sort_by(|a, b| {
            (&a.day, &a.hour_start, &a.provider, &a.model).cmp(&(
                &b.day,
                &b.hour_start,
                &b.provider,
                &b.model,
            ))
        });
        buckets
    }
}

fn round_usd(value: f64) -> f64 {
    (value * 1e6).round() / 1e6
}

/// An instant as JavaScript's `toISOString` writes it: `2026-12-12T03:00:00.000Z`.
pub fn iso_instant(timestamp_ms: i64) -> String {
    Timestamp::from_millisecond(timestamp_ms)
        .map(|at| at.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_default()
}
