//! Runs `git` for own mode's Git methods as upstream's `GitVcsDriverCore.executeGit` does, and
//! words its failures as upstream's `GitCommandError`.

use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value};

use tern_server_files::git as process;
use tern_server_files::refs::trim_ascii_whitespace;

/// `DEFAULT_TIMEOUT_MS` and `DEFAULT_MAX_OUTPUT_BYTES`.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_OUTPUT: usize = 1_000_000;
/// `REVIEW_METADATA_MAX_OUTPUT_BYTES` and `REF_SNAPSHOT_MAX_OUTPUT_BYTES`.
pub const LARGE_MAX_OUTPUT: usize = 16 * 1024 * 1024;
/// A command upstream runs with no timeout, such as a checkout, still ends some day.
pub const NO_TIMEOUT: Duration = Duration::from_secs(24 * 60 * 60);

/// Why a Git method failed: with upstream's error, or because own mode does not port what the
/// repository needs.
#[derive(Debug, PartialEq)]
pub enum Fail {
    Git(Value),
    Unported(String),
}

pub type Result<T> = std::result::Result<T, Fail>;

pub struct Out {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct Call<'a> {
    pub operation: &'a str,
    pub cwd: &'a str,
    pub args: &'a [&'a str],
    pub allow_non_zero_exit: bool,
    pub timeout: Duration,
    pub max_output_bytes: usize,
    pub env: &'a [(&'a str, &'a str)],
    /// Replaces the generic detail of a non-zero exit.
    pub fallback_detail: Option<&'a str>,
}

impl<'a> Call<'a> {
    pub fn new(operation: &'a str, cwd: &'a str, args: &'a [&'a str]) -> Self {
        Self {
            operation,
            cwd,
            args,
            allow_non_zero_exit: true,
            timeout: DEFAULT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT,
            env: &[],
            fallback_detail: None,
        }
    }

    pub fn checked(mut self) -> Self {
        self.allow_non_zero_exit = false;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn max_output(mut self, max: usize) -> Self {
        self.max_output_bytes = max;
        self
    }

    pub fn env(mut self, env: &'a [(&'a str, &'a str)]) -> Self {
        self.env = env;
        self
    }

    pub fn fallback(mut self, detail: &'a str) -> Self {
        self.fallback_detail = Some(detail);
        self
    }

    pub fn run(self) -> Result<Out> {
        let mut env: Vec<(&str, &str)> = vec![
            // Concurrent status polls must not take index.lock to save refreshed indexes.
            ("GIT_OPTIONAL_LOCKS", "0"),
        ];
        env.extend_from_slice(self.env);
        let output = process::run(process::Run {
            args: self.args,
            cwd: self.cwd,
            stdin: None,
            timeout: self.timeout,
            max_output_bytes: self.max_output_bytes,
            allow_non_zero_exit: true,
            env: &env,
        });
        let Some(output) = output else {
            return Err(Fail::Git(error(
                self.operation,
                "git",
                self.cwd,
                &[
                    ("argumentCount", self.args.len().into()),
                    ("detail", "Failed to spawn Git process.".into()),
                ],
            )));
        };
        let out = Out {
            exit_code: output.exit_code,
            stdout: output.stdout,
            stderr: output.stderr,
        };
        if self.allow_non_zero_exit || out.exit_code == 0 {
            return Ok(out);
        }
        let reason = classify_failure(&out.stderr);
        let detail = self.fallback_detail.unwrap_or(failure_detail(reason));
        Err(Fail::Git(exit_error(
            self.operation,
            self.cwd,
            self.args.len(),
            reason,
            detail,
            &out,
        )))
    }

    /// The trimmed stdout of a call that must succeed.
    pub fn stdout(self) -> Result<String> {
        self.checked().run().map(|out| out.stdout)
    }
}

/// A `GitCommandError` with its fields in the schema's order.
pub fn error(operation: &str, command: &str, cwd: &str, fields: &[(&str, Value)]) -> Value {
    const ORDER: &[&str] = &[
        "argumentCount",
        "exitCode",
        "stdoutLength",
        "stderrLength",
        "outputLength",
        "reason",
        "detail",
    ];
    let mut error = Map::new();
    error.insert("_tag".to_owned(), "GitCommandError".into());
    error.insert("operation".to_owned(), operation.into());
    error.insert("command".to_owned(), command.into());
    error.insert("cwd".to_owned(), cwd.into());
    for key in ORDER {
        if let Some((_, value)) = fields.iter().find(|(name, _)| name == key) {
            error.insert((*key).to_owned(), value.clone());
        }
    }
    Value::Object(error)
}

/// The error of a Git command that exited non-zero, as `gitCommandContext` and the exit fields
/// make it.
pub fn exit_error(
    operation: &str,
    cwd: &str,
    argument_count: usize,
    reason: Option<&str>,
    detail: &str,
    out: &Out,
) -> Value {
    let mut fields: Vec<(&str, Value)> = vec![("argumentCount", argument_count.into())];
    if let Some(reason) = reason {
        fields.push(("reason", reason.into()));
    }
    fields.push(("detail", detail.into()));
    fields.push(("exitCode", out.exit_code.into()));
    fields.push(("stdoutLength", utf16_len(&out.stdout).into()));
    fields.push(("stderrLength", utf16_len(&out.stderr).into()));
    error(operation, "git", cwd, &fields)
}

/// A string's `length` in JavaScript.
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

pub fn trim(value: &str) -> &str {
    trim_ascii_whitespace(value)
}

/// `NON_REPOSITORY_STDERR_PHRASES`.
pub fn is_non_repository_stderr(stderr: &str) -> bool {
    let normalized = stderr.to_lowercase();
    normalized.contains("not a git repository")
        || normalized.contains("gitfile does not point to a valid repository")
}

pub fn is_unborn_head_stderr(stderr: &str) -> bool {
    let normalized = stderr.to_lowercase();
    normalized.contains("bad revision 'head'")
        || (normalized.contains("unknown revision")
            && normalized.contains("path not in the working tree"))
}

/// `classifyGitFailure`: a fixed reason from Git's own diagnostic lines, never their text.
pub fn classify_failure(stderr: &str) -> Option<&'static str> {
    let diagnostic = Regex::new(r"^(?:fatal|error):|^!\s|^\s+!\s").ok()?;
    let ssh_refusal = Regex::new(
        r"(?i)Permission denied \((?:publickey|password|keyboard-interactive)|Permission denied, please try again|Host key verification failed",
    ).ok()?;
    let diagnostics: Vec<&str> = stderr
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
        .filter(|line| {
            diagnostic.is_match(line)
                || (!line.starts_with("remote:") && ssh_refusal.is_match(line))
        })
        .collect();
    let diagnostics = diagnostics.join("\n");
    if diagnostics.is_empty() {
        return None;
    }
    if is_non_repository_stderr(&diagnostics) {
        return Some("not_a_repository");
    }
    let not_a_commit =
        Regex::new(r"(?im)^error: .+(?:, not a commit|expected commit type)").ok()?;
    let patterns: &[(&str, &str)] = &[
        (r"(?i)would clobber existing tag", "tag_would_be_clobbered"),
        (
            r"(?i)is already (?:used by worktree at|checked out at)",
            "branch_checked_out_in_worktree",
        ),
        (
            r"(?i)a branch named .+ already exists",
            "branch_already_exists",
        ),
        (
            r"(?i)'refs/[^'\n]+' exists; cannot create 'refs/",
            "ref_name_conflict",
        ),
        (
            r"(?i)could not lock config file .+: File exists",
            "config_locked",
        ),
        (
            r"(?i)(?:authentication failed|could not read Username|could not read Password|permission denied \([a-z-]+(?:,[a-z-]+)*\)|permission denied, please try again)",
            "authentication_failed",
        ),
        (r"(?i)host key verification failed", "host_key_unverified"),
        (
            r"(?i)(?:could not read from remote repository|does not appear to be a git repository|repository .+ not found)",
            "remote_unreachable",
        ),
        (
            r"(?i)fatal: '[^']+' already exists|destination path .+ already exists",
            "path_already_exists",
        ),
        (
            r"(?im)^fatal: (?:invalid reference: |not a valid object name|needed a single revision|bad revision |'.+' is not a commit and a branch '.+' cannot be created from it)",
            "ref_not_found",
        ),
        (
            r"(?im)^[ \t]*![ \t]+\[remote rejected\]",
            "push_rejected_by_remote",
        ),
        (
            r"(?ims)^[ \t]*![ \t]+\[rejected\][^\n]*\((?:non-fast-forward|fetch first)\).*^error: failed to push some refs",
            "push_rejected_non_fast_forward",
        ),
    ];
    for (pattern, reason) in patterns {
        if !Regex::new(pattern).ok()?.is_match(&diagnostics) {
            continue;
        }
        if *reason == "ref_not_found" && not_a_commit.is_match(&diagnostics) {
            continue;
        }
        return Some(reason);
    }
    None
}

/// `gitFailureDetail`.
pub fn failure_detail(reason: Option<&str>) -> &'static str {
    match reason {
        Some("push_rejected_by_remote") => {
            "The remote rejected the push. Push this branch from a terminal to see the server's message."
        }
        Some("push_rejected_non_fast_forward") => {
            "The remote has commits this branch doesn't have. Pull or rebase, then push again."
        }
        Some("config_locked") => {
            "Another Git process kept the repository's config locked. Wait for it to finish, then retry."
        }
        _ => "Git command exited with a non-zero status.",
    }
}

/// `readConfigValue`: a key's value, trimmed, or `None` when unset or empty.
pub fn config_value(cwd: &str, key: &str) -> Result<Option<String>> {
    let out = Call::new(
        "GitVcsDriver.readConfigValue",
        cwd,
        &["config", "--get", key],
    )
    .run()?;
    let value = trim(&out.stdout);
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

/// `branch.<branch>.<name>` as tern writes it, and then as it did before #910, for `name` such as
/// `merge-base`.
pub fn branch_keys(branch: &str, name: &str) -> [String; 2] {
    ["tern", "t3"].map(|app| format!("branch.{branch}.{app}-{name}"))
}

/// What tern recorded for a branch, under today's key or the former one.
pub fn branch_value(cwd: &str, branch: &str, name: &str) -> Result<Option<String>> {
    for key in branch_keys(branch, name) {
        if let Some(value) = config_value(cwd, &key)? {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// Only exit 1 from `show-ref --verify --quiet` means a missing ref.
/// A broken ref or unreadable repository must not authorize a write.
pub(crate) fn ref_exists(
    operation: &str,
    cwd: &str,
    reference: &str,
    timeout: Duration,
) -> Result<bool> {
    let args = ["show-ref", "--verify", "--quiet", reference];
    let out = Call::new(operation, cwd, &args).timeout(timeout).run()?;
    match out.exit_code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(Fail::Git(exit_error(
            operation,
            cwd,
            args.len(),
            classify_failure(&out.stderr),
            "Could not verify the Git ref. Check the repository and retry.",
            &out,
        ))),
    }
}

/// `branchExists`.
pub fn branch_exists(cwd: &str, name: &str) -> Result<bool> {
    ref_exists(
        "GitVcsDriver.branchExists",
        cwd,
        &format!("refs/heads/{name}"),
        Duration::from_secs(5),
    )
}

/// `parseRemoteNamesInGitOrder`.
pub fn remote_names_in_git_order(stdout: &str) -> Vec<String> {
    stdout
        .split('\n')
        .map(trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// `listRemoteNames`.
pub fn list_remote_names(cwd: &str) -> Result<Vec<String>> {
    Call::new("GitVcsDriver.listRemoteNames", cwd, &["remote"])
        .stdout()
        .map(|stdout| remote_names_in_git_order(&stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_only_gits_own_diagnostics() {
        assert_eq!(
            classify_failure("fatal: a branch named 'x' already exists\n"),
            Some("branch_already_exists")
        );
        assert_eq!(
            classify_failure("hint: a branch named 'x' already exists\n"),
            None
        );
        assert_eq!(
            classify_failure("fatal: not a git repository (or any parent)\n"),
            Some("not_a_repository")
        );
        assert_eq!(
            classify_failure("fatal: invalid reference: nope\n"),
            Some("ref_not_found")
        );
    }

    #[test]
    fn errors_keep_the_schemas_order() {
        let error = error(
            "op",
            "git",
            "/repo",
            &[("detail", "d".into()), ("argumentCount", 3.into())],
        );
        let keys: Vec<&String> = error.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "_tag",
                "operation",
                "command",
                "cwd",
                "argumentCount",
                "detail"
            ]
        );
    }
}
