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
