//! What a starting run carries of the history its provider thread lacks, ported from
//! `ProviderTurnStartService`: the fresh native session a run moves to and the records it starts
//! with (`prepareRecoveryHandoff`, `recoveryRecords`), the handoffs it delivers
//! (`isPendingForRun`, `deliveredItemIds`) and what earlier runs that never reached the provider
//! said (`prepareRetryHandoff`).
//!
//! `tern-server-threads`' `turns::handoff` reads the runs, items, handoffs, provider turns and
//! attempts, asks the session for the fresh native thread and writes the records.

use std::collections::HashSet;

use serde_json::{Map, Value, json};

use crate::turns::commands::is_slash_command_message;
use crate::turns::domain::Domain;
use crate::turns::schemas::ordered;
use crate::turns::side_chat::is_context_handoff;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(record: &Record) -> i64 {
    record["ordinal"].as_i64().unwrap_or(0)
}

/// Why the turn is moving to a fresh native session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryReason {
    NativeSessionLacksKeptTurns,
    ResumeFailed {
        /// The session was just opened without `initialNativeThreadId` because the stored
        /// provider thread was already marked `"error"`, so its active native session is already
        /// fresh and needs no forced replacement.
        opens_fresh_session: bool,
    },
}

impl RecoveryReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NativeSessionLacksKeptTurns => "native_session_lacks_kept_turns",
            Self::ResumeFailed { .. } => "resume_failed",
        }
    }

    pub fn force_new_native_thread(self) -> bool {
        match self {
            Self::NativeSessionLacksKeptTurns => true,
            Self::ResumeFailed {
                opens_fresh_session,
            } => !opens_fresh_session,
        }
    }
}

/// Why a recovery fails when the provider hands back the native thread it was asked to replace.
pub const RETURNED_EXISTING: &str = "the provider returned its existing session when asked for a fresh one, so the conversation context could not be moved to a new session";

/// Whether the provider thread is marked broken before the run moves on, so a retry does not
/// resume the abandoned native session. One already `"error"` stays as it is.
pub fn marks_broken(provider_thread: &Record) -> bool {
    text(provider_thread, "status") != Some("error")
}

/// The provider thread marked broken at `now`, on the session of `driver`.
pub fn broken(thread_id: &str, driver: &str, provider_thread: &Record, now: &str) -> Domain {
    let mut broken = provider_thread.clone();
    broken.insert("status".into(), json!("error"));
    broken.insert("updatedAt".into(), json!(now));
    Domain {
        kind: "provider-thread.updated",
        thread_id: thread_id.to_owned(),
        driver: Some(driver.to_owned()),
        provider_instance_id: text(provider_thread, "providerInstanceId").map(str::to_owned),
        occurred_at: now.to_owned(),
        payload: broken,
        ..Domain::default()
    }
}

/// What the session is asked for a fresh native thread (`ensureThread`): the thread, without its
/// title when it has none, the stored provider thread without its native thread, and
/// `forceNewNativeThread` when the reason needs a replacement.
pub struct FreshThread<'a> {
    pub thread_id: &'a str,
    pub title: &'a Value,
    pub model_selection: &'a Value,
    pub runtime_policy: &'a Value,
    pub provider_session_id: &'a str,
    pub provider_thread: &'a Record,
    pub reason: RecoveryReason,
}

impl FreshThread<'_> {
    pub fn input(&self) -> Value {
        let mut existing = self.provider_thread.clone();
        existing.insert("nativeThreadRef".into(), Value::Null);
        let mut input = json!({
            "threadId": self.thread_id,
            "title": self.title,
            "modelSelection": self.model_selection,
            "runtimePolicy": self.runtime_policy,
            "providerSessionId": self.provider_session_id,
            "existingProviderThread": existing,
        });
        if self.reason.force_new_native_thread() {
            input["forceNewNativeThread"] = json!(true);
        }
        if input["title"].is_null()
            && let Some(input) = input.as_object_mut()
        {
            input.shift_remove("title");
        }
        input
    }
}

/// Whether the replacement runs on the native thread it was asked to replace ([`RETURNED_EXISTING`]).
pub fn returned_existing(replacement: &Record, provider_thread: &Record) -> bool {
    let native = |thread: &Record| {
        let reference = thread.get("nativeThreadRef")?;
        let native_id = reference.get("nativeId")?.as_str()?;
        let driver = reference
            .get("driver")
            .and_then(Value::as_str)
            .unwrap_or_default();
        Some((driver.to_owned(), native_id.to_owned()))
    };
    native(replacement).is_some() && native(replacement) == native(provider_thread)
}

/// The kept history a recovery hands over (`getTurnStartHistory`, less rolled back runs): items
/// without a run while no context boundary was set, and items of runs from the boundary to the
/// one before `run_ordinal`. Own mode refuses forked threads, so nothing is inherited.
pub fn kept_history(
    items: Vec<Record>,
    runs: &[Record],
    boundary: i64,
    run_ordinal: i64,
) -> Vec<Record> {
    items
        .into_iter()
        .filter(|item| match text(item, "runId") {
            None => boundary == 0,
            Some(run_id) => runs.iter().any(|run| {
                text(run, "id") == Some(run_id)
                    && ordinal(run) >= boundary
                    && ordinal(run) < run_ordinal
                    && text(run, "status") != Some("rolled_back")
            }),
        })
        .collect()
}

/// The run ordinals a recovery covers: from the boundary, the first run at least, to the run
/// before this one, never before where it starts.
pub fn covered(boundary: i64, run_ordinal: i64) -> (i64, i64) {
    let from = boundary.max(1);
    (from, (run_ordinal - 1).max(from))
}

/// What `recoveryRecords` reads: the run, its provider thread and instances, and the
/// `full_thread_summary` handoff prepared for it.
pub struct Recovered<'a> {
    pub thread_id: &'a str,
    pub run_id: &'a str,
    pub run: &'a Record,
    /// The run's root node id.
    pub node_id: &'a Value,
    pub provider_thread_id: &'a str,
    pub from_instance: &'a Value,
    pub run_instance: &'a Value,
    /// The thread's runs, to find the selection the provider thread last started with.
    pub runs: &'a [Record],
    pub handoff: &'a Value,
    pub transfer_id: Value,
    /// The "Recovered context" item's id (`ids::run_signal_item` of the run and
    /// `resume-fallback-handoff`).
    pub item_id: &'a str,
    pub created_at: &'a str,
}

impl Recovered<'_> {
    /// `recoveryRecords`: the "Recovered context" item at the run's start, without its ordinal
    /// yet, and the handoff's resolved transfer.
    pub fn records(&self) -> (Record, Record) {
        let Self {
            thread_id,
            run_id,
            run,
            node_id,
            provider_thread_id,
            from_instance,
            run_instance,
            runs,
            handoff,
            transfer_id,
            item_id,
            created_at,
        } = self;
        let run_ordinal = ordinal(run);
        let previous = runs.iter().rfind(|run| {
            text(run, "providerThreadId") == Some(*provider_thread_id)
                && ordinal(run) < run_ordinal
                && !run.get("startedAt").is_none_or(Value::is_null)
        });
        let item = ordered(&[
            ("id", json!(item_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", (*node_id).clone()),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            ("ordinal", Value::Null),
            ("status", json!("completed")),
            ("title", json!("Recovered context")),
            ("startedAt", json!(created_at)),
            ("completedAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("type", json!("handoff")),
            ("contextHandoffId", handoff["id"].clone()),
            (
                "fromProviderThreadIds",
                handoff["fromProviderThreadIds"].clone(),
            ),
            ("toProviderThreadId", handoff["toProviderThreadId"].clone()),
            ("fromProviderInstanceIds", json!([from_instance])),
            ("toProviderInstanceId", (*run_instance).clone()),
            (
                "fromModelSelections",
                json!(
                    previous
                        .map(|run| run["modelSelection"].clone())
                        .into_iter()
                        .collect::<Vec<_>>()
                ),
            ),
            ("toModel", run["modelSelection"]["model"].clone()),
            ("strategy", handoff["strategy"].clone()),
            ("summary", handoff["summaryText"].clone()),
        ]);
        let transfer = ordered(&[
            ("id", transfer_id.clone()),
            ("type", json!("provider_handoff")),
            ("sourceThreadId", json!(thread_id)),
            ("targetThreadId", json!(thread_id)),
            ("sourcePoint", json!({ "threadId": thread_id })),
            ("basePoint", Value::Null),
            ("sourceProviderInstanceId", (*from_instance).clone()),
            ("targetProviderInstanceId", (*run_instance).clone()),
            ("targetRunId", json!(run_id)),
            ("status", json!("resolved_portable")),
            (
                "resolution",
                json!({ "strategy": "portable_context", "contextHandoffId": handoff["id"] }),
            ),
            ("createdBy", json!("system")),
            ("error", Value::Null),
            ("createdAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("consumedAt", Value::Null),
        ]);
        (item, transfer)
    }
}

/// The events that record a recovery: its handoff, then the transfer that resolved to it. The
/// "Recovered context" item waits for the running transition.
pub fn recovery_events(recovered: &Recovered<'_>, transfer: Record) -> [Domain; 2] {
    let event = |kind: &'static str, payload: Record| Domain {
        kind,
        thread_id: recovered.thread_id.to_owned(),
        run_id: Some(recovered.run_id.to_owned()),
        provider_instance_id: recovered.run_instance.as_str().map(str::to_owned),
        occurred_at: recovered.created_at.to_owned(),
        payload,
        ..Domain::default()
    };
    [
        event(
            "context-handoff.updated",
            recovered.handoff.as_object().cloned().unwrap_or_default(),
        ),
        event("context-transfer.updated", transfer),
    ]
}

/// A handoff's record as its delivery is written (`persistHandoff`), at `updated_at`.
pub fn delivery_event(thread_id: &str, run: &Record, handoff: &Value, updated_at: &str) -> Domain {
    let mut payload = handoff.as_object().cloned().unwrap_or_default();
    payload.insert("updatedAt".into(), json!(updated_at));
    Domain {
        kind: "context-handoff.updated",
        thread_id: thread_id.to_owned(),
        run_id: text(run, "id").map(str::to_owned),
        provider_instance_id: text(run, "providerInstanceId").map(str::to_owned),
        occurred_at: updated_at.to_owned(),
        payload,
        ..Domain::default()
    }
}

/// Whether a handoff may ride ahead of a side chat's prompt (`carriedSideChatHandoffs`): its
/// context, until a provider turn accepts it.
pub fn carries_side_chat(handoff: &Record) -> bool {
    is_context_handoff(handoff) && !handoff.contains_key("delivery")
}

/// Whether a run may deliver a handoff as history: any but the context of the side chat it runs
/// in (`side_chat`), which rides ahead of the prompt instead.
pub fn delivers(handoff: &Record, side_chat: bool) -> bool {
    !(side_chat && is_context_handoff(handoff))
}

/// How a handoff stands for a starting run before its source run is read (`isPendingForRun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reach<'a> {
    /// A ready handoff for this run.
    Taken,
    /// Not ready, for no run, or on another provider thread.
    Passed,
    /// A ready handoff for an earlier run on the run's provider thread (on any with
    /// `any_provider_thread`): pending when that run ended before taking it or ran a slash
    /// command ([`source_pending`]).
    Source(&'a str),
}

/// Where a handoff stands for `run` before the source run is read.
pub fn reach<'a>(handoff: &'a Record, run: &Record, any_provider_thread: bool) -> Reach<'a> {
    if text(handoff, "status") != Some("ready") {
        return Reach::Passed;
    }
    let target = text(handoff, "targetRunId");
    if target == text(run, "id") {
        return Reach::Taken;
    }
    let Some(target) = target else {
        return Reach::Passed;
    };
    if !any_provider_thread && text(handoff, "toProviderThreadId") != text(run, "providerThreadId")
    {
        return Reach::Passed;
    }
    Reach::Source(target)
}

/// The provider threads a handoff came from (`fromProviderThreadIds`).
pub fn sources(handoff: &Record) -> Vec<&str> {
    handoff
        .get("fromProviderThreadIds")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect()
}

/// Whether a ready handoff for an earlier run is pending, from that run's status, its message's
/// text and whether each of [`sources`] is still on the thread: the run ended before taking it,
/// unless it was delivered and its sources are all kept, or the run was a slash command, which
/// defers history to the next turn.
pub fn source_pending(
    handoff: &Record,
    status: Option<&str>,
    source_text: Option<&str>,
    sources_kept: &[bool],
) -> bool {
    let deferred = status == Some("completed")
        && !handoff.contains_key("delivery")
        && source_text.is_some_and(is_slash_command_message);
    let ended = matches!(status, Some("failed" | "interrupted" | "cancelled"));
    let settled = matches!(
        handoff
            .get("delivery")
            .and_then(|delivery| delivery["status"].as_str()),
        Some("injected" | "inline")
    );
    let kept = !sources_kept.is_empty() && sources_kept.iter().all(|kept| *kept);
    (ended && !(settled && kept)) || deferred
}

/// The items earlier deliveries already gave the native thread (`deliveredItemIds`): those of
/// handoffs to this provider thread delivered on its native thread and no longer `pending`.
pub fn delivered_item_ids(handoffs: &[Record], provider_thread: &Record) -> Vec<Value> {
    let native_id = provider_thread
        .get("nativeThreadRef")
        .and_then(|reference| reference["nativeId"].as_str());
    handoffs
        .iter()
        .filter(|handoff| {
            let delivery = handoff.get("delivery");
            text(handoff, "toProviderThreadId") == text(provider_thread, "id")
                && delivery
                    .and_then(|delivery| delivery["nativeThreadId"].as_str())
                    .is_some_and(|id| Some(id) == native_id)
                && delivery.and_then(|delivery| delivery["status"].as_str()) != Some("pending")
        })
        .flat_map(|handoff| {
            handoff["delivery"]["itemIds"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

/// What a run hands its provider thread of earlier runs that never reached it
/// (`prepareRetryHandoff`): the items of runs that failed, were interrupted, or were cancelled
/// with their prompt dropped, before the provider took them, less what handoffs already gave the
/// native thread; and the images of their prompts after the last one the provider took.
pub struct Missed {
    pub items: Vec<Value>,
    pub from: i64,
    pub to: i64,
    pub runs: Vec<Value>,
    pub attachments: Vec<Value>,
}

impl Missed {
    /// Whether the earlier runs left nothing to hand over.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty() && self.attachments.is_empty()
    }
}

/// The attempts the provider took and those whose prompt it dropped, from the thread's
/// provider turns.
#[derive(Debug, Default)]
pub struct Attempts {
    pub delivered: HashSet<String>,
    pub dropped: HashSet<String>,
}

impl Attempts {
    pub fn of(turns: &[Record]) -> Self {
        let mut attempts = Self::default();
        for turn in turns {
            let Some(attempt) = text(turn, "runAttemptId") else {
                continue;
            };
            if turn.get("promptDropped") == Some(&Value::Bool(true)) {
                attempts.dropped.insert(attempt.to_owned());
            } else {
                attempts.delivered.insert(attempt.to_owned());
            }
        }
        attempts
    }
}

/// The earlier runs on the provider thread that never reached it: failed or interrupted, or
/// cancelled with their prompt dropped, and never taken.
pub fn missed_runs<'a>(
    runs: &'a [Record],
    run_ordinal: i64,
    provider_thread_id: Option<&str>,
    attempts: &Attempts,
) -> Vec<&'a Record> {
    runs.iter()
        .filter(|source| {
            let attempt = text(source, "activeAttemptId").unwrap_or_default();
            ordinal(source) < run_ordinal
                && text(source, "providerThreadId") == provider_thread_id
                && (matches!(text(source, "status"), Some("failed" | "interrupted"))
                    || (text(source, "status") == Some("cancelled")
                        && attempts.dropped.contains(attempt)))
                && !attempts.delivered.contains(attempt)
        })
        .collect()
}

/// The items handoffs to the provider thread already gave its native thread, delivered or
/// omitted, by deliveries no longer `pending`.
pub fn covered_items(
    handoffs: &[Record],
    provider_thread_id: Option<&str>,
    native_id: Option<&str>,
) -> HashSet<String> {
    let mut covered = HashSet::new();
    for handoff in handoffs {
        let delivery = handoff.get("delivery").unwrap_or(&Value::Null);
        if text(handoff, "toProviderThreadId") == provider_thread_id
            && delivery["nativeThreadId"].as_str() == native_id
            && delivery.is_object()
            && delivery["status"] != "pending"
        {
            for key in ["itemIds", "omittedItemIds"] {
                for id in delivery[key].as_array().into_iter().flatten() {
                    if let Some(id) = id.as_str() {
                        covered.insert(id.to_owned());
                    }
                }
            }
        }
    }
    covered
}

/// The history items of the missed runs.
pub fn missed_history(items: Vec<Record>, missed_ids: &[&str]) -> Vec<Record> {
    items
        .into_iter()
        .filter(|item| text(item, "runId").is_some_and(|id| missed_ids.contains(&id)))
        .collect()
}

/// The run of an attempt the provider took on this provider thread, outside the missed runs,
/// whose prompt counts as the last one it took unless its message is a slash command.
pub fn prompted_run<'a>(
    attempt: &Record,
    attempts: &Attempts,
    provider_thread_id: Option<&str>,
    missed_ids: &[&str],
    runs: &'a [Record],
) -> Option<&'a Record> {
    let id = text(attempt, "runId").unwrap_or_default();
    if !text(attempt, "id").is_some_and(|id| attempts.delivered.contains(id))
        || text(attempt, "providerThreadId") != provider_thread_id
        || missed_ids.contains(&id)
    {
        return None;
    }
    runs.iter().find(|source| text(source, "id") == Some(id))
}

/// The first and last missed run's ordinals.
pub fn span(missed_runs: &[&Record]) -> (i64, i64) {
    (
        missed_runs.first().map_or(0, |run| ordinal(run)),
        missed_runs.last().map_or(0, |run| ordinal(run)),
    )
}

/// What the missed runs hand over: their items less the `covered` ones, and the images of
/// their prompts after `last_prompt`, the ordinal of the last prompt the provider took.
pub fn missed(
    history: Vec<Record>,
    covered: &HashSet<String>,
    (from, to): (i64, i64),
    runs: Vec<Record>,
    last_prompt: i64,
) -> Missed {
    let ordinal_of = |run_id: &str| {
        runs.iter()
            .find(|source| text(source, "id") == Some(run_id))
            .and_then(|source| source["ordinal"].as_i64())
            .unwrap_or(0)
    };
    let attachments = history
        .iter()
        .filter(|item| {
            text(item, "type") == Some("user_message")
                && text(item, "runId").is_some_and(|id| ordinal_of(id) > last_prompt)
        })
        .flat_map(|item| item["attachments"].as_array().cloned().unwrap_or_default())
        .collect();
    let items = history
        .into_iter()
        .filter(|item| !text(item, "id").is_some_and(|id| covered.contains(id)))
        .map(Value::Object)
        .collect();
    Missed {
        items,
        from,
        to,
        runs: runs.into_iter().map(Value::Object).collect(),
        attachments,
    }
}
