//! Forks: `thread.fork` (`dispatchThreadFork` and `ThreadForkService.plan`), which makes a thread
//! that carries another thread's conversation up to one of its runs, and a pending `fork`
//! transfer the forked thread's first message resolves.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::rollback::{provider_turn_for_run, record, records};
use super::schemas::ordered;
use crate::threads::command::Fork;
use crate::threads::decide::{Event, Plan, Refusal, not_applied};
use crate::threads::thread::{self, Thread, iso};

type Record = Map<String, Value>;
type Decided = Result<Plan, Refusal>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal_of(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `isForkableSourceRunStatus`: a run the provider finished, or one that never will.
pub fn is_forkable(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("completed" | "waiting" | "failed" | "interrupted" | "cancelled")
    )
}

/// `forkableSourceRunStatusError`.
fn unforkable(run: &Record) -> String {
    format!(
        "Fork source run {} is {}; in-progress and rolled-back runs cannot be forked.",
        text(run, "id").unwrap_or_default(),
        text(run, "status").unwrap_or_default()
    )
}

/// `runForSourcePoint`.
fn run_for_point(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Record],
    point: &Value,
) -> rusqlite::Result<Option<Record>> {
    let run = |id: &str| runs.iter().find(|run| text(run, "id") == Some(id)).cloned();
    Ok(match point["type"].as_str() {
        // `latestStableRun`.
        Some("latest_stable") => runs
            .iter()
            .filter(|run| {
                text(run, "status") == Some("completed")
                    && run.get("checkpointId").is_some_and(|id| !id.is_null())
            })
            .max_by_key(|run| ordinal_of(run))
            .cloned(),
        Some("run") => point["runId"].as_str().and_then(run),
        Some("checkpoint") => {
            let checkpoint = record(
                transaction,
                "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
                 WHERE thread_id = ?1 AND checkpoint_id = ?2",
                [
                    thread_id,
                    point["checkpointId"].as_str().unwrap_or_default(),
                ],
            )?;
            checkpoint
                .as_ref()
                .and_then(|checkpoint| text(checkpoint, "runId"))
                .and_then(run)
        }
        _ => None,
    })
}

/// `orchestrationV2WorktreePending`, or the source's workspace still held while its launch
/// prepares a worktree (`WorktreeSetupTracker.workspaceIsHeld`): own mode holds it as long as
/// that launch's run waits in `preparing`.
fn workspace_pending(source: &thread::Thread, runs: &[Record]) -> bool {
    let worktree = |run: &Record| run["workspacePreparation"]["type"] == "worktree";
    let held = runs
        .iter()
        .any(|run| text(run, "status") == Some("preparing") && worktree(run));
    let pending = source.get("worktreePath").is_none_or(Value::is_null)
        && crate::threads::control::latest_executed(runs).is_some_and(|latest| {
            matches!(
                text(latest, "status"),
                Some("preparing" | "failed" | "interrupted")
            ) && latest.get("startedAt").is_none_or(Value::is_null)
                && worktree(latest)
        });
    pending || held
}

/// `dispatchThreadFork`: the new thread and its pending transfer.
pub fn dispatch(
    transaction: &Transaction<'_>,
    command_id: &str,
    target_thread_id: &str,
    fork: &Fork,
    now: i64,
) -> rusqlite::Result<Decided> {
    let source_id = fork.source_thread_id.as_str();
    let source = match thread::read(transaction, source_id)? {
        None => {
            return Ok(Err(Refusal::Caused {
                name: "OrchestratorProjectionError",
                message: format!("Failed to load orchestration projection for thread {source_id}."),
                cause: json!({
                    "name": "ProjectionStoreThreadNotFoundError",
                    "message": format!("No orchestration projection exists for thread {source_id}."),
                }),
            }));
        }
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
        Some(Ok(source)) => source,
    };
    if source.has("deletedAt") {
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {source_id} was deleted."
        ))));
    }
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [source_id],
    )?;
    // A side chat shares its source's worktree, so it waits until that worktree is set up.
    if fork.side_chat && workspace_pending(&source, &runs) {
        let status = if source.get("worktreePath").is_none_or(Value::is_null) {
            "has no worktree yet"
        } else {
            "is still preparing its worktree"
        };
        return Ok(Err(Refusal::Dispatch(format!(
            "Thread {source_id} {status}. Start the side chat once its worktree is set up."
        ))));
    }
    // Tombstones reserve their ids too.
    let exists = transaction
        .prepare_cached("SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1")?
        .query_row([target_thread_id], |_| Ok(()))
        .optional()?
        .is_some();
    if exists {
        return Ok(Err(Refusal::Failed {
            name: "OrchestratorThreadAlreadyExistsError",
            message: format!("Thread {target_thread_id} already exists. Use a new thread id."),
        }));
    }
    if source
        .text("historyOrigin")
        .is_some_and(|origin| origin != "v1_import")
    {
        return Ok(Err(not_applied(
            "forking a thread imported from a provider's session",
            "not ported",
        )));
    }
    let point_type = fork.source_point["type"].as_str().unwrap_or_default();
    let source_run = run_for_point(transaction, source_id, &runs, &fork.source_point)?;
    // A side chat may open during its parent's first turn; it starts from a digest instead.
    if source_run.is_none() && !(fork.side_chat && point_type == "latest_stable") {
        return Ok(Err(Refusal::Dispatch(format!(
            "No stable source run was found for fork source {point_type}."
        ))));
    }
    if let Some(source_run) = &source_run
        && !is_forkable(text(source_run, "status"))
    {
        return Ok(Err(Refusal::Dispatch(unforkable(source_run))));
    }
    // `ThreadForkService.plan`: a task a linked environment delegated here is a subagent too.
    let lineage = source.get("lineage").cloned().unwrap_or(Value::Null);
    if fork.side_chat
        && (lineage["sideChat"] == true
            || lineage["relationshipToParent"] == "subagent"
            || source.has("delegatedFrom"))
    {
        let cause = if lineage["sideChat"] == true {
            "A side chat cannot start another side chat."
        } else {
            "A subagent cannot start a side chat."
        };
        return Ok(Err(Refusal::Caused {
            name: "OrchestratorDispatchError",
            message: format!(
                "Failed to dispatch orchestration command thread.fork ({command_id})."
            ),
            cause: json!({
                "name": "ThreadForkPlanError",
                "message": "",
                "cause": cause,
            }),
        }));
    }
    let source_provider_thread = match source_run
        .as_ref()
        .and_then(|run| text(run, "providerThreadId"))
    {
        None => None,
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1",
            [id],
        )?,
    };
    let strong = source_provider_thread
        .as_ref()
        .is_some_and(|thread| thread["nativeThreadRef"]["strength"] == "strong");
    let token_usage = match &source_run {
        Some(run) if strong && matches!(text(run, "status"), Some("completed" | "waiting")) => {
            provider_turn_for_run(transaction, source_id, run)?
                .and_then(|turn| turn.get("tokenUsage").cloned())
                .filter(|usage| !usage.is_null())
        }
        _ => None,
    };
    let source_point = match &source_run {
        Some(run) => super::switch::source_point(transaction, source_id, run)?,
        None => json!({ "threadId": source_id }),
    };
    let now = iso(now);
    let transfer_id = super::ids::context_transfer("fork", source_id, target_thread_id);

    // `ThreadForkService.plan`: the source thread, less what stays with it.
    let mut target = source.0.clone();
    for key in ["delegatedFrom", "workflowRun"] {
        target.shift_remove(key);
    }
    let mut undefined = Vec::new();
    match target.get("pullRequests").and_then(Value::as_array) {
        Some(links) => {
            let links = links
                .iter()
                .map(|link| {
                    let mut link = link.as_object().cloned().unwrap_or_default();
                    link.shift_remove("watch");
                    Value::Object(link)
                })
                .collect();
            target.insert("pullRequests".into(), Value::Array(links));
        }
        None => {
            target.shift_remove("pullRequests");
            undefined.push("pullRequests");
        }
    }
    let title = fork
        .title
        .clone()
        .unwrap_or_else(|| format!("{} fork", source.text("title").unwrap_or_default()));
    let root = source
        .get("lineage")
        .map_or(Value::Null, |lineage| lineage["rootThreadId"].clone());
    for (key, value) in [
        ("createdBy", json!(fork.created_by)),
        ("creationSource", json!(fork.creation_source)),
        ("id", json!(target_thread_id)),
        ("title", json!(title)),
        ("titleRegeneration", Value::Null),
        ("titleRenamed", json!(false)),
        ("activeProviderThreadId", Value::Null),
        ("lineage", {
            let mut lineage = json!({
                "parentThreadId": source_id,
                "relationshipToParent": "fork",
                "rootThreadId": root,
            });
            if fork.side_chat {
                lineage["sideChat"] = json!(true);
            }
            lineage
        }),
        (
            "forkedFrom",
            match &source_run {
                Some(run) => json!({ "type": "run", "threadId": source_id, "runId": run["id"] }),
                None => Value::Null,
            },
        ),
        ("createdAt", json!(now)),
        ("updatedAt", json!(now)),
        ("archivedAt", Value::Null),
        ("settledOverride", Value::Null),
        ("settledAt", Value::Null),
        ("snoozedUntil", Value::Null),
        ("snoozedAt", Value::Null),
        ("lastSnoozeWakeAt", Value::Null),
        ("pinnedAt", Value::Null),
        ("pinOrderKey", Value::Null),
        ("activeOrderKey", Value::Null),
        ("autoSettleDisabledAt", Value::Null),
        ("guestShare", Value::Null),
        ("lastVisitedAt", Value::Null),
        ("opens", Value::Null),
        ("deletedAt", Value::Null),
    ] {
        target.insert(key.into(), value);
    }
    let Ok(payload) = Thread(target).encode() else {
        return Ok(Err(not_applied(
            "a thread Rust cannot write exactly",
            "not ported",
        )));
    };
    let source_instance = source_run
        .as_ref()
        .and_then(|run| run.get("providerInstanceId"))
        .filter(|id| !id.is_null())
        .cloned()
        .or_else(|| source.get("providerInstanceId").cloned())
        .unwrap_or(Value::Null);
    let mut transfer = vec![
        ("id", json!(transfer_id)),
        ("type", json!("fork")),
        ("sourceThreadId", json!(source_id)),
        ("targetThreadId", json!(target_thread_id)),
        ("sourcePoint", source_point),
        ("basePoint", Value::Null),
        ("sourceProviderInstanceId", source_instance.clone()),
    ];
    if let Some(usage) = token_usage {
        transfer.push(("sourceTokenUsage", usage));
    }
    transfer.extend([
        ("targetProviderInstanceId", Value::Null),
        ("targetRunId", Value::Null),
        ("status", json!("pending")),
        ("resolution", Value::Null),
        ("createdBy", json!(fork.created_by)),
        (
            "error",
            if strong {
                Value::Null
            } else {
                json!("Source provider thread does not expose a strong native thread ref.")
            },
        ),
        ("createdAt", json!(now)),
        ("updatedAt", json!(now)),
        ("consumedAt", Value::Null),
    ]);
    let instance = payload
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Ok(Ok(Plan {
        events: vec![
            Event {
                kind: "thread.created",
                thread_id: target_thread_id.to_owned(),
                provider_instance_id: instance.clone(),
                occurred_at: now.clone(),
                thread: Some(payload.clone()),
                payload,
                undefined,
                ..Event::default()
            },
            Event {
                kind: "context-transfer.created",
                thread_id: target_thread_id.to_owned(),
                provider_instance_id: source_instance.as_str().map(str::to_owned).or(instance),
                occurred_at: now,
                payload: ordered(&transfer),
                ..Event::default()
            },
        ],
        ..Plan::default()
    }))
}

/// `pendingForkTransferForThread`: the fork transfer the thread's first message resolves.
/// `forkTransferSupersededEvent`'s payload: a fresh session dropped the fork's context.
pub fn superseded(transfer: &Record, now: &str) -> Record {
    let mut payload = transfer.clone();
    payload.insert("status".into(), json!("superseded"));
    payload.insert("error".into(), json!("Superseded by a fresh session."));
    payload.insert("updatedAt".into(), json!(now));
    payload
}

pub fn pending_transfer(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_transfers \
         WHERE target_thread_id = ?1 AND type = 'fork' AND status = 'pending' \
         ORDER BY rowid ASC LIMIT 1",
        [thread_id],
    )
}

/// The source run a pending fork resolves from, and the provider thread it ran on.
pub struct Source {
    pub run: Record,
    pub provider_thread: Record,
    pub runs: Vec<Record>,
}

/// The source of a pending fork, `Err` with upstream's answer when it does not resolve.
pub fn source(
    transaction: &Transaction<'_>,
    transfer: &Record,
) -> rusqlite::Result<Result<Source, String>> {
    let id = text(transfer, "id").unwrap_or_default();
    let unresolvable =
        || format!("Pending fork transfer {id} has no resolvable source provider thread.");
    let source_id = text(transfer, "sourceThreadId").unwrap_or_default();
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [source_id],
    )?;
    let run_id = transfer
        .get("sourcePoint")
        .and_then(|point| point.get("runId"))
        .and_then(Value::as_str);
    let Some(run) = run_id.and_then(|id| runs.iter().find(|run| text(run, "id") == Some(id)))
    else {
        return Ok(Err(unresolvable()));
    };
    let provider_thread = match text(run, "providerThreadId") {
        None => None,
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND provider_thread_id = ?2",
            [source_id, id],
        )?,
    };
    let Some(provider_thread) = provider_thread else {
        return Ok(Err(unresolvable()));
    };
    if transfer
        .get("sourceProviderInstanceId")
        .is_none_or(Value::is_null)
    {
        return Ok(Err(format!(
            "Pending fork transfer {id} has no source provider."
        )));
    }
    Ok(Ok(Source {
        run: run.clone(),
        provider_thread,
        runs,
    }))
}

/// `contextBoundaryOrdinal` over some of a thread's runs.
fn boundary_of(
    transaction: &Transaction<'_>,
    thread_id: &str,
    runs: &[Record],
) -> rusqlite::Result<i64> {
    let mut boundary = 0;
    for run in runs {
        let status = text(run, "status");
        let cancelled_before_start = status == Some("cancelled")
            && run.get("startedAt").is_none_or(Value::is_null)
            && !run.contains_key("restartContinuationOfRunId");
        if run.get("freshContext") == Some(&Value::Bool(true))
            && status != Some("queued")
            && !cancelled_before_start
            && ordinal_of(run) > boundary
            && !super::boundary::is_scheduled_fresh_run(transaction, thread_id, run)?
        {
            boundary = ordinal_of(run);
        }
    }
    Ok(boundary)
}

/// `readOwnHistoryItems`: the visible items of `source_id`'s runs through `through`, that the
/// fork `fork_id` inherited, since the source's latest fresh context; and whether one cut it. A
/// side chat inherits no rows, so it reads every run through `through` as it stands.
fn own_history_items(
    transaction: &Transaction<'_>,
    source_id: &str,
    through: i64,
    fork_id: &str,
    side_chat: bool,
) -> rusqlite::Result<(Vec<Record>, bool)> {
    let source = thread::read(transaction, source_id)?.and_then(Result::ok);
    let imported = source
        .as_ref()
        .is_some_and(|source| source.text("historyOrigin") == Some("v1_import"));
    let inherited: Option<std::collections::HashSet<String>> = if side_chat {
        None
    } else {
        Some(
            serde_json::from_str(&crate::reads::fork_source_run_ids(transaction, fork_id)?)
                .unwrap_or_default(),
        )
    };
    let runs: Vec<Record> = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [source_id],
    )?
    .into_iter()
    .filter(|run| {
        ordinal_of(run) <= through
            && inherited
                .as_ref()
                .is_none_or(|inherited| text(run, "id").is_some_and(|id| inherited.contains(id)))
    })
    .map(|mut run| {
        if inherited.is_some() && text(&run, "status") == Some("rolled_back") {
            let status = if run.get("startedAt").is_none_or(Value::is_null) {
                "cancelled"
            } else {
                "completed"
            };
            run.insert("status".into(), json!(status));
        }
        run
    })
    .collect();
    let attempts = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 \
         ORDER BY run_id ASC, attempt_ordinal ASC",
        [source_id],
    )?;
    let run_ids: Vec<&str> = runs.iter().filter_map(|run| text(run, "id")).collect();
    let items = run_items(transaction, source_id, &run_ids, imported)?;
    // `turnItemsSinceContextBoundary`.
    let boundary = boundary_of(transaction, source_id, &runs)?;
    let items: Vec<Record> = if boundary == 0 {
        items
    } else {
        let kept: std::collections::HashSet<&str> = runs
            .iter()
            .filter(|run| ordinal_of(run) >= boundary)
            .filter_map(|run| text(run, "id"))
            .collect();
        items
            .into_iter()
            .filter(|item| text(item, "runId").is_some_and(|run| kept.contains(run)))
            .collect()
    };
    Ok((visible_items(&runs, &attempts, items), boundary > 0))
}

/// `getThreadRecords(thread, ["turnItems"], { turnItemRunIds })`: the items of the runs named,
/// and of none when `imported` (an imported transcript's).
pub(super) fn run_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ids: &[&str],
    imported: bool,
) -> rusqlite::Result<Vec<Record>> {
    records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND (run_id IN (SELECT value FROM json_each(?2)) OR (?3 AND run_id IS NULL)) \
         ORDER BY ordinal ASC, turn_item_id ASC",
        rusqlite::params![thread_id, json!(run_ids).to_string(), imported],
    )
}

/// `visibleConversationItems`: the items of `runs` that are part of the conversation.
pub(super) fn visible_items(
    runs: &[Record],
    attempts: &[Record],
    items: Vec<Record>,
) -> Vec<Record> {
    use crate::reads::visibility::{self, Visibility};
    fn item_of(item: &Record) -> visibility::Item<'_> {
        visibility::Item {
            kind: text(item, "type").unwrap_or_default(),
            run_id: text(item, "runId"),
            node_id: text(item, "nodeId"),
            input_intent: text(item, "inputIntent"),
        }
    }
    let visible = Visibility::new(
        runs.iter().map(|run| visibility::Run {
            id: text(run, "id").unwrap_or_default(),
            status: text(run, "status").unwrap_or_default(),
            started: run.get("startedAt").is_some_and(|at| !at.is_null()),
        }),
        attempts.iter().map(|attempt| visibility::Attempt {
            run_id: text(attempt, "runId").unwrap_or_default(),
            root_node_id: text(attempt, "rootNodeId").unwrap_or_default(),
            status: text(attempt, "status").unwrap_or_default(),
        }),
        items.iter().map(item_of),
    );
    items
        .into_iter()
        .filter(|item| visible.is_visible(item_of(item)))
        .collect()
}

/// `readForkHistoryItems`: what a portable fork of `source_id` through `through` carries, the
/// history the source inherited from its own fork ancestors first.
fn fork_history_items(
    transaction: &Transaction<'_>,
    source_id: &str,
    through: i64,
    fork_id: &str,
    side_chat: bool,
) -> rusqlite::Result<Vec<Record>> {
    let (own, cleared) = own_history_items(transaction, source_id, through, fork_id, side_chat)?;
    if cleared {
        return Ok(own);
    }
    let mut all = inherited_items(transaction, source_id)?;
    all.extend(own);
    Ok(all)
}

/// `readInheritedHandoffItems`: the history `thread_id` shows from its fork ancestors, oldest
/// first. Side chats inherit no rows.
pub(super) fn inherited_items(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    let mut segments = Vec::new();
    let mut seen = std::collections::HashSet::from([thread_id.to_owned()]);
    let mut current = thread_id.to_owned();
    loop {
        let Some(Ok(thread)) = thread::read(transaction, &current)? else {
            break;
        };
        let Some(forked) = thread.get("forkedFrom").filter(|forked| {
            forked["type"] == "run"
                && thread
                    .get("lineage")
                    .is_none_or(|lineage| lineage["sideChat"] != true)
        }) else {
            break;
        };
        let (Some(parent), Some(run_id)) = (forked["threadId"].as_str(), forked["runId"].as_str())
        else {
            break;
        };
        if !seen.insert(parent.to_owned()) {
            break;
        }
        let Some(fork_run) = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND run_id = ?2",
            [parent, run_id],
        )?
        else {
            break;
        };
        let (items, cleared) =
            own_history_items(transaction, parent, ordinal_of(&fork_run), &current, false)?;
        segments.push(items);
        if cleared {
            break;
        }
        current = parent.to_owned();
    }
    segments.reverse();
    Ok(segments.into_iter().flatten().collect())
}

/// A fork's first message's handoff, prepared before the message is decided.
#[derive(Debug, Clone, PartialEq)]
pub struct Prepared {
    /// The ordinal of the run it was prepared for.
    pub ordinal: i64,
    pub transfer_id: String,
    /// The provider thread it hands the conversation to.
    pub target: String,
    pub handoff: Value,
    /// The provider forks its own thread when the destination run starts.
    pub native: bool,
    pub native_available: bool,
}

/// What preparing reads.
struct Reading {
    transfer: Record,
    source: Source,
    instance: String,
    ordinal: i64,
    items: Vec<Record>,
    /// Later source runs still under way.
    source_busy: bool,
    native_turn_boundary: bool,
}

fn reading(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Option<Reading>> {
    let Some(transfer) = pending_transfer(transaction, thread_id)? else {
        return Ok(None);
    };
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let Some(instance) = thread
        .get("modelSelection")
        .and_then(|selection| selection["instanceId"].as_str())
        .map(str::to_owned)
    else {
        return Ok(None);
    };
    let Ok(source) = source(transaction, &transfer)? else {
        return Ok(None);
    };
    let source_id = text(&transfer, "sourceThreadId").unwrap_or_default();
    let ordinal = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
        [thread_id],
    )?
    .iter()
    .map(ordinal_of)
    .max()
    .unwrap_or(0)
        + 1;
    let side_chat = thread
        .get("lineage")
        .is_some_and(|lineage| lineage["sideChat"] == true);
    let items = fork_history_items(
        transaction,
        source_id,
        ordinal_of(&source.run),
        thread_id,
        side_chat,
    )?;
    let source_busy = source.runs.iter().any(|run| {
        ordinal_of(run) > ordinal_of(&source.run)
            && matches!(
                text(run, "status"),
                Some("queued" | "preparing" | "starting" | "running" | "waiting")
            )
    });
    let native_turn_boundary = provider_turn_for_run(transaction, source_id, &source.run)?
        .is_some_and(|turn| turn.get("nativeTurnRef").is_some_and(|r| !r.is_null()));
    Ok(Some(Reading {
        transfer,
        source,
        instance,
        ordinal,
        items,
        source_busy,
        native_turn_boundary,
    }))
}

/// `visibleDeltaRunOrdinals`.
pub(super) fn covered_ordinals(runs: &[Record], items: &[Record]) -> (i64, i64) {
    let ordinals: std::collections::HashMap<&str, i64> = runs
        .iter()
        .filter_map(|run| Some((text(run, "id")?, ordinal_of(run))))
        .collect();
    let mut covered: Option<(i64, i64)> = None;
    for ordinal in items
        .iter()
        .filter_map(|item| text(item, "runId").and_then(|run| ordinals.get(run)))
    {
        covered = Some(match covered {
            None => (*ordinal, *ordinal),
            Some((from, to)) => (from.min(*ordinal), to.max(*ordinal)),
        });
    }
    covered.unwrap_or((1, 1))
}

impl super::Turns {
    /// Prepares the handoff a fork's first message carries; `None` when the message resolves no
    /// fork. The Rust Codex adapter can also make a native fork.
    pub async fn prepare_fork(
        &self,
        thread_id: &str,
        fresh: bool,
    ) -> Result<Option<Prepared>, String> {
        if fresh {
            return Ok(None);
        }
        let db = self.db.clone();
        let read_thread = thread_id.to_owned();
        let Some(reading) =
            tokio::task::spawn_blocking(move || db.read(|tx| reading(tx, &read_thread)))
                .await
                .map_err(|error| error.to_string())?
                .map_err(|error: rusqlite::Error| error.to_string())?
        else {
            return Ok(None);
        };
        let instance = &reading.instance;
        let capabilities = self
            .capabilities(instance)
            .await
            .map_err(|error| error.to_string())?;
        // `decideForkExecution`.
        let threads = &capabilities["threads"];
        let source_status = text(&reading.source.run, "status");
        let native = matches!(source_status, Some("completed" | "waiting"))
            && reading.transfer.get("sourceProviderInstanceId") == Some(&json!(instance))
            && reading.source.provider_thread["nativeThreadRef"]["strength"] == "strong"
            && (!reading.source_busy
                || (threads["canForkWhileSourceRunning"] == true
                    && (reading.native_turn_boundary
                        || capabilities["turns"]["exposesNativeTurnId"] != true)))
            && threads["canForkThread"] == true
            && threads["canForkFromTurn"] == true
            && capabilities["identity"]["nativeThreadIds"] == "strong";
        let run_id = super::ids::run(thread_id, reading.ordinal);
        let transfer_id = text(&reading.transfer, "id").unwrap_or_default().to_owned();
        if native {
            return Ok(Some(Prepared {
                ordinal: reading.ordinal,
                transfer_id,
                target: String::new(),
                handoff: Value::Null,
                native: true,
                native_available: self
                    .adapter(instance)
                    .is_some_and(|adapter| adapter.name() == "codex"),
            }));
        }
        // `ensureContextHandoff` for a full thread summary.
        let context = &capabilities["context"];
        let unsupported = if context["canConsumeHandoffSummaries"] != true {
            Some("providerInstanceId cannot consume handoff summaries")
        } else if context["acceptsSyntheticUserContext"] != true {
            Some("providerInstanceId cannot receive synthetic user context")
        } else if context["supportsFullThreadHandoff"] != true {
            Some("providerInstanceId does not support full-thread handoff")
        } else {
            None
        };
        if let Some(detail) = unsupported {
            return Err(format!(
                "Provider instance {instance} does not support context_handoff: {detail}"
            ));
        }
        let target = {
            use super::intake::Providers;
            let driver = self.driver(instance)?;
            super::ids::provider_thread(&driver, &format!("pending:{run_id}"))
        };
        let (from, to) = covered_ordinals(&reading.source.runs, &reading.items);
        let created_at = iso(jiff::Timestamp::now().as_millisecond());
        let run_values: Vec<Value> = reading
            .source
            .runs
            .iter()
            .cloned()
            .map(Value::Object)
            .collect();
        let item_values: Vec<Value> = reading.items.into_iter().map(Value::Object).collect();
        let prepared =
            super::handoff_budget::prepare_provider_handoff(super::handoff_budget::PrepareInput {
                thread_id,
                source_thread_id: text(&reading.transfer, "sourceThreadId"),
                target_run_id: &run_id,
                transfer_type: None,
                transfer_id: Some(transfer_id.clone()),
                from_provider_thread_ids: vec![
                    text(&reading.source.provider_thread, "id")
                        .unwrap_or_default()
                        .to_owned(),
                ],
                to_provider_thread_id: &target,
                from_provider_instance_id: text(&reading.source.run, "providerInstanceId")
                    .unwrap_or_default(),
                to_provider_instance_id: instance,
                covered_from: from,
                covered_to: to,
                strategy: "full_thread_summary",
                runs: &run_values,
                items: &item_values,
                created_at: &created_at,
            });
        Ok(Some(Prepared {
            ordinal: reading.ordinal,
            transfer_id,
            target,
            handoff: prepared.handoff,
            native: false,
            native_available: false,
        }))
    }
}

pub(super) struct NativeFork {
    pub transfer: Record,
    source: Source,
    turns: Vec<Record>,
    boundary: Option<Record>,
}

pub(super) fn native_fork(
    tx: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Result<Option<NativeFork>, String>> {
    let Some(transfer) = pending_transfer(tx, thread_id)?
        .filter(|transfer| transfer["targetRunId"] == run_id && transfer["resolution"].is_null())
    else {
        return Ok(Ok(None));
    };
    let source = match source(tx, &transfer)? {
        Ok(source) => source,
        Err(error) => return Ok(Err(error)),
    };
    let source_id = text(&transfer, "sourceThreadId").unwrap_or_default();
    let boundary = provider_turn_for_run(tx, source_id, &source.run)?;
    let busy = source.runs.iter().any(|run| {
        ordinal_of(run) > ordinal_of(&source.run)
            && matches!(
                text(run, "status"),
                Some("queued" | "preparing" | "starting" | "running" | "waiting")
            )
    });
    if boundary.is_none()
        && source.runs.iter().any(|run| {
            ordinal_of(run) > ordinal_of(&source.run)
                && matches!(
                    text(run, "status"),
                    Some("completed" | "waiting" | "failed" | "interrupted")
                )
        })
    {
        return Ok(Err(
            "The requested fork point has no recorded Codex turn.".to_owned()
        ));
    }
    if !matches!(text(&source.run, "status"), Some("completed" | "waiting"))
        || (busy
            && boundary
                .as_ref()
                .is_none_or(|turn| turn["nativeTurnRef"].is_null()))
    {
        return Ok(Err(
            "The fork source changed before Codex could fork it.".to_owned()
        ));
    }
    let removed: std::collections::HashSet<&str> = source
        .runs
        .iter()
        .filter(|run| run["status"] == "rolled_back")
        .filter_map(|run| text(run, "activeAttemptId"))
        .collect();
    let turns = records(
        tx,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns WHERE thread_id = ?1",
        [source_id],
    )?
    .into_iter()
    .filter(|turn| {
        turn["providerThreadId"] == source.provider_thread["id"]
            && !text(turn, "runAttemptId").is_some_and(|id| removed.contains(id))
    })
    .collect();
    Ok(Ok(Some(NativeFork {
        transfer,
        source,
        turns,
        boundary,
    })))
}

impl NativeFork {
    pub(super) fn input(&self, thread_id: &str, selection: &Value, policy: &Value) -> Value {
        let mut input = json!({
            "sourceProviderThread": self.source.provider_thread,
            "sourceProviderTurns": self.turns,
            "targetThreadId": thread_id,
            "modelSelection": selection,
            "runtimePolicy": policy,
        });
        if let Some(boundary) = &self.boundary {
            input["providerTurnId"] = boundary["id"].clone();
        }
        input
    }

    pub(super) fn consumed(&self, provider: &Record, now: &str) -> Record {
        let mut transfer = self.transfer.clone();
        for (key, value) in [
            ("status", json!("consumed")),
            (
                "resolution",
                json!({"strategy": "native_fork", "providerThreadRef": provider["nativeThreadRef"]}),
            ),
            ("error", Value::Null),
            ("updatedAt", json!(now)),
            ("consumedAt", json!(now)),
        ] {
            transfer.insert(key.to_owned(), value);
        }
        transfer
    }
}
