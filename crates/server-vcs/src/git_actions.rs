//! Git actions in own mode. The socket serves their progress using the existing RPC stream.

mod commit;
mod policy;
mod prepare;
mod publish;
mod pull;
mod push;
mod staging;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_files::{node, wire};
use tern_server_text_generation::TextGeneration;
use tern_server_wire::Answer;
use tokio::sync::Mutex as AsyncMutex;

use crate::BoxFuture;
use crate::checkpoints::process::{GitInput, VcsOutput, VcsProcess};
use crate::source_control::SourceControl;

type Result<T> = std::result::Result<T, Failure>;

#[derive(Default)]
pub(crate) struct GitActions {
    process: VcsProcess,
    // Worktrees have distinct indexes. Serialize actions against the same physical checkout.
    checkouts: Mutex<HashMap<String, std::sync::Weak<AsyncMutex<()>>>>,
}

struct Request<'a> {
    action: &'a str,
    action_id: &'a str,
    cwd: &'a str,
    message: Option<&'a str>,
    feature_branch: bool,
    files: Vec<&'a str>,
}

impl<'a> Request<'a> {
    fn read(payload: &'a Value) -> Option<Self> {
        let fields = wire::Fields::of(payload)?;
        let action = fields.string("action")?;
        if !matches!(
            action,
            "commit" | "push" | "commit_push" | "create_pr" | "commit_push_pr"
        ) {
            return None;
        }
        let cwd = fields.trimmed_non_empty("cwd")?;
        let message = fields.optional_trimmed_non_empty("commitMessage")?;
        if !node::is_absolute(cwd)
            || cwd.contains('\0')
            || message
                .is_some_and(|message| wire::js_length(message) > 10_000 || message.contains('\0'))
        {
            return None;
        }
        let files = match payload.get("filePaths") {
            None => Vec::new(),
            Some(_) => {
                let paths = fields.array("filePaths")?;
                if paths.is_empty() {
                    return None;
                }
                paths
                    .iter()
                    .map(|path| {
                        let path = path.as_str()?;
                        (!path.is_empty() && !path.contains('\0')).then_some(path)
                    })
                    .collect::<Option<Vec<_>>>()?
            }
        };
        fields.optional_trimmed_non_empty("threadId")?;
        fields.optional_trimmed_non_empty("projectId")?;
        Some(Self {
            cwd,
            action,
            action_id: fields.trimmed_non_empty("actionId")?,
            message,
            feature_branch: fields.optional_boolean("featureBranch")?.unwrap_or(false),
            files,
        })
    }
}

pub struct Writer<'a> {
    pub text: &'a TextGeneration,
    pub settings: &'a Value,
    pub project_id: Option<&'a str>,
    pub pull_context: &'a Value,
}

struct Progress<'a, F> {
    request: &'a Request<'a>,
    emit: F,
    phase: Option<&'static str>,
    branch: Option<String>,
}

impl<F: FnMut(Value)> Progress<'_, F> {
    fn event(&mut self, item: Value) {
        let mut event = json!({
            "actionId": self.request.action_id,
            "cwd": self.request.cwd,
            "action": self.request.action,
        });
        #[expect(
            clippy::expect_used,
            reason = "event is the object literal above and each private event call supplies an object literal"
        )]
        event
            .as_object_mut()
            .expect("a progress event")
            .extend(item.as_object().expect("progress fields").clone());
        (self.emit)(event);
    }

    fn phase(&mut self, phase: &'static str, label: &str) {
        self.phase = Some(phase);
        self.event(json!({"kind": "phase_started", "phase": phase, "label": label}));
    }

    fn output(&mut self, stream: &str, output: &str) {
        for line in output
            .lines()
            .map(wire::js_trim)
            .filter(|line| !line.is_empty())
        {
            self.event(json!({
                "kind": "hook_output",
                "hookName": null,
                "stream": stream,
                "text": wire::js_trim(limit(line, 500)),
            }));
        }
    }
}

struct Failure {
    data: Value,
    message: String,
}

impl Failure {
    fn git(operation: &str, cwd: &str, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            message: format!("Git command failed in {operation} ({cwd}): {detail}"),
            data: crate::git::error(operation, "git", cwd, &[("detail", json!(detail))]),
        }
    }

    fn manager(operation: &str, cwd: &str, detail: impl Into<String>) -> Self {
        let detail = detail.into();
        Self {
            message: format!("Git manager failed in {operation}: {detail}"),
            data: json!({"_tag": "GitManagerError", "operation": operation, "cwd": cwd, "detail": detail}),
        }
    }

    fn command(operation: &str, cwd: &str, argument_count: usize, out: &VcsOutput) -> Self {
        let detail = [wire::js_trim(&out.stderr), wire::js_trim(&out.stdout)]
            .into_iter()
            .find(|text| !text.is_empty())
            .unwrap_or("Git command failed.");
        Self {
            message: format!("Git command failed in {operation} ({cwd}): {detail}"),
            data: crate::git::error(
                operation,
                "git",
                cwd,
                &[
                    ("argumentCount", json!(argument_count)),
                    ("exitCode", json!(out.exit_code)),
                    ("stdoutLength", json!(wire::js_length(&out.stdout))),
                    ("stderrLength", json!(wire::js_length(&out.stderr))),
                    ("detail", json!(detail)),
                ],
            ),
        }
    }
}

impl GitActions {
    pub(crate) fn run_boxed<'a>(
        &'a self,
        payload: &'a Value,
        writer: Writer<'a>,
        source_control: &'a SourceControl,
        emit: &'a mut (dyn FnMut(Value) + Send),
    ) -> BoxFuture<'a, Answer> {
        Box::pin(self.run(payload, writer, source_control, emit))
    }

    async fn run<F: FnMut(Value) + Send>(
        &self,
        payload: &Value,
        writer: Writer<'_>,
        source_control: &SourceControl,
        emit: F,
    ) -> Answer {
        let Some(request) = Request::read(payload) else {
            return crate::defect("git.runStackedAction");
        };
        let mut progress = Progress {
            request: &request,
            emit,
            phase: None,
            branch: None,
        };
        let cwd = request.cwd;
        let Some(top) = self.read(cwd, &["rev-parse", "--show-toplevel"]).await else {
            return Answer::Exit(Err(workflow_not_repository(
                "GitWorkflowService.runStackedAction",
                cwd,
            )));
        };
        let _checkout = match self.checkout(&top).await {
            Ok(guard) => guard,
            Err(error) => return Answer::Exit(Err(error.data)),
        };
        match self
            .run_stacked(&request, &writer, source_control, &mut progress)
            .await
        {
            Ok(result) => {
                progress.event(json!({"kind": "action_finished", "result": result}));
                Answer::Exit(Ok(Value::Null))
            }
            Err(error) => {
                let mut event = json!({
                    "kind": "action_failed",
                    "phase": progress.phase,
                    "message": error.message,
                });
                if let Some(branch) = &progress.branch {
                    event["createdBranch"] = json!(branch);
                }
                progress.event(event);
                Answer::Exit(Err(error.data))
            }
        }
    }

    async fn run_stacked(
        &self,
        request: &Request<'_>,
        writer: &Writer<'_>,
        source_control: &crate::source_control::SourceControl,
        progress: &mut Progress<'_, impl FnMut(Value) + Send>,
    ) -> Result<Value> {
        let cwd = request.cwd;
        let wants_commit = matches!(request.action, "commit" | "commit_push" | "commit_push_pr");
        let wants_pr = matches!(request.action, "create_pr" | "commit_push_pr");
        if request.feature_branch && !wants_commit {
            return Err(Failure::manager(
                "runStackedAction",
                cwd,
                "Feature-branch checkout is only supported for commit actions.",
            ));
        }
        let branch = if request.action != "commit" && !request.feature_branch {
            self.current_branch(cwd).await
        } else {
            None
        };
        let target = match branch.as_deref() {
            Some(branch) => self.destination(cwd, branch).await,
            None => None,
        };
        let wants_push = match request.action {
            "push" | "commit_push" | "commit_push_pr" => true,
            "create_pr" => match &target {
                Some(target) => self.needs_push(cwd, target).await,
                None => true,
            },
            _ => false,
        };
        let phases: Vec<_> = [
            (request.feature_branch, "branch"),
            (wants_commit, "commit"),
            (wants_push, "push"),
            (wants_pr, "pr"),
        ]
        .into_iter()
        .filter_map(|(enabled, phase)| enabled.then_some(phase))
        .collect();
        progress.event(json!({"kind": "action_started", "phases": phases}));
        if request.action != "commit" && !request.feature_branch && branch.is_none() {
            let detail = if wants_push {
                "Cannot push from detached HEAD."
            } else {
                "Cannot create a pull request from detached HEAD."
            };
            return Err(Failure::manager("runStackedAction", cwd, detail));
        }
        let mut plan = None;
        if wants_pr && let Some(branch) = branch.as_deref() {
            let target = target.as_ref().ok_or_else(|| {
                Failure::manager(
                    "runStackedAction",
                    cwd,
                    "Cannot create a pull request without a GitHub remote.",
                )
            })?;
            let pull = self.pull_plan(source_control, cwd, branch, target).await?;
            if pull.base == target.branch
                && !pull.writer.cross_repository()
                && !matches!(pull.writer.existing().await, Ok(Some(_)))
            {
                return Err(Failure::manager(
                    "runStackedAction",
                    cwd,
                    format!(
                        "{} is the base branch. Check out a feature branch to create a PR.",
                        pull.base
                    ),
                ));
            }
            plan = Some(pull);
        }

        let mut result = if wants_commit {
            self.run_commit(request, writer, progress).await?
        } else {
            let mut result = commit::result(None, None);
            result["commit"]["status"] = json!("skipped_not_requested");
            result
        };
        result["action"] = json!(request.action);
        if wants_push || wants_pr {
            let branch = progress
                .branch
                .as_deref()
                .or(branch.as_deref())
                .ok_or_else(|| {
                    Failure::manager("runStackedAction", cwd, "Cannot push from detached HEAD.")
                })?;
            if wants_pr && plan.is_none() {
                let target = self.destination(cwd, branch).await.ok_or_else(|| {
                    Failure::manager(
                        "runStackedAction",
                        cwd,
                        "Cannot create a pull request without a GitHub remote.",
                    )
                })?;
                plan = Some(self.pull_plan(source_control, cwd, branch, &target).await?);
            }
            if wants_push {
                let branch = branch.to_owned();
                progress.phase("push", "Pushing...");
                result["push"] = self.push(cwd, &branch).await?;
                result["toast"] = self.push_toast(cwd, &branch, &result).await;
                if !wants_pr
                    && result["push"]["status"] == "pushed"
                    && !request.feature_branch
                    && result["toast"]["cta"]["kind"] == "run_action"
                    && let Some(target) = self.destination(cwd, &branch).await
                    && let Ok(pull) = source_control
                        .pull_writer(cwd, &target.remote, &target.branch)
                        .await
                    && let Ok(Some(pr)) = pull.existing().await
                {
                    result["toast"]["cta"] =
                        json!({"kind": "open_pr", "label": "View PR", "url": pr["url"]});
                }
            }
            if let Some(plan) = plan {
                result["pr"] = self.open_pull(cwd, plan, writer, progress).await?;
                result["toast"] = pull::pull_toast(&result["pr"]);
            }
        }
        Ok(result)
    }

    async fn pull_plan(
        &self,
        source_control: &crate::source_control::SourceControl,
        cwd: &str,
        branch: &str,
        target: &push::Destination,
    ) -> Result<pull::PullPlan> {
        let pull = source_control
            .pull_writer(cwd, &target.remote, &target.branch)
            .await
            .map_err(|error| Failure::manager("runPrStep", cwd, error.to_string()))?;
        Ok(self.plan_pull(cwd, branch, pull).await)
    }

    async fn read(&self, cwd: &str, args: &[&str]) -> Option<String> {
        let output = self
            .git("GitVcsDriver.readActionContext", cwd, args)
            .await
            .ok()?;
        let output = wire::js_trim(&output.stdout);
        (!output.is_empty()).then(|| output.to_owned())
    }

    async fn current_branch(&self, cwd: &str) -> Option<String> {
        self.read(cwd, &["symbolic-ref", "--quiet", "HEAD"])
            .await?
            .strip_prefix("refs/heads/")
            .map(str::to_owned)
    }

    async fn config(&self, cwd: &str, key: &str) -> Option<String> {
        self.read(cwd, &["config", "--get", key]).await
    }

    /// What tern recorded for a branch, under today's key or the former one.
    async fn branch_config(&self, cwd: &str, branch: &str, name: &str) -> Option<String> {
        for key in crate::git::branch_keys(branch, name) {
            if let Some(value) = self.config(cwd, &key).await {
                return Some(value);
            }
        }
        None
    }

    async fn checkout(&self, top: &str) -> Result<tokio::sync::OwnedMutexGuard<()>> {
        let lock = {
            let mut checkouts = self.checkouts.lock().map_err(|_| {
                Failure::manager(
                    "checkout",
                    top,
                    "Git action locks are unavailable. Restart the server and retry.",
                )
            })?;
            checkouts.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = checkouts.get(top).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                checkouts.insert(top.to_owned(), Arc::downgrade(&lock));
                lock
            }
        };
        Ok(lock.lock_owned().await)
    }

    async fn run_git(&self, mut input: GitInput<'_>) -> Result<VcsOutput> {
        // Preserve the Git diagnostics for the RPC's typed error. The runner still bounds output
        // and terminates the child when the request ends or times out.
        let operation = input.operation;
        let cwd = input.cwd;
        let len = input.args.len();
        let lenient = input.allow_non_zero_exit;
        input.allow_non_zero_exit = true;
        let out = self
            .process
            .run_git(input)
            .await
            .map_err(|error| Failure::git(operation, cwd, error.to_string()))?;
        if out.exit_code != 0 && !lenient {
            return Err(Failure::command(operation, cwd, len, &out));
        }
        Ok(out)
    }

    async fn git(&self, operation: &'static str, cwd: &str, args: &[&str]) -> Result<VcsOutput> {
        self.run_git(command(operation, cwd, args)).await
    }
}

fn workflow_not_repository(operation: &str, cwd: &str) -> Value {
    json!({
        "_tag": "GitManagerError",
        "operation": operation,
        "cwd": cwd,
        "detail": "Failed to resolve the VCS driver for this Git workflow.",
        "cause": {
            "name": "VcsUnsupportedOperationError",
            "message": format!("VCS operation is unsupported for unknown in VcsDriverRegistry.resolve: No supported VCS repository was detected at {cwd}."),
        },
    })
}

fn command<'a>(operation: &'a str, cwd: &'a str, args: &[&str]) -> GitInput<'a> {
    let mut command = GitInput::new(
        operation,
        cwd,
        args.iter().map(|arg| (*arg).to_owned()).collect(),
    );
    command.timeout = Duration::from_secs(30);
    command
}

fn limit(text: &str, len: usize) -> &str {
    let mut remaining = len;
    for (position, ch) in text.char_indices() {
        match remaining.checked_sub(ch.len_utf16()) {
            Some(next) => remaining = next,
            None => return &text[..position],
        }
    }
    text
}

fn at(cwd: &str, path: &str) -> std::path::PathBuf {
    Path::new(cwd).join(path.trim_end_matches(['\r', '\n']))
}

#[cfg(test)]
mod tests;
