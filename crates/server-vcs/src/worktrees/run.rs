//! The worktree steps' Git: each command through the crate's bounded runner (`VcsProcess`, a
//! tokio process with a timeout), failing as upstream's `executeGit` does with its
//! `GitCommandError`, and the small reads several steps share.

use std::time::Duration;

use serde_json::{Map, Value, json};

use tern_server_files::node;

use super::Worktrees;
use crate::checkpoints::process::{GitInput, OutputMode, VcsError};
use crate::git::{classify_failure, failure_detail, trim};

/// `DEFAULT_TIMEOUT_MS` and `DEFAULT_MAX_OUTPUT_BYTES`.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_MAX_OUTPUT: usize = 1_000_000;
/// A command upstream runs with no timeout, such as `worktree add`, still ends some day.
pub(super) const NO_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// The command that finds the work tree a folder is in, which [`detected_root`] reads.
const DETECT: &str = "GitVcsDriver.detectRepository";
const DETECT_ARGS: &[&str] = &[
    "rev-parse",
    "--is-inside-work-tree",
    "--show-toplevel",
    "--git-common-dir",
];
const DETECT_MAX_OUTPUT: usize = 16_384;

/// The work tree `DETECT_ARGS` printed, or `None` when it said there is none.
fn detected_root(exit_code: i32, stdout: &str) -> Option<String> {
    if exit_code != 0 {
        return None;
    }
    let mut lines = stdout.strip_suffix('\n').unwrap_or(stdout).split('\n');
    if lines.next().map(trim) != Some("true") {
        return None;
    }
    lines.next().map(node::normalize)
}

/// A failure as upstream's tagged errors carry it: the tag, the error's own fields in its
/// schema's order, and its message.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    pub tag: &'static str,
    pub fields: Vec<(&'static str, Value)>,
    pub message: String,
}

impl Error {
    /// A `GitCommandError`: its message names the operation, the folder, the detail and the
    /// reason Git's own diagnostics gave.
    pub(super) fn git(
        operation: &str,
        command: &str,
        cwd: &str,
        detail: &str,
        extra: &[(&'static str, Value)],
    ) -> Self {
        const ORDER: &[&str] = &[
            "argumentCount",
            "exitCode",
            "stdoutLength",
            "stderrLength",
            "outputLength",
            "reason",
        ];
        let mut fields = vec![
            ("operation", json!(operation)),
            ("command", json!(command)),
            ("cwd", json!(cwd)),
        ];
        for key in ORDER {
            if let Some((name, value)) = extra.iter().find(|(name, _)| name == key) {
                fields.push((name, value.clone()));
            }
        }
        fields.push(("detail", json!(detail)));
        let reason = extra
            .iter()
            .find(|(name, _)| *name == "reason")
            .and_then(|(_, reason)| reason.as_str())
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        Self {
            tag: "GitCommandError",
            fields,
            message: format!("Git command failed in {operation} ({cwd}): {detail}{reason}"),
        }
    }

    /// Git's reason for the failure, when its diagnostics named one.
    pub fn reason(&self) -> Option<&str> {
        self.field("reason")
    }

    fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| *key == name)
            .and_then(|(_, value)| value.as_str())
    }

    /// The error itself with its tag and message, as an agent's launch answers a refused
    /// check (`{_tag, ...fields, message}`).
    pub fn tagged(&self) -> Value {
        Value::Object(self.fields_with_tag())
    }

    fn fields_with_tag(&self) -> Map<String, Value> {
        let mut object = Map::new();
        object.insert("_tag".into(), json!(self.tag));
        for (key, value) in &self.fields {
            object.insert((*key).into(), value.clone());
        }
        object.insert("message".into(), json!(self.message));
        object
    }

    /// The error as a failed step describes it: its fields, its name and its message.
    pub fn describe(&self) -> Value {
        let mut object = self.fields_with_tag();
        let message = object.remove("message").unwrap_or_default();
        object.insert("name".into(), json!(self.tag));
        object.insert("message".into(), message);
        Value::Object(object)
    }

    /// The error as `Schema.Defect` encodes it, the cause a launch error carries.
    pub fn cause(&self) -> Value {
        json!({ "name": self.tag, "message": self.message })
    }
}

pub(super) type Result<T> = std::result::Result<T, Error>;

pub(super) struct Out {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// One Git command, as upstream's `ExecuteGitOptions` describe it.
pub(super) struct Call<'a> {
    operation: &'a str,
    cwd: &'a str,
    args: Vec<String>,
    stdin: Option<String>,
    env: &'a [(&'a str, &'a str)],
    allow_non_zero_exit: bool,
    timeout: Duration,
    max_output: usize,
    fallback: Option<&'a str>,
}

impl<'a> Call<'a> {
    pub fn new<S: AsRef<str>>(operation: &'a str, cwd: &'a str, args: &[S]) -> Self {
        Self {
            operation,
            cwd,
            args: args.iter().map(|arg| arg.as_ref().to_owned()).collect(),
            stdin: None,
            env: &[],
            allow_non_zero_exit: false,
            timeout: DEFAULT_TIMEOUT,
            max_output: DEFAULT_MAX_OUTPUT,
            fallback: None,
        }
    }

    /// A non-zero exit is an answer, not a failure.
    pub fn lenient(mut self) -> Self {
        self.allow_non_zero_exit = true;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn max_output(mut self, max: usize) -> Self {
        self.max_output = max;
        self
    }

    pub fn env(mut self, env: &'a [(&'a str, &'a str)]) -> Self {
        self.env = env;
        self
    }

    pub fn stdin(mut self, stdin: &str) -> Self {
        self.stdin = Some(stdin.to_owned());
        self
    }

    /// The detail of a non-zero exit, in place of the generic one.
    pub fn fallback(mut self, detail: &'a str) -> Self {
        self.fallback = Some(detail);
        self
    }
}

impl Worktrees {
    /// `show-ref --verify --quiet` distinguishes absence from a failed lookup.
    pub(super) async fn verify_ref(&self, call: Call<'_>) -> Result<bool> {
        let operation = call.operation;
        let cwd = call.cwd;
        let count = call.args.len();
        let out = self.git(call.lenient()).await?;
        match out.exit_code {
            0 => Ok(true),
            1 => Ok(false),
            code => Err(Error::git(
                operation,
                "git",
                cwd,
                "Could not verify the Git ref. Check the repository and retry.",
                &[("argumentCount", json!(count)), ("exitCode", json!(code))],
            )),
        }
    }

    /// Runs `call` (`executeGit`).
    pub(super) async fn git(&self, call: Call<'_>) -> Result<Out> {
        let argument_count = call.args.len();
        let mut input = GitInput::new(call.operation, call.cwd, call.args);
        input.stdin = call.stdin.map(String::into_bytes);
        input.env = call
            .env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), Some((*value).to_owned())))
            .collect();
        input.allow_non_zero_exit = true;
        input.timeout = call.timeout;
        input.max_output_bytes = call.max_output;
        input.output_mode = OutputMode::Truncate;
        let failed = |detail: &str| {
            Error::git(
                call.operation,
                "git",
                call.cwd,
                detail,
                &[("argumentCount", json!(argument_count))],
            )
        };
        let out = match self.process.run_git(input).await {
            Ok(out) => out,
            Err(VcsError::Timeout { .. }) => return Err(failed("Git command timed out.")),
            Err(_) => return Err(failed("Failed to spawn Git process.")),
        };
        if call.allow_non_zero_exit || out.exit_code == 0 {
            return Ok(Out {
                exit_code: out.exit_code,
                stdout: out.stdout,
                stderr: out.stderr,
            });
        }
        let reason = classify_failure(&out.stderr);
        let mut extra = vec![("argumentCount", json!(argument_count))];
        if let Some(reason) = reason {
            extra.push(("reason", json!(reason)));
        }
        extra.extend([
            ("exitCode", json!(out.exit_code)),
            ("stdoutLength", json!(out.stdout.encode_utf16().count())),
            ("stderrLength", json!(out.stderr.encode_utf16().count())),
        ]);
        let detail = call.fallback.unwrap_or(failure_detail(reason));
        Err(Error::git(call.operation, "git", call.cwd, detail, &extra))
    }

    /// The stdout of a command that must succeed (`runGitStdout`).
    pub(super) async fn stdout(&self, call: Call<'_>) -> Result<String> {
        self.git(call).await.map(|out| out.stdout)
    }

    /// `GitWorkflowService.hasCommit`: whether `ref_name` names a commit.
    pub(super) async fn has_commit(&self, cwd: &str, ref_name: &str) -> Result<bool> {
        let commit = format!("{ref_name}^{{commit}}");
        let out = self
            .git(
                Call::new(
                    "GitWorkflowService.hasCommit",
                    cwd,
                    &["rev-parse", "--verify", &commit],
                )
                .lenient(),
            )
            .await?;
        Ok(out.exit_code == 0)
    }

    /// `VcsDriverRegistry.detect`'s root: the work tree `cwd` is in, or `None` outside Git.
    pub(super) async fn repository_root(&self, cwd: &str) -> Result<Option<String>> {
        let out = self
            .git(
                Call::new(DETECT, cwd, DETECT_ARGS)
                    .lenient()
                    .max_output(DETECT_MAX_OUTPUT),
            )
            .await?;
        Ok(detected_root(out.exit_code, &out.stdout))
    }

    /// The work tree the server's own folder `folder` is in, or `None` outside one, which is
    /// also the answer on a machine without Git. An error means Git did not say, so ask again
    /// later. `folder` must exist. It waits for its turn behind the server's other Git commands,
    /// so bound it where someone waits for the answer.
    pub async fn enclosing_repository(
        &self,
        folder: &str,
    ) -> std::result::Result<Option<String>, VcsError> {
        let args = DETECT_ARGS.iter().map(|&arg| arg.to_owned()).collect();
        let mut input = GitInput::new(DETECT, folder, args);
        input.allow_non_zero_exit = true;
        input.max_output_bytes = DETECT_MAX_OUTPUT;
        input.output_mode = OutputMode::Truncate;
        match self.process.run_git(input).await {
            Ok(out) => Ok(detected_root(out.exit_code, &out.stdout)),
            Err(error) if error.is_missing_executable() => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// `readGitCommonDir`: the repository's common Git folder, real, or `None` outside Git.
    pub(super) async fn common_dir(&self, cwd: &str) -> Result<Option<String>> {
        let operation = "GitVcsDriver.resolveRepositoryPaths.commonDir";
        let out = self
            .git(
                Call::new(operation, cwd, &["rev-parse", "--git-common-dir"])
                    .lenient()
                    .timeout(Duration::from_secs(5)),
            )
            .await?;
        if out.exit_code != 0 {
            if crate::git::is_non_repository_stderr(trim(&out.stderr)) {
                return Ok(None);
            }
            return Err(Error::git(
                operation,
                "git",
                cwd,
                "Failed to resolve the Git common directory.",
                &[
                    ("argumentCount", json!(2)),
                    ("exitCode", json!(out.exit_code)),
                ],
            ));
        }
        let output = out.stdout.strip_suffix('\n').unwrap_or(&out.stdout);
        let physical = tern_server_files::canonicalize(cwd)
            .map(|path| path.display().to_string())
            .unwrap_or_else(|_| cwd.to_owned());
        let resolved = node::resolve(&[&physical, output]).unwrap_or_else(|| output.to_owned());
        Ok(Some(
            tern_server_files::canonicalize(&resolved)
                .map(|path| path.display().to_string())
                .unwrap_or(resolved),
        ))
    }

    /// `readConfigValue`: a key's value, trimmed, or `None` when unset or empty.
    pub(super) async fn config_value(&self, cwd: &str, key: &str) -> Result<Option<String>> {
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.readConfigValue",
                    cwd,
                    &["config", "--get", key],
                )
                .lenient(),
            )
            .await?;
        let value = trim(&out.stdout);
        Ok((!value.is_empty()).then(|| value.to_owned()))
    }

    /// `writeConfigValue`: one config write, retried while another Git process holds the
    /// config's lock.
    pub(super) async fn write_config(&self, cwd: &str, key: &str, value: &str) -> Result<()> {
        self.retry_while_config_locked(cwd, || {
            Call::new(
                "GitVcsDriver.writeConfigValue",
                cwd,
                &["config", key, value],
            )
        })
        .await
        .map(drop)
    }

    /// `retryWhileConfigLocked` under the shared config lock: up to ten retries, 50 ms apart.
    pub(super) async fn retry_while_config_locked<'a>(
        &self,
        cwd: &str,
        call: impl Fn() -> Call<'a>,
    ) -> Result<Out> {
        let mut retries = 0;
        loop {
            let result = {
                let _guard = self.config_lock(cwd).await?;
                self.git(call()).await
            };
            match result {
                Err(error) if error.reason() == Some("config_locked") && retries < 10 => {
                    retries += 1;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                result => return result,
            }
        }
    }

    /// `listLocalBranchNames`.
    pub(super) async fn local_branch_names(&self, cwd: &str) -> Result<Vec<String>> {
        let stdout = self
            .stdout(Call::new(
                "GitVcsDriver.listLocalBranchNames",
                cwd,
                &[
                    "branch",
                    "--list",
                    "--no-column",
                    "--format=%(refname:lstrip=2)",
                ],
            ))
            .await?;
        Ok(stdout
            .split('\n')
            .map(trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned)
            .collect())
    }

    /// `GitWorkflowService.currentBranch` without the repository check: the checked-out
    /// branch, or `None` on a detached or unborn head.
    pub(super) async fn checked_out_branch(&self, cwd: &str) -> Result<Option<String>> {
        let operation = "GitWorkflowService.currentBranch";
        let out = self
            .git(
                Call::new(operation, cwd, &["symbolic-ref", "--quiet", "HEAD"])
                    .lenient()
                    .timeout(Duration::from_secs(5)),
            )
            .await?;
        match out.exit_code {
            0 => {
                let name = trim(&out.stdout);
                let name = name.strip_prefix("refs/heads/").unwrap_or(name);
                Ok((!name.is_empty()).then(|| name.to_owned()))
            }
            1 => Ok(None),
            code => Err(Error::git(
                operation,
                "git symbolic-ref",
                cwd,
                "Failed to read the checked-out branch.",
                &[
                    ("argumentCount", json!(3)),
                    ("exitCode", json!(code)),
                    ("stdoutLength", json!(out.stdout.encode_utf16().count())),
                    ("stderrLength", json!(out.stderr.encode_utf16().count())),
                ],
            )),
        }
    }

    /// `deleteLocalBranch`.
    pub(super) async fn delete_branch(&self, cwd: &str, branch: &str, force: bool) -> Result<()> {
        let flag = if force { "-D" } else { "-d" };
        let _guard = self.config_lock(cwd).await?;
        self.git(
            Call::new(
                "GitVcsDriver.deleteLocalBranch",
                cwd,
                &["branch", flag, "--", branch],
            )
            .timeout(Duration::from_secs(10))
            .fallback("git branch delete failed"),
        )
        .await
        .map(drop)
    }
}
