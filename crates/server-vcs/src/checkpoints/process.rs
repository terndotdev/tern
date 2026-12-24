//! Async Git process runner for checkpoints, ported from upstream's `vcs/VcsProcess.ts`:
//! 8-permit concurrency semaphore, repository selector scrubbing, `LANGUAGE=C`, server git config
//! injection (`safe.bareRepository=explicit`, `maintenance.auto=false`, `gc.auto=0`), macOS
//! `core.fsyncMethod=writeout-only` retry, transient lock/stat retry for captures, streaming stdout
//! chunk callback, and `GIT_INDEX_LOCKED_DETAIL` classification.

use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use tern_server_files::git::{RETRIES, RETRY_GAP, met_another_git};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 1_000_000;
const VCS_PROCESS_CONCURRENCY: usize = 8;

/// Shown to users when a Git command fails because another process holds the index lock.
pub const GIT_INDEX_LOCKED_DETAIL: &str =
    "Git's index is locked. Wait for other Git operations to finish, then try again.";

pub const CHECKPOINT_CAPTURE_OPERATION: &str = "GitVcsDriver.checkpoints.captureCheckpoint";

const SERVER_GIT_CONFIG: &[(&str, &str)] = &[
    ("safe.bareRepository", "explicit"),
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
    // Git for Windows stops at paths of 260 characters without it. No other Git reads it.
    #[cfg(windows)]
    ("core.longpaths", "true"),
];

const REPOSITORY_SELECTORS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

#[cfg(target_os = "macos")]
const FULL_FSYNC_ARG: &str = "core.fsyncMethod=fsync";
#[cfg(target_os = "macos")]
const BATCH_FSYNC_ARG: &str = "core.fsyncMethod=batch";
#[cfg(target_os = "macos")]
const WRITEOUT_ONLY_FSYNC_ARG: &str = "core.fsyncMethod=writeout-only";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputMode {
    Truncate,
    Error,
}

#[derive(Debug, Clone)]
pub struct VcsOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub stdout_truncated: bool,
    pub stderr_truncated: bool,
    pub stdout_invalid_utf8: bool,
}

#[derive(Debug, Clone)]
pub enum VcsError {
    Spawn {
        operation: String,
        cwd: String,
        detail: String,
        missing_executable: bool,
    },
    Timeout {
        operation: String,
        cwd: String,
        timeout_ms: u64,
    },
    OutputLimit {
        operation: String,
        cwd: String,
        stream: &'static str,
        max_bytes: usize,
        observed_bytes: usize,
    },
    Exit {
        operation: String,
        command: String,
        cwd: String,
        exit_code: i32,
        detail: String,
        retryable: bool,
    },
    Unsupported {
        operation: String,
        kind: String,
        detail: String,
    },
    Storage {
        operation: String,
        cwd: String,
        stage: &'static str,
        detail: String,
    },
}

impl VcsError {
    fn unavailable(input: &GitInput<'_>, detail: &str) -> Self {
        Self::Spawn {
            operation: input.operation.into(),
            cwd: input.cwd.into(),
            detail: detail.into(),
            missing_executable: false,
        }
    }

    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    pub fn is_unsupported(&self) -> bool {
        matches!(self, Self::Unsupported { .. })
    }

    pub fn is_missing_executable(&self) -> bool {
        matches!(
            self,
            Self::Spawn {
                missing_executable: true,
                ..
            }
        )
    }

    pub fn index_locked_detail(&self) -> Option<&'static str> {
        match self {
            Self::Exit { detail, .. } if detail == GIT_INDEX_LOCKED_DETAIL => {
                Some(GIT_INDEX_LOCKED_DETAIL)
            }
            _ => None,
        }
    }

    pub fn tag(&self) -> &'static str {
        match self {
            Self::Spawn { .. } => "VcsProcessSpawnError",
            Self::Timeout { .. } => "VcsProcessTimeoutError",
            Self::OutputLimit { .. } => "VcsProcessOutputLimitError",
            Self::Exit { .. } => "VcsProcessExitError",
            Self::Unsupported { .. } => "VcsUnsupportedOperationError",
            Self::Storage { .. } => "VcsCheckpointStorageError",
        }
    }
}

impl std::fmt::Display for VcsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn {
                operation,
                cwd,
                detail,
                ..
            } => write!(f, "Failed to spawn git in {operation} ({cwd}): {detail}"),
            Self::Timeout {
                operation,
                cwd,
                timeout_ms,
            } => write!(
                f,
                "Git command timed out after {timeout_ms}ms in {operation} ({cwd})."
            ),
            Self::OutputLimit {
                operation,
                cwd,
                stream,
                max_bytes,
                observed_bytes,
            } => write!(
                f,
                "Git {stream} exceeded {max_bytes} bytes ({observed_bytes} observed) in {operation} ({cwd})."
            ),
            Self::Exit {
                operation,
                command,
                cwd,
                exit_code,
                detail,
                ..
            } => write!(
                f,
                "{command} failed in {operation} ({cwd}) with exit code {exit_code}: {detail}"
            ),
            Self::Unsupported {
                operation,
                kind,
                detail,
            } => write!(
                f,
                "VCS operation is unsupported for {kind} in {operation}: {detail}"
            ),
            Self::Storage {
                operation,
                cwd,
                stage,
                detail,
            } => write!(
                f,
                "Checkpoint storage {stage} failed in {operation} ({cwd}): {detail}"
            ),
        }
    }
}

impl std::error::Error for VcsError {}

type StdoutChunk<'a> = dyn FnMut(&[u8]) + Send + 'a;

/// One Git command invocation.
pub struct GitInput<'a> {
    pub operation: &'a str,
    pub cwd: &'a str,
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    /// Env overrides: `Some(val)` sets, `None` unsets.
    pub env: Vec<(String, Option<String>)>,
    pub allow_non_zero_exit: bool,
    pub timeout: Duration,
    pub max_output_bytes: usize,
    pub output_mode: OutputMode,
    /// Called on each stdout chunk before truncation; used by streaming `ls-files -v -z`.
    pub on_stdout_chunk: Option<Box<StdoutChunk<'a>>>,
    /// Called once the child process has spawned.
    pub on_spawn: Option<Box<dyn FnOnce() + Send + 'a>>,
}

impl<'a> GitInput<'a> {
    pub fn new(operation: &'a str, cwd: &'a str, args: Vec<String>) -> Self {
        Self {
            operation,
            cwd,
            args,
            stdin: None,
            env: Vec::new(),
            allow_non_zero_exit: false,
            timeout: DEFAULT_TIMEOUT,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
            output_mode: OutputMode::Truncate,
            on_stdout_chunk: None,
            on_spawn: None,
        }
    }
}

/// Bounded Git process runner shared by all checkpoint operations.
pub struct VcsProcess {
    permits: Arc<Semaphore>,
}

impl Default for VcsProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl VcsProcess {
    pub fn new() -> Self {
        Self {
            permits: Arc::new(Semaphore::new(VCS_PROCESS_CONCURRENCY)),
        }
    }

    /// Runs `git -C <cwd> <args...>` under the concurrency semaphore, matching upstream's
    /// `GitVcsDriver.gitCommand` + `VcsProcess.run`.
    pub async fn run_git(&self, mut input: GitInput<'_>) -> Result<VcsOutput, VcsError> {
        let mut full_args = Vec::with_capacity(input.args.len() + 2);
        full_args.push("-C".to_owned());
        full_args.push(input.cwd.to_owned());
        full_args.extend(input.args);
        input.args = full_args;

        let is_capture_retryable =
            input.operation == CHECKPOINT_CAPTURE_OPERATION && input.on_stdout_chunk.is_none();

        if !is_capture_retryable {
            let _permit = self.permits.acquire().await.map_err(|_| {
                VcsError::unavailable(
                    &input,
                    "Git workers have stopped. Restart the server and retry.",
                )
            })?;
            return self.run_unbounded(input).await;
        }

        // Retry transient lock/stat errors up to 2 times spaced 75 ms apart.
        let mut attempts = 0usize;
        loop {
            let result = {
                let _permit = self.permits.acquire().await.map_err(|_| {
                    VcsError::unavailable(
                        &input,
                        "Git workers have stopped. Restart the server and retry.",
                    )
                })?;
                let attempt_input = GitInput {
                    operation: input.operation,
                    cwd: input.cwd,
                    args: input.args.clone(),
                    stdin: input.stdin.clone(),
                    env: input.env.clone(),
                    allow_non_zero_exit: input.allow_non_zero_exit,
                    timeout: input.timeout,
                    max_output_bytes: input.max_output_bytes,
                    output_mode: input.output_mode,
                    on_stdout_chunk: None,
                    on_spawn: None,
                };
                self.run_unbounded(attempt_input).await
            };
            match result {
                Ok(out) => return Ok(out),
                Err(error)
                    if attempts < 2
                        && matches!(
                            &error,
                            VcsError::Exit {
                                retryable: true,
                                ..
                            }
                        ) =>
                {
                    tracing::debug!(
                        operation = input.operation,
                        error_tag = error.tag(),
                        "checkpoint Git command failed; retrying"
                    );
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(75)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }

    async fn run_unbounded(&self, mut input: GitInput<'_>) -> Result<VcsOutput, VcsError> {
        let mut result = self.spawn_once(&mut input).await?;
        for _ in 0..RETRIES {
            if result.exit_code == 0 || !met_another_git(&result.stderr) {
                break;
            }
            tokio::time::sleep(RETRY_GAP).await;
            result = self.spawn_once(&mut input).await?;
        }

        #[cfg(target_os = "macos")]
        let result = if input.operation == CHECKPOINT_CAPTURE_OPERATION
            && !input.allow_non_zero_exit
            && result.exit_code != 0
            && input
                .args
                .iter()
                .any(|arg| arg == FULL_FSYNC_ARG || arg == BATCH_FSYNC_ARG)
            && can_retry_full_fsync(&result.stderr)
        {
            input.args = input
                .args
                .into_iter()
                .map(|arg| {
                    if arg == FULL_FSYNC_ARG || arg == BATCH_FSYNC_ARG {
                        WRITEOUT_ONLY_FSYNC_ARG.to_owned()
                    } else {
                        arg
                    }
                })
                .collect();
            self.spawn_once(&mut input).await?
        } else {
            result
        };

        if !input.allow_non_zero_exit && result.exit_code != 0 {
            if is_index_locked_stderr(&result.stderr) {
                return Err(VcsError::Exit {
                    operation: input.operation.to_owned(),
                    command: "git".to_owned(),
                    cwd: input.cwd.to_owned(),
                    exit_code: result.exit_code,
                    detail: GIT_INDEX_LOCKED_DETAIL.to_owned(),
                    retryable: is_transient_git_exit(&result.stderr),
                });
            }
            let detail = result.stderr.trim();
            let detail = if detail.is_empty() {
                format!("git exited with status {}", result.exit_code)
            } else {
                detail.to_owned()
            };
            return Err(VcsError::Exit {
                operation: input.operation.to_owned(),
                command: "git".to_owned(),
                cwd: input.cwd.to_owned(),
                exit_code: result.exit_code,
                detail,
                retryable: is_transient_git_exit(&result.stderr),
            });
        }

        Ok(result)
    }

    async fn spawn_once(&self, input: &mut GitInput<'_>) -> Result<VcsOutput, VcsError> {
        let inherited: HashMap<String, String> = std::env::vars().collect();
        let mut env_map = inherited.clone();
        for selector in REPOSITORY_SELECTORS {
            env_map.remove(*selector);
        }
        env_map.insert("LANGUAGE".to_owned(), "C".to_owned());
        for (key, value) in &input.env {
            match value {
                Some(value) => {
                    env_map.insert(key.clone(), value.clone());
                }
                None => {
                    env_map.remove(key);
                }
            }
        }
        append_server_git_config(&mut env_map);

        let mut command = Command::new("git");
        command
            .args(&input.args)
            .stdin(if input.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // Only what differs: given a whole environment or a `PATH`, the standard library forks and
        // blocks this thread on a pipe until the program starts. On macOS a Git started at the same
        // moment can inherit the pipe and hold it open until it ends, which it never does while it
        // waits for input this thread was to write.
        for name in inherited.keys().filter(|name| !env_map.contains_key(*name)) {
            command.env_remove(name);
        }
        command.envs(
            env_map
                .iter()
                .filter(|(name, value)| inherited.get(*name) != Some(*value)),
        );

        let mut child = command.spawn().map_err(|error| VcsError::Spawn {
            operation: input.operation.to_owned(),
            cwd: input.cwd.to_owned(),
            detail: error.to_string(),
            missing_executable: error.kind() == std::io::ErrorKind::NotFound,
        })?;

        if let Some(on_spawn) = input.on_spawn.take() {
            on_spawn();
        }

        let stdin_bytes = input.stdin.clone();
        let stdin_pipe = child.stdin.take();
        let stdout_pipe = child.stdout.take().ok_or_else(|| {
            VcsError::unavailable(input, "Could not open Git stdout. Retry the command.")
        })?;
        let stderr_pipe = child.stderr.take().ok_or_else(|| {
            VcsError::unavailable(input, "Could not open Git stderr. Retry the command.")
        })?;
        let max_bytes = input.max_output_bytes;
        let output_mode = input.output_mode;
        let operation = input.operation;
        let cwd = input.cwd;
        let on_stdout_chunk = input.on_stdout_chunk.as_deref_mut();

        let io_future = async move {
            let write_stdin = async move {
                if let (Some(bytes), Some(mut pipe)) = (stdin_bytes, stdin_pipe) {
                    let _ = pipe.write_all(&bytes).await;
                    let _ = pipe.shutdown().await;
                }
            };
            let read_stdout = collect_stream(
                stdout_pipe,
                max_bytes,
                output_mode,
                "stdout",
                operation,
                cwd,
                on_stdout_chunk,
            );
            let read_stderr = collect_stream(
                stderr_pipe,
                max_bytes,
                output_mode,
                "stderr",
                operation,
                cwd,
                None,
            );
            let (_, stdout_res, stderr_res) = tokio::join!(write_stdin, read_stdout, read_stderr);
            let status = child.wait().await.map_err(|error| VcsError::Spawn {
                operation: operation.to_owned(),
                cwd: cwd.to_owned(),
                detail: error.to_string(),
                missing_executable: false,
            })?;
            let (stdout_bytes, stdout_truncated) = stdout_res?;
            let (stderr_bytes, stderr_truncated) = stderr_res?;
            let stdout_invalid_utf8 = std::str::from_utf8(&stdout_bytes).is_err();
            let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
            let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();
            let exit_code = status.code().unwrap_or(-1);
            Ok(VcsOutput {
                exit_code,
                stdout,
                stderr,
                stdout_truncated,
                stderr_truncated,
                stdout_invalid_utf8,
            })
        };

        match tokio::time::timeout(input.timeout, io_future).await {
            Ok(result) => result,
            Err(_) => Err(VcsError::Timeout {
                operation: input.operation.to_owned(),
                cwd: input.cwd.to_owned(),
                timeout_ms: input.timeout.as_millis() as u64,
            }),
        }
    }
}

async fn collect_stream<R: AsyncReadExt + Unpin>(
    mut reader: R,
    max_bytes: usize,
    mode: OutputMode,
    stream_name: &'static str,
    operation: &str,
    cwd: &str,
    mut on_chunk: Option<&mut StdoutChunk<'_>>,
) -> Result<(Vec<u8>, bool), VcsError> {
    let mut kept = Vec::new();
    let mut total = 0usize;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let read = match reader.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => break,
        };
        let chunk = &buf[..read];
        if let Some(callback) = on_chunk.as_deref_mut() {
            callback(chunk);
        }
        total += read;
        if total > max_bytes && mode == OutputMode::Error {
            return Err(VcsError::OutputLimit {
                operation: operation.to_owned(),
                cwd: cwd.to_owned(),
                stream: stream_name,
                max_bytes,
                observed_bytes: total,
            });
        }
        let room = max_bytes.saturating_sub(kept.len());
        if room > 0 {
            kept.extend_from_slice(&chunk[..read.min(room)]);
        }
    }
    Ok((kept, total > max_bytes))
}

/// Appends one `GIT_CONFIG_KEY_N`/`GIT_CONFIG_VALUE_N` entry, matching `VcsProcess.gitConfigEnv`.
pub fn git_config_env_entries(
    base_env: &HashMap<String, String>,
    key: &str,
    value: &str,
) -> Vec<(String, Option<String>)> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed count pattern uses valid byte escapes and balanced signed alternatives"
    )]
    static COUNT_SYNTAX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[ \t\r\n\x0b\x0c]*(?:\+?\d+|-0+)$").expect("valid regex"));
    let inherited = base_env.get("GIT_CONFIG_COUNT").map(String::as_str);
    if let Some(val) = inherited
        && !val.is_empty()
        && !COUNT_SYNTAX.is_match(val)
    {
        return Vec::new();
    }
    let count: usize = match inherited {
        None | Some("") => 0,
        Some(val) => {
            // An out-of-range or non-ASCII count must not replace an inherited entry at slot zero.
            let Ok(count) = val.trim_start().parse::<isize>() else {
                return Vec::new();
            };
            count as usize
        }
    };
    vec![
        ("GIT_CONFIG_COUNT".to_owned(), Some((count + 1).to_string())),
        (format!("GIT_CONFIG_KEY_{count}"), Some(key.to_owned())),
        (format!("GIT_CONFIG_VALUE_{count}"), Some(value.to_owned())),
    ]
}

fn append_server_git_config(env: &mut HashMap<String, String>) {
    for (key, value) in SERVER_GIT_CONFIG {
        let entries = git_config_env_entries(env, key, value);
        for (k, v) in entries {
            if let Some(v) = v {
                env.insert(k, v);
            }
        }
    }
}

fn is_transient_git_exit(stderr: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed lock diagnostic uses balanced groups and escaped punctuation"
    )]
    static LOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)unable to create [^\n]*\.lock['"]?: file exists"#).expect("valid regex")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed stat alternatives escape both literal opening parentheses"
    )]
    static STAT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:unable to stat|lstat\(|error: open\()[^\n]+: no such file or directory")
            .expect("valid regex")
    });
    LOCK.is_match(stderr) || STAT.is_match(stderr)
}

#[cfg(target_os = "macos")]
fn can_retry_full_fsync(stderr: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed multiline diagnostic uses a valid negated newline class"
    )]
    static FSYNC: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)fsync error on [^\r\n]+: operation not supported\r?$")
            .expect("valid regex")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed multiline diagnostic uses valid newline classes and an escaped dot"
    )]
    static REF_LOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?im)cannot update ref [^\r\n]+: couldn't write '[^\r\n]+\.lock'\r?$")
            .expect("valid regex")
    });
    FSYNC.is_match(stderr) || REF_LOCK.is_match(stderr)
}

fn is_index_locked_stderr(stderr: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed lock path escapes the backslash and both literal dots"
    )]
    static INDEX_LOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?im)^fatal: unable to create ['"][^\r\n]*[/\\]index\.lock['"]: file exists\.?$"#,
        )
        .expect("valid regex")
    });
    INDEX_LOCK.is_match(stderr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closed_workers_never_start_git() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        let process = VcsProcess::new();
        process.permits.close();
        for operation in ["test", CHECKPOINT_CAPTURE_OPERATION] {
            let error = process
                .run_git(GitInput::new(operation, cwd, vec!["init".into()]))
                .await
                .unwrap_err();
            assert!(error.to_string().contains("Restart the server"));
            assert!(!repo.path().join(".git").exists());
        }
    }

    #[test]
    fn classifies_index_lock_and_transient_errors() {
        let locked = "fatal: unable to create '/repo/.git/index.lock': File exists.\n";
        assert!(is_index_locked_stderr(locked));
        assert!(is_transient_git_exit(locked));
        assert!(is_transient_git_exit(
            "error: open(\"foo\"): No such file or directory\n"
        ));
        assert!(!is_index_locked_stderr(
            "fatal: unable to create '/repo/.git/refs/heads/main.lock': File exists.\n"
        ));
    }

    #[test]
    fn invalid_counts_do_not_overwrite_inherited_git_config() {
        for count in ["18446744073709551616", "١", "-1", "1 "] {
            let mut env = HashMap::from([
                ("GIT_CONFIG_COUNT".into(), count.into()),
                ("GIT_CONFIG_KEY_0".into(), "lfs.storage".into()),
            ]);
            let before = env.clone();
            append_server_git_config(&mut env);
            assert_eq!(env, before);
        }
        for count in ["-0", "  +0", ""] {
            let env = HashMap::from([("GIT_CONFIG_COUNT".into(), count.into())]);
            assert_eq!(
                git_config_env_entries(&env, "key", "value")[0].1.as_deref(),
                Some("1")
            );
        }
    }

    #[test]
    fn appends_git_config_entries_preserving_existing_count() {
        let mut env = HashMap::new();
        env.insert("GIT_CONFIG_COUNT".to_owned(), "1".to_owned());
        env.insert("GIT_CONFIG_KEY_0".to_owned(), "lfs.storage".to_owned());
        env.insert("GIT_CONFIG_VALUE_0".to_owned(), "/tmp/lfs".to_owned());
        append_server_git_config(&mut env);
        assert_eq!(
            env.get("GIT_CONFIG_COUNT").map(String::as_str),
            Some(if cfg!(windows) { "5" } else { "4" })
        );
        assert_eq!(
            env.get("GIT_CONFIG_KEY_1").map(String::as_str),
            Some("safe.bareRepository")
        );
        assert_eq!(env.get("GIT_CONFIG_VALUE_3").map(String::as_str), Some("0"));
    }
}
