//! What the thread commands read besides the thread itself, as much of each as the decisions
//! read: its runs, runtime requests, provider sessions and the like
//! (`ProjectionStoreV2.getThreadRecords`). `tern-server-threads`' `records` reads them from the
//! projection tables.

/// A run, as much as the decisions read.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub ordinal: i64,
    pub status: String,
    pub user_message_id: Option<String>,
    pub delegated_completion: bool,
}

/// `isActiveRun`'s complement: a run that ended.
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// A pending runtime request.
#[derive(Debug, Clone)]
pub struct Request {
    pub kind: String,
    pub capability: Option<String>,
}

/// A thread's records for the decisions.
#[derive(Debug, Default)]
pub struct Work {
    pub runs: Vec<Run>,
    pub pending_requests: Vec<Request>,
    /// App-owned delegated tasks whose child thread still works.
    pub running_delegated_tasks: bool,
    /// App-owned delegated tasks that belong to a run, whose cohort a delete or archive disposes.
    pub cohort_tasks: bool,
    /// Link requests still waiting for an answer.
    pub pending_link_requests: bool,
    /// Turn items and provider threads that can hold background work.
    pub background_work: bool,
}

impl Work {
    pub fn latest_run(&self) -> Option<&Run> {
        self.runs.iter().max_by_key(|run| run.ordinal)
    }

    /// `threadHasUnfinishedWork`.
    pub fn unfinished(&self) -> bool {
        self.runs.iter().any(|run| !is_terminal(&run.status)) || !self.pending_requests.is_empty()
    }

    /// Runs with a delegated completion cohort.
    pub fn cohorts(&self) -> bool {
        self.cohort_tasks || self.runs.iter().any(|run| run.delegated_completion)
    }
}

/// A provider session bound to a thread, as the detach decisions read it
/// (`getThreadProviderContext`'s `providerSessions`).
#[derive(Debug, Clone)]
pub struct BoundSession {
    pub id: String,
    pub driver: String,
    pub provider_instance_id: String,
    pub status: String,
    /// `capabilities.sessions.supportsRuntimeModeSwitchInSession`.
    pub switches_runtime_mode: bool,
    /// `capabilities.sessions.supportsMultipleProviderThreadsPerSession`.
    pub hosts_many_threads: bool,
}

/// A queued run's message, as the settle and snooze decisions read it.
#[derive(Debug, Clone)]
pub struct QueuedMessage {
    pub user: bool,
    pub created_by_user: bool,
    /// `notification`, `delegatedCompletion` or `scheduledTaskId` is set.
    pub automatic: bool,
}

/// Whether detaching `sessions` would end background work of the thread, as
/// `sessionHasBackgroundWork` asks each session: `running` holds the session of each piece of
/// running work, `None` where it is not recorded, which counts since nothing confirms it
/// survives. Detaching no session ends nothing.
pub fn ends_background<'a>(
    running: impl IntoIterator<Item = Option<&'a str>>,
    sessions: &[&str],
) -> bool {
    !sessions.is_empty()
        && running
            .into_iter()
            .any(|session| session.is_none_or(|session| sessions.contains(&session)))
}

/// Whether the run's turn is under way.
pub fn under_way(run: &Run) -> bool {
    matches!(run.status.as_str(), "preparing" | "starting" | "running")
}

/// Whether a settle's check (`awaitedSessionWork`) looks for background work at all: no run is
/// under way, and the latest run that is not queued ended or waits.
pub fn may_await_background_work(runs: &[Run]) -> bool {
    if runs.iter().any(under_way) {
        return false;
    }
    runs.iter()
        .filter(|run| run.status != "queued")
        .max_by_key(|run| run.ordinal)
        .is_some_and(|run| {
            matches!(
                run.status.as_str(),
                "cancelled" | "completed" | "failed" | "interrupted" | "waiting"
            )
        })
}

/// The background work `derivePendingBackgroundWork` finds, in the order it reads it: the
/// provider threads' pending tasks first, then the running turn items, each id once. It asks
/// whether any of it holds completion (`backgroundWorkHoldsCompletion`), the work a settle would
/// end.
#[derive(Debug, Default)]
pub struct Awaited {
    listed: std::collections::HashSet<String>,
}

impl Awaited {
    /// Whether a pending task of `provider_threads` holds: subagents and other background tasks
    /// do, commands and monitors only when the agent awaits them. A task without an id is
    /// skipped; a kind upstream does not know decodes as a background task.
    pub fn tasks_hold<'a>(
        &mut self,
        provider_threads: impl IntoIterator<Item = &'a serde_json::Value>,
    ) -> bool {
        for task in provider_threads
            .into_iter()
            .filter_map(|thread| thread["pendingBackgroundTasks"].as_array())
            .flatten()
        {
            let Some(id) = task["taskId"].as_str().filter(|id| !id.is_empty()) else {
                continue;
            };
            if !self.listed.insert(id.to_owned()) {
                continue;
            }
            let command = matches!(task["kind"].as_str(), Some("command" | "monitor"));
            if task["awaited"] == true || !command {
                return true;
            }
        }
        false
    }

    /// Whether a running turn item of `items` holds: any but a command, which never holds from
    /// an item. Delegated tasks run in their own thread and survive, so app-owned subagents do
    /// not count, nor persistent dynamic tools, nor the items of a rolled-back run. An item is
    /// known by its native id, else its own.
    pub fn items_hold(&mut self, items: &[serde_json::Value], runs: &[Run]) -> bool {
        let rolled_back: Vec<&str> = runs
            .iter()
            .filter(|run| run.status == "rolled_back")
            .map(|run| run.id.as_str())
            .collect();
        for item in items {
            let kind = item["type"].as_str().unwrap_or_default();
            if (kind == "subagent" && item["origin"] == "app_owned")
                || (kind == "dynamic_tool" && item["input"]["persistent"] == true)
                || item["runId"]
                    .as_str()
                    .is_some_and(|run| rolled_back.contains(&run))
            {
                continue;
            }
            let id = item["nativeItemRef"]["nativeId"]
                .as_str()
                .filter(|id| !id.is_empty())
                .or_else(|| item["id"].as_str())
                .unwrap_or_default();
            if !self.listed.insert(id.to_owned()) {
                continue;
            }
            if kind != "command_execution" {
                return true;
            }
        }
        false
    }
}
