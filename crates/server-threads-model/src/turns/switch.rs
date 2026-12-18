//! What a provider switch decides, ported from `providerSwitchHandoff` and
//! `ensureContextHandoff` in `Orchestrator.ts`, from the runs and provider threads
//! `tern-server-threads`' `switch` reads and hands in: whether a message switches provider
//! instance, the root provider thread the run goes to, the runs the handoff covers and how
//! (`full_thread_summary` for a target with no native conversation, else
//! `delta_since_target_last_seen`), whether the target instance can take that handoff, and the
//! source point a run is cited by.
//!
//! What reads the store or asks a provider stays there: the runs, provider threads and provider
//! turns, the boundary, the target's capabilities and the handoff the bridge prepares.

use serde_json::{Map, Value, json};
use tern_server_wire::time::parse_millis;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

/// A record's `ordinal`, 0 for none.
pub fn ordinal_of(record: &Record) -> i64 {
    record
        .get("ordinal")
        .and_then(Value::as_i64)
        .unwrap_or_default()
}

/// `isHandoffSourceRun`: a run that reached its provider.
pub fn is_handoff_source(run: &Record) -> bool {
    match text(run, "status") {
        Some("completed" | "failed" | "interrupted") => true,
        // A queued request cancelled before it started never reached any provider.
        Some("cancelled") => !run.get("startedAt").is_none_or(Value::is_null),
        _ => false,
    }
}

/// Whether a message switches provider instance: the provider thread its conversation continues
/// on belongs to another instance than the one selected. A thread with none switches nothing.
pub fn switches(selected: &str, active: Option<&str>) -> bool {
    active.is_some_and(|active| active != selected)
}

/// What a switch reads of the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct Switch {
    /// The provider thread the run goes to (`rootProviderThreadsForProvider(…)[0]`); `None` for
    /// a new one.
    pub target: Option<Record>,
    /// The runs the handoff covers, oldest first.
    pub covered: Vec<Record>,
    /// The latest run that reached a provider.
    pub latest: Option<Record>,
    /// The latest run the target thread took (`lastDeliveredRunForProviderThread`).
    pub target_last: Option<Record>,
    pub runs: Vec<Record>,
}

impl Switch {
    /// Whether the target has no native conversation to add a delta to.
    pub fn needs_full_context(&self) -> bool {
        self.target
            .as_ref()
            .is_none_or(|target| target.get("nativeThreadRef").is_none_or(Value::is_null))
    }

    pub fn strategy(&self) -> &'static str {
        if self.needs_full_context() {
            "full_thread_summary"
        } else {
            "delta_since_target_last_seen"
        }
    }

    pub fn covered_ids(&self) -> Vec<String> {
        self.covered
            .iter()
            .filter_map(|run| text(run, "id").map(str::to_owned))
            .collect()
    }

    /// The provider threads the covered runs ran on, each once.
    pub fn from_provider_thread_ids(&self) -> Vec<Value> {
        let mut ids: Vec<Value> = Vec::new();
        for run in &self.covered {
            if let Some(id) = run.get("providerThreadId").filter(|id| !id.is_null())
                && !ids.contains(id)
            {
                ids.push(id.clone());
            }
        }
        ids
    }

    /// The ordinal of the run the message makes: one past the thread's last.
    pub fn next_ordinal(&self) -> i64 {
        self.runs.iter().map(ordinal_of).max().unwrap_or(0) + 1
    }

    /// The ordinals of the first and last covered runs, 0 for none.
    pub fn covered_span(&self) -> (i64, i64) {
        (
            self.covered.first().map_or(0, ordinal_of),
            self.covered.last().map_or(0, ordinal_of),
        )
    }
}

/// The root provider thread a switch hands the conversation to, from the instance's root provider
/// threads of the thread: one of the thread's own that started after the boundary, with the
/// latest run, then the latest update; the earliest read on a tie. `None` for a new one.
pub fn target(mut roots: Vec<Record>, thread_id: &str, boundary: i64) -> Option<Record> {
    roots.retain(|candidate| {
        text(candidate, "appThreadId") == Some(thread_id)
            && !super::boundary::predates(candidate, boundary)
    });
    roots.sort_by(|left, right| {
        let last = |thread: &Record| {
            thread
                .get("lastRunOrdinal")
                .and_then(Value::as_i64)
                .unwrap_or(0)
        };
        let updated = |thread: &Record| {
            text(thread, "updatedAt")
                .and_then(parse_millis)
                .unwrap_or(0)
        };
        last(right)
            .cmp(&last(left))
            .then(updated(right).cmp(&updated(left)))
    });
    roots.into_iter().next()
}

/// `lastDeliveredRunForProviderThread`: the latest run that reached the provider on `target` and
/// was delivered to it: a completed one, or one whose active attempt has a provider turn that
/// kept its prompt, as `delivered` answers for the attempt's id. `delivered` is asked newest run
/// first, and only of a run that did not complete.
pub fn target_last<E>(
    runs: &[Record],
    target: &Record,
    mut delivered: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<Record>, E> {
    for run in runs.iter().rev() {
        if !is_handoff_source(run) || run.get("providerThreadId") != target.get("id") {
            continue;
        }
        let reached = text(run, "status") == Some("completed")
            || match text(run, "activeAttemptId") {
                None => false,
                Some(attempt) => delivered(attempt)?,
            };
        if reached {
            return Ok(Some(run.clone()));
        }
    }
    Ok(None)
}

/// The latest run that reached a provider and the runs a switch covers: those that reached one
/// from the boundary on, after the target's last and up to the latest, oldest first.
pub fn covered(
    runs: &[Record],
    boundary: i64,
    target_last: Option<&Record>,
) -> (Option<Record>, Vec<Record>) {
    let latest = runs.iter().rfind(|run| is_handoff_source(run)).cloned();
    let covered = match &latest {
        None => Vec::new(),
        Some(latest) => {
            let after = target_last.map_or(0, ordinal_of);
            runs.iter()
                .filter(|run| {
                    is_handoff_source(run)
                        && ordinal_of(run) >= boundary
                        && ordinal_of(run) > after
                        && ordinal_of(run) <= ordinal_of(latest)
                })
                .cloned()
                .collect()
        }
    };
    (latest, covered)
}

/// What a switch to an instance hands over, from the thread's runs in ordinal order, the
/// instance's root provider threads and the boundary. `delivered` answers for a run's attempt as
/// in [`target_last`], and is asked only when there is a target.
pub fn switch<E>(
    runs: Vec<Record>,
    roots: Vec<Record>,
    thread_id: &str,
    boundary: i64,
    delivered: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Switch, E> {
    let target = target(roots, thread_id, boundary);
    let target_last = match &target {
        Some(target) => target_last(&runs, target, delivered)?,
        None => None,
    };
    let (latest, covered) = covered(&runs, boundary, target_last.as_ref());
    Ok(Switch {
        target,
        covered,
        latest,
        target_last,
        runs,
    })
}

/// `ensureContextHandoff`: why the target instance cannot take the handoff, from its
/// capabilities' `context`, or `None` when it can. `full` is whether the handoff is a full-thread
/// summary rather than a delta.
pub fn unsupported(context: &Value, full: bool) -> Option<&'static str> {
    if context["canConsumeHandoffSummaries"] != true {
        Some("providerInstanceId cannot consume handoff summaries")
    } else if context["acceptsSyntheticUserContext"] != true {
        Some("providerInstanceId cannot receive synthetic user context")
    } else if !full && context["supportsDeltaHandoff"] != true {
        Some("providerInstanceId does not support delta handoff")
    } else if full && context["supportsFullThreadHandoff"] != true {
        Some("providerInstanceId does not support full-thread handoff")
    } else {
        None
    }
}

/// The error a switch to an instance that cannot take its handoff fails with.
pub fn unsupported_error(instance: &str, detail: &str) -> String {
    format!("Provider instance {instance} does not support context_handoff: {detail}")
}

/// `contextSourcePointForRun`: where a run stands, with the native references of the provider
/// thread it ran on and of its provider turn when they were read and have one.
///
/// # Panics
///
/// When `run` has no `id`, as every run the store keeps has.
pub fn source_point(
    thread_id: &str,
    run: &Record,
    provider_thread: Option<&Record>,
    provider_turn: Option<&Record>,
) -> Value {
    let mut point = Map::new();
    point.insert("threadId".into(), json!(thread_id));
    point.insert("runId".into(), run["id"].clone());
    if let Some(checkpoint) = run.get("checkpointId").filter(|id| !id.is_null()) {
        point.insert("checkpointId".into(), checkpoint.clone());
    }
    if let Some(reference) = provider_thread
        .and_then(|thread| thread.get("nativeThreadRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerThreadRef".into(), reference.clone());
    }
    if let Some(reference) = provider_turn
        .and_then(|turn| turn.get("nativeTurnRef"))
        .filter(|reference| !reference.is_null())
    {
        point.insert("providerTurnRef".into(), reference.clone());
    }
    Value::Object(point)
}
