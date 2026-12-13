//! Codex's rollouts, `<CODEX_HOME>/sessions/**/*.jsonl` (`codexUsage.ts`).
//!
//! `token_count` events carry no model or service tier, so both are carried forward from the
//! lines before them: the model from the latest `turn_context`, the tier from the latest
//! `thread_settings_applied` or, before then, own-mode history ([`crate::history`]). Requests are billed from the request ledger
//! (`token_usage_record` with a response id) when the rollout has one, and otherwise from each
//! snapshot's `last_token_usage`, checked against the cumulative counters so that a replayed or
//! rewound snapshot is not billed twice. A snapshot that cannot be reconciled is skipped and
//! counted as malformed.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tern_protocol::usage::{PROVIDER_CODEX, UsageTokenTotals};

use crate::record::{HistoricalTurn, Record, Speed, timestamp_ms};

/// Lines that carry usage, and the metadata lines that carry model, tier and session.
pub const MARKERS: &[&str] = &[
    "\"token_count\"",
    "\"token_usage_record\"",
    "\"turn_context\"",
    "\"thread_settings_applied\"",
    "\"session_meta\"",
];

/// Forks copy and restamp their parent's history in a burst (gaps of 0 to 40 ms); the child's
/// own usage follows a model turn, seconds later.
const FORK_COPY_MAX_GAP_MS: i64 = 1000;

/// `CodexTokenUsage`: one snapshot's counters, checked to add up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    input: u64,
    cached_input: u64,
    cache_write_input: u64,
    output: u64,
    reasoning_output: u64,
    total: u64,
}

impl Usage {
    fn fields(&self) -> [u64; 6] {
        [
            self.input,
            self.cached_input,
            self.cache_write_input,
            self.output,
            self.reasoning_output,
            self.total,
        ]
    }

    fn from_fields(
        [
            input,
            cached_input,
            cache_write_input,
            output,
            reasoning_output,
            total,
        ]: [u64; 6],
    ) -> Option<Self> {
        let usage = Self {
            input,
            cached_input,
            cache_write_input,
            output,
            reasoning_output,
            total,
        };
        usage.is_valid().then_some(usage)
    }

    fn is_valid(&self) -> bool {
        self.cached_input + self.cache_write_input <= self.input
            && self.reasoning_output <= self.output
            && self.total >= self.input + self.output
    }

    fn zip(&self, other: &Self, combine: impl Fn(u64, u64) -> Option<u64>) -> Option<Self> {
        let (left, right) = (self.fields(), other.fields());
        let mut out = [0; 6];
        for index in 0..6 {
            out[index] = combine(left[index], right[index])?;
        }
        Self::from_fields(out)
    }

    fn requested(&self) -> u64 {
        self.input + self.output
    }
}

/// A count as `Schema.Int` with a minimum of 0 reads it.
fn count(value: &Value) -> Option<u64> {
    let number = value.as_f64()?;
    (number >= 0.0 && number.fract() == 0.0 && number <= u64::MAX as f64).then_some(number as u64)
}

/// `readCodexTokenUsage`: missing counters are 0 (the total, input plus output), and the
/// counters must add up.
fn read_usage(value: &Value) -> Option<Usage> {
    let raw = value.as_object()?;
    let input = count(raw.get("input_tokens")?)?;
    let output = count(raw.get("output_tokens")?)?;
    let field = |key: &str, default: u64| match raw.get(key) {
        None => Some(default),
        Some(value) => count(value),
    };
    Usage::from_fields([
        input,
        field("cached_input_tokens", 0)?,
        field("cache_write_input_tokens", 0)?,
        output,
        field("reasoning_output_tokens", 0)?,
        field("total_tokens", input + output)?,
    ])
}

/// What a request is billed as is fixed when it is read, not when a later snapshot reconciles
/// it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Attribution {
    timestamp_ms: i64,
    model: String,
    speed: Speed,
    history_turn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Unreported {
    attribution: Attribution,
    usage: Usage,
}

/// `CodexScanState`: what a rollout's earlier lines leave for the later ones.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    model: String,
    speed: Speed,
    session_id: String,
    openai: bool,
    saw_settings: bool,
    turn_id: Option<String>,
    last_usage_signature: Option<Usage>,
    last_cumulative: Option<Usage>,
    sequence_start: Option<(i64, Usage)>,
    latest_cumulative_at_ms: Option<i64>,
    /// Ledger usage without a response id since the last cumulative snapshot.
    unreported: Option<Vec<Unreported>>,
    request_ledger_active: bool,
    /// When each record that was skipped as malformed or inconsistent was written.
    pub malformed: Vec<i64>,
    saw_session_meta: bool,
    suppressing_fork_copies: bool,
    fork_copy_anchor_ms: i64,
}

impl State {
    /// Every move of the baseline dates it, so an older snapshot emitted again later is never
    /// a rewind.
    fn date_baseline(&mut self, timestamp_ms: i64) {
        self.latest_cumulative_at_ms = Some(
            self.latest_cumulative_at_ms
                .map_or(timestamp_ms, |at| at.max(timestamp_ms)),
        );
    }

    /// A zeroed baseline rebases the counters, so the sequence start measured against it is
    /// forgotten.
    fn rebase(&mut self, cumulative: Usage, timestamp_ms: i64) {
        self.last_cumulative = Some(cumulative);
        self.date_baseline(timestamp_ms);
        self.unreported = None;
        if cumulative.requested() == 0 {
            self.sequence_start = None;
        }
    }

    fn note_malformed(&mut self, timestamp_ms: i64, count: usize) {
        self.malformed
            .extend(std::iter::repeat_n(timestamp_ms, count));
    }

    /// The first usage line past the copied burst ends suppression for the rest of the rollout.
    fn is_fork_copy(&mut self, timestamp_ms: i64) -> bool {
        if !self.suppressing_fork_copies {
            return false;
        }
        if timestamp_ms - self.fork_copy_anchor_ms < FORK_COPY_MAX_GAP_MS {
            self.fork_copy_anchor_ms = timestamp_ms;
            return true;
        }
        self.suppressing_fork_copies = false;
        self.last_usage_signature = None;
        false
    }

    fn attribution(&self, timestamp_ms: i64) -> Attribution {
        Attribution {
            timestamp_ms,
            model: self.model.clone(),
            speed: self.speed,
            history_turn: if self.openai && !self.saw_settings && !self.session_id.is_empty() {
                self.turn_id.clone()
            } else {
                None
            },
        }
    }

    fn record(&self, usage: &Usage, attribution: &Attribution) -> Record {
        Record {
            provider: PROVIDER_CODEX,
            timestamp_ms: attribution.timestamp_ms,
            model: attribution.model.clone(),
            session_id: self.session_id.clone(),
            totals: UsageTokenTotals {
                // Codex counts the cached part inside `input_tokens`.
                uncached_input_tokens: usage.input - usage.cached_input - usage.cache_write_input,
                cached_input_tokens: usage.cached_input,
                cache_creation_tokens: usage.cache_write_input,
                output_tokens: usage.output,
                // Part of output, shown apart in the token mix.
                reasoning_tokens: usage.reasoning_output,
            },
            cache_creation_1h_tokens: 0,
            reported_cost_usd: None,
            speed: attribution.speed,
            history: attribution.history_turn.as_ref().map(|id| HistoricalTurn {
                id: id.clone(),
                resolved: false,
            }),
            dedupe_key: None,
        }
    }
}

fn advance(previous: Option<Usage>, last: &Usage) -> Option<Usage> {
    previous
        .unwrap_or_default()
        .zip(last, |left, right| left.checked_add(right))
}

/// An interrupted turn can end before a snapshot reports its last request. Those requests are
/// billed only when the ledger entries since the previous snapshot explain the whole gap;
/// `last` is the final one.
fn bridge_unreported(
    previous: Option<Usage>,
    cumulative: &Usage,
    last: &Usage,
    pending: Option<&Vec<Unreported>>,
) -> Option<Vec<Unreported>> {
    let (previous, pending) = (previous?, pending?);
    let explained = (0..6).all(|index| {
        let gap = cumulative.fields()[index].checked_sub(previous.fields()[index]);
        let sum: u64 = pending
            .iter()
            .map(|request| request.usage.fields()[index])
            .sum();
        gap == Some(sum)
    });
    if !explained {
        return None;
    }
    let (last_pending, earlier) = pending.split_last()?;
    let remainder = last_pending
        .usage
        .zip(last, |left, right| left.checked_sub(right))?;
    let mut requests: Vec<Unreported> = earlier.to_vec();
    requests.push(Unreported {
        attribution: last_pending.attribution.clone(),
        usage: remainder,
    });
    requests.retain(|request| request.usage.requested() > 0);
    Some(requests)
}

/// A rewound snapshot vouches only for the request it reports, so the anonymous requests read
/// before it can be neither billed nor ruled out as that request's prefix.
fn discarded(pending: Option<&Vec<Unreported>>, last: &Usage) -> usize {
    let Some(pending) = pending else { return 0 };
    let Some(final_request) = pending.last() else {
        return 0;
    };
    pending.len() - usize::from(final_request.usage == *last)
}

fn is_forked(payload: &Value) -> bool {
    payload["forked_from_id"].is_string()
        || payload["source"]["subagent"]["thread_spawn"]["parent_thread_id"].is_string()
}

fn speed_of(service_tier: &Value) -> Speed {
    match service_tier.as_str() {
        Some("priority" | "fast") => Speed::Fast,
        Some("ultrafast") => Speed::Ultrafast,
        _ => Speed::Standard,
    }
}

/// The records one line reports, carrying `state` forward.
pub fn parse_line(line: &str, state: &mut State, out: &mut Vec<Record>) {
    if let Ok(value) = serde_json::from_str::<Value>(line) {
        parse_value(&value, state, out);
    }
}

fn parse_value(record: &Value, state: &mut State, out: &mut Vec<Record>) {
    let payload = &record["payload"];
    if !payload.is_object() {
        return;
    }
    match record["type"].as_str() {
        Some("session_meta") => {
            // Only the first meta names this session; copied ancestors' would misattribute
            // later records.
            if state.saw_session_meta {
                return;
            }
            state.saw_session_meta = true;
            state.openai = payload["model_provider"] == "openai";
            let id = if !payload["id"].is_null() {
                &payload["id"]
            } else {
                &payload["session_id"]
            };
            if let Some(id) = id.as_str() {
                state.session_id = id.to_owned();
            }
            if let Some(at) = timestamp_ms(&record["timestamp"])
                && is_forked(payload)
            {
                state.suppressing_fork_copies = true;
                state.fork_copy_anchor_ms = at;
            }
            return;
        }
        Some("turn_context") => {
            state.request_ledger_active = false;
            // A carried model alone cannot identify this turn in history.
            state.turn_id = None;
            if let Some(model) = payload["model"].as_str() {
                if !model.is_empty() {
                    state.turn_id = payload["turn_id"]
                        .as_str()
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned);
                }
                state.model = model.to_owned();
            }
            return;
        }
        Some("token_usage_record") => {
            parse_ledger(record, payload, state, out);
            return;
        }
        _ => {}
    }
    match payload["type"].as_str() {
        Some("thread_settings_applied") => {
            state.saw_settings = true;
            let settings = &payload["thread_settings"];
            if settings.is_object() {
                state.speed = speed_of(&settings["service_tier"]);
            }
        }
        Some("token_count") => parse_snapshot(record, payload, state, out),
        _ => {}
    }
}

/// Identified ledger entries report spending that context snapshots can leave out.
fn parse_ledger(record: &Value, payload: &Value, state: &mut State, out: &mut Vec<Record>) {
    let (Some(timestamp_ms), Some(usage)) = (
        timestamp_ms(&record["timestamp"]),
        read_usage(&payload["usage"]),
    ) else {
        return;
    };
    if state.model.is_empty() || state.is_fork_copy(timestamp_ms) {
        return;
    }
    match payload["response_id"].as_str().filter(|id| !id.is_empty()) {
        Some(response_id) => {
            let pending = state.unreported.take().unwrap_or_default();
            state.request_ledger_active = true;
            for request in &pending {
                state.last_cumulative = advance(state.last_cumulative, &request.usage);
            }
            state.last_cumulative = advance(state.last_cumulative, &usage);
            state.date_baseline(timestamp_ms);
            for request in &pending {
                out.push(state.record(&request.usage, &request.attribution));
            }
            let mut billed = state.record(&usage, &state.attribution(timestamp_ms));
            billed.dedupe_key =
                Some(serde_json::json!(["codex", state.session_id, response_id]).to_string());
            out.push(billed);
        }
        None => {
            state.request_ledger_active = false;
            let attribution = state.attribution(timestamp_ms);
            state
                .unreported
                .get_or_insert_with(Vec::new)
                .push(Unreported { attribution, usage });
        }
    }
}

fn parse_snapshot(record: &Value, payload: &Value, state: &mut State, out: &mut Vec<Record>) {
    let info = &payload["info"];
    if !info.is_object() {
        return;
    }
    // Codex may emit these counters again once the model or time is known.
    let Some(timestamp_ms) = timestamp_ms(&record["timestamp"]) else {
        return;
    };
    if state.model.is_empty() {
        return;
    }
    let last = read_usage(&info["last_token_usage"]);
    let raw_cumulative = &info["total_token_usage"];
    let has_cumulative = !raw_cumulative.is_null();
    let cumulative = if has_cumulative {
        read_usage(raw_cumulative)
    } else {
        None
    };

    if state.is_fork_copy(timestamp_ms) {
        // Copied history is billed in the parent, but sets the child's baseline.
        if let Some(cumulative) = cumulative {
            state.rebase(cumulative, timestamp_ms);
        } else if !has_cumulative
            && let Some(last) = last
            && Some(last) != state.last_usage_signature
        {
            state.last_cumulative = advance(state.last_cumulative, &last);
            state.date_baseline(timestamp_ms);
        }
        state.last_usage_signature = last;
        return;
    }

    // Snapshots can rewind on resume and leave out compaction; identified requests rule.
    if state.request_ledger_active {
        if let Some(cumulative) = cumulative {
            state.rebase(cumulative, timestamp_ms);
        }
        return;
    }

    let previous = state.last_cumulative;
    let latest_cumulative_at_ms = state.latest_cumulative_at_ms;
    let pending = state.unreported.clone();
    // A valid snapshot is the next baseline even when its request is malformed.
    if let Some(cumulative) = cumulative {
        state.rebase(cumulative, timestamp_ms);
    }
    let Some(last) = last.filter(|_| !has_cumulative || cumulative.is_some()) else {
        state.note_malformed(timestamp_ms, 1);
        return;
    };

    // Zero counters report the context's size, not a request.
    if last.requested() == 0 {
        state.last_usage_signature = None;
        return;
    }
    if cumulative.is_some() && cumulative == previous {
        return;
    }
    if last.total != last.input + last.output {
        state.note_malformed(timestamp_ms, 1);
        return;
    }

    let mut unreported = Vec::new();
    if let Some(cumulative) = cumulative {
        // A session resumed in a new Codex process restarts its counters at this request.
        let restarted = cumulative == last;
        let sequence_start = (timestamp_ms, last);
        // Only the same event is a replay; a later request can restart with equal counters.
        if restarted && state.sequence_start == Some(sequence_start) {
            state.last_cumulative = previous;
            if latest_cumulative_at_ms.is_none() {
                state.latest_cumulative_at_ms = None;
            }
            return;
        }
        let lowered = previous.is_some_and(|previous| {
            cumulative
                .fields()
                .iter()
                .zip(previous.fields())
                .any(|(now, before)| *now < before)
        });
        let rewound = lowered && latest_cumulative_at_ms.is_some_and(|at| timestamp_ms > at);
        let reconciled = match previous {
            Some(previous) if !rewound => (0..6).all(|index| {
                previous.fields()[index].checked_add(last.fields()[index])
                    == Some(cumulative.fields()[index])
            }),
            _ => cumulative
                .zip(&last, |left, right| left.checked_sub(right))
                .is_some(),
        };
        if !restarted && !reconciled {
            match bridge_unreported(previous, &cumulative, &last, pending.as_ref()) {
                Some(bridged) => unreported = bridged,
                None => {
                    // A rejected snapshot from before the baseline's time is a replay, not the
                    // next baseline. At the baseline's own time only lower counters are one.
                    let replayed = latest_cumulative_at_ms.is_some_and(|at| {
                        timestamp_ms < at
                            || (timestamp_ms == at && lowered && cumulative.requested() > 0)
                    });
                    if replayed {
                        state.last_cumulative = previous;
                        if pending.is_some() {
                            state.unreported = pending;
                        }
                    }
                    state.note_malformed(timestamp_ms, 1);
                    return;
                }
            }
        } else if !restarted && rewound {
            state.note_malformed(timestamp_ms, discarded(pending.as_ref(), &last));
        }
        if restarted {
            state.sequence_start = Some(sequence_start);
        }
    } else {
        if Some(last) == state.last_usage_signature {
            return;
        }
        // Moves the expected totals on, so a cumulative snapshot emitted again is stale.
        let Some(advanced) = advance(previous, &last) else {
            state.note_malformed(timestamp_ms, 1);
            return;
        };
        state.last_cumulative = Some(advanced);
        state.date_baseline(timestamp_ms);
    }
    state.last_usage_signature = Some(last);

    for request in &unreported {
        out.push(state.record(&request.usage, &request.attribution));
    }
    out.push(state.record(&last, &state.attribution(timestamp_ms)));
}
