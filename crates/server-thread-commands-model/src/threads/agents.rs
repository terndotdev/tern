//! What the thread tools agents call decide (`ThreadManagementService.ts`: `sendToThread`,
//! `waitForThread`, `settleThread`, `settleAfterRun`), from what `tern-server-threads`' `agents`
//! reads and hands in: which thread and runs an agent may reach, how a message is sent and what
//! the send answers, which run a wait follows and when it ends, which run a settle waits for, and
//! whether a settle after a run settles, waits or leaves the thread.
//!
//! What reads stays there, in the order it reads: each step here decides from what the step
//! before it read, and the reads a loop makes go through the closure it hands in.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tern_server_projection_model::thread::{Thread, Unreadable};
use tern_server_wire::schema::js_trim;

use crate::turns::intake::Limit;

/// `MAX_WAIT_TIMEOUT_MS`'s bound, which the tool applies before it asks; the server waits at most
/// a day (`SETTLE_AFTER_RUN_WAIT_MS`).
pub const MAX_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

fn text<'a>(record: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// A request's field, trimmed, when it is text that is not blank.
pub fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

/// The modes an agent's request is limited to (`limit`), when it names them.
pub fn limit(input: &Value) -> Option<Limit> {
    let limit = input.get("limit")?.as_object()?;
    Some(Limit {
        runtime_mode: text(limit, "runtimeMode")?.to_owned(),
        interaction_mode: text(limit, "interactionMode")?.to_owned(),
    })
}

/// `isTerminalRunStatus`.
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// One of `ThreadManagementService`'s tagged errors, with its message.
pub fn tagged(tag: &str, message: String, fields: Value) -> Value {
    let mut error = json!({ "_tag": tag, "message": message });
    if let (Some(error), Value::Object(fields)) = (error.as_object_mut(), fields) {
        error.extend(fields);
    }
    error
}

/// `ThreadManagementThreadNotFoundError`.
pub fn not_found(project_id: &str, thread_id: &str) -> Value {
    tagged(
        "ThreadManagementThreadNotFoundError",
        format!("Thread {thread_id} was not found in project {project_id}."),
        json!({ "projectId": project_id, "threadId": thread_id }),
    )
}

/// `ThreadManagementProjectionLoadError`, with why the thread did not load.
pub fn load_error(project_id: &str, thread_id: &str, cause: String) -> Value {
    tagged(
        "ThreadManagementProjectionLoadError",
        format!("Unable to load thread {thread_id} in project {project_id}."),
        json!({ "projectId": project_id, "threadId": thread_id, "cause": cause }),
    )
}

/// `ThreadManagementRunNotFoundError`.
pub fn run_not_found(thread_id: &str, run_id: &str) -> Value {
    tagged(
        "ThreadManagementRunNotFoundError",
        format!("Run {run_id} does not belong to thread {thread_id}."),
        json!({ "threadId": thread_id, "runId": run_id }),
    )
}

/// `getProjectThreadRecords`' check of the thread read for `thread_id`, before its runs are
/// read: the thread, when it is readable, in the project and not deleted.
pub fn project_thread(
    project_id: &str,
    thread_id: &str,
    read: Option<Result<Thread, Unreadable>>,
) -> Result<Thread, Value> {
    let thread = match read {
        Some(Ok(thread)) => thread,
        Some(Err(_)) => {
            return Err(load_error(
                project_id,
                thread_id,
                "The thread's stored payload could not be read.".to_owned(),
            ));
        }
        None => {
            return Err(load_error(
                project_id,
                thread_id,
                format!("Thread {thread_id} was not found."),
            ));
        }
    };
    if thread.text("projectId") != Some(project_id) || thread.deleted() {
        return Err(not_found(project_id, thread_id));
    }
    Ok(thread)
}

/// `latestRun`: the run with the highest ordinal, the last of equals.
pub fn latest_run(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    runs.iter().max_by_key(|run| ordinal(run))
}

/// `latestSteerableRun`: the latest running run whose active attempt has a provider turn running.
/// `turn_running` reads that for an attempt, once for each running run with one, in the runs'
/// order; the first of equal ordinals wins.
pub fn latest_steerable_run<E>(
    runs: &[Map<String, Value>],
    mut turn_running: impl FnMut(&str) -> Result<bool, E>,
) -> Result<Option<String>, E> {
    let mut steerable = None;
    let mut best = i64::MIN;
    for run in runs {
        if text(run, "status") != Some("running") {
            continue;
        }
        let Some(attempt) = text(run, "activeAttemptId") else {
            continue;
        };
        let running = turn_running(attempt)?;
        if running && ordinal(run) > best {
            best = ordinal(run);
            steerable = text(run, "id").map(str::to_owned);
        }
    }
    Ok(steerable)
}

/// `latestRestartContinuation`: a run a restart cut, followed to the run that continues it.
pub fn latest_restart_continuation<'a>(
    runs: &'a [Map<String, Value>],
    run: &'a Map<String, Value>,
) -> &'a Map<String, Value> {
    let mut current = run;
    for _ in 0..runs.len() {
        let Some(next) = runs
            .iter()
            .find(|candidate| text(candidate, "restartContinuationOfRunId") == text(current, "id"))
        else {
            break;
        };
        current = next;
    }
    current
}

/// A send's fields (`sendToThread`'s input), or `None` when the payload does not match its
/// schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Send {
    pub project_id: String,
    pub command_id: String,
    pub thread_id: String,
    pub message_id: String,
    /// `auto`, `queue`, `steer` or `restart`, as asked.
    pub mode: String,
    /// Whether the message starts a fresh context.
    pub fresh: bool,
}

impl Send {
    pub fn read(object: &Map<String, Value>) -> Option<Self> {
        let project_id = trimmed(object, "projectId")?;
        let command_id = trimmed(object, "commandId")?;
        let thread_id = trimmed(object, "threadId")?;
        let message_id = trimmed(object, "messageId")?;
        let mode = text(object, "mode").unwrap_or("auto").to_owned();
        if !matches!(mode.as_str(), "auto" | "queue" | "steer" | "restart") {
            return None;
        }
        Some(Self {
            project_id,
            command_id,
            thread_id,
            message_id,
            mode,
            fresh: object.get("freshContext") == Some(&json!(true)),
        })
    }

    /// The mode the send goes with: a fresh send never joins a running turn.
    pub fn mode(&self) -> &str {
        if self.fresh && matches!(self.mode.as_str(), "steer" | "restart") {
            "queue"
        } else {
            &self.mode
        }
    }

    /// Why the send is refused before it is dispatched: a steer or restart with no running turn
    /// to take it, unless the command was dispatched before (`replay`), since a receipt outlives
    /// its target turn and dispatching it replays the answer.
    pub fn refusal(&self, steerable: Option<&str>, replay: bool) -> Option<Value> {
        let mode = self.mode();
        if !matches!(mode, "steer" | "restart") || steerable.is_some() || replay {
            return None;
        }
        let verb = if mode == "steer" {
            "steered"
        } else {
            "restarted"
        };
        Some(tagged(
            "ThreadManagementNoSteerableRunError",
            format!(
                "Thread {} has no running turn that can be {verb}.",
                self.thread_id
            ),
            json!({ "threadId": self.thread_id, "mode": mode }),
        ))
    }

    /// The `message.dispatch` the send makes of `object`, the input it was read from, with the
    /// running turn it may steer or restart.
    pub fn command(&self, object: &Map<String, Value>, steerable: Option<&str>) -> Value {
        let mode = self.mode();
        let dispatch_mode = match (steerable, mode) {
            (Some(run), "restart") => json!({ "type": "restart_active", "targetRunId": run }),
            (Some(run), "steer" | "auto") => json!({ "type": "steer_active", "targetRunId": run }),
            (_, "queue") => json!({ "type": "queue_after_active" }),
            _ => json!({ "type": "start_immediately" }),
        };
        let mut command = Map::new();
        command.insert("type".into(), json!("message.dispatch"));
        command.insert("commandId".into(), json!(self.command_id));
        command.insert("threadId".into(), json!(self.thread_id));
        command.insert("messageId".into(), json!(self.message_id));
        for key in ["scheduledTaskId", "senderThreadId", "linkedSender"] {
            if let Some(value) = object.get(key) {
                command.insert(key.into(), value.clone());
            }
        }
        command.insert(
            "text".into(),
            object.get("text").cloned().unwrap_or(json!("")),
        );
        command.insert(
            "attachments".into(),
            object.get("attachments").cloned().unwrap_or(json!([])),
        );
        for key in ["modelSelection", "outputSchema"] {
            if let Some(value) = object.get(key) {
                command.insert(key.into(), value.clone());
            }
        }
        if self.fresh {
            command.insert("freshContext".into(), json!(true));
        }
        command.insert("dispatchMode".into(), dispatch_mode);
        match mode {
            "auto" => {
                command.insert("deliveryIntent".into(), json!("auto"));
            }
            "queue" => {
                command.insert("explicitQueue".into(), json!(true));
            }
            _ => {}
        }
        for key in ["createdBy", "creationSource"] {
            command.insert(key.into(), object.get(key).cloned().unwrap_or(Value::Null));
        }
        Value::Object(command)
    }

    /// `ThreadManagementDurableRunProjectionError`: the message was accepted, but its run or the
    /// item that shows it is not recorded.
    pub fn not_durable(&self) -> Value {
        tagged(
            "ThreadManagementDurableRunProjectionError",
            format!(
                "Message {} was accepted on thread {} without a durable run projection.",
                self.message_id, self.thread_id
            ),
            json!({ "threadId": self.thread_id, "messageId": self.message_id }),
        )
    }

    /// The send's answer, from the dispatch's and the message, its run and its user message item
    /// read after it, with whether the command interrupted a run other than its own
    /// (`restarted`), or the error when a run that is not queued has no item.
    pub fn answer(
        &self,
        dispatched: &Value,
        message: Map<String, Value>,
        run: Map<String, Value>,
        item: Option<Map<String, Value>>,
        restarted: bool,
    ) -> Result<Value, Value> {
        if item.is_none() && text(&run, "status") != Some("queued") {
            return Err(self.not_durable());
        }
        let mode = self.mode();
        let intent = item.as_ref().and_then(|item| text(item, "inputIntent"));
        let delivery = if mode == "restart" && restarted {
            "restarted"
        } else {
            match intent {
                None | Some("queued_turn") => "queued",
                Some("turn_start") => "started",
                _ if mode == "restart" => "restarted",
                _ => "steered",
            }
        };
        Ok(json!({
            "sequence": dispatched["sequence"],
            "message": message,
            "run": run,
            "turnItem": item,
            "delivery": delivery,
        }))
    }
}

/// A wait's fields (`waitForThread`'s input), or `None` when the payload does not match its
/// schema.
#[derive(Debug, Clone, PartialEq)]
pub struct Wait {
    pub project_id: String,
    pub thread_id: String,
    /// The run asked for; the thread's latest when none is named.
    pub run_id: Option<String>,
    pub until_delegated: bool,
    pub until_output: bool,
    /// How long the wait lasts, at least a millisecond and at most `MAX_WAIT`.
    pub timeout: Duration,
}

impl Wait {
    pub fn read(object: &Map<String, Value>) -> Option<Self> {
        let project_id = trimmed(object, "projectId")?;
        let thread_id = trimmed(object, "threadId")?;
        Some(Self {
            project_id,
            thread_id,
            until_delegated: object.get("untilDelegatedWorkSettled") == Some(&json!(true)),
            until_output: object.get("untilOutput") == Some(&json!(true)),
            timeout: object
                .get("timeoutMs")
                .and_then(Value::as_u64)
                .map_or(MAX_WAIT, |ms| Duration::from_millis(ms.max(1)))
                .min(MAX_WAIT),
            run_id: trimmed(object, "runId"),
        })
    }

    /// The run the wait follows among the thread's `runs`: the one named, or the latest. `None`
    /// when the thread has none.
    pub fn selected<'a>(
        &self,
        runs: &'a [Map<String, Value>],
    ) -> Result<Option<&'a Map<String, Value>>, Value> {
        match &self.run_id {
            Some(id) => match runs.iter().find(|run| text(run, "id") == Some(id)) {
                Some(run) => Ok(Some(run)),
                None => Err(run_not_found(&self.thread_id, id)),
            },
            None => Ok(latest_run(runs)),
        }
    }

    /// The answer when the thread has no run to wait for.
    pub fn no_run(&self) -> Value {
        json!({ "threadId": self.thread_id, "run": null, "timedOut": false })
    }

    /// The answer of a wait that ended or timed out.
    pub fn answer(&self, outcome: Outcome) -> Value {
        let mut response = json!({
            "threadId": self.thread_id,
            "run": outcome.run,
            "timedOut": !outcome.settled,
        });
        if let Some(run) = outcome.result_run {
            response["resultRun"] = Value::Object(run);
        }
        response
    }
}

/// The run a wait reads each time something changes, `run_id` followed through its restart
/// continuations, or the error the wait answers when it is not the thread's.
pub fn waited_run<'a>(
    thread_id: &str,
    runs: &'a [Map<String, Value>],
    run_id: &str,
) -> Result<&'a Map<String, Value>, Value> {
    let Some(current) = runs.iter().find(|run| text(run, "id") == Some(run_id)) else {
        return Err(run_not_found(thread_id, run_id));
    };
    Ok(latest_restart_continuation(runs, current))
}

/// Whether the waited run ended in a status whose restart continuation could still be pending,
/// which is read next.
pub fn may_continue(run: &Map<String, Value>) -> bool {
    is_terminal(text(run, "status").unwrap_or_default())
}

/// Whether the run's failure is read from its timeline: runs saved before the field was written
/// may still have a diagnostic there.
pub fn reads_failure(run: &Map<String, Value>) -> bool {
    text(run, "status") == Some("failed") && !run.contains_key("failure")
}

/// Whether the waited run, its continuation `pending` or not, ended: a run that completed but
/// still owes the output asked for has not, when the wait is `until_output`.
pub fn wait_ended(run: &Map<String, Value>, pending: bool, until_output: bool) -> bool {
    let status = text(run, "status").unwrap_or_default();
    let owes_output = until_output
        && status == "completed"
        && run.contains_key("outputSchema")
        && !run.contains_key("output");
    is_terminal(status) && !pending && !owes_output
}

/// Where a wait stands (`waitForThread`'s `outcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub run: Map<String, Value>,
    pub settled: bool,
    pub result_run: Option<Map<String, Value>>,
}

impl Outcome {
    /// The waited `run`, with `failure` the failure read for it when one was, `ended` or not,
    /// and with `until_delegated` the run that answered for the thread's delegated work.
    pub fn of(
        mut run: Map<String, Value>,
        failure: Option<Value>,
        ended: bool,
        until_delegated: bool,
        result_run: Option<Map<String, Value>>,
    ) -> Self {
        if let Some(failure) = failure {
            run.insert("failure".into(), failure);
        }
        Self {
            run,
            settled: ended && (!until_delegated || result_run.is_some()),
            result_run,
        }
    }
}

/// The answer a wait for the thread's delegated work takes when its progress has no result run:
/// with every run ended, rolling back left no answer and nothing that can produce one, so the
/// latest run answers.
pub fn resultless(runs: &[Map<String, Value>]) -> Option<&Map<String, Value>> {
    if runs
        .iter()
        .all(|run| is_terminal(text(run, "status").unwrap_or_default()))
    {
        return latest_run(runs);
    }
    None
}

/// The run a settle by the thread's own agent waits for: its latest active run.
pub fn active_run(runs: &[Map<String, Value>]) -> Option<&str> {
    runs.iter()
        .filter(|run| super::control::is_active(run))
        .max_by_key(|run| ordinal(run))
        .and_then(|run| text(run, "id"))
}

/// The `thread.settle` the agent's settle dispatches.
pub fn settle_command(command_id: &str, thread_id: &str) -> Value {
    json!({ "type": "thread.settle", "commandId": command_id, "threadId": thread_id })
}

/// The wait `settleAfterRun` makes for the run.
pub fn settle_wait(project_id: &str, thread_id: &str, run_id: &str) -> Value {
    json!({
        "projectId": project_id,
        "threadId": thread_id,
        "runId": run_id,
        "timeoutMs": MAX_WAIT.as_millis() as u64,
    })
}

/// The run `settleAfterRun` goes on with after its wait answered: only one that completed.
pub fn completed_run(waited: &Value) -> Option<&str> {
    let run = waited["run"].as_object()?;
    (text(run, "status") == Some("completed")).then(|| text(run, "id").unwrap_or_default())
}

/// `settleAfterRun`'s guarded settle once it decided to settle.
pub fn settle_after_run_command(
    run_id: &str,
    sequence: i64,
    thread_id: &str,
    latest: &str,
) -> Value {
    json!({
        "type": "thread.settle",
        "commandId": format!("server:settle-after-run:{run_id}:{sequence}"),
        "threadId": thread_id,
        "expectedLatestRunId": latest,
    })
}

/// What `settleAfterRun`'s `trySettle` decides.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Done without settling.
    Leave,
    /// Not yet: a later automatic run is still going.
    Wait,
    Settle {
        latest: String,
        sequence: i64,
    },
}

/// Whether a message steered into the run and read after the settle was asked for supersedes
/// it: `steered` holds when each was read, and `after_request` tells a time after the request.
pub fn steered_after(
    steered: &[Option<String>],
    after_request: impl Fn(Option<&str>) -> bool,
) -> bool {
    steered.iter().any(|at| after_request(at.as_deref()))
}

/// Whether the thread has a watch the agent started after asking to settle: settling ends every
/// watch, and that one outlives it.
pub fn watched_after(thread: &Thread, after_request: impl Fn(Option<&str>) -> bool) -> bool {
    thread
        .get("pullRequests")
        .and_then(Value::as_array)
        .is_some_and(|links| {
            links
                .iter()
                .any(|link| after_request(link["watch"]["startedAt"].as_str()))
        })
}

/// The runs after the ended run `run_id`, in the thread's order, or `None` when it is gone.
pub fn later_runs<'a>(
    runs: &'a [Map<String, Value>],
    run_id: &str,
) -> Option<Vec<&'a Map<String, Value>>> {
    let ended = runs.iter().find(|run| text(run, "id") == Some(run_id))?;
    Some(
        runs.iter()
            .filter(|run| ordinal(run) > ordinal(ended))
            .collect(),
    )
}

/// The message a later cancelled run carried, which a send may have moved into the ended run:
/// read next, and the run does not follow when it did (`moved_into`).
pub fn moved_message(run: &Map<String, Value>) -> Option<&str> {
    if text(run, "status") != Some("cancelled") {
        return None;
    }
    text(run, "userMessageId")
}

/// Whether the cancelled run's `message` moved into the ended run `run_id`.
pub fn moved_into(message: Option<&Map<String, Value>>, run_id: &str) -> bool {
    message.is_some_and(|message| text(message, "runId") == Some(run_id))
}

/// Whether a user message a later run carries is an automatic one: a notification or a
/// delegated result.
pub fn automatic(message: &Map<String, Value>) -> bool {
    message.contains_key("notification") || message.contains_key("delegatedCompletion")
}

/// What the runs that follow the ended run decide, with the ids of the automatic messages read
/// for them and whether a person's message is among them: `None` when nothing stops the settle.
pub fn following(
    following: &[&Map<String, Value>],
    automatic: &std::collections::HashSet<String>,
    person: bool,
) -> Option<Decision> {
    if following.is_empty() {
        return None;
    }
    if person
        || following
            .iter()
            .any(|run| !text(run, "userMessageId").is_some_and(|id| automatic.contains(id)))
    {
        return Some(Decision::Leave);
    }
    if following.iter().any(|run| {
        let status = text(run, "status").unwrap_or_default();
        status != "queued" && !is_terminal(status)
    }) {
        return Some(Decision::Wait);
    }
    // A wake cancelled before it started did nothing.
    if following.iter().any(|run| {
        let status = text(run, "status").unwrap_or_default();
        status != "queued"
            && status != "completed"
            && !(status == "cancelled" && run.get("startedAt").is_none_or(Value::is_null))
    }) {
        return Some(Decision::Leave);
    }
    None
}
