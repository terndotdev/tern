//! What a fork decides, ported from `dispatchThreadFork`, `ThreadForkService.plan`,
//! `decideForkExecution` and the history a portable fork carries in `Orchestrator.ts` and
//! `ThreadForkService.ts`: what `thread.fork` refuses, the thread it makes and the pending `fork`
//! transfer it writes (`dispatch`), the source a pending transfer resolves to (`source`), whether
//! the provider forks its own thread or the fork carries a handoff (`forks_natively`,
//! `handoff_unsupported`), what a native fork checks and hands the provider (`native_fork`,
//! `NativeFork`), a fresh session dropping the fork (`superseded`), and which of the source's runs
//! and items its history carries (`inherited_runs`, `history_boundary`, `since_boundary`,
//! `fork_parent`, `covered_ordinals`).
//!
//! What reads the store or asks a provider stays in `tern-server-threads`' `fork`: the source
//! thread, its runs, checkpoint, provider threads and turns, and the target's capabilities. They
//! are asked through `Reads` and closures at the point the decision reached, so every query runs
//! in the same order and only when it did before.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::time::iso;

use crate::threads::control::latest_executed;
use crate::threads::plan::{Event, Plan, Refusal, not_applied};
use crate::turns::boundary::{boundary_ordinal, is_fresh};
use crate::turns::schemas::ordered;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal_of(run: &Record) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `thread.fork`: the thread it copies and where.
#[derive(Debug, Clone, PartialEq)]
pub struct Fork {
    pub source_thread_id: String,
    /// `OrchestrationV2ThreadForkSourcePoint`.
    pub source_point: Value,
    pub title: Option<String>,
    pub created_by: String,
    pub creation_source: String,
    /// `sideChat`: the new thread is a side chat beside its source.
    pub side_chat: bool,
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

/// `runForSourcePoint`: the run of `runs` a source point names. `checkpoint` reads the checkpoint
/// a `checkpoint` point names, and is asked only for one.
pub fn run_for_point<E>(
    runs: &[Record],
    point: &Value,
    checkpoint: impl FnOnce(&str) -> Result<Option<Record>, E>,
) -> Result<Option<Record>, E> {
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
            let checkpoint = checkpoint(point["checkpointId"].as_str().unwrap_or_default())?;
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
pub fn workspace_pending(source: &Thread, runs: &[Record]) -> bool {
    let worktree = |run: &Record| run["workspacePreparation"]["type"] == "worktree";
    let held = runs
        .iter()
        .any(|run| text(run, "status") == Some("preparing") && worktree(run));
    let pending = source.get("worktreePath").is_none_or(Value::is_null)
        && latest_executed(runs).is_some_and(|latest| {
            matches!(
                text(latest, "status"),
                Some("preparing" | "failed" | "interrupted")
            ) && latest.get("startedAt").is_none_or(Value::is_null)
                && worktree(latest)
        });
    pending || held
}

/// What `dispatch` reads, each asked at the point the dispatch reached and only when it did.
pub trait Reads {
    type Error;

    /// The source thread.
    fn source(&mut self) -> Result<Option<Result<Thread, Unreadable>>, Self::Error>;
    /// The source's runs in ordinal order.
    fn runs(&mut self) -> Result<Vec<Record>, Self::Error>;
    /// Whether a thread, or its tombstone, already has the target's id.
    fn target_exists(&mut self) -> Result<bool, Self::Error>;
    /// The source's checkpoint by id.
    fn checkpoint(&mut self, checkpoint_id: &str) -> Result<Option<Record>, Self::Error>;
    /// A provider thread by id.
    fn provider_thread(&mut self, provider_thread_id: &str) -> Result<Option<Record>, Self::Error>;
    /// The provider turn a source run ended on (`providerTurnForRun`).
    fn provider_turn(&mut self, run: &Record) -> Result<Option<Record>, Self::Error>;
    /// The point a source run is cited by (`contextSourcePointForRun`).
    fn source_point(&mut self, run: &Record) -> Result<Value, Self::Error>;
}

/// `dispatchThreadFork`: the new thread and its pending transfer, `transfer_id`.
pub fn dispatch<R: Reads>(
    reads: &mut R,
    command_id: &str,
    target_thread_id: &str,
    transfer_id: &str,
    fork: &Fork,
    now: i64,
) -> Result<Result<Plan, Refusal>, R::Error> {
    let source_id = fork.source_thread_id.as_str();
    let source = match reads.source()? {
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
    let runs = reads.runs()?;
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
    if reads.target_exists()? {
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
    let source_run = run_for_point(&runs, &fork.source_point, |id| reads.checkpoint(id))?;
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
        Some(id) => reads.provider_thread(id)?,
    };
    let strong = source_provider_thread
        .as_ref()
        .is_some_and(|thread| thread["nativeThreadRef"]["strength"] == "strong");
    let token_usage = match &source_run {
        Some(run) if strong && matches!(text(run, "status"), Some("completed" | "waiting")) => {
            reads
                .provider_turn(run)?
                .and_then(|turn| turn.get("tokenUsage").cloned())
                .filter(|usage| !usage.is_null())
        }
        _ => None,
    };
    let source_point = match &source_run {
        Some(run) => reads.source_point(run)?,
        None => json!({ "threadId": source_id }),
    };
    let now = iso(now);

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

/// `forkTransferSupersededEvent`'s payload: a fresh session dropped the fork's context.
pub fn superseded(transfer: &Record, now: &str) -> Record {
    let mut payload = transfer.clone();
    payload.insert("status".into(), json!("superseded"));
    payload.insert("error".into(), json!("Superseded by a fresh session."));
    payload.insert("updatedAt".into(), json!(now));
    payload
}

/// The source run a pending fork resolves from, and the provider thread it ran on.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    pub run: Record,
    pub provider_thread: Record,
    pub runs: Vec<Record>,
}

impl Source {
    /// Whether a later source run is still under way.
    pub fn busy(&self) -> bool {
        self.runs.iter().any(|run| {
            ordinal_of(run) > ordinal_of(&self.run)
                && matches!(
                    text(run, "status"),
                    Some("queued" | "preparing" | "starting" | "running" | "waiting")
                )
        })
    }
}

/// The source of a pending fork, `Err` with upstream's answer when it does not resolve. `runs`
/// reads the source thread's runs in ordinal order; `provider_thread` reads a provider thread of
/// the source thread by id, asked only when the source run names one.
pub fn source<E>(
    transfer: &Record,
    runs: impl FnOnce(&str) -> Result<Vec<Record>, E>,
    provider_thread: impl FnOnce(&str, &str) -> Result<Option<Record>, E>,
) -> Result<Result<Source, String>, E> {
    let id = text(transfer, "id").unwrap_or_default();
    let unresolvable =
        || format!("Pending fork transfer {id} has no resolvable source provider thread.");
    let source_id = text(transfer, "sourceThreadId").unwrap_or_default();
    let runs = runs(source_id)?;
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
        Some(id) => provider_thread(source_id, id)?,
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

/// `decideForkExecution`: whether the provider on `instance` forks the source's own thread, from
/// its `capabilities`, rather than taking a handoff of its history. A source thread that broke, or
/// that a backup file brought from another computer, has no native conversation to fork.
/// `native_turn_boundary` says whether the source run's provider turn has a native turn ref.
pub fn forks_natively(
    transfer: &Record,
    source: &Source,
    instance: &str,
    native_turn_boundary: bool,
    capabilities: &Value,
) -> bool {
    let threads = &capabilities["threads"];
    let source_status = text(&source.run, "status");
    matches!(source_status, Some("completed" | "waiting"))
        && transfer.get("sourceProviderInstanceId") == Some(&json!(instance))
        && source.provider_thread["nativeThreadRef"]["strength"] == "strong"
        && source.provider_thread["status"] != "error"
        && (!source.busy()
            || (threads["canForkWhileSourceRunning"] == true
                && (native_turn_boundary || capabilities["turns"]["exposesNativeTurnId"] != true)))
        && threads["canForkThread"] == true
        && threads["canForkFromTurn"] == true
        && capabilities["identity"]["nativeThreadIds"] == "strong"
}

/// `ensureContextHandoff` for a full thread summary: why the provider on `instance` cannot take
/// a fork's handoff, from its `capabilities`, or `None` when it can.
pub fn handoff_unsupported(instance: &str, capabilities: &Value) -> Option<String> {
    let context = &capabilities["context"];
    let detail = if context["canConsumeHandoffSummaries"] != true {
        "providerInstanceId cannot consume handoff summaries"
    } else if context["acceptsSyntheticUserContext"] != true {
        "providerInstanceId cannot receive synthetic user context"
    } else if context["supportsFullThreadHandoff"] != true {
        "providerInstanceId does not support full-thread handoff"
    } else {
        return None;
    };
    Some(format!(
        "Provider instance {instance} does not support context_handoff: {detail}"
    ))
}

/// What a native fork hands the provider: the pending transfer, its source, the source provider
/// thread's turns and the turn it forks from.
#[derive(Debug, Clone, PartialEq)]
pub struct NativeFork {
    pub transfer: Record,
    pub source: Source,
    pub turns: Vec<Record>,
    pub boundary: Option<Record>,
}

/// The native fork the run `run_id` starts with: `None` unless `pending` is the thread's pending
/// fork transfer for that run and still unresolved, `Err` with why the provider cannot fork the
/// source as it stands. `source` resolves the transfer (`source`), `boundary` reads the provider
/// turn the source run ended on and `turns` the source thread's provider turns; each is asked
/// only once the checks before it passed.
pub fn native_fork<E>(
    pending: Option<Record>,
    run_id: &str,
    source: impl FnOnce(&Record) -> Result<Result<Source, String>, E>,
    boundary: impl FnOnce(&str, &Record) -> Result<Option<Record>, E>,
    turns: impl FnOnce(&str) -> Result<Vec<Record>, E>,
) -> Result<Result<Option<NativeFork>, String>, E> {
    let Some(transfer) = pending
        .filter(|transfer| transfer["targetRunId"] == run_id && transfer["resolution"].is_null())
    else {
        return Ok(Ok(None));
    };
    let source = match source(&transfer)? {
        Ok(source) => source,
        Err(error) => return Ok(Err(error)),
    };
    let source_id = text(&transfer, "sourceThreadId").unwrap_or_default();
    let boundary = boundary(source_id, &source.run)?;
    let busy = source.busy();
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
    let removed: HashSet<&str> = source
        .runs
        .iter()
        .filter(|run| run["status"] == "rolled_back")
        .filter_map(|run| text(run, "activeAttemptId"))
        .collect();
    let turns = turns(source_id)?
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
    /// The provider's `ForkThread` input.
    pub fn input(&self, thread_id: &str, selection: &Value, policy: &Value) -> Value {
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

    /// The transfer once the provider forked its thread into `provider`.
    pub fn consumed(&self, provider: &Record, now: &str) -> Record {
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

/// The runs of a source thread through `through` its history carries: those the fork inherited
/// when `inherited` names them, every one for a side chat (`None`). An inherited run that was
/// rolled back since reads as the fork saw it: `completed` once it started, else `cancelled`.
pub fn inherited_runs(
    runs: Vec<Record>,
    through: i64,
    inherited: Option<&HashSet<String>>,
) -> Vec<Record> {
    runs.into_iter()
        .filter(|run| {
            ordinal_of(run) <= through
                && inherited.is_none_or(|inherited| {
                    text(run, "id").is_some_and(|id| inherited.contains(id))
                })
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
        .collect()
}

/// `contextBoundaryOrdinal` over some of a thread's runs, in ordinal order: the latest started
/// fresh run of them. `scheduled` says whether a scheduled task sent a fresh run's first prompt,
/// asked as `boundary_ordinal` asks it.
pub fn history_boundary<E>(
    runs: &[Record],
    scheduled: impl FnMut(&Record) -> Result<bool, E>,
) -> Result<i64, E> {
    boundary_ordinal(runs.iter().filter(|run| is_fresh(run)), scheduled)
}

/// `turnItemsSinceContextBoundary`: the items of the runs from `boundary` on, all of them when
/// no fresh context cut the history.
pub fn since_boundary(items: Vec<Record>, runs: &[Record], boundary: i64) -> Vec<Record> {
    if boundary == 0 {
        return items;
    }
    let kept: HashSet<&str> = runs
        .iter()
        .filter(|run| ordinal_of(run) >= boundary)
        .filter_map(|run| text(run, "id"))
        .collect();
    items
        .into_iter()
        .filter(|item| text(item, "runId").is_some_and(|run| kept.contains(run)))
        .collect()
}

/// The thread and run a thread was forked from, whose history it shows first; `None` for a side
/// chat, which inherits no rows, or a thread not forked from a run.
pub fn fork_parent(thread: &Thread) -> Option<(&str, &str)> {
    let forked = thread.get("forkedFrom").filter(|forked| {
        forked["type"] == "run"
            && thread
                .get("lineage")
                .is_none_or(|lineage| lineage["sideChat"] != true)
    })?;
    Some((forked["threadId"].as_str()?, forked["runId"].as_str()?))
}

/// `visibleDeltaRunOrdinals`: the first and last ordinals of the runs `items` came from, `(1, 1)`
/// for none.
pub fn covered_ordinals(runs: &[Record], items: &[Record]) -> (i64, i64) {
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
