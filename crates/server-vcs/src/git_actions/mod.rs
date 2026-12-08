//! Git actions in own mode. The socket serves their progress using the existing RPC stream.

mod commit;
mod policy;
mod staging;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server_files::{node, wire};
use tern_server_text_generation::{Bridge, TextGeneration};
use tern_server_wire::Answer;
use tokio::sync::Mutex as AsyncMutex;

use crate::checkpoints::process::{GitInput, VcsOutput, VcsProcess};

type Result<T> = std::result::Result<T, Failure>;

#[derive(Default)]
pub(crate) struct GitActions {
    process: VcsProcess,
    // Worktrees have distinct indexes. Serialize actions against the same physical checkout.
    checkouts: Mutex<HashMap<String, std::sync::Weak<AsyncMutex<()>>>>,
}

struct Request<'a> {
    action_id: &'a str,
    cwd: &'a str,
    message: Option<&'a str>,
    feature_branch: bool,
    files: Vec<&'a str>,
}

impl<'a> Request<'a> {
    fn read(payload: &'a Value) -> Option<Self> {
        let fields = wire::Fields::of(payload)?;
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
            action_id: fields.trimmed_non_empty("actionId")?,
            message,
            feature_branch: fields.optional_boolean("featureBranch")?.unwrap_or(false),
            files,
        })
    }
}

pub struct Writer<'a> {
    pub text: &'a TextGeneration,
    pub bridge: &'a dyn Bridge,
    pub settings: &'a Value,
    pub project_id: Option<&'a str>,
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
            "action": "commit",
        });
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
    pub(crate) async fn commit<F: FnMut(Value) + Send>(
        &self,
        payload: &Value,
        writer: Writer<'_>,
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
        match self.run_commit(&request, writer, &mut progress).await {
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

    async fn checkout(&self, top: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lock = {
            let mut checkouts = self.checkouts.lock().expect("Git action lock table");
            checkouts.retain(|_, lock| lock.strong_count() > 0);
            if let Some(lock) = checkouts.get(top).and_then(std::sync::Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                checkouts.insert(top.to_owned(), Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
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
