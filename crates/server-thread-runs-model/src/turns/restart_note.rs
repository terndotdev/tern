//! Background work a restart cut (`RestartBackgroundNote.ts`): what the reconcile records on the
//! run that started it (`run.background-work-cancelled`), the note the continuation and the next
//! turn carry, and when a run is a continuation's source because of it. `tern-server-threads`'
//! `turns::start` reads the runs, turns and attempts a run's turn decides its note from.
//!
//! The note says the server restarted where upstream's says "the T3 server restarted", as tern
//! names no other product. Notes on delegated tasks a Stop ended are not ported, with the
//! delegation tools.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use tern_server_wire::schema::is_js_whitespace;
use tern_server_wire::time::parse_millis;

type Record = Map<String, Value>;

/// One entry of a run's `restartCancelledBackgroundWork`: `kind`, `label`, `id`, `awaited`.
pub type Work = Record;

const MAX_LABEL_LENGTH: usize = 160;
const MAX_NOTE_ENTRIES: usize = 10;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn status(record: &Record) -> &str {
    text(record, "status").unwrap_or_default()
}

/// A field as upstream reads it: missing and `null` alike.
fn field<'a>(record: &'a Record, key: &str) -> &'a Value {
    record.get(key).unwrap_or(&Value::Null)
}

/// `compactLabel`: whitespace runs as one space, trimmed, at most `max` UTF-16 units with an
/// ellipsis, never splitting a surrogate pair.
fn compact_label(value: &Value, max: usize) -> Option<String> {
    let value = value.as_str()?;
    let mut collapsed = String::with_capacity(value.len());
    let mut space = false;
    for c in value.chars() {
        if is_js_whitespace(c) {
            space = true;
            continue;
        }
        if space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        space = false;
        collapsed.push(c);
    }
    if collapsed.is_empty() {
        return None;
    }
    let units: Vec<u16> = collapsed.encode_utf16().collect();
    if units.len() <= max {
        return Some(collapsed);
    }
    // Half an emoji serializes to a lone surrogate escape, which provider JSON parsers reject.
    let end = if (0xD800..=0xDBFF).contains(&units[max - 2]) {
        max - 2
    } else {
        max - 1
    };
    Some(format!("{}…", String::from_utf16_lossy(&units[..end])))
}

/// `labelWithId`: a bounded label that keeps its id suffix whole whenever it fits.
fn label_with_id(name: &Value, fallback: &str, suffix: &str) -> String {
    let suffix_length = suffix.encode_utf16().count();
    if suffix_length + 2 > MAX_LABEL_LENGTH {
        return compact_label(&json!(format!("{fallback}{suffix}")), MAX_LABEL_LENGTH)
            .unwrap_or_else(|| fallback.to_owned());
    }
    let budget = MAX_LABEL_LENGTH - suffix_length;
    let label = compact_label(name, budget)
        .or_else(|| compact_label(&json!(fallback), budget))
        .unwrap_or_default();
    format!("{label}{suffix}")
}

fn work(kind: &str, label: String, id: Option<&Value>, awaited: bool) -> Work {
    let mut work = Map::new();
    work.insert("kind".into(), json!(kind));
    work.insert("label".into(), json!(label));
    if let Some(id) = id.filter(|id| !id.is_null()) {
        work.insert("id".into(), id.clone());
    }
    if awaited {
        work.insert("awaited".into(), json!(true));
    }
    work
}

/// `cancelledTurnItemWork`; `resume_id` names a native subagent by its own provider thread.
pub fn cancelled_turn_item_work(item: &Record, resume_id: Option<&str>) -> Option<Work> {
    match text(item, "type") {
        Some("subagent") => {
            let native_id = if text(item, "origin") == Some("provider_native") {
                resume_id.or_else(|| field(item, "nativeItemRef")["nativeId"].as_str())
            } else {
                None
            };
            let name = if compact_label(field(item, "title"), MAX_LABEL_LENGTH).is_none() {
                field(item, "prompt")
            } else {
                field(item, "title")
            };
            let suffix = match native_id {
                None => String::new(),
                Some(id) if field(item, "nativeItemRef")["driver"] == "claudeAgent" => {
                    format!(" (id {id}; resume it with SendMessage to '{id}')")
                }
                Some(id) => format!(" (id {id})"),
            };
            Some(work(
                "subagent",
                label_with_id(name, "subagent", &suffix),
                item.get("id"),
                false,
            ))
        }
        Some("command_execution") => Some(work(
            if item.get("monitor") == Some(&json!(true)) {
                "monitor"
            } else {
                "shell"
            },
            compact_label(field(item, "input"), MAX_LABEL_LENGTH)
                .or_else(|| compact_label(field(item, "title"), MAX_LABEL_LENGTH))
                .unwrap_or_else(|| "background command".to_owned()),
            item.get("id"),
            text(item, "completionWake") == Some("always"),
        )),
        Some("dynamic_tool") => {
            let monitor = field(item, "input")
                .as_object()
                .is_some_and(|input| input.get("persistent") == Some(&json!(true)));
            Some(work(
                if monitor { "monitor" } else { "task" },
                compact_label(field(item, "title"), MAX_LABEL_LENGTH)
                    .or_else(|| compact_label(field(item, "toolName"), MAX_LABEL_LENGTH))
                    .unwrap_or_else(|| "background tool".to_owned()),
                item.get("id"),
                false,
            ))
        }
        _ => None,
    }
}

/// `cancelledRosterTaskWork`: a task a provider thread's roster lists.
pub fn cancelled_roster_task_work(task: &Record) -> Work {
    if let Some(parent) = task.get("parentTaskId") {
        let parent_text = parent.as_str().unwrap_or_default();
        return work(
            "subagent",
            label_with_id(
                field(task, "description"),
                "background task",
                &format!(" (subagent {parent_text})"),
            ),
            Some(parent),
            false,
        );
    }
    let kind = match text(task, "kind") {
        Some("command") => "shell",
        Some("subagent") => "subagent",
        Some("monitor") => "monitor",
        _ => "task",
    };
    let task_id = text(task, "taskId").unwrap_or_default();
    let label = match compact_label(field(task, "description"), MAX_LABEL_LENGTH) {
        None => compact_label(field(task, "taskId"), MAX_LABEL_LENGTH),
        Some(description) => compact_label(
            &json!(format!("{description} (id {task_id})")),
            MAX_LABEL_LENGTH,
        ),
    };
    work(
        kind,
        label.unwrap_or_else(|| "background task".to_owned()),
        task.get("taskId"),
        task.get("awaited") == Some(&json!(true)),
    )
}

/// `restartCancelledBackgroundWorkNote` for a restart, bounded to protect the context budget.
pub fn note(work: &[Work]) -> String {
    let mut lines = vec![
        "Note: the server restarted, and this background work was cancelled before it finished. It will not report back on its own, so resume or restart what you still need and wait for its result:".to_owned(),
    ];
    for entry in work.iter().take(MAX_NOTE_ENTRIES) {
        lines.push(format!(
            "- {}: {}",
            text(entry, "kind").unwrap_or_default(),
            text(entry, "label").unwrap_or_default()
        ));
    }
    if work.len() > MAX_NOTE_ENTRIES {
        lines.push(format!("- and {} more", work.len() - MAX_NOTE_ENTRIES));
    }
    lines.join("\n")
}

/// `isAwaitedWork`: a shell or a monitor counts only when the agent said it waits on it.
pub fn is_awaited(work: &Work) -> bool {
    work.get("awaited") == Some(&json!(true))
        || !matches!(text(work, "kind"), Some("shell" | "monitor"))
}

/// `mergeRestartCancelledBackgroundWork`: `added` after `current`, each entry once.
pub fn merge(current: &[Work], added: &[Work]) -> Vec<Work> {
    let identity = |entry: &Work| match text(entry, "id") {
        Some(id) => id.to_owned(),
        None => format!(
            "{}\u{0}{}",
            text(entry, "kind").unwrap_or_default(),
            text(entry, "label").unwrap_or_default()
        ),
    };
    let mut seen: HashSet<String> = current.iter().map(identity).collect();
    let mut merged = current.to_vec();
    for entry in added {
        if seen.insert(identity(entry)) {
            merged.push(entry.clone());
        }
    }
    merged
}

/// A run's `restartCancelledBackgroundWork`.
pub fn work_of(run: &Record) -> Vec<Work> {
    run.get("restartCancelledBackgroundWork")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_object)
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// `neverStarted`: unstarted runs have no lost work, except prepared continuations.
pub fn never_started(run: &Record) -> bool {
    run.get("startedAt").is_none_or(Value::is_null)
        && !run.contains_key("restartContinuationOfRunId")
}

/// `runRanAfter`: by when the runs ended, an unfinished one last, then by ordinal.
pub fn ran_after(run: &Record, other: &Record) -> bool {
    let end = |candidate: &Record| {
        text(candidate, "completedAt")
            .filter(|at| !at.is_empty())
            .and_then(parse_millis)
            .unwrap_or(i64::MAX)
    };
    let ordinal = |candidate: &Record| field(candidate, "ordinal").as_i64().unwrap_or_default();
    if end(run) == end(other) {
        ordinal(run) > ordinal(other)
    } else {
        end(run) > end(other)
    }
}

/// `latestStartedRun`: the run whose continuation carries a provider thread's lost work.
pub fn latest_started_run<'a>(runs: &'a [Record], provider_thread_id: &str) -> Option<&'a Record> {
    runs.iter()
        .filter(|run| {
            text(run, "providerThreadId") == Some(provider_thread_id)
                && !matches!(status(run), "queued" | "rolled_back")
                && !never_started(run)
        })
        .fold(None, |latest, run| match latest {
            Some(latest) if !ran_after(run, latest) => Some(latest),
            _ => Some(run),
        })
}

/// `isNoteSource`: a run that ended with work cut, whose own turn was not cancelled.
fn is_note_source(source: &Record, attempt_cancelled: impl Fn(&Value) -> bool) -> bool {
    matches!(status(source), "completed" | "waiting" | "cancelled")
        && !work_of(source).is_empty()
        && !attempt_cancelled(field(source, "activeAttemptId"))
}

/// `isRestartNoteSource`.
pub fn is_restart_note_source(source: &Record, provider_turns: &[Record]) -> bool {
    is_note_source(source, |attempt| {
        provider_turns
            .iter()
            .any(|turn| field(turn, "runAttemptId") == attempt && status(turn) == "cancelled")
    })
}

/// `isRestartContinuationSource`: a run with cut work continues for work it waited on; one
/// without, when a restart cancelled it.
pub fn is_restart_continuation_source(source: &Record, provider_turns: &[Record]) -> bool {
    if is_restart_note_source(source, provider_turns) {
        work_of(source).iter().any(is_awaited)
    } else {
        status(source) == "cancelled"
    }
}

/// `continuationLookup`, built once per call.
struct Lookup<'a> {
    runs: &'a [Record],
    completed_attempts: Vec<&'a Value>,
    cancelled_attempts: Vec<&'a Value>,
    completed_runs: Vec<&'a Value>,
}

impl<'a> Lookup<'a> {
    fn new(runs: &'a [Record], provider_turns: &'a [Record], attempts: &'a [Record]) -> Self {
        let mut completed_attempts = Vec::new();
        let mut cancelled_attempts = Vec::new();
        for turn in provider_turns {
            match status(turn) {
                "completed" => completed_attempts.push(field(turn, "runAttemptId")),
                "cancelled" => cancelled_attempts.push(field(turn, "runAttemptId")),
                _ => {}
            }
        }
        let completed_runs = attempts
            .iter()
            .filter(|attempt| completed_attempts.contains(&field(attempt, "id")))
            .map(|attempt| field(attempt, "runId"))
            .collect();
        Self {
            runs,
            completed_attempts,
            cancelled_attempts,
            completed_runs,
        }
    }

    fn run(&self, id: &Value) -> Option<&'a Record> {
        self.runs.iter().find(|run| field(run, "id") == id)
    }

    /// `continuationNote`: the work of the continuation chain back to its source, and whether
    /// that source ended on its own.
    fn note(&self, source: &'a Record) -> (Vec<Work>, bool) {
        let mut current = source;
        let mut work = work_of(current);
        let mut visited = vec![field(current, "id")];
        while let Some(previous_id) = current.get("restartContinuationOfRunId")
            && !self.completed_runs.contains(&field(current, "id"))
            && !(!field(current, "activeAttemptId").is_null()
                && self
                    .completed_attempts
                    .contains(&field(current, "activeAttemptId")))
        {
            let Some(previous) = self.run(previous_id) else {
                break;
            };
            if visited.contains(&field(previous, "id")) {
                break;
            }
            visited.push(field(previous, "id"));
            current = previous;
            work = merge(&work_of(current), &work);
        }
        let settled = is_note_source(current, |attempt| {
            self.cancelled_attempts.contains(&attempt)
        });
        (work, settled)
    }

    /// `isNoteContinuation`.
    fn is_note_continuation(&self, run: &Record) -> bool {
        run.get("restartContinuationOfRunId")
            .and_then(|source| self.run(source))
            .is_some_and(|source| !self.note(source).0.is_empty())
    }
}

/// `restartContinuationNote`: the work the continuation of `source` mentions, and whether the
/// source settled on its own, when the note alone is the continuation's text.
pub fn restart_continuation_note(
    source: &Record,
    runs: &[Record],
    provider_turns: &[Record],
    attempts: &[Record],
) -> (Vec<Work>, bool) {
    Lookup::new(runs, provider_turns, attempts).note(source)
}

/// `pendingRestartCancelledBackgroundWork`: the cut work of earlier runs on the run's provider
/// thread that no completed turn has told the agent of yet, compactions and continuations
/// aside. `compactions` names the slash command messages, read only when a note is pending.
pub fn pending(
    runs: &[Record],
    provider_turns: &[Record],
    attempts: &[Record],
    run: &Record,
    compactions: &mut dyn FnMut() -> HashSet<String>,
) -> Vec<Work> {
    let Some(provider_thread_id) = text(run, "providerThreadId") else {
        return Vec::new();
    };
    if run.contains_key("restartContinuationOfRunId") {
        return Vec::new();
    }
    let same_thread: Vec<&Record> = runs
        .iter()
        .filter(|candidate| text(candidate, "providerThreadId") == Some(provider_thread_id))
        .collect();
    let sources: Vec<&Record> = same_thread
        .iter()
        .copied()
        .filter(|source| !work_of(source).is_empty() && ran_after(run, source))
        .collect();
    // Threads whose server never restarted carry no notes.
    if sources.is_empty() {
        return Vec::new();
    }
    let compactions = compactions();
    let compaction = |candidate: &Record| {
        text(candidate, "userMessageId").is_some_and(|id| compactions.contains(id))
    };
    if compaction(run) {
        return Vec::new();
    }
    let delivered: Vec<&Value> = provider_turns
        .iter()
        .filter(|turn| {
            text(turn, "providerThreadId") == Some(provider_thread_id)
                && status(turn) == "completed"
        })
        .map(|turn| field(turn, "runAttemptId"))
        .collect();
    // Earlier attempts may already have delivered the note; a steer's replacement must not
    // repeat it.
    if attempts.iter().any(|attempt| {
        field(attempt, "runId") == field(run, "id")
            && field(attempt, "id") != field(run, "activeAttemptId")
            && delivered.contains(&field(attempt, "id"))
    }) {
        return Vec::new();
    }
    let delivered_runs: Vec<&Value> = attempts
        .iter()
        .filter(|attempt| delivered.contains(&field(attempt, "id")))
        .map(|attempt| field(attempt, "runId"))
        .collect();
    let lookup = Lookup::new(runs, provider_turns, attempts);
    let mut latest_prompted: Option<&Record> = None;
    for candidate in &same_thread {
        if field(candidate, "id") != field(run, "id")
            && !field(candidate, "activeAttemptId").is_null()
            && status(candidate) != "rolled_back"
            && (delivered.contains(&field(candidate, "activeAttemptId"))
                || delivered_runs.contains(&field(candidate, "id")))
            && !compaction(candidate)
            && (!candidate.contains_key("restartContinuationOfRunId")
                || lookup.is_note_continuation(candidate))
            && latest_prompted.is_none_or(|latest| ran_after(candidate, latest))
        {
            latest_prompted = Some(candidate);
        }
    }
    sources
        .into_iter()
        .filter(|source| latest_prompted.is_none_or(|latest| !ran_after(latest, source)))
        .fold(Vec::new(), |work, source| merge(&work, &work_of(source)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(value: Value) -> Record {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn a_label_keeps_its_id_and_never_splits_an_emoji() {
        let long = format!("{}😀tail", "a".repeat(158));
        let label = compact_label(&json!(long), MAX_LABEL_LENGTH).unwrap();
        assert_eq!(label, format!("{}…", "a".repeat(158)));
        let item = record(json!({
            "id": "item-1",
            "type": "subagent",
            "origin": "provider_native",
            "title": "  Survey\n the   repository ",
            "nativeItemRef": { "driver": "claudeAgent", "nativeId": "agent-1" },
        }));
        let work = cancelled_turn_item_work(&item, None).unwrap();
        assert_eq!(
            work["label"],
            "Survey the repository (id agent-1; resume it with SendMessage to 'agent-1')"
        );
    }

    #[test]
    fn a_roster_shell_is_not_awaited_unless_the_agent_waits_on_it() {
        let shell = cancelled_roster_task_work(&record(json!({
            "taskId": "b2u", "description": "cargo build", "kind": "command",
        })));
        assert_eq!(shell["label"], "cargo build (id b2u)");
        assert!(!is_awaited(&shell));
        let awaited = cancelled_roster_task_work(&record(json!({
            "taskId": "b2u", "kind": "command", "awaited": true,
        })));
        assert!(is_awaited(&awaited));
    }

    #[test]
    fn the_next_turn_carries_the_note_until_a_turn_completes() {
        let cut = record(json!({
            "id": "r1", "ordinal": 1, "status": "cancelled", "providerThreadId": "pt",
            "activeAttemptId": "a1", "userMessageId": "m1", "startedAt": "2026-12-01T00:00:00.000Z",
            "completedAt": "2026-12-01T00:01:00.000Z",
            "restartCancelledBackgroundWork": [{ "kind": "subagent", "label": "Survey", "id": "i1" }],
        }));
        let next = record(json!({
            "id": "r2", "ordinal": 2, "status": "starting", "providerThreadId": "pt",
            "activeAttemptId": "a2", "userMessageId": "m2", "startedAt": null, "completedAt": null,
        }));
        let attempts = vec![
            record(json!({ "id": "a1", "runId": "r1" })),
            record(json!({ "id": "a2", "runId": "r2" })),
        ];
        let runs = vec![cut.clone(), next.clone()];
        let turns = vec![record(
            json!({ "providerThreadId": "pt", "runAttemptId": "a1", "status": "cancelled" }),
        )];
        let work = pending(&runs, &turns, &attempts, &next, &mut HashSet::new);
        assert_eq!(work.len(), 1);
        let mut told = next.clone();
        told["status"] = json!("completed");
        told["completedAt"] = json!("2026-12-01T00:02:00.000Z");
        let third = record(json!({
            "id": "r3", "ordinal": 3, "status": "starting", "providerThreadId": "pt",
            "activeAttemptId": "a3", "userMessageId": "m3",
        }));
        let runs = vec![cut, told, third.clone()];
        let mut turns = turns;
        turns.push(record(
            json!({ "providerThreadId": "pt", "runAttemptId": "a2", "status": "completed" }),
        ));
        assert!(pending(&runs, &turns, &attempts, &third, &mut HashSet::new).is_empty());
    }
}
