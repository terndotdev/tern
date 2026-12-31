//! Git checkpoints in own mode, ported from upstream's `orchestration-v2/CheckpointService.ts`,
//! `checkpointing/`, `workspace/WorkspaceFolders.ts`, `vcs/checkpointCaptureIndex.ts`, and
//! `vcs/GitVcsDriver.ts` (and replacing `bridge/src/checkpoints.ts`).
//!
//! All eight operations run directly in Rust with no bridge:
//! - [`Checkpoints::capture_baseline`]
//! - [`Checkpoints::capture`]
//! - [`Checkpoints::thread_workspace`]
//! - [`Checkpoints::repository_scopes`]
//! - [`Checkpoints::discard_repository_snapshots`]
//! - [`Checkpoints::restore`]
//! - [`Checkpoints::delete_stale_refs`]
//! - [`Checkpoints::turn_diff`]

pub mod capture_index;
pub mod diffs;
pub mod driver;
pub mod folders;
pub mod process;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use tern_server_ids as ids;
use tern_server_wire::Answer;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio::task::JoinSet;

use self::diffs::{is_git_import, parse_turn_diff_files_from_numstat};
use self::driver::{
    CaptureCheckpointInput, CheckpointRange, DiffCheckpointsInput, DiffFormat, GitCheckpointDriver,
};
use self::folders::{ThreadRef, ThreadStores, nested_scope_paths};
use self::process::VcsError;

const BASELINE_CAPTURE_BUDGET: Duration = Duration::from_secs(5);
const REPOSITORY_SCOPE_CONCURRENCY: usize = 6;
const CAPTURE_TIMEOUTS_CAPACITY: usize = 128;

#[derive(Debug, Clone, Copy)]
struct LastCapture {
    count: u64,
    timed_out: bool,
}

#[derive(Debug, Clone)]
struct RepositoryState {
    ordinal: i64,
    clean_head: Option<String>,
    /// Epoch seconds.
    seen_at: i64,
}

/// Input to [`Checkpoints::capture_baseline`].
pub struct BaselineInput {
    pub scope: Map<String, Value>,
    pub ordinal_within_scope: i64,
    pub source_ordinal_within_scope: Option<i64>,
    pub thread: Option<ThreadRef>,
    pub stores: ThreadStores,
}

/// Input to [`Checkpoints::capture`].
pub struct CaptureInput {
    pub scope: Map<String, Value>,
    pub run_id: String,
    pub node_id: String,
    pub ordinal: i64,
    pub requested_at: Value,
    pub captured_at: Value,
    /// Ordinals a runless baseline must not overwrite.
    pub preserved: Vec<i64>,
    /// Recorded `manual` repository scopes for this thread.
    pub repository_scopes: Vec<Map<String, Value>>,
    /// Repository scope ids that already have the run's baseline recorded.
    pub repository_scopes_with_baseline: Vec<String>,
    pub thread: Option<ThreadRef>,
    pub stores: ThreadStores,
    /// A side chat's turn (`forceMissing`): it shares its parent's worktree, so a snapshot would
    /// capture the parent's edits. Its checkpoints are recorded as missing, the folder unread.
    pub force_missing: bool,
}

/// One tracked Git folder's capture returned by [`Checkpoints::capture`].
pub struct RepositoryCapture {
    pub scope: Option<Map<String, Value>>,
    pub baseline: Option<Map<String, Value>>,
    pub checkpoint: Map<String, Value>,
}

/// Result of [`Checkpoints::capture`].
pub struct CapturedCheckpoints {
    pub repositories: Vec<RepositoryCapture>,
    pub thread_start: Option<Map<String, Value>>,
    pub baseline: Option<Map<String, Value>>,
    pub checkpoint: Map<String, Value>,
}

/// One target passed to [`Checkpoints::restore`].
pub struct RestoreTarget {
    pub scope: Map<String, Value>,
    pub checkpoint: Map<String, Value>,
}

/// Result of [`Checkpoints::restore`].
pub struct RestoreOutcome {
    pub restored: bool,
    /// `Some(GIT_INDEX_LOCKED_DETAIL)` when Git's index lock caused the failure; `None` lets the
    /// caller use its generic rollback failure message.
    pub message: Option<String>,
    pub cause: Option<String>,
}

/// Stateful checkpoint service held by the server.
pub struct Checkpoints {
    driver: Arc<GitCheckpointDriver>,
    /// Per-folder async lock (`KeyedLock<string>`).
    workspace_locks: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    /// Consecutive capture timeouts per folder, bounded to [`CAPTURE_TIMEOUTS_CAPACITY`].
    capture_timeouts: Mutex<HashMap<String, u32>>,
    /// Monotonic count and timeout flag of the latest capture per folder.
    last_captures: Mutex<HashMap<String, LastCapture>>,
    /// Known clean-head state per repository scope id.
    repository_states: Mutex<HashMap<String, RepositoryState>>,
}

impl Default for Checkpoints {
    fn default() -> Self {
        Self {
            driver: Arc::new(GitCheckpointDriver::new()),
            workspace_locks: Mutex::default(),
            capture_timeouts: Mutex::default(),
            last_captures: Mutex::default(),
            repository_states: Mutex::default(),
        }
    }
}

const STATE_ERROR: &str = "Checkpoint state is unavailable. Restart the server before retrying.";
const WORKER_ERROR: &str = "A checkpoint worker stopped. Restart the server and retry.";

fn state<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>, &'static str> {
    mutex.lock().map_err(|_| STATE_ERROR)
}

fn state_error(cwd: &str) -> VcsError {
    VcsError::Storage {
        operation: "GitVcsDriver.checkpoints".into(),
        cwd: cwd.into(),
        stage: "lock",
        detail: STATE_ERROR.into(),
    }
}

impl Checkpoints {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn workspace_lock(&self, cwd: &str) -> Result<Arc<AsyncMutex<()>>, &'static str> {
        Ok(state(&self.workspace_locks)?
            .entry(cwd.to_owned())
            .or_default()
            .clone())
    }

    fn captures_so_far(&self, cwd: &str) -> Result<u64, &'static str> {
        Ok(state(&self.last_captures)?
            .get(cwd)
            .map_or(0, |entry| entry.count))
    }

    fn record_capture_outcome(
        &self,
        cwd: &str,
        result: &Result<Option<CheckpointRange>, CaptureError>,
        baseline: bool,
    ) -> Result<(), &'static str> {
        let timed_out = result.as_ref().is_err_and(CaptureError::is_timeout);
        let mut timeouts = state(&self.capture_timeouts)?;
        let mut captures = state(&self.last_captures)?;
        if timed_out {
            if timeouts.len() >= CAPTURE_TIMEOUTS_CAPACITY
                && !timeouts.contains_key(cwd)
                && let Some(key) = timeouts.keys().next().cloned()
            {
                timeouts.remove(&key);
            }
            let streak = timeouts.entry(cwd.to_owned()).or_default();
            *streak = streak.saturating_add(1);
        } else {
            timeouts.remove(cwd);
        }
        let count = captures
            .get(cwd)
            .map_or(0, |entry| entry.count)
            .saturating_add(1);
        captures.insert(
            cwd.to_owned(),
            LastCapture {
                count,
                timed_out: timed_out && !baseline,
            },
        );
        Ok(())
    }

    fn note_repository_state(
        &self,
        scope_id: &str,
        ordinal: i64,
        clean_head: Option<String>,
    ) -> Result<(), &'static str> {
        let seen_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        state(&self.repository_states)?.insert(
            scope_id.to_owned(),
            RepositoryState {
                ordinal,
                clean_head,
                seen_at,
            },
        );
        Ok(())
    }

    /// `checkpoints.threadWorkspace`: the tracked folders the thread reaches, or `None` when
    /// there are none or they cannot be read.
    pub fn thread_workspace(&self, thread: &ThreadRef, stores: &ThreadStores) -> Option<Value> {
        match folders::for_thread(thread, stores) {
            Ok(workspace) => workspace.to_runtime_workspace(),
            Err(error) => {
                tracing::warn!(%error, "could not resolve the thread's tracked folders");
                None
            }
        }
    }

    /// `checkpoints.repositoryScopes` (`repositoryScopesIfReadable`): tracked Git folders and
    /// submodules under `root_scope`, or `None` when unreadable.
    pub fn repository_scopes(
        &self,
        root_scope: &Map<String, Value>,
        thread: Option<&ThreadRef>,
        stores: &ThreadStores,
    ) -> Option<Vec<Map<String, Value>>> {
        let Some(thread) = thread else {
            return Some(Vec::new());
        };
        let workspace = match folders::for_thread(thread, stores) {
            Ok(workspace) => workspace,
            Err(error) => {
                tracing::warn!(
                    thread_id = text(root_scope, "threadId"),
                    %error,
                    "orchestration V2 repository checkpoint scopes unavailable"
                );
                return None;
            }
        };
        let subs = folders::submodules(thread, stores, &workspace.folders);
        let thread_id = text(root_scope, "threadId");
        let run_id = root_scope.get("runId").cloned().unwrap_or(Value::Null);
        let node_id = root_scope.get("nodeId").cloned().unwrap_or(Value::Null);
        let parent_scope_id = root_scope.get("id").cloned().unwrap_or(Value::Null);
        let provider_thread_id = root_scope
            .get("providerThreadId")
            .cloned()
            .unwrap_or(Value::Null);
        let created_at = root_scope.get("createdAt").cloned().unwrap_or(Value::Null);

        let scopes = workspace
            .folders
            .into_iter()
            .filter(|folder| folder.is_git_repository)
            .chain(subs)
            .map(|folder| {
                let repository_path = folder
                    .repository_path
                    .unwrap_or_else(|| folder.path.clone());
                let id = ids::checkpoint_scope(thread_id, &format!("repository:{repository_path}"));
                let mut scope = Map::new();
                scope.insert("id".to_owned(), json!(id));
                scope.insert("threadId".to_owned(), json!(thread_id));
                scope.insert("runId".to_owned(), run_id.clone());
                scope.insert("nodeId".to_owned(), node_id.clone());
                scope.insert("parentScopeId".to_owned(), parent_scope_id.clone());
                scope.insert("providerThreadId".to_owned(), provider_thread_id.clone());
                scope.insert("kind".to_owned(), json!("manual"));
                scope.insert("ordinalWithinParent".to_owned(), json!(1));
                scope.insert("advancesAppRunCount".to_owned(), json!(false));
                scope.insert("cwd".to_owned(), json!(folder.path));
                scope.insert("label".to_owned(), json!(folder.name));
                scope.insert("repositoryPath".to_owned(), json!(repository_path));
                scope.insert("createdAt".to_owned(), created_at.clone());
                scope
            })
            .collect();
        Some(scopes)
    }

    fn repository_scopes_or_empty(
        &self,
        root_scope: &Map<String, Value>,
        thread: Option<&ThreadRef>,
        stores: &ThreadStores,
    ) -> Vec<Map<String, Value>> {
        self.repository_scopes(root_scope, thread, stores)
            .unwrap_or_default()
    }

    /// `checkpoints.captureBaseline` (`CheckpointServiceV2.captureBaseline`).
    pub async fn capture_baseline(self: &Arc<Self>, input: BaselineInput) -> Result<(), String> {
        let repositories =
            self.repository_scopes_or_empty(&input.scope, input.thread.as_ref(), &input.stores);
        if repositories.is_empty() {
            return self
                .capture_scope_baseline(
                    &input.scope,
                    input.ordinal_within_scope,
                    input.source_ordinal_within_scope,
                    None,
                )
                .await;
        }
        let nested = compute_nested(&input.scope, &repositories);
        let root_exclude = nested.get(text(&input.scope, "id")).cloned();
        let root_fut = self.capture_scope_baseline(
            &input.scope,
            input.ordinal_within_scope,
            input.source_ordinal_within_scope,
            root_exclude.as_deref(),
        );
        let repos_fut =
            self.capture_repository_baselines(&repositories, input.ordinal_within_scope, &nested);
        let (root_res, ()) = tokio::join!(root_fut, repos_fut);
        root_res
    }

    async fn capture_scope_baseline(
        &self,
        scope: &Map<String, Value>,
        ordinal_within_scope: i64,
        source_ordinal_within_scope: Option<i64>,
        exclude_paths: Option<&[String]>,
    ) -> Result<(), String> {
        let scope_id = text(scope, "id");
        let cwd = text(scope, "cwd");
        let lock = self.workspace_lock(cwd)?;
        let _guard = lock.lock().await;

        let is_repo =
            self.driver.is_git_repository(cwd).await.map_err(|error| {
                baseline_error(scope_id, ordinal_within_scope, &error.to_string())
            })?;
        if !is_repo {
            return Ok(());
        }

        let checkpoint_ref = ids::checkpoint_ref(scope_id, ordinal_within_scope);
        let exists = self
            .driver
            .has_checkpoint_ref(cwd, &checkpoint_ref)
            .await
            .map_err(|error| baseline_error(scope_id, ordinal_within_scope, &error.to_string()))?;
        if exists {
            return Ok(());
        }

        if let Some(source_ordinal) = source_ordinal_within_scope {
            let from_ref = ids::checkpoint_ref(scope_id, source_ordinal);
            let copied = tokio::time::timeout(
                BASELINE_CAPTURE_BUDGET,
                self.driver
                    .copy_checkpoint_ref(cwd, &from_ref, &checkpoint_ref),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false);
            if copied {
                return Ok(());
            }
        }

        if state(&self.capture_timeouts)?
            .get(cwd)
            .copied()
            .unwrap_or_default()
            >= 2
        {
            tracing::warn!(
                scope_id,
                ordinal_within_scope,
                "orchestration V2 checkpoint baseline skipped after repeated capture timeouts"
            );
            return Ok(());
        }

        let result = self
            .capture_workspace_checkpoint(
                CaptureCheckpointInput {
                    cwd,
                    checkpoint_ref: &checkpoint_ref,
                    previous_checkpoint_ref: None,
                    exclude_paths,
                },
                true,
            )
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(CaptureError::Vcs(error)) if error.is_unsupported() => Ok(()),
            Err(error) => Err(baseline_error(
                scope_id,
                ordinal_within_scope,
                &error.to_string(),
            )),
        }
    }

    async fn capture_repository_baselines(
        self: &Arc<Self>,
        scopes: &[Map<String, Value>],
        ordinal_within_scope: i64,
        nested: &HashMap<String, Vec<String>>,
    ) {
        let sem = Arc::new(Semaphore::new(REPOSITORY_SCOPE_CONCURRENCY));
        let fut = async {
            let mut set = JoinSet::new();
            for scope in scopes {
                let this = self.clone();
                let sem = sem.clone();
                let scope = scope.clone();
                let exclude = nested.get(text(&scope, "id")).cloned();
                set.spawn(async move {
                    let Ok(_permit) = sem.acquire_owned().await else {
                        return;
                    };
                    if let Err(error) = this
                        .note_repository_baseline(&scope, ordinal_within_scope, exclude.as_deref())
                        .await
                    {
                        tracing::warn!(
                            scope_id = text(&scope, "id"),
                            %error,
                            "orchestration V2 repository baseline capture failed"
                        );
                    }
                });
            }
            while let Some(result) = set.join_next().await {
                if result.is_err() {
                    tracing::warn!("{WORKER_ERROR}");
                }
            }
        };
        if tokio::time::timeout(BASELINE_CAPTURE_BUDGET, fut)
            .await
            .is_err()
        {
            tracing::warn!(
                scope_count = scopes.len(),
                "orchestration V2 repository baselines ran out of time; the rest start without one"
            );
        }
    }

    async fn note_repository_baseline(
        &self,
        scope: &Map<String, Value>,
        ordinal_within_scope: i64,
        exclude_paths: Option<&[String]>,
    ) -> Result<(), VcsError> {
        let scope_id = text(scope, "id");
        let cwd = text(scope, "cwd");
        let lock = self.workspace_lock(cwd).map_err(|_| state_error(cwd))?;
        let _guard = lock.lock().await;

        if state(&self.repository_states)
            .map_err(|_| state_error(cwd))?
            .get(scope_id)
            .is_some_and(|state| state.ordinal == ordinal_within_scope)
        {
            return Ok(());
        }
        let clean_head = self.driver.resolve_clean_head(cwd).await?;
        if clean_head.is_none() {
            let checkpoint_ref = ids::checkpoint_ref(scope_id, ordinal_within_scope);
            if !self.driver.has_checkpoint_ref(cwd, &checkpoint_ref).await? {
                self.driver
                    .capture_checkpoint(&CaptureCheckpointInput {
                        cwd,
                        checkpoint_ref: &checkpoint_ref,
                        previous_checkpoint_ref: None,
                        exclude_paths,
                    })
                    .await?;
            }
        }
        self.note_repository_state(scope_id, ordinal_within_scope, clean_head)
            .map_err(|_| state_error(cwd))?;
        Ok(())
    }

    async fn capture_workspace_checkpoint(
        &self,
        input: CaptureCheckpointInput<'_>,
        baseline: bool,
    ) -> Result<Option<CheckpointRange>, CaptureError> {
        let cwd = input.cwd;
        let result = if baseline {
            match tokio::time::timeout(
                BASELINE_CAPTURE_BUDGET,
                self.driver.capture_checkpoint(&input),
            )
            .await
            {
                Ok(Ok(range)) => Ok(range),
                Ok(Err(error)) => Err(CaptureError::Vcs(error)),
                Err(_) => Err(CaptureError::Timeout),
            }
        } else {
            self.driver
                .capture_checkpoint(&input)
                .await
                .map_err(CaptureError::Vcs)
        };
        self.record_capture_outcome(cwd, &result, baseline)
            .map_err(|_| CaptureError::Vcs(state_error(cwd)))?;
        result
    }

    async fn probe_repository(&self, scope: &Map<String, Value>) -> &'static str {
        let cwd = text(scope, "cwd");
        match self.driver.is_git_repository(cwd).await {
            Ok(true) => "repository",
            Ok(false) => "missing",
            Err(error) => {
                tracing::warn!(
                    scope_id = text(scope, "id"),
                    %error,
                    "orchestration V2 checkpoint repository probe failed"
                );
                "error"
            }
        }
    }

    async fn materialize_baseline_checkpoint(
        &self,
        scope: &Map<String, Value>,
        ordinal_within_scope: i64,
        node_id: &str,
        captured_at: &Value,
        force_missing: bool,
    ) -> Result<Map<String, Value>, &'static str> {
        let cwd = text(scope, "cwd");
        let scope_id = text(scope, "id");
        let lock = self.workspace_lock(cwd)?;
        let _guard = lock.lock().await;

        let mut checkpoint_ref = ids::checkpoint_ref(scope_id, ordinal_within_scope);
        let checkpoint_id = ids::checkpoint(scope_id, ordinal_within_scope);
        let repository = if force_missing {
            "missing"
        } else {
            self.probe_repository(scope).await
        };
        if repository == "repository" {
            checkpoint_ref = self.driver.stored_checkpoint_ref(cwd, checkpoint_ref).await;
        }
        let status = if repository == "repository" {
            match self.driver.has_checkpoint_ref(cwd, &checkpoint_ref).await {
                Ok(true) => "ready",
                Ok(false) => "missing",
                Err(error) => {
                    tracing::warn!(
                        scope_id,
                        checkpoint_ref,
                        %error,
                        "orchestration V2 baseline ref lookup failed"
                    );
                    "error"
                }
            }
        } else {
            repository
        };
        Ok(make_checkpoint(
            &checkpoint_id,
            scope,
            None,
            node_id,
            None,
            ordinal_within_scope,
            None,
            &checkpoint_ref,
            status,
            Vec::new(),
            captured_at,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn capture_summarized(
        &self,
        scope: &Map<String, Value>,
        run_id: Option<&str>,
        node_id: &str,
        ordinal_within_scope: i64,
        app_run_ordinal: Option<i64>,
        captured_at: &Value,
        exclude_paths: Option<&[String]>,
        captures_before_lock: u64,
        clean_head: Option<&str>,
        force_missing: bool,
    ) -> Result<(Map<String, Value>, bool), &'static str> {
        let cwd = text(scope, "cwd");
        let scope_id = text(scope, "id");
        let lock = self.workspace_lock(cwd)?;
        let _guard = lock.lock().await;

        let checkpoint_id = ids::checkpoint(scope_id, ordinal_within_scope);
        let parent_checkpoint_id =
            (ordinal_within_scope > 0).then(|| ids::checkpoint(scope_id, ordinal_within_scope - 1));
        let checkpoint_ref = ids::checkpoint_ref(scope_id, ordinal_within_scope);
        let previous_checkpoint_ref =
            ids::checkpoint_ref(scope_id, (ordinal_within_scope - 1).max(0));

        let repository = if force_missing {
            "missing"
        } else {
            self.probe_repository(scope).await
        };
        if repository != "repository" {
            return Ok((
                make_checkpoint(
                    &checkpoint_id,
                    scope,
                    run_id,
                    node_id,
                    parent_checkpoint_id.as_deref(),
                    ordinal_within_scope,
                    app_run_ordinal,
                    &checkpoint_ref,
                    repository,
                    Vec::new(),
                    captured_at,
                ),
                false,
            ));
        }
        // The turn before this one may have been captured before #910.
        let previous_checkpoint_ref = self
            .driver
            .stored_checkpoint_ref(cwd, previous_checkpoint_ref)
            .await;

        let timed_out_while_waiting = clean_head.is_none()
            && state(&self.last_captures)?
                .get(cwd)
                .is_some_and(|last| last.timed_out && last.count > captures_before_lock);

        enum SnapshotResult {
            Ready(Option<Option<CheckpointRange>>), // Some(range) when capture_workspace ran, None when capture_head ran
            Status(&'static str),
        }

        let captured = if timed_out_while_waiting {
            tracing::warn!(
                scope_id,
                checkpoint_ref,
                "orchestration V2 checkpoint capture skipped after a capture timed out in its folder"
            );
            SnapshotResult::Status("error")
        } else if let Some(head) = clean_head {
            match self
                .driver
                .capture_head_checkpoint(cwd, &checkpoint_ref, head, None)
                .await
            {
                Ok(()) => SnapshotResult::Ready(None),
                Err(error) if error.is_unsupported() => SnapshotResult::Status("missing"),
                Err(error) => {
                    tracing::warn!(
                        scope_id,
                        checkpoint_ref,
                        %error,
                        "orchestration V2 checkpoint capture failed"
                    );
                    SnapshotResult::Status("error")
                }
            }
        } else {
            let prev = (ordinal_within_scope > 0).then_some(previous_checkpoint_ref.as_str());
            match self
                .capture_workspace_checkpoint(
                    CaptureCheckpointInput {
                        cwd,
                        checkpoint_ref: &checkpoint_ref,
                        previous_checkpoint_ref: prev,
                        exclude_paths,
                    },
                    false,
                )
                .await
            {
                Ok(range) => SnapshotResult::Ready(Some(range)),
                Err(CaptureError::Vcs(error)) if error.is_unsupported() => {
                    SnapshotResult::Status("missing")
                }
                Err(error) => {
                    tracing::warn!(
                        scope_id,
                        checkpoint_ref,
                        %error,
                        "orchestration V2 checkpoint capture failed"
                    );
                    SnapshotResult::Status("error")
                }
            }
        };

        let range_known = match captured {
            SnapshotResult::Status(status) => {
                return Ok((
                    make_checkpoint(
                        &checkpoint_id,
                        scope,
                        run_id,
                        node_id,
                        parent_checkpoint_id.as_deref(),
                        ordinal_within_scope,
                        app_run_ordinal,
                        &checkpoint_ref,
                        status,
                        Vec::new(),
                        captured_at,
                    ),
                    false,
                ));
            }
            SnapshotResult::Ready(range_known) => range_known,
        };

        let (previous_exists, range_opt) = match range_known {
            Some(Some(range)) => (true, Some(range)),
            Some(None) => (false, None),
            None => {
                let exists = match self
                    .driver
                    .has_checkpoint_ref(cwd, &previous_checkpoint_ref)
                    .await
                {
                    Ok(exists) => exists,
                    Err(error) => {
                        tracing::warn!(
                            scope_id,
                            checkpoint_ref = previous_checkpoint_ref,
                            %error,
                            "orchestration V2 previous checkpoint ref lookup failed"
                        );
                        false
                    }
                };
                (exists, None)
            }
        };

        let files: Option<Vec<Value>> =
            if !previous_exists || range_opt.as_ref().is_some_and(|r| r.unchanged) {
                Some(Vec::new())
            } else {
                let diff_input = DiffCheckpointsInput {
                    cwd,
                    from_checkpoint_ref: &previous_checkpoint_ref,
                    to_checkpoint_ref: &checkpoint_ref,
                    fallback_from_to_head: false,
                    ignore_whitespace: false,
                    format: DiffFormat::Numstat,
                    max_output_bytes: None,
                    file_paths: None,
                    exclude_paths,
                    range: range_opt.as_ref(),
                };
                let diff_fut = self.driver.diff_checkpoints(&diff_input);
                let authored_fut = async {
                    match self
                        .driver
                        .list_authored_paths(
                            cwd,
                            &previous_checkpoint_ref,
                            &checkpoint_ref,
                            range_opt.as_ref(),
                        )
                        .await
                    {
                        Ok(paths) => paths,
                        Err(error) => {
                            tracing::warn!(
                                scope_id,
                                checkpoint_ref,
                                %error,
                                "orchestration V2 checkpoint authored paths failed"
                            );
                            None
                        }
                    }
                };
                let (diff_res, authored) = tokio::join!(diff_fut, authored_fut);
                match diff_res {
                    Ok(numstat) => Some(
                        parse_turn_diff_files_from_numstat(&numstat)
                            .into_iter()
                            .filter(|file| !is_git_import(file, authored.as_ref()))
                            .map(|file| {
                                let mut entry = Map::new();
                                entry.insert("path".to_owned(), json!(file.path));
                                entry.insert("kind".to_owned(), json!("modified"));
                                entry.insert("additions".to_owned(), json!(file.additions));
                                entry.insert("deletions".to_owned(), json!(file.deletions));
                                Value::Object(entry)
                            })
                            .collect(),
                    ),
                    Err(error) => {
                        tracing::warn!(
                            scope_id,
                            checkpoint_ref,
                            %error,
                            "orchestration V2 checkpoint diff summary failed"
                        );
                        None
                    }
                }
            };

        let summary_failed = files.is_none();
        Ok((
            make_checkpoint(
                &checkpoint_id,
                scope,
                run_id,
                node_id,
                parent_checkpoint_id.as_deref(),
                ordinal_within_scope,
                app_run_ordinal,
                &checkpoint_ref,
                "ready",
                files.unwrap_or_default(),
                captured_at,
            ),
            summary_failed,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn capture_repository(
        &self,
        scope: &Map<String, Value>,
        run_id: &str,
        node_id: &str,
        ordinal_within_scope: i64,
        captured_at: &Value,
        baseline_captured_at: &Value,
        baseline_recorded: bool,
        exclude_paths: Option<&[String]>,
    ) -> Result<Option<(Option<Map<String, Value>>, Map<String, Value>)>, &'static str> {
        let cwd = text(scope, "cwd");
        let scope_id = text(scope, "id");
        let baseline_ordinal = ordinal_within_scope - 1;
        let captures_before_lock = self.captures_so_far(cwd)?;

        let (changed, clean_head) = {
            let lock = self.workspace_lock(cwd)?;
            let _guard = lock.lock().await;
            let clean_head = self.driver.resolve_clean_head(cwd).await.ok().flatten();
            let stored = state(&self.repository_states)?.get(scope_id).cloned();
            let known = stored.filter(|state| state.ordinal == baseline_ordinal);
            let clean_at_start = known.as_ref().and_then(|s| s.clean_head.as_deref());
            if let (Some(ch), Some(start)) = (clean_head.as_deref(), clean_at_start)
                && ch == start
            {
                (false, clean_head)
            } else {
                let baseline_ref = ids::checkpoint_ref(scope_id, baseline_ordinal);
                let baseline_exists = self
                    .driver
                    .has_checkpoint_ref(cwd, &baseline_ref)
                    .await
                    .unwrap_or(false);
                if !baseline_exists {
                    if let (Some(known_state), Some(start_head)) = (&known, clean_at_start) {
                        let _ = self
                            .driver
                            .capture_head_checkpoint(
                                cwd,
                                &baseline_ref,
                                start_head,
                                Some(known_state.seen_at),
                            )
                            .await;
                        (true, clean_head)
                    } else if clean_head.is_some() {
                        (false, clean_head)
                    } else {
                        (true, clean_head)
                    }
                } else {
                    (true, clean_head)
                }
            }
        };

        if !changed {
            self.note_repository_state(scope_id, ordinal_within_scope, clean_head)?;
            return Ok(None);
        }

        let baseline = if baseline_recorded {
            None
        } else {
            Some(
                self.materialize_baseline_checkpoint(
                    scope,
                    baseline_ordinal,
                    node_id,
                    baseline_captured_at,
                    false,
                )
                .await?,
            )
        };

        let (checkpoint, summary_failed) = self
            .capture_summarized(
                scope,
                Some(run_id),
                node_id,
                ordinal_within_scope,
                None,
                captured_at,
                exclude_paths,
                captures_before_lock,
                clean_head.as_deref(),
                false,
            )
            .await?;

        if text(&checkpoint, "status") != "ready" {
            state(&self.repository_states)?.remove(scope_id);
            return Ok(Some((baseline, checkpoint)));
        }

        self.note_repository_state(scope_id, ordinal_within_scope, clean_head)?;

        let files_empty = checkpoint
            .get("files")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty);
        let baseline_ok = baseline
            .as_ref()
            .is_none_or(|b| text(b, "status") == "ready");
        Ok(if !summary_failed && files_empty && baseline_ok {
            None
        } else {
            Some((baseline, checkpoint))
        })
    }

    /// `checkpoints.capture`: captures the root scope (threadStart, baseline, run checkpoint) and
    /// each tracked Git repository that changed.
    pub async fn capture(
        self: &Arc<Self>,
        input: CaptureInput,
    ) -> Result<CapturedCheckpoints, String> {
        let scope = input.scope;
        let baseline_ordinal = (input.ordinal - 1).max(0);
        let repository_scopes =
            self.repository_scopes_or_empty(&scope, input.thread.as_ref(), &input.stores);
        let nested = if repository_scopes.is_empty() {
            HashMap::new()
        } else {
            compute_nested(&scope, &repository_scopes)
        };

        let root_exclude = nested.get(text(&scope, "id")).cloned();
        let root_fut = async {
            let cwd = text(&scope, "cwd");
            let captures_before_lock = self.captures_so_far(cwd)?;
            let thread_start = if baseline_ordinal == 0 || input.preserved.contains(&0) {
                None
            } else {
                Some(
                    self.materialize_baseline_checkpoint(
                        &scope,
                        0,
                        &input.node_id,
                        &input.requested_at,
                        input.force_missing,
                    )
                    .await?,
                )
            };
            let baseline = if input.preserved.contains(&baseline_ordinal) {
                None
            } else {
                Some(
                    self.materialize_baseline_checkpoint(
                        &scope,
                        baseline_ordinal,
                        &input.node_id,
                        &input.requested_at,
                        input.force_missing,
                    )
                    .await?,
                )
            };
            let (checkpoint, _) = self
                .capture_summarized(
                    &scope,
                    Some(&input.run_id),
                    &input.node_id,
                    input.ordinal,
                    Some(input.ordinal),
                    &input.captured_at,
                    root_exclude.as_deref(),
                    captures_before_lock,
                    None,
                    input.force_missing,
                )
                .await?;
            Ok::<_, &'static str>((thread_start, baseline, checkpoint))
        };

        let recorded_scopes: HashMap<String, Map<String, Value>> = input
            .repository_scopes
            .into_iter()
            .map(|recorded| (text(&recorded, "id").to_owned(), recorded))
            .collect();

        let repos_fut = async {
            let sem = Arc::new(Semaphore::new(REPOSITORY_SCOPE_CONCURRENCY));
            let mut set = JoinSet::new();
            for (order, prepared) in repository_scopes.into_iter().enumerate() {
                let this = self.clone();
                let sem = sem.clone();
                let recorded = recorded_scopes.get(text(&prepared, "id")).cloned();
                let changed = match &recorded {
                    None => true,
                    Some(rec) => {
                        text(rec, "cwd") != text(&prepared, "cwd")
                            || rec.get("label") != prepared.get("label")
                    }
                };
                let target = match recorded {
                    None => prepared,
                    Some(rec) if changed => {
                        let mut merged = prepared;
                        if let Some(v) = rec.get("runId") {
                            merged.insert("runId".to_owned(), v.clone());
                        }
                        if let Some(v) = rec.get("nodeId") {
                            merged.insert("nodeId".to_owned(), v.clone());
                        }
                        if let Some(v) = rec.get("createdAt") {
                            merged.insert("createdAt".to_owned(), v.clone());
                        }
                        merged
                    }
                    Some(rec) => rec,
                };
                let target_id = text(&target, "id").to_owned();
                let baseline_recorded = input
                    .repository_scopes_with_baseline
                    .iter()
                    .any(|id| id == &target_id);
                let exclude = nested.get(&target_id).cloned();
                let run_id = input.run_id.clone();
                let node_id = input.node_id.clone();
                let ordinal = input.ordinal;
                let captured_at = input.captured_at.clone();
                let requested_at = input.requested_at.clone();

                set.spawn(async move {
                    let _permit = sem.acquire_owned().await.map_err(|_| WORKER_ERROR)?;

                    let captured = this
                        .capture_repository(
                            &target,
                            &run_id,
                            &node_id,
                            ordinal,
                            &captured_at,
                            &requested_at,
                            baseline_recorded,
                            exclude.as_deref(),
                        )
                        .await?;
                    Ok::<_, &'static str>(captured.map(|(baseline, checkpoint)| {
                        (
                            order,
                            RepositoryCapture {
                                scope: changed.then_some(target),
                                baseline,
                                checkpoint,
                            },
                        )
                    }))
                });
            }
            let mut results = Vec::new();
            let mut failure = None;
            while let Some(res) = set.join_next().await {
                match res.unwrap_or(Err(WORKER_ERROR)) {
                    Ok(Some(item)) => results.push(item),
                    Ok(None) => {}
                    Err(error) => failure = Some(error),
                }
            }
            if let Some(error) = failure {
                return Err(error);
            }

            results.sort_by_key(|(order, _)| *order);
            Ok(results.into_iter().map(|(_, cap)| cap).collect::<Vec<_>>())
        };

        let (root, repositories) = tokio::join!(root_fut, repos_fut);
        let (thread_start, baseline, checkpoint) = root?;
        let repositories = repositories?;

        Ok(CapturedCheckpoints {
            repositories,
            thread_start,
            baseline,
            checkpoint,
        })
    }

    /// `checkpoints.restore` (`CheckpointServiceV2.restore`): checks every target first, snapshots
    /// each folder before restoring it, and rolls back already-restored folders if any restore
    /// fails.
    pub async fn restore(
        &self,
        targets: &[RestoreTarget],
        scopes: &[Map<String, Value>],
    ) -> RestoreOutcome {
        match self.restore_inner(targets, scopes).await {
            Ok(()) => RestoreOutcome {
                restored: true,
                message: None,
                cause: None,
            },
            Err(error) => RestoreOutcome {
                restored: false,
                message: error.index_locked.map(str::to_owned),
                cause: Some(error.cause),
            },
        }
    }

    async fn restore_inner(
        &self,
        targets: &[RestoreTarget],
        scopes: &[Map<String, Value>],
    ) -> Result<(), RestoreFailure> {
        for target in targets {
            let status = text(&target.checkpoint, "status");
            if status != "ready" {
                return Err(RestoreFailure {
                    index_locked: None,
                    cause: format!("Checkpoint status is {status}."),
                });
            }
            let cwd = text(&target.scope, "cwd");
            let cp_ref = text(&target.checkpoint, "ref");
            let exists = self
                .driver
                .has_checkpoint_ref(cwd, cp_ref)
                .await
                .map_err(RestoreFailure::from_vcs)?;
            if !exists {
                return Err(RestoreFailure {
                    index_locked: None,
                    cause: "Checkpoint ref is unavailable.".to_owned(),
                });
            }
        }

        let scope_pairs: Vec<(&str, &str)> = scopes
            .iter()
            .map(|scope| (text(scope, "id"), text(scope, "cwd")))
            .collect();
        let nested = nested_scope_paths(&scope_pairs);

        struct PreRewindSnapshot {
            cwd: String,
            checkpoint_ref: String,
            exclude_paths: Option<Vec<String>>,
        }

        let mut snapshots: Vec<PreRewindSnapshot> = Vec::new();
        let mut unrecovered: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut failure: Option<RestoreFailure> = None;

        for target in targets {
            let scope_id = text(&target.scope, "id");
            let cwd = text(&target.scope, "cwd");
            let exclude_paths = nested.get(scope_id).cloned();
            let pre_rewind_ref = ids::checkpoint_scope_ref(scope_id, "pre-rewind");
            let step: Result<(), RestoreFailure> = async {
                let lock = self.workspace_lock(cwd).map_err(RestoreFailure::state)?;
                let _guard = lock.lock().await;
                state(&self.repository_states)
                    .map_err(RestoreFailure::state)?
                    .remove(scope_id);

                let kept = self
                    .driver
                    .has_checkpoint_ref(cwd, &pre_rewind_ref)
                    .await
                    .map_err(RestoreFailure::from_vcs)?;
                if !kept {
                    self.driver
                        .capture_checkpoint(&CaptureCheckpointInput {
                            cwd,
                            checkpoint_ref: &pre_rewind_ref,
                            previous_checkpoint_ref: None,
                            exclude_paths: exclude_paths.as_deref(),
                        })
                        .await
                        .map_err(RestoreFailure::from_vcs)?;
                }
                snapshots.push(PreRewindSnapshot {
                    cwd: cwd.to_owned(),
                    checkpoint_ref: pre_rewind_ref,
                    exclude_paths: exclude_paths.clone(),
                });

                let restored = self
                    .driver
                    .restore_checkpoint(
                        cwd,
                        text(&target.checkpoint, "ref"),
                        false,
                        exclude_paths.as_deref(),
                    )
                    .await
                    .map_err(RestoreFailure::from_vcs)?;
                if !restored {
                    return Err(RestoreFailure {
                        index_locked: None,
                        cause: "Checkpoint ref is unavailable.".to_owned(),
                    });
                }
                Ok(())
            }
            .await;

            if let Err(err) = step {
                failure = Some(err);
                break;
            }
        }

        if failure.is_some() {
            for snapshot in snapshots.iter().rev() {
                let Ok(lock) = self.workspace_lock(&snapshot.cwd) else {
                    unrecovered.insert(snapshot.checkpoint_ref.clone());
                    tracing::warn!(
                        pre_rewind_ref = snapshot.checkpoint_ref,
                        "Cannot lock folder for rollback. Kept the pre-rewind snapshot."
                    );
                    continue;
                };
                let _guard = lock.lock().await;
                let restored = self
                    .driver
                    .restore_checkpoint(
                        &snapshot.cwd,
                        &snapshot.checkpoint_ref,
                        false,
                        snapshot.exclude_paths.as_deref(),
                    )
                    .await;
                if !matches!(restored, Ok(true)) {
                    unrecovered.insert(snapshot.checkpoint_ref.clone());

                    tracing::warn!(
                        cwd = snapshot.cwd,
                        pre_rewind_ref = snapshot.checkpoint_ref,
                        error = %restored.err().map(|error|error.to_string()).unwrap_or_else(||"Snapshot unavailable".into()),
                        "a failed rewind left a folder partly restored"
                    );
                }
            }
        }

        for snapshot in &snapshots {
            if !unrecovered.contains(&snapshot.checkpoint_ref) {
                let _ = self
                    .driver
                    .delete_checkpoint_refs(
                        &snapshot.cwd,
                        std::slice::from_ref(&snapshot.checkpoint_ref),
                    )
                    .await;
            }
        }

        match failure {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// `checkpoints.deleteStaleRefs` (`CheckpointServiceV2.deleteStaleRefs`).
    pub async fn delete_stale_refs(
        &self,
        scope: &Map<String, Value>,
        checkpoints: &[&Map<String, Value>],
    ) -> Result<(), String> {
        let cwd = text(scope, "cwd");
        let refs: Vec<String> = checkpoints
            .iter()
            .map(|cp| text(cp, "ref").to_owned())
            .collect();
        let lock = self.workspace_lock(cwd)?;
        let _guard = lock.lock().await;
        self.driver
            .delete_checkpoint_refs(cwd, &refs)
            .await
            .map_err(|error| {
                format!(
                    "Failed to delete stale checkpoint refs for scope {}: {error}",
                    text(scope, "id")
                )
            })
    }

    /// `checkpoints.discardRepositorySnapshots` (`CheckpointServiceV2.discardRepositorySnapshots`).
    pub async fn discard_repository_snapshots(
        self: &Arc<Self>,
        root_scope: &Map<String, Value>,
        thread: Option<&ThreadRef>,
        stores: &ThreadStores,
        ordinals: &[i64],
    ) {
        if ordinals.is_empty() || thread.is_none() {
            return;
        }
        let repositories = self.repository_scopes_or_empty(root_scope, thread, stores);
        let sem = Arc::new(Semaphore::new(REPOSITORY_SCOPE_CONCURRENCY));
        let mut set = JoinSet::new();
        for scope in repositories {
            let this = self.clone();
            let sem = sem.clone();
            let ordinals = ordinals.to_vec();
            set.spawn(async move {
                let Ok(_permit) = sem.acquire_owned().await else {
                    return;
                };
                let scope_id = text(&scope, "id");
                let cwd = text(&scope, "cwd");
                let Ok(lock) = this.workspace_lock(cwd) else {
                    tracing::warn!("{STATE_ERROR}");
                    return;
                };
                let _guard = lock.lock().await;
                if state(&this.repository_states)
                    .map(|mut states| states.remove(scope_id))
                    .is_err()
                {
                    tracing::warn!("{STATE_ERROR}");
                    return;
                }

                let refs: Vec<String> = ordinals
                    .iter()
                    .map(|ordinal| ids::checkpoint_ref(scope_id, *ordinal))
                    .collect();
                if let Err(error) = this.driver.delete_checkpoint_refs(cwd, &refs).await {
                    tracing::warn!(
                        scope_id,
                        %error,
                        "orchestration V2 stale repository snapshots kept"
                    );
                }
            });
        }
        while let Some(result) = set.join_next().await {
            if result.is_err() {
                tracing::warn!("{WORKER_ERROR}");
            }
        }
    }

    /// `checkpoints.turnDiff` (`orchestration.getTurnDiff` & `orchestration.getFullThreadDiff`).
    pub async fn turn_diff(
        &self,
        method: &str,
        payload: Option<&Value>,
        context: Option<&Value>,
    ) -> Answer {
        diffs::turn_diff(&self.driver, method, payload, context).await
    }
}

fn compute_nested(
    root_scope: &Map<String, Value>,
    repositories: &[Map<String, Value>],
) -> HashMap<String, Vec<String>> {
    let mut pairs = Vec::with_capacity(1 + repositories.len());
    pairs.push((text(root_scope, "id"), text(root_scope, "cwd")));
    for repo in repositories {
        pairs.push((text(repo, "id"), text(repo, "cwd")));
    }
    nested_scope_paths(&pairs)
}

#[allow(clippy::too_many_arguments)]
fn make_checkpoint(
    id: &str,
    scope: &Map<String, Value>,
    run_id: Option<&str>,
    node_id: &str,
    parent_checkpoint_id: Option<&str>,
    ordinal_within_scope: i64,
    app_run_ordinal: Option<i64>,
    checkpoint_ref: &str,
    status: &str,
    files: Vec<Value>,
    captured_at: &Value,
) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("id".to_owned(), json!(id));
    out.insert("threadId".to_owned(), json!(text(scope, "threadId")));
    out.insert("scopeId".to_owned(), json!(text(scope, "id")));
    out.insert("runId".to_owned(), run_id.map_or(Value::Null, |v| json!(v)));
    out.insert("nodeId".to_owned(), json!(node_id));
    out.insert(
        "parentCheckpointId".to_owned(),
        parent_checkpoint_id.map_or(Value::Null, |v| json!(v)),
    );
    out.insert("ordinalWithinScope".to_owned(), json!(ordinal_within_scope));
    out.insert(
        "appRunOrdinal".to_owned(),
        app_run_ordinal.map_or(Value::Null, |v| json!(v)),
    );
    out.insert("ref".to_owned(), json!(checkpoint_ref));
    out.insert("status".to_owned(), json!(status));
    out.insert("files".to_owned(), Value::Array(files));
    out.insert("capturedAt".to_owned(), captured_at.clone());
    out
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn baseline_error(scope_id: &str, ordinal_within_scope: i64, cause: &str) -> String {
    format!(
        "Failed to capture checkpoint baseline {ordinal_within_scope} for scope {scope_id}: {cause}"
    )
}

enum CaptureError {
    Vcs(VcsError),
    Timeout,
}

impl CaptureError {
    fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout) || matches!(self, Self::Vcs(error) if error.is_timeout())
    }
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Vcs(error) => error.fmt(f),
            Self::Timeout => write!(f, "checkpoint capture timed out"),
        }
    }
}

struct RestoreFailure {
    index_locked: Option<&'static str>,
    cause: String,
}

impl RestoreFailure {
    fn state(cause: &str) -> Self {
        Self {
            index_locked: None,
            cause: cause.into(),
        }
    }
    fn from_vcs(error: VcsError) -> Self {
        Self {
            index_locked: error.index_locked_detail(),
            cause: error.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::process::GIT_INDEX_LOCKED_DETAIL;
    use super::*;
    use std::path::Path;

    /// Git in a test repository, bounded so a stalled process fails the test instead of hanging
    /// it, and run without blocking the runtime.
    async fn git(dir: &Path, args: &[&str]) -> String {
        let mut command = tokio::process::Command::new("git");
        command
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
            .await
            .unwrap_or_else(|_| panic!("git {args:?} took over 30 seconds"))
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository that gives a file back as it was, whatever the Git of who runs the test does
    /// with line endings.
    async fn init(repo: &Path) {
        git(repo, &["init", "-q", "-b", "main"]).await;
        git(repo, &["config", "core.autocrlf", "false"]).await;
    }

    fn root_scope(thread_id: &str, cwd: &Path) -> Map<String, Value> {
        json!({
            "id": ids::root_scope(thread_id),
            "threadId": thread_id,
            "runId": ids::run(thread_id, 1),
            "nodeId": ids::root_node(&ids::run(thread_id, 1)),
            "parentScopeId": null,
            "providerThreadId": "pt-1",
            "kind": "root_run",
            "ordinalWithinParent": 0,
            "advancesAppRunCount": true,
            "cwd": cwd.to_string_lossy(),
            "createdAt": "2026-12-06T00:00:00.000Z",
        })
        .as_object()
        .unwrap()
        .clone()
    }

    #[tokio::test]
    async fn capture_diff_and_restore_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init(repo).await;
        std::fs::write(repo.join("README.md"), "# Hello\n").unwrap();
        git(repo, &["add", "-A"]).await;
        git(repo, &["commit", "-q", "-m", "initial"]).await;

        let checkpoints = Checkpoints::new();
        let scope = root_scope("t-1", repo);

        checkpoints
            .capture_baseline(BaselineInput {
                scope: scope.clone(),
                ordinal_within_scope: 0,
                source_ordinal_within_scope: None,
                thread: None,
                stores: ThreadStores::default(),
            })
            .await
            .unwrap();

        std::fs::write(repo.join("README.md"), "# Hello\nUpdated\n").unwrap();
        std::fs::write(repo.join("extra.txt"), "new file\n").unwrap();

        let captured = checkpoints
            .capture(CaptureInput {
                scope: scope.clone(),
                run_id: ids::run("t-1", 1),
                node_id: ids::root_node(&ids::run("t-1", 1)),
                ordinal: 1,
                requested_at: json!("2026-12-06T00:00:00.000Z"),
                captured_at: json!("2026-12-06T00:00:01.000Z"),
                preserved: Vec::new(),
                repository_scopes: Vec::new(),
                repository_scopes_with_baseline: Vec::new(),
                thread: None,
                stores: ThreadStores::default(),
                force_missing: false,
            })
            .await
            .unwrap();

        assert_eq!(captured.checkpoint["status"], "ready");
        let files = captured.checkpoint["files"].as_array().unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0]["path"], "extra.txt");
        assert_eq!(files[1]["path"], "README.md");

        // Restore back to ordinal 0 (baseline).
        let baseline = captured.baseline.unwrap();
        let outcome = checkpoints
            .restore(
                &[RestoreTarget {
                    scope: scope.clone(),
                    checkpoint: baseline,
                }],
                std::slice::from_ref(&scope),
            )
            .await;
        assert!(outcome.restored, "{:?}", outcome.cause);
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "# Hello\n"
        );
        assert!(!repo.join("extra.txt").exists());

        // Turn diff between 0 and 1.
        let context = json!({
            "runs": [{ "id": ids::run("t-1", 1), "ordinal": 1, "status": "completed" }],
            "checkpointScopes": [{
                "id": scope["id"],
                "runId": scope["runId"],
                "kind": "root_run",
                "cwd": scope["cwd"],
                "label": null,
                "repositoryPath": null,
            }],
            "checkpoints": [{
                "scopeId": scope["id"],
                "runId": ids::run("t-1", 1),
                "ordinalWithinScope": 1,
                "appRunOrdinal": 1,
                "status": "ready",
                "ref": captured.checkpoint["ref"],
            }],
        });
        let answer = checkpoints
            .turn_diff(
                "orchestration.getTurnDiff",
                Some(&json!({ "threadId": "t-1", "fromTurnCount": 0, "toTurnCount": 1 })),
                Some(&context),
            )
            .await;
        match answer {
            Answer::Exit(Ok(val)) => {
                let diff = val["diff"].as_str().unwrap();
                assert!(diff.contains("extra.txt"), "diff: {diff}");
                assert!(diff.contains("Updated"), "diff: {diff}");
            }
            other => panic!("unexpected answer: {other:?}"),
        }

        // Stale ref deletion.
        checkpoints
            .delete_stale_refs(&scope, &[&captured.checkpoint])
            .await
            .unwrap();
    }

    /// A thread whose first turn ran before #910 goes on: the next turn compares with that
    /// checkpoint, it can be restored, and deleting one leaves neither name behind.
    #[tokio::test]
    async fn checkpoints_under_the_former_name_keep_working() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init(repo).await;
        std::fs::write(repo.join("README.md"), "first\n").unwrap();
        git(repo, &["add", "-A"]).await;
        git(repo, &["commit", "-q", "-m", "initial"]).await;
        let checkpoints = Checkpoints::new();
        let scope = root_scope("t-1", repo);
        let baseline = || BaselineInput {
            scope: scope.clone(),
            ordinal_within_scope: 0,
            source_ordinal_within_scope: None,
            thread: None,
            stores: ThreadStores::default(),
        };
        checkpoints.capture_baseline(baseline()).await.unwrap();
        let today = ids::checkpoint_ref(text(&scope, "id"), 0);
        let former = ids::former_checkpoint_ref(&today).unwrap();
        git(repo, &["update-ref", &former, &today]).await;
        git(repo, &["update-ref", "-d", &today]).await;
        let refs = || {
            git(
                repo,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/tern",
                    "refs/t3",
                ],
            )
        };

        std::fs::write(repo.join("README.md"), "second\n").unwrap();
        // The baseline is there, so the changed file is not taken for it.
        checkpoints.capture_baseline(baseline()).await.unwrap();
        assert_eq!(refs().await.trim(), former);

        let captured = checkpoints
            .capture(CaptureInput {
                scope: scope.clone(),
                run_id: ids::run("t-1", 1),
                node_id: ids::root_node(&ids::run("t-1", 1)),
                ordinal: 1,
                requested_at: json!("2026-12-06T00:00:00.000Z"),
                captured_at: json!("2026-12-06T00:00:01.000Z"),
                preserved: Vec::new(),
                repository_scopes: Vec::new(),
                repository_scopes_with_baseline: Vec::new(),
                thread: None,
                stores: ThreadStores::default(),
                force_missing: false,
            })
            .await
            .unwrap();
        assert_eq!(captured.checkpoint["files"][0]["path"], "README.md");
        let recorded = captured.baseline.unwrap();
        assert_eq!(recorded["ref"], former);

        let outcome = checkpoints
            .restore(
                &[RestoreTarget {
                    scope: scope.clone(),
                    checkpoint: recorded,
                }],
                std::slice::from_ref(&scope),
            )
            .await;
        assert!(outcome.restored, "{:?}", outcome.cause);
        assert_eq!(
            std::fs::read_to_string(repo.join("README.md")).unwrap(),
            "first\n"
        );

        let driver = &checkpoints.driver;
        let cwd = repo.to_str().unwrap();
        let next = ids::checkpoint_ref(text(&scope, "id"), 1);
        driver
            .delete_checkpoint_refs(cwd, &[today, next])
            .await
            .unwrap();
        assert_eq!(refs().await, "");
    }

    #[tokio::test]
    async fn poisoned_checkpoint_state_keeps_edits_and_saved_refs() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init(repo).await;
        let file = repo.join("a.txt");
        std::fs::write(&file, "saved").unwrap();
        git(repo, &["add", "-A"]).await;
        git(repo, &["commit", "-qm", "initial"]).await;
        let checkpoints = Checkpoints::new();
        let scope = root_scope("lock", repo);
        let reference = ids::checkpoint_ref(text(&scope, "id"), 0);
        git(repo, &["update-ref", &reference, "HEAD"]).await;
        std::fs::write(&file, "local edit").unwrap();
        let _ = std::panic::catch_unwind(|| {
            let _guard = checkpoints.repository_states.lock().unwrap();
            panic!("stopped writer");
        });
        let checkpoint = Map::from_iter([
            ("status".into(), json!("ready")),
            ("ref".into(), json!(reference)),
        ]);
        let outcome = checkpoints
            .restore(
                &[RestoreTarget {
                    scope: scope.clone(),
                    checkpoint: checkpoint.clone(),
                }],
                std::slice::from_ref(&scope),
            )
            .await;
        assert!(!outcome.restored);
        assert_eq!(outcome.cause.as_deref(), Some(STATE_ERROR));
        let _ = std::panic::catch_unwind(|| {
            let _guard = checkpoints.workspace_locks.lock().unwrap();
            panic!("stopped lock owner");
        });
        assert_eq!(
            checkpoints.delete_stale_refs(&scope, &[&checkpoint]).await,
            Err(STATE_ERROR.into())
        );
        assert_eq!(
            git(repo, &["rev-parse", &reference]).await,
            git(repo, &["rev-parse", "HEAD"]).await
        );
        assert_eq!(std::fs::read_to_string(file).unwrap(), "local edit");
    }

    #[tokio::test]
    async fn restore_reports_git_index_lock_detail() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init(repo).await;
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        git(repo, &["add", "-A"]).await;
        git(repo, &["commit", "-q", "-m", "initial"]).await;

        let checkpoints = Checkpoints::new();
        let scope = root_scope("t-lock", repo);
        checkpoints
            .capture_baseline(BaselineInput {
                scope: scope.clone(),
                ordinal_within_scope: 0,
                source_ordinal_within_scope: None,
                thread: None,
                stores: ThreadStores::default(),
            })
            .await
            .unwrap();
        std::fs::write(repo.join("a.txt"), "2\n").unwrap();
        let captured = checkpoints
            .capture(CaptureInput {
                scope: scope.clone(),
                run_id: ids::run("t-lock", 1),
                node_id: ids::root_node(&ids::run("t-lock", 1)),
                ordinal: 1,
                requested_at: json!("2026-12-06T00:00:00.000Z"),
                captured_at: json!("2026-12-06T00:00:01.000Z"),
                preserved: Vec::new(),
                repository_scopes: Vec::new(),
                repository_scopes_with_baseline: Vec::new(),
                thread: None,
                stores: ThreadStores::default(),
                force_missing: false,
            })
            .await
            .unwrap();

        // Hold index.lock so restore fails with GIT_INDEX_LOCKED_DETAIL.
        std::fs::write(repo.join(".git/index.lock"), "").unwrap();
        let outcome = checkpoints
            .restore(
                &[RestoreTarget {
                    scope: scope.clone(),
                    checkpoint: captured.baseline.unwrap(),
                }],
                &[scope],
            )
            .await;
        assert!(!outcome.restored);
        assert_eq!(outcome.message.as_deref(), Some(GIT_INDEX_LOCKED_DETAIL));
    }

    #[tokio::test]
    async fn a_side_chat_turn_records_missing_checkpoints_without_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init(repo).await;
        std::fs::write(repo.join("a.txt"), "1\n").unwrap();
        git(repo, &["add", "-A"]).await;
        git(repo, &["commit", "-q", "-m", "initial"]).await;
        // The parent's edit in the shared worktree.
        std::fs::write(repo.join("a.txt"), "2\n").unwrap();

        let checkpoints = Checkpoints::new();
        let scope = root_scope("t-side", repo);
        let captured = checkpoints
            .capture(CaptureInput {
                scope: scope.clone(),
                run_id: ids::run("t-side", 2),
                node_id: ids::root_node(&ids::run("t-side", 2)),
                ordinal: 2,
                requested_at: json!("2026-12-06T00:00:00.000Z"),
                captured_at: json!("2026-12-06T00:00:01.000Z"),
                preserved: Vec::new(),
                repository_scopes: Vec::new(),
                repository_scopes_with_baseline: Vec::new(),
                thread: None,
                stores: ThreadStores::default(),
                force_missing: true,
            })
            .await
            .unwrap();

        for checkpoint in [
            captured.thread_start.unwrap(),
            captured.baseline.unwrap(),
            captured.checkpoint,
        ] {
            assert_eq!(checkpoint["status"], "missing");
            assert_eq!(checkpoint["files"], json!([]));
        }
        let refs = git(repo, &["for-each-ref", "--format=%(refname)"]).await;
        assert!(
            !refs.contains("checkpoints"),
            "a side chat wrote a checkpoint ref"
        );
    }
}
