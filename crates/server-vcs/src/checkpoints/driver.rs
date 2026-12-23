//! Git checkpoint plumbing, ported from upstream's `vcs/GitVcsDriver.ts` and
//! `checkpointing/CheckpointStore.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use regex::Regex;
use tern_server_files::node;
use tern_server_ids as ids;

use super::capture_index::{self, ClaimInput};
use super::process::{
    CHECKPOINT_CAPTURE_OPERATION, GitInput, OutputMode, VcsError, VcsOutput, VcsProcess,
    git_config_env_entries,
};

pub const CHECKPOINT_DIFF_MAX_OUTPUT_BYTES: usize = 10_000_000;
const WORKSPACE_FILES_MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const FLAGGED_INDEX_ENTRIES_MAX_BYTES: usize = 1024 * 1024;
const CHECKPOINT_RECOVERY_MAX_CANDIDATES: usize = 64;
const CHECKPOINT_RECOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const GIT_CHECK_IGNORE_MAX_STDIN_BYTES: usize = 256 * 1024;
const HEAD_MOVES_SCAN_LIMIT: usize = 512;
const HEAD_MARK_TRAILER: &str = "Tern-Head-Moved-At";

const PATCH_RENDER_PREFIX_ARGS: &[&str] = &["--src-prefix=a/", "--dst-prefix=b/"];
const WORKSPACE_GIT_HARDENED_CONFIG_ARGS: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.untrackedCache=false",
];
/// Config for commands on an index of tern's own.
pub(crate) const INDEX_CONFIG: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "sparse.expectFilesOutsideOfPatterns=false",
    "-c",
    "core.splitIndex=false",
    "-c",
    "splitIndex.sharedIndexExpire=never",
    "-c",
    "core.ignorestat=false",
];

fn durable_write_args() -> Vec<String> {
    let mut args = vec![
        "-c".to_owned(),
        "core.fsync=objects,reference".to_owned(),
        "-c".to_owned(),
        "core.fsyncMethod=fsync".to_owned(),
    ];
    if cfg!(any(target_os = "macos", target_os = "windows")) {
        args.push("-c".to_owned());
        args.push("core.fsyncMethod=batch".to_owned());
    }
    args
}

fn long_paths_args() -> Vec<String> {
    if cfg!(target_os = "windows") {
        vec!["-c".to_owned(), "core.longpaths=true".to_owned()]
    } else {
        Vec::new()
    }
}

fn checkpoint_identity_env() -> Vec<(String, Option<String>)> {
    vec![
        ("GIT_AUTHOR_NAME".to_owned(), Some("tern".to_owned())),
        (
            "GIT_AUTHOR_EMAIL".to_owned(),
            Some("tern@users.noreply.github.com".to_owned()),
        ),
        ("GIT_COMMITTER_NAME".to_owned(), Some("tern".to_owned())),
        (
            "GIT_COMMITTER_EMAIL".to_owned(),
            Some("tern@users.noreply.github.com".to_owned()),
        ),
    ]
}

#[derive(Debug, Clone)]
pub struct CheckpointRange {
    pub from: String,
    pub to: String,
    pub from_captured_at: String,
    pub start_head: String,
    pub end_head: String,
    pub unchanged: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffFormat {
    Patch,
    Numstat,
}

pub struct CaptureCheckpointInput<'a> {
    pub cwd: &'a str,
    pub checkpoint_ref: &'a str,
    pub previous_checkpoint_ref: Option<&'a str>,
    pub exclude_paths: Option<&'a [String]>,
}

pub struct DiffCheckpointsInput<'a> {
    pub cwd: &'a str,
    pub from_checkpoint_ref: &'a str,
    pub to_checkpoint_ref: &'a str,
    pub fallback_from_to_head: bool,
    pub ignore_whitespace: bool,
    pub format: DiffFormat,
    pub max_output_bytes: Option<usize>,
    pub file_paths: Option<&'a [String]>,
    pub exclude_paths: Option<&'a [String]>,
    pub range: Option<&'a CheckpointRange>,
}

struct RemoveDirGuard(String);
impl Drop for RemoveDirGuard {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(%error, "could not remove private checkpoint objects");
        }
    }
}

struct RemoveFilesGuard(Vec<String>);
impl Drop for RemoveFilesGuard {
    fn drop(&mut self) {
        for path in &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Stateful Git checkpoint driver (caches unflagged index stats and git remerge-diff support).
pub struct GitCheckpointDriver {
    process: VcsProcess,
    unflagged_indexes: Mutex<HashMap<String, String>>,
    remerge_diff_supported: Mutex<Option<bool>>,
}

impl Default for GitCheckpointDriver {
    fn default() -> Self {
        Self::new()
    }
}

impl GitCheckpointDriver {
    pub fn new() -> Self {
        Self {
            process: VcsProcess::new(),
            unflagged_indexes: Mutex::default(),
            remerge_diff_supported: Mutex::default(),
        }
    }

    /// `CheckpointStore.isGitRepository`: true inside a Git work tree, false outside/bare/missing,
    /// `Err` when Git cannot inspect an unreadable repository.
    pub async fn is_git_repository(&self, cwd: &str) -> Result<bool, VcsError> {
        let stdout = self
            .probe_work_tree(
                "GitVcsDriver.detectRepository",
                cwd,
                &[
                    "rev-parse",
                    "--is-inside-work-tree",
                    "--show-toplevel",
                    "--git-common-dir",
                ],
                16_384,
            )
            .await?;
        let Some(stdout) = stdout else {
            return Ok(false);
        };
        let first_line = stdout
            .strip_suffix('\n')
            .unwrap_or(&stdout)
            .split('\n')
            .next()
            .unwrap_or("");
        Ok(first_line.trim() == "true")
    }

    async fn probe_work_tree(
        &self,
        operation: &str,
        cwd: &str,
        args: &[&str],
        max_output_bytes: usize,
    ) -> Result<Option<String>, VcsError> {
        let mut input = GitInput::new(
            operation,
            cwd,
            args.iter().map(|s| (*s).to_owned()).collect(),
        );
        input.env = vec![("LC_ALL".to_owned(), Some("C".to_owned()))];
        input.allow_non_zero_exit = true;
        input.timeout = Duration::from_secs(5);
        input.max_output_bytes = max_output_bytes;
        let result = match self.process.run_git(input).await {
            Ok(out) => out,
            Err(error) if error.is_missing_executable() => return Ok(None),
            Err(error) => return Err(error),
        };
        if result.exit_code == 0 {
            return Ok(Some(result.stdout));
        }
        if result.stdout.starts_with("false")
            || has_stderr_line(
                &result.stderr,
                &[
                    "fatal: not a git repository",
                    "fatal: cannot use bare repository",
                ],
            )
            || !Path::new(cwd).exists()
        {
            return Ok(None);
        }
        Err(VcsError::Exit {
            operation: "GitVcsDriver.probeWorkTree".to_owned(),
            command: "git rev-parse".to_owned(),
            cwd: cwd.to_owned(),
            exit_code: result.exit_code,
            detail: {
                let trimmed = result.stderr.trim();
                if trimmed.is_empty() {
                    "git rev-parse failed".to_owned()
                } else {
                    trimmed.to_owned()
                }
            },
            retryable: false,
        })
    }

    /// `GitVcsDriver.checkpoints.captureCheckpoint`: tries once with the kept scratch index and
    /// rebuilds once if the index turns out stale.
    pub async fn capture_checkpoint(
        &self,
        input: &CaptureCheckpointInput<'_>,
    ) -> Result<Option<CheckpointRange>, VcsError> {
        match self.capture_once(input, false).await {
            Ok(range) => Ok(range),
            Err(CaptureFail::StaleIndex) => match self.capture_once(input, true).await {
                Ok(range) => Ok(range),
                Err(CaptureFail::Vcs(error)) => Err(error),
                Err(CaptureFail::StaleIndex) => Err(VcsError::Storage {
                    operation: CHECKPOINT_CAPTURE_OPERATION.to_owned(),
                    cwd: input.cwd.to_owned(),
                    stage: "isolate",
                    detail: "capture index unexpectedly stale after rebuild".to_owned(),
                }),
            },
            Err(CaptureFail::Vcs(error)) => Err(error),
        }
    }

    fn capture_once<'a>(
        &'a self,
        input: &'a CaptureCheckpointInput<'a>,
        rebuild_index: bool,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<Option<CheckpointRange>, CaptureFail>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            let operation = CHECKPOINT_CAPTURE_OPERATION;
            let exclusion_pathspecs = match input.exclude_paths {
                Some(paths) if !paths.is_empty() => {
                    let filtered = self.filter_ignored_paths(input.cwd, paths).await?;
                    excluded_pathspecs(&filtered)
                }
                _ => Vec::new(),
            };
            let durable = durable_write_args();
            let long_paths = long_paths_args();

            let repo = self.resolve_capture_repository(input.cwd).await?;
            let head_moves = if repo.head.is_some() {
                self.read_head_moves(input.cwd).await
            } else {
                Vec::new()
            };
            let head_mark = repo.head.as_deref().and_then(|head| {
                let last = head_moves.first()?;
                if last.to != head {
                    return None;
                }
                let count = head_moves.iter().filter(|m| m.at == last.at).count();
                Some(format!("{} {count}", last.at))
            });

            let index_id = uuid::Uuid::new_v4().to_string();
            let temp_index_path = node::join(&[
                &repo.git_common_dir,
                &format!("tern-checkpoint-index-{index_id}"),
            ]);
            let kept_index_path = format!("{temp_index_path}.keep");
            let host_env: HashMap<String, String> = std::env::vars().collect();
            let shared_objects = node::join(&[&repo.git_common_dir, "objects"]);
            let quoted_objects = quote_git_patch_path(&shared_objects);

            let private_objects = node::join(&[
                &shared_objects,
                &format!("tmp_objdir-tern-checkpoint-{index_id}"),
            ]);
            std::fs::create_dir_all(&private_objects).map_err(|error| VcsError::Storage {
                operation: operation.to_owned(),
                cwd: input.cwd.to_owned(),
                stage: "isolate",
                detail: error.to_string(),
            })?;
            let _private_objects_guard = RemoveDirGuard(private_objects.clone());

            let private_lfs = node::join(&[&private_objects, "lfs"]);
            let mut commit_env: Vec<(String, Option<String>)> = vec![
                ("GIT_INDEX_FILE".to_owned(), Some(temp_index_path.clone())),
                (
                    "GIT_OBJECT_DIRECTORY".to_owned(),
                    Some(private_objects.clone()),
                ),
                (
                    "GIT_QUARANTINE_PATH".to_owned(),
                    Some(private_objects.clone()),
                ),
                (
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES".to_owned(),
                    Some(if quoted_objects.starts_with('"') {
                        quoted_objects
                    } else {
                        format!("\"{quoted_objects}\"")
                    }),
                ),
            ];
            commit_env.extend(checkpoint_identity_env());
            commit_env.extend(git_config_env_entries(
                &host_env,
                "lfs.storage",
                &private_lfs,
            ));

            let range = {
                let _temp_index_guard = RemoveFilesGuard(vec![
                    temp_index_path.clone(),
                    format!("{temp_index_path}.lock"),
                    kept_index_path.clone(),
                ]);

                let mut config_input = GitInput::new(
                    operation,
                    input.cwd,
                    vec![
                        "config".to_owned(),
                        "--null".to_owned(),
                        "--get-regexp".to_owned(),
                        r"^(core\.(sparsecheckout|autocrlf|eol|filemode|symlinks|ignorecase|precomposeunicode|checkstat|trustctime|ignorestat|attributesfile|checkroundtripencoding)|filter\..*)$".to_owned(),
                    ],
                );
                config_input.allow_non_zero_exit = true;
                let config = self.process.run_git(config_input).await?;
                let sparse_value =
                    capture_index::last_config_value(&config.stdout, "core.sparsecheckout");
                let mut sparse_checkout = sparse_value.is_some_and(capture_index::git_bool);
                if sparse_checkout {
                    let mut help_input = GitInput::new(
                        operation,
                        input.cwd,
                        vec!["add".to_owned(), "-h".to_owned()],
                    );
                    help_input.allow_non_zero_exit = true;
                    let help = self.process.run_git(help_input).await?;
                    #[expect(
                        clippy::expect_used,
                        reason = "the fixed flag pattern escapes the literal brackets around no-"
                    )]
                    static SPARSE_FLAG: LazyLock<Regex> = LazyLock::new(|| {
                        Regex::new(r"--(?:\[no-\])?sparse\b").expect("valid regex")
                    });
                    sparse_checkout =
                        SPARSE_FLAG.is_match(&format!("{}{}", help.stdout, help.stderr));
                }

                let workspace_ignored = if !repo.prefix.is_empty() {
                    let trimmed = repo.prefix.strip_suffix('/').unwrap_or(&repo.prefix);
                    let last_seg = trimmed.rsplit('/').next().unwrap_or(trimmed);
                    let probe = vec![format!("../{last_seg}")];
                    self.filter_ignored_paths(input.cwd, &probe)
                        .await?
                        .is_empty()
                } else {
                    false
                };

                let capture_idx = if let (Some(_), Some(top_level)) =
                    (repo.head.as_deref(), repo.top_level.as_deref())
                    && !sparse_checkout
                    && !workspace_ignored
                {
                    let location = capture_index::locate(
                        &repo.git_common_dir,
                        input.checkpoint_ref,
                        input.cwd,
                    );
                    let fp = capture_index::fingerprint(
                        &self.process,
                        input.cwd,
                        &format!("{}\0{}", config.exit_code, config.stdout),
                        &repo.git_common_dir,
                        top_level,
                        &repo.prefix,
                        &host_env,
                    )
                    .await?;
                    Some((location, fp))
                } else {
                    None
                };

                let previous_tree =
                    if let (Some((location, fp)), false, Some(top_level), Some(head)) = (
                        capture_idx.as_ref(),
                        rebuild_index,
                        repo.top_level.as_deref(),
                        repo.head.as_deref(),
                    ) {
                        capture_index::claim(
                            &self.process,
                            &ClaimInput {
                                location,
                                fingerprint: fp,
                                top_level,
                                prefix: &repo.prefix,
                                exclude_paths: input.exclude_paths.unwrap_or(&[]),
                                head,
                                index_file: &temp_index_path,
                                env: &commit_env,
                                index_config: INDEX_CONFIG,
                            },
                        )
                        .await
                    } else {
                        None
                    };

                if repo.head_exists && previous_tree.is_none() {
                    let reused = self
                        .try_reuse_user_index(
                            input.cwd,
                            repo.index_path.as_deref(),
                            &temp_index_path,
                            &commit_env,
                            sparse_checkout,
                        )
                        .await;
                    if !reused {
                        if sparse_checkout {
                            let mut cone_input = GitInput::new(
                                operation,
                                input.cwd,
                                vec![
                                    "config".to_owned(),
                                    "--bool".to_owned(),
                                    "core.sparseCheckoutCone".to_owned(),
                                ],
                            );
                            cone_input.allow_non_zero_exit = true;
                            let cone = self.process.run_git(cone_input).await?;
                            if cone.stdout.trim() != "true" {
                                return Err(CaptureFail::Vcs(VcsError::Exit {
                                    operation: operation.to_owned(),
                                    command: "git read-tree".to_owned(),
                                    cwd: input.cwd.to_owned(),
                                    exit_code: 1,
                                    detail: "Cannot rebuild a checkpoint index for non-cone sparse checkout.".to_owned(),
                                    retryable: false,
                                }));
                            }
                        }
                        let _ = std::fs::remove_file(&temp_index_path);
                        let _ = std::fs::remove_file(format!("{temp_index_path}.lock"));
                        let mut args: Vec<String> =
                            INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
                        if sparse_checkout {
                            args.extend([
                                "-c".to_owned(),
                                "index.sparse=true".to_owned(),
                                "read-tree".to_owned(),
                                "--reset".to_owned(),
                                "HEAD".to_owned(),
                            ]);
                        } else {
                            args.extend(["read-tree".to_owned(), "HEAD".to_owned()]);
                        }
                        let mut rt_input = GitInput::new(operation, input.cwd, args);
                        rt_input.env = commit_env.clone();
                        self.process.run_git(rt_input).await?;
                    }
                }

                if workspace_ignored {
                    let mut add_input = GitInput::new(
                        operation,
                        input.cwd,
                        vec![
                            "-c".to_owned(),
                            "core.quotePath=true".to_owned(),
                            "diff".to_owned(),
                            "--cached".to_owned(),
                            "--raw".to_owned(),
                            "--no-abbrev".to_owned(),
                            "--no-renames".to_owned(),
                            "--no-relative".to_owned(),
                            "--ignore-submodules=none".to_owned(),
                            "--no-color".to_owned(),
                            "--no-ext-diff".to_owned(),
                            "--no-textconv".to_owned(),
                            "--ita-visible-in-index".to_owned(),
                            "--diff-filter=A".to_owned(),
                            "--".to_owned(),
                            ".".to_owned(),
                        ],
                    );
                    add_input.max_output_bytes = WORKSPACE_FILES_MAX_OUTPUT_BYTES;
                    add_input.output_mode = OutputMode::Error;
                    let additions = self.process.run_git(add_input).await?;
                    if !additions.stdout.is_empty() {
                        #[expect(
                            clippy::expect_used,
                            reason = "the fixed raw mode and object captures use ordered ranges and a bounded mode width"
                        )]
                        static RAW_ADD: LazyLock<Regex> = LazyLock::new(|| {
                            Regex::new(r"(?m)^:000000 ([0-7]{6}) 0+ ([0-9a-f]+) A\t")
                                .expect("valid regex")
                        });
                        let stdin = RAW_ADD.replace_all(&additions.stdout, "$1 $2\t");
                        let mut args: Vec<String> =
                            INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
                        args.extend([
                            "-c".to_owned(),
                            "index.sparse=false".to_owned(),
                            "update-index".to_owned(),
                            "--index-info".to_owned(),
                        ]);
                        let mut ui_input = GitInput::new(operation, input.cwd, args);
                        ui_input.stdin = Some(stdin.into_owned().into_bytes());
                        ui_input.env = commit_env.clone();
                        self.process.run_git(ui_input).await?;
                    }
                    let mut args: Vec<String> =
                        INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
                    args.extend([
                        "ls-files".to_owned(),
                        "--cached".to_owned(),
                        "-z".to_owned(),
                        "--".to_owned(),
                        ".".to_owned(),
                    ]);
                    let mut tracked_input = GitInput::new(operation, input.cwd, args);
                    tracked_input.env = commit_env.clone();
                    tracked_input.max_output_bytes = 1;
                    tracked_input.output_mode = OutputMode::Truncate;
                    let tracked = self.process.run_git(tracked_input).await?;
                    if tracked.stdout.is_empty() {
                        return Err(CaptureFail::Vcs(VcsError::Unsupported {
                            operation: operation.to_owned(),
                            kind: "git".to_owned(),
                            detail: "The workspace directory is ignored by its Git repository."
                                .to_owned(),
                        }));
                    }
                }

                // Stage files; recover from uncommitted embedded repos if `git add` exits non-zero.
                let stage_res = self
                    .stage_files(
                        input.cwd,
                        &commit_env,
                        &durable,
                        &long_paths,
                        sparse_checkout,
                        workspace_ignored,
                        &exclusion_pathspecs,
                        &[],
                        false,
                    )
                    .await;
                if let Err(error) = stage_res {
                    if !matches!(error, VcsError::Exit { .. }) {
                        return Err(CaptureFail::Vcs(error));
                    }
                    if previous_tree.is_some() {
                        return Err(CaptureFail::StaleIndex);
                    }
                    let recovered = tokio::time::timeout(
                        CHECKPOINT_RECOVERY_TIMEOUT,
                        self.recover_stage_files(
                            input.cwd,
                            &commit_env,
                            &durable,
                            &long_paths,
                            sparse_checkout,
                            workspace_ignored,
                            &exclusion_pathspecs,
                        ),
                    )
                    .await;
                    match recovered {
                        Ok(Ok(())) => {}
                        Ok(Err(recovery_error)) => {
                            let _ = recovery_error;
                            return Err(CaptureFail::Vcs(error));
                        }
                        Err(_) => return Err(CaptureFail::Vcs(error)),
                    }
                }

                let mut wt_args: Vec<String> =
                    INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
                wt_args.extend(durable.iter().cloned());
                wt_args.push("write-tree".to_owned());
                let mut wt_input = GitInput::new(operation, input.cwd, wt_args);
                wt_input.env = commit_env.clone();
                let write_tree = self.process.run_git(wt_input).await?;
                let tree_oid = write_tree.stdout.trim().to_owned();
                if tree_oid.is_empty() {
                    return Err(CaptureFail::Vcs(VcsError::Exit {
                        operation: operation.to_owned(),
                        command: "git write-tree".to_owned(),
                        cwd: input.cwd.to_owned(),
                        exit_code: 0,
                        detail: "git write-tree returned an empty tree oid.".to_owned(),
                        retryable: false,
                    }));
                }

                if let Some(prev_tree) = previous_tree.as_deref()
                    && capture_index::attributes_changed(
                        &self.process,
                        input.cwd,
                        prev_tree,
                        &tree_oid,
                        &commit_env,
                    )
                    .await?
                {
                    return Err(CaptureFail::StaleIndex);
                }

                let kept_index = if capture_idx.is_some() {
                    std::fs::hard_link(&temp_index_path, &kept_index_path).is_ok()
                } else {
                    false
                };

                let previous = match input.previous_checkpoint_ref {
                    Some(prev_ref) => self.read_previous_checkpoint(input.cwd, prev_ref).await,
                    None => None,
                };

                let turn_start = match (head_mark.as_deref(), previous.as_ref()) {
                    (Some(_), Some(prev)) => {
                        self.build_branch_switch_turn_start(
                            input.cwd,
                            input.checkpoint_ref,
                            prev,
                            &head_moves,
                            &commit_env,
                            &durable,
                        )
                        .await
                    }
                    _ => None,
                };

                let message = match &head_mark {
                    Some(mark) => {
                        format!(
                            "tern checkpoint ref={}\n\n{HEAD_MARK_TRAILER}: {mark}",
                            input.checkpoint_ref
                        )
                    }
                    None => format!("tern checkpoint ref={}", input.checkpoint_ref),
                };

                let parent_head = if !repo.head_exists {
                    String::new()
                } else if let Some(head) = repo.head.as_deref() {
                    head.to_owned()
                } else if previous.is_none() {
                    String::new()
                } else {
                    self.resolve_head_commit(input.cwd)
                        .await?
                        .unwrap_or_default()
                };

                let mut ct_args = durable.clone();
                ct_args.push("commit-tree".to_owned());
                ct_args.push(tree_oid.clone());
                if repo.head_exists {
                    ct_args.push("-p".to_owned());
                    ct_args.push(if parent_head.is_empty() {
                        "HEAD".to_owned()
                    } else {
                        parent_head.clone()
                    });
                }
                if let Some(ref ts) = turn_start {
                    ct_args.push("-p".to_owned());
                    ct_args.push(ts.commit.clone());
                }
                ct_args.push("-m".to_owned());
                ct_args.push(message);
                let mut ct_input = GitInput::new(operation, input.cwd, ct_args);
                ct_input.env = commit_env.clone();
                let commit_tree = self.process.run_git(ct_input).await?;
                let commit_oid = commit_tree.stdout.trim().to_owned();
                if commit_oid.is_empty() {
                    return Err(CaptureFail::Vcs(VcsError::Exit {
                        operation: operation.to_owned(),
                        command: "git commit-tree".to_owned(),
                        cwd: input.cwd.to_owned(),
                        exit_code: 0,
                        detail: "git commit-tree returned an empty commit oid.".to_owned(),
                        retryable: false,
                    }));
                }

                self.publish_lfs_objects(input.cwd, &repo.git_common_dir, &private_lfs, &index_id)
                    .await?;
                publish_git_objects(input.cwd, &private_objects, &shared_objects)?;

                let mut ur_args = durable;
                ur_args.extend([
                    "update-ref".to_owned(),
                    input.checkpoint_ref.to_owned(),
                    commit_oid.clone(),
                ]);
                self.process
                    .run_git(GitInput::new(operation, input.cwd, ur_args))
                    .await?;

                if let Some((location, fp)) = capture_idx
                    && kept_index
                {
                    capture_index::save(&location, &kept_index_path, &tree_oid, &fp);
                }

                previous.map(|prev| CheckpointRange {
                    from: turn_start
                        .as_ref()
                        .map_or_else(|| prev.commit.clone(), |ts| ts.commit.clone()),
                    to: commit_oid,
                    from_captured_at: prev.captured_at,
                    start_head: turn_start
                        .as_ref()
                        .map_or_else(|| prev.head.clone(), |ts| ts.landed_on.clone()),
                    end_head: parent_head,
                    unchanged: tree_oid
                        == turn_start
                            .as_ref()
                            .map_or(prev.tree.as_str(), |ts| ts.tree.as_str()),
                })
            };

            let has_submodules = match repo.top_level.as_deref() {
                Some(top) => Path::new(&node::join(&[top, ".gitmodules"])).exists(),
                None => true,
            };
            if !has_submodules {
                return Ok(range);
            }
            match self.list_submodules(input.cwd).await {
                Ok(submodules) => {
                    for sub_cwd in submodules {
                        let sub_input = CaptureCheckpointInput {
                            cwd: &sub_cwd,
                            checkpoint_ref: input.checkpoint_ref,
                            previous_checkpoint_ref: None,
                            exclude_paths: None,
                        };
                        if let Err(error) = self.capture_checkpoint(&sub_input).await {
                            tracing::warn!(
                                cwd = sub_cwd,
                                %error,
                                "submodule checkpoint capture failed"
                            );
                            let _ = self
                                .delete_checkpoint_refs(
                                    &sub_cwd,
                                    &[input.checkpoint_ref.to_owned()],
                                )
                                .await;
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        cwd = input.cwd,
                        %error,
                        "submodule checkpoint capture failed"
                    );
                }
            }
            Ok(range)
        })
    }

    async fn try_reuse_user_index(
        &self,
        cwd: &str,
        index_path: Option<&str>,
        temp_index_path: &str,
        commit_env: &[(String, Option<String>)],
        sparse_checkout: bool,
    ) -> bool {
        let operation = CHECKPOINT_CAPTURE_OPERATION;
        let user_index_path = match index_path {
            Some(path) => path.to_owned(),
            None => {
                let Ok(out) = self
                    .process
                    .run_git(GitInput::new(
                        operation,
                        cwd,
                        vec![
                            "rev-parse".to_owned(),
                            "--path-format=absolute".to_owned(),
                            "--git-path".to_owned(),
                            "index".to_owned(),
                        ],
                    ))
                    .await
                else {
                    return false;
                };
                out.stdout.trim().to_owned()
            }
        };
        let Some(mtime_ms) = capture_index::file_mtime_millis(&user_index_path) else {
            return false;
        };
        let index_time = (mtime_ms.saturating_sub(1) / 1000) as i64;
        if index_time <= 0 {
            return false;
        }
        if std::fs::copy(&user_index_path, temp_index_path).is_err() {
            return false;
        }
        let mut rt_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
        rt_args.extend([
            "read-tree".to_owned(),
            "--reset".to_owned(),
            "HEAD".to_owned(),
        ]);
        let mut rt_input = GitInput::new(operation, cwd, rt_args);
        rt_input.env = commit_env.to_vec();
        if self.process.run_git(rt_input).await.is_err() {
            return false;
        }
        if capture_index::set_file_times_secs(temp_index_path, index_time).is_err() {
            return false;
        }

        let mut fallback = false;
        let mut flagged_bytes = 0usize;
        let mut record_start = true;
        let mut collect: Option<CollectKind> = None;
        let mut record: Vec<u8> = Vec::new();
        let mut flagged: Vec<String> = Vec::new();
        let mut skipped: Vec<String> = Vec::new();

        let mut ls_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
        ls_args.extend([
            "ls-files".to_owned(),
            "--full-name".to_owned(),
            "--sparse".to_owned(),
            "--stage".to_owned(),
            "-v".to_owned(),
            "-z".to_owned(),
        ]);
        let ls_result = {
            let mut ls_input = GitInput::new(operation, cwd, ls_args);
            ls_input.env = commit_env.to_vec();
            ls_input.max_output_bytes = 4_096;
            ls_input.output_mode = OutputMode::Truncate;
            ls_input.on_stdout_chunk = Some(Box::new(|chunk: &[u8]| {
                let mut start = 0;
                while start < chunk.len() && !fallback {
                    let end = chunk[start..]
                        .iter()
                        .position(|&b| b == 0)
                        .map(|o| start + o);
                    if record_start {
                        let tag = chunk[start];
                        record.clear();
                        collect = if tag == b'S' && sparse_checkout {
                            Some(CollectKind::Skipped)
                        } else if tag.is_ascii_lowercase() || tag == b'S' {
                            Some(CollectKind::Flagged)
                        } else {
                            None
                        };
                        if tag == b's' && sparse_checkout {
                            fallback = true;
                        }
                    }
                    if let Some(kind) = collect
                        && !fallback
                    {
                        let piece = match end {
                            Some(e) => &chunk[start..e],
                            None => &chunk[start..],
                        };
                        record.extend_from_slice(piece);
                        if kind == CollectKind::Flagged {
                            flagged_bytes += piece.len();
                            if flagged_bytes > FLAGGED_INDEX_ENTRIES_MAX_BYTES {
                                fallback = true;
                            }
                        }
                        if end.is_some() && !fallback {
                            if (kind == CollectKind::Flagged || record.last() != Some(&b'/'))
                                && record.len() >= 2
                            {
                                match std::str::from_utf8(&record[2..]) {
                                    Ok(text) => match kind {
                                        CollectKind::Flagged => flagged.push(text.to_owned()),
                                        CollectKind::Skipped => skipped.push(text.to_owned()),
                                    },
                                    Err(_) => fallback = true,
                                }
                            }
                            record.clear();
                        }
                    }
                    record_start = end.is_some();
                    let Some(e) = end else {
                        break;
                    };
                    start = e + 1;
                }
            }));
            self.process.run_git(ls_input).await
        };
        if ls_result.is_err() || fallback {
            return false;
        }

        if !skipped.is_empty() {
            let paths: Vec<&str> = skipped
                .iter()
                .map(|entry| match entry.find('\t') {
                    Some(pos) => &entry[pos + 1..],
                    None => entry.as_str(),
                })
                .collect();
            let mut stdin = paths.join("\0");
            stdin.push('\0');
            let stdin_len = stdin.len();
            let mut cr_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
            cr_args.extend([
                "sparse-checkout".to_owned(),
                "check-rules".to_owned(),
                "-z".to_owned(),
            ]);
            let mut cr_input = GitInput::new(operation, cwd, cr_args);
            cr_input.stdin = Some(stdin.into_bytes());
            cr_input.env = commit_env.to_vec();
            cr_input.max_output_bytes = stdin_len.max(1);
            cr_input.output_mode = OutputMode::Error;
            let Ok(rules) = self.process.run_git(cr_input).await else {
                return false;
            };
            let selected: HashSet<&str> = rules.stdout.split('\0').collect();
            for (entry, path) in skipped.iter().zip(paths.iter()) {
                if selected.contains(path) {
                    flagged.push(entry.clone());
                }
            }
        }

        if !flagged.is_empty() {
            if flagged.iter().any(|entry| entry.starts_with("160000 ")) {
                return false;
            }
            let mut ui_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
            ui_args.extend([
                "update-index".to_owned(),
                "-z".to_owned(),
                "--index-info".to_owned(),
            ]);
            let mut ui_input = GitInput::new(operation, cwd, ui_args);
            let mut stdin = flagged.join("\0");
            stdin.push('\0');
            ui_input.stdin = Some(stdin.into_bytes());
            ui_input.env = commit_env.to_vec();
            if self.process.run_git(ui_input).await.is_err() {
                return false;
            }
            if capture_index::set_file_times_secs(temp_index_path, index_time).is_err() {
                return false;
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    async fn stage_files(
        &self,
        cwd: &str,
        commit_env: &[(String, Option<String>)],
        durable: &[String],
        long_paths: &[String],
        sparse_checkout: bool,
        workspace_ignored: bool,
        exclusion_pathspecs: &[String],
        extra_exclusions: &[String],
        ignore_errors: bool,
    ) -> Result<(), VcsError> {
        let mut args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
        args.extend(durable.iter().cloned());
        args.extend(long_paths.iter().cloned());
        args.extend([
            "-c".to_owned(),
            "core.safecrlf=false".to_owned(),
            "add".to_owned(),
        ]);
        if ignore_errors {
            args.push("--ignore-errors".to_owned());
        }
        if sparse_checkout {
            args.push("--sparse".to_owned());
        }
        args.push(if workspace_ignored { "-u" } else { "-A" }.to_owned());
        args.push("--".to_owned());
        args.push(".".to_owned());
        args.extend(exclusion_pathspecs.iter().cloned());
        args.extend(extra_exclusions.iter().cloned());

        let mut input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, args);
        input.env = commit_env.to_vec();
        match self.process.run_git(input).await {
            Ok(_) => Ok(()),
            Err(VcsError::Exit { exit_code: 1, .. }) if ignore_errors => Ok(()),
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn recover_stage_files(
        &self,
        cwd: &str,
        commit_env: &[(String, Option<String>)],
        durable: &[String],
        long_paths: &[String],
        sparse_checkout: bool,
        workspace_ignored: bool,
        exclusion_pathspecs: &[String],
    ) -> Result<(), VcsError> {
        let mut args = long_paths.to_vec();
        args.extend([
            "ls-files".to_owned(),
            "--others".to_owned(),
            "--exclude-standard".to_owned(),
            "-z".to_owned(),
            "--".to_owned(),
            ".".to_owned(),
        ]);
        let mut ls_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, args);
        ls_input.env = commit_env.to_vec();
        ls_input.max_output_bytes = WORKSPACE_FILES_MAX_OUTPUT_BYTES;
        let untracked = self.process.run_git(ls_input).await?;
        if untracked.stdout_truncated {
            return Err(VcsError::Unsupported {
                operation: CHECKPOINT_CAPTURE_OPERATION.to_owned(),
                kind: "git".to_owned(),
                detail: "untracked list truncated".to_owned(),
            });
        }
        let candidates: Vec<String> = split_null_separated_paths(&untracked)
            .into_iter()
            .filter(|entry| entry.ends_with('/'))
            .collect();
        if candidates.len() > CHECKPOINT_RECOVERY_MAX_CANDIDATES {
            return Err(VcsError::Unsupported {
                operation: CHECKPOINT_CAPTURE_OPERATION.to_owned(),
                kind: "git".to_owned(),
                detail: "too many candidate directories".to_owned(),
            });
        }
        let nested_env: Vec<(String, Option<String>)> = vec![
            ("GIT_DIR".to_owned(), None),
            ("GIT_WORK_TREE".to_owned(), None),
            ("GIT_COMMON_DIR".to_owned(), None),
            ("GIT_INDEX_FILE".to_owned(), None),
            ("GIT_OBJECT_DIRECTORY".to_owned(), None),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES".to_owned(), None),
            ("GIT_QUARANTINE_PATH".to_owned(), None),
        ];
        let mut exclusions = Vec::new();
        for entry in candidates {
            let nested_cwd = node::join(&[cwd, &entry]);
            if Path::new(&node::join(&[&nested_cwd, ".git"])).exists()
                && !self.has_head_commit(&nested_cwd, Some(&nested_env)).await?
            {
                exclusions.push(format!(":(exclude,literal){entry}"));
            }
        }
        self.stage_files(
            cwd,
            commit_env,
            durable,
            long_paths,
            sparse_checkout,
            workspace_ignored,
            exclusion_pathspecs,
            &exclusions,
            true,
        )
        .await
    }

    async fn read_previous_checkpoint(
        &self,
        cwd: &str,
        previous_ref: &str,
    ) -> Option<PreviousCheckpoint> {
        let mut input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            cwd,
            vec![
                "-c".to_owned(),
                "log.showSignature=false".to_owned(),
                "log".to_owned(),
                "--no-walk".to_owned(),
                "--format=%H %T %ct %P%n%B".to_owned(),
                format!("{previous_ref}^{{commit}}"),
            ],
        );
        input.allow_non_zero_exit = true;
        let result = match self.process.run_git(input).await {
            Ok(out) => out,
            Err(error) => {
                tracing::warn!(
                    cwd,
                    checkpoint_ref = previous_ref,
                    error_tag = error.tag(),
                    "previous checkpoint lookup failed"
                );
                return None;
            }
        };
        if result.exit_code != 0 {
            return None;
        }
        let first_line = match result.stdout.find('\n') {
            Some(pos) => &result.stdout[..pos],
            None => &result.stdout,
        };
        let mut parts = first_line.split(' ');
        let commit = parts.next().unwrap_or("");
        let tree = parts.next().unwrap_or("");
        let captured_at = parts.next().unwrap_or("");
        let head = parts.next().unwrap_or("");
        if commit.is_empty() || tree.is_empty() {
            return None;
        }
        Some(PreviousCheckpoint {
            commit: commit.to_owned(),
            tree: tree.to_owned(),
            captured_at: captured_at.to_owned(),
            head: head.to_owned(),
            message: result.stdout,
        })
    }

    async fn build_branch_switch_turn_start(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
        previous: &PreviousCheckpoint,
        head_moves: &[HeadMove],
        commit_env: &[(String, Option<String>)],
        durable: &[String],
    ) -> Option<TurnStart> {
        match self
            .build_branch_switch_turn_start_inner(
                cwd,
                checkpoint_ref,
                previous,
                head_moves,
                commit_env,
                durable,
            )
            .await
        {
            Ok(start) => start,
            Err(error) => {
                tracing::warn!(
                    cwd,
                    checkpoint_ref,
                    %error,
                    "checkpoint branch switch turn start failed"
                );
                None
            }
        }
    }

    async fn build_branch_switch_turn_start_inner(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
        previous: &PreviousCheckpoint,
        head_moves: &[HeadMove],
        commit_env: &[(String, Option<String>)],
        durable: &[String],
    ) -> Result<Option<TurnStart>, VcsError> {
        let Some(since) = marked_move(&previous.message, head_moves) else {
            return Ok(None);
        };
        if head_moves[since].to != previous.head {
            return Ok(None);
        }
        let switches: Vec<(&str, &str)> = (0..since)
            .rev()
            .filter_map(|index| {
                let m = &head_moves[index];
                let from = head_moves[index + 1].to.as_str();
                if m.reason.starts_with("checkout: moving from ") && from != m.to {
                    Some((from, m.to.as_str()))
                } else {
                    None
                }
            })
            .collect();
        let Some(&(_, landed_on)) = switches.last() else {
            return Ok(None);
        };

        let mut rt_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
        rt_args.extend([
            "-c".to_owned(),
            "index.sparse=false".to_owned(),
            "read-tree".to_owned(),
            previous.tree.clone(),
        ]);
        let mut rt_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, rt_args);
        rt_input.env = commit_env.to_vec();
        self.process.run_git(rt_input).await?;

        #[expect(
            clippy::expect_used,
            reason = "the fixed mode alternatives use a six-digit octal class and balanced groups"
        )]
        static SUBMODULE_LINE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"^:(?:160000 |[0-7]{6} 160000 )").expect("valid regex"));
        #[expect(
            clippy::expect_used,
            reason = "the fixed mode and object captures use ordered octal and hex ranges"
        )]
        static DIFF_LINE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^:[0-7]{6} ([0-7]{6}) [0-9a-f]+ ([0-9a-f]+) [A-Z]\t").expect("valid regex")
        });

        for (from, to) in switches {
            let mut dt_input = GitInput::new(
                CHECKPOINT_CAPTURE_OPERATION,
                cwd,
                vec![
                    "-c".to_owned(),
                    "core.quotePath=true".to_owned(),
                    "diff-tree".to_owned(),
                    "-r".to_owned(),
                    "--no-renames".to_owned(),
                    from.to_owned(),
                    to.to_owned(),
                ],
            );
            dt_input.max_output_bytes = CHECKPOINT_DIFF_MAX_OUTPUT_BYTES;
            dt_input.output_mode = OutputMode::Error;
            let changes = self.process.run_git(dt_input).await?;
            let entries: Vec<String> = changes
                .stdout
                .split('\n')
                .filter(|line| !line.is_empty() && !SUBMODULE_LINE.is_match(line))
                .map(|line| DIFF_LINE.replace(line, "$1 $2\t").into_owned())
                .collect();
            if entries.is_empty() {
                continue;
            }
            let mut ui_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
            ui_args.extend([
                "-c".to_owned(),
                "index.sparse=false".to_owned(),
                "update-index".to_owned(),
                "--index-info".to_owned(),
            ]);
            let mut ui_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, ui_args);
            let mut stdin = entries.join("\n");
            stdin.push('\n');
            ui_input.stdin = Some(stdin.into_bytes());
            ui_input.env = commit_env.to_vec();
            self.process.run_git(ui_input).await?;
        }

        let mut wt_args: Vec<String> = INDEX_CONFIG.iter().map(|s| (*s).to_owned()).collect();
        wt_args.extend(durable.iter().cloned());
        wt_args.push("write-tree".to_owned());
        let mut wt_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, wt_args);
        wt_input.env = commit_env.to_vec();
        let start_tree = self
            .process
            .run_git(wt_input)
            .await?
            .stdout
            .trim()
            .to_owned();
        if start_tree.is_empty() || start_tree == previous.tree {
            return Ok(None);
        }

        let mut ct_args = durable.to_vec();
        ct_args.extend([
            "commit-tree".to_owned(),
            start_tree.clone(),
            "-p".to_owned(),
            landed_on.to_owned(),
            "-p".to_owned(),
            previous.commit.clone(),
            "-m".to_owned(),
            format!("tern checkpoint turn start ref={checkpoint_ref}"),
        ]);
        let mut ct_env = commit_env.to_vec();
        ct_env.push((
            "GIT_COMMITTER_DATE".to_owned(),
            Some(format!("{} +0000", previous.captured_at)),
        ));
        let mut ct_input = GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, ct_args);
        ct_input.env = ct_env;
        let start_oid = self
            .process
            .run_git(ct_input)
            .await?
            .stdout
            .trim()
            .to_owned();
        if start_oid.is_empty() {
            return Ok(None);
        }
        Ok(Some(TurnStart {
            commit: start_oid,
            tree: start_tree,
            landed_on: landed_on.to_owned(),
        }))
    }

    async fn publish_lfs_objects(
        &self,
        cwd: &str,
        git_common_dir: &str,
        private_lfs: &str,
        index_id: &str,
    ) -> Result<(), VcsError> {
        let operation = CHECKPOINT_CAPTURE_OPERATION;
        let source = node::join(&[private_lfs, "objects"]);
        let mut objects = Vec::new();
        match collect_lfs_objects(&source, &source, &mut objects) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(VcsError::Storage {
                    operation: operation.to_owned(),
                    cwd: cwd.to_owned(),
                    stage: "publish",
                    detail: error.to_string(),
                });
            }
        }
        if objects.is_empty() {
            return Ok(());
        }
        let mut cfg_input = GitInput::new(
            operation,
            cwd,
            vec![
                "config".to_owned(),
                "--null".to_owned(),
                "--get".to_owned(),
                "lfs.storage".to_owned(),
            ],
        );
        cfg_input.allow_non_zero_exit = true;
        let configured = self.process.run_git(cfg_input).await?;
        let configured_storage = configured.stdout.split('\0').next().unwrap_or("");
        let storage = if configured_storage.is_empty() {
            node::join(&[git_common_dir, "lfs"])
        } else {
            node::resolve(&[git_common_dir, configured_storage])
                .unwrap_or_else(|| node::join(&[git_common_dir, configured_storage]))
        };
        for entry in objects {
            let from = node::join(&[&source, &entry]);
            let to = node::join(&[&storage, "objects", &entry]);
            if Path::new(&to).exists() {
                continue;
            }
            if let Some(parent) = Path::new(&to).parent() {
                std::fs::create_dir_all(parent).map_err(|error| VcsError::Storage {
                    operation: operation.to_owned(),
                    cwd: cwd.to_owned(),
                    stage: "publish",
                    detail: error.to_string(),
                })?;
            }
            if let Err(rename_err) = std::fs::rename(&from, &to)
                && !Path::new(&to).exists()
            {
                let partial = format!("{to}.{index_id}");
                let res =
                    std::fs::copy(&from, &partial).and_then(|_| std::fs::rename(&partial, &to));
                let _ = std::fs::remove_file(&partial);
                if res.is_err() {
                    return Err(VcsError::Storage {
                        operation: operation.to_owned(),
                        cwd: cwd.to_owned(),
                        stage: "publish",
                        detail: rename_err.to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    /// `GitVcsDriver.checkpoints.resolveCleanHead`.
    pub async fn resolve_clean_head(&self, cwd: &str) -> Result<Option<String>, VcsError> {
        let mut input = GitInput::new(
            "GitVcsDriver.checkpoints.resolveCleanHead",
            cwd,
            vec![
                "-c".to_owned(),
                "core.fsmonitor=false".to_owned(),
                "status".to_owned(),
                "--porcelain=v2".to_owned(),
                "--branch".to_owned(),
                "--untracked-files=normal".to_owned(),
                "--ignore-submodules=none".to_owned(),
            ],
        );
        input.env = vec![("GIT_OPTIONAL_LOCKS".to_owned(), Some("0".to_owned()))];
        input.max_output_bytes = 4_096;
        input.output_mode = OutputMode::Truncate;
        let status = self.process.run_git(input).await?;
        if status.stdout_truncated {
            return Ok(None);
        }
        let lines: Vec<&str> = status
            .stdout
            .split('\n')
            .filter(|line| !line.is_empty())
            .collect();
        if lines.iter().any(|line| !line.starts_with("# ")) {
            return Ok(None);
        }
        let Some(head) = lines
            .iter()
            .find_map(|line| line.strip_prefix("# branch.oid "))
        else {
            return Ok(None);
        };
        if !(40..=64).contains(&head.len())
            || !head
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Ok(None);
        }
        if self.has_flagged_index_entries(cwd).await? {
            return Ok(None);
        }
        Ok(Some(head.to_owned()))
    }

    async fn has_flagged_index_entries(&self, cwd: &str) -> Result<bool, VcsError> {
        let index_file = node::join(&[cwd, ".git", "index"]);
        let index_stat = std::fs::metadata(&index_file).ok().and_then(|meta| {
            let mtime = meta
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_millis();
            Some(format!("{mtime}:{}", meta.len()))
        });
        if let Some(ref stat) = index_stat
            && self
                .unflagged_indexes
                .lock()
                .map_err(|_| super::state_error(cwd))?
                .get(cwd)
                == Some(stat)
        {
            return Ok(false);
        }

        let mut flagged = false;
        let mut record_start = true;
        {
            let mut input = GitInput::new(
                "GitVcsDriver.checkpoints.resolveCleanHead",
                cwd,
                vec!["ls-files".to_owned(), "-v".to_owned(), "-z".to_owned()],
            );
            input.max_output_bytes = 1;
            input.output_mode = OutputMode::Truncate;
            input.on_stdout_chunk = Some(Box::new(|chunk: &[u8]| {
                let mut start = 0;
                while start < chunk.len() && !flagged {
                    if record_start {
                        let tag = chunk[start];
                        flagged = tag.is_ascii_lowercase() || tag == b'S';
                    }
                    let end = chunk[start..]
                        .iter()
                        .position(|&b| b == 0)
                        .map(|o| start + o);
                    record_start = end.is_some();
                    let Some(e) = end else {
                        break;
                    };
                    start = e + 1;
                }
            }));
            self.process.run_git(input).await?;
        }

        let mut cache = self
            .unflagged_indexes
            .lock()
            .map_err(|_| super::state_error(cwd))?;
        if flagged {
            cache.remove(cwd);
        } else if let Some(stat) = index_stat {
            cache.insert(cwd.to_owned(), stat);
        }
        Ok(flagged)
    }

    /// `GitVcsDriver.checkpoints.captureHeadCheckpoint`.
    pub async fn capture_head_checkpoint(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
        head: &str,
        seen_at: Option<i64>,
    ) -> Result<(), VcsError> {
        let operation = CHECKPOINT_CAPTURE_OPERATION;
        let durable = durable_write_args();
        let head_moves: Vec<HeadMove> = self
            .read_head_moves(cwd)
            .await
            .into_iter()
            .filter(|m| seen_at.is_none_or(|limit| m.at.parse::<i64>().is_ok_and(|at| at <= limit)))
            .collect();
        let head_mark = head_moves.first().and_then(|last| {
            if last.to != head {
                return None;
            }
            let count = head_moves.iter().filter(|m| m.at == last.at).count();
            Some(format!("{} {count}", last.at))
        });

        let message = match head_mark {
            Some(mark) => {
                format!("tern checkpoint ref={checkpoint_ref}\n\n{HEAD_MARK_TRAILER}: {mark}")
            }
            None => format!("tern checkpoint ref={checkpoint_ref}"),
        };
        let mut ct_args = durable.clone();
        ct_args.extend([
            "commit-tree".to_owned(),
            format!("{head}^{{tree}}"),
            "-p".to_owned(),
            head.to_owned(),
            "-m".to_owned(),
            message,
        ]);
        let mut ct_env = checkpoint_identity_env();
        if let Some(seen) = seen_at {
            ct_env.push((
                "GIT_COMMITTER_DATE".to_owned(),
                Some(format!("@{seen} +0000")),
            ));
        }
        let mut ct_input = GitInput::new(operation, cwd, ct_args);
        ct_input.env = ct_env;
        let commit = self.process.run_git(ct_input).await?;

        let mut ur_args = durable;
        ur_args.extend([
            "update-ref".to_owned(),
            checkpoint_ref.to_owned(),
            commit.stdout.trim().to_owned(),
        ]);
        self.process
            .run_git(GitInput::new(operation, cwd, ur_args))
            .await?;
        Ok(())
    }

    /// `GitVcsDriver.checkpoints.hasCheckpointRef`.
    pub async fn has_checkpoint_ref(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
    ) -> Result<bool, VcsError> {
        Ok(self
            .resolve_checkpoint_commit(cwd, checkpoint_ref)
            .await?
            .is_some())
    }

    /// `GitVcsDriver.checkpoints.copyCheckpointRef`.
    pub async fn copy_checkpoint_ref(
        &self,
        cwd: &str,
        from_checkpoint_ref: &str,
        to_checkpoint_ref: &str,
    ) -> Result<bool, VcsError> {
        let Some(commit) = self
            .resolve_checkpoint_commit(cwd, from_checkpoint_ref)
            .await?
        else {
            return Ok(false);
        };
        if !self.list_submodules(cwd).await?.is_empty() {
            return Ok(false);
        }
        let mut args = durable_write_args();
        args.extend([
            "update-ref".to_owned(),
            to_checkpoint_ref.to_owned(),
            commit,
            String::new(),
        ]);
        match self
            .process
            .run_git(GitInput::new(CHECKPOINT_CAPTURE_OPERATION, cwd, args))
            .await
        {
            Ok(_) => Ok(true),
            Err(error) => {
                if self
                    .resolve_checkpoint_commit(cwd, to_checkpoint_ref)
                    .await?
                    .is_some()
                {
                    Ok(true)
                } else {
                    Err(error)
                }
            }
        }
    }

    /// `GitVcsDriver.checkpoints.restoreCheckpoint`.
    pub fn restore_checkpoint<'a>(
        &'a self,
        cwd: &'a str,
        checkpoint_ref: &'a str,
        fallback_to_head: bool,
        exclude_paths: Option<&'a [String]>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, VcsError>> + Send + 'a>>
    {
        Box::pin(async move {
            let operation = "GitVcsDriver.checkpoints.restoreCheckpoint";
            let mut commit_oid = self.resolve_checkpoint_commit(cwd, checkpoint_ref).await?;
            if commit_oid.is_none() && fallback_to_head {
                commit_oid = self.resolve_head_commit(cwd).await?;
            }
            let Some(commit_oid) = commit_oid else {
                return Ok(false);
            };
            let long_paths = long_paths_args();
            let mut scope = vec![".".to_owned()];
            if let Some(paths) = exclude_paths {
                scope.extend(excluded_pathspecs(paths));
            }

            let mut ls_args = vec![
                "ls-files".to_owned(),
                "--cached".to_owned(),
                format!("--with-tree={commit_oid}"),
                "-z".to_owned(),
                "--".to_owned(),
            ];
            ls_args.extend(scope.iter().cloned());
            let tracked = self
                .process
                .run_git(GitInput::new(operation, cwd, ls_args))
                .await?;

            let sparse_checkout = if !tracked.stdout.is_empty() {
                let mut sp_input = GitInput::new(
                    operation,
                    cwd,
                    vec![
                        "config".to_owned(),
                        "--bool".to_owned(),
                        "core.sparseCheckout".to_owned(),
                    ],
                );
                sp_input.allow_non_zero_exit = true;
                self.process.run_git(sp_input).await?.stdout.trim() == "true"
            } else {
                false
            };

            let recreate_workspace = || {
                std::fs::create_dir_all(cwd).map_err(|error| VcsError::Exit {
                    operation: operation.to_owned(),
                    command: "git restore".to_owned(),
                    cwd: cwd.to_owned(),
                    exit_code: 0,
                    detail: format!("Could not recreate the checkpoint workspace: {error}"),
                    retryable: false,
                })
            };

            let reset_index = || async {
                recreate_workspace()?;
                let mut reset_args = long_paths.clone();
                reset_args.extend(["reset".to_owned(), "--quiet".to_owned(), "--".to_owned()]);
                reset_args.extend(scope.iter().cloned());
                self.process
                    .run_git(GitInput::new(operation, cwd, reset_args))
                    .await?;
                Ok::<(), VcsError>(())
            };

            if !tracked.stdout.is_empty() {
                let mut restore_base = long_paths.clone();
                restore_base.extend([
                    "restore".to_owned(),
                    "--source".to_owned(),
                    commit_oid.clone(),
                    "--worktree".to_owned(),
                    "--staged".to_owned(),
                ]);
                let mut restore_args = restore_base.clone();
                if !sparse_checkout {
                    restore_args.push("--ignore-skip-worktree-bits".to_owned());
                }
                restore_args.push("--".to_owned());
                restore_args.extend(scope.iter().cloned());
                self.process
                    .run_git(GitInput::new(operation, cwd, restore_args))
                    .await?;

                if sparse_checkout {
                    let manual = self.find_manual_skip_worktree_paths(cwd, &scope).await;
                    if !manual.is_empty() {
                        let mut m_args = restore_base;
                        m_args.extend([
                            "--ignore-skip-worktree-bits".to_owned(),
                            "--pathspec-from-file=-".to_owned(),
                            "--pathspec-file-nul".to_owned(),
                        ]);
                        let mut stdin = String::new();
                        for entry in &manual {
                            stdin.push_str(":(top,literal)");
                            stdin.push_str(entry);
                            stdin.push('\0');
                        }
                        let mut m_input = GitInput::new(operation, cwd, m_args);
                        m_input.stdin = Some(stdin.into_bytes());
                        self.process.run_git(m_input).await?;
                    }
                }
            }

            recreate_workspace()?;
            #[expect(
                clippy::expect_used,
                reason = "the multiline anchor is followed only by literal text"
            )]
            static REMOVING: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(?m)^Removing ").expect("valid regex"));
            #[expect(
                clippy::expect_used,
                reason = "the multiline anchor is followed only by literal text"
            )]
            static WOULD_REMOVE: LazyLock<Regex> =
                LazyLock::new(|| Regex::new(r"(?m)^Would remove ").expect("valid regex"));
            #[expect(
                clippy::expect_used,
                reason = "the fixed warning escapes the dot and uses a valid newline exclusion"
            )]
            static FAILED_REMOVE_DOT: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^warning: failed to remove \./: [^\n]+$").expect("valid regex")
            });

            let run_clean = || async {
                let mut clean_args = long_paths.clone();
                clean_args.extend(["clean".to_owned(), "-fd".to_owned(), "--".to_owned()]);
                clean_args.extend(scope.iter().cloned());
                let mut clean_input = GitInput::new(operation, cwd, clean_args);
                clean_input.env = vec![("LC_ALL".to_owned(), Some("C".to_owned()))];
                clean_input.allow_non_zero_exit = true;
                self.process.run_git(clean_input).await
            };

            let mut cleaned = run_clean().await?;
            for _ in 1..4 {
                if cleaned.exit_code != 0 || !REMOVING.is_match(&cleaned.stdout) {
                    break;
                }
                recreate_workspace()?;
                cleaned = run_clean().await?;
            }
            if cleaned.exit_code == 0 && REMOVING.is_match(&cleaned.stdout) {
                recreate_workspace()?;
                let mut rem_args = long_paths.clone();
                rem_args.extend(["clean".to_owned(), "-dn".to_owned(), "--".to_owned()]);
                rem_args.extend(scope.iter().cloned());
                let mut rem_input = GitInput::new(operation, cwd, rem_args);
                rem_input.env = vec![("LC_ALL".to_owned(), Some("C".to_owned()))];
                let remaining = self.process.run_git(rem_input).await?;
                if WOULD_REMOVE.is_match(&remaining.stdout) {
                    reset_index().await?;
                    return Err(VcsError::Exit {
                        operation: operation.to_owned(),
                        command: "git clean".to_owned(),
                        cwd: cwd.to_owned(),
                        exit_code: 0,
                        detail: "Could not clean the checkpoint workspace: untracked files remain."
                            .to_owned(),
                        retryable: false,
                    });
                }
            }
            if cleaned.exit_code != 0 {
                let emptied = cleaned.exit_code == 1
                    && FAILED_REMOVE_DOT.is_match(cleaned.stderr.trim())
                    && std::fs::read_dir(cwd)
                        .ok()
                        .is_some_and(|mut entries| entries.next().is_none());
                if !emptied {
                    reset_index().await?;
                    let detail = cleaned.stderr.trim();
                    return Err(VcsError::Exit {
                        operation: operation.to_owned(),
                        command: "git clean".to_owned(),
                        cwd: cwd.to_owned(),
                        exit_code: cleaned.exit_code,
                        detail: if detail.is_empty() {
                            "Could not clean the checkpoint workspace.".to_owned()
                        } else {
                            detail.to_owned()
                        },
                        retryable: false,
                    });
                }
            }
            reset_index().await?;

            match self.list_submodules(cwd).await {
                Ok(submodules) => {
                    for sub_cwd in submodules {
                        if let Err(error) = self
                            .restore_checkpoint(&sub_cwd, checkpoint_ref, false, None)
                            .await
                        {
                            tracing::warn!(
                                cwd = sub_cwd,
                                %error,
                                "submodule checkpoint restore failed"
                            );
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(cwd, %error, "submodule checkpoint restore failed");
                }
            }

            Ok(true)
        })
    }

    async fn find_manual_skip_worktree_paths(&self, cwd: &str, scope: &[String]) -> Vec<String> {
        let operation = "GitVcsDriver.checkpoints.restoreCheckpoint";
        let mut skipped: Vec<String> = Vec::new();
        let mut record_start = true;
        let mut keep = false;
        let mut record: Vec<u8> = Vec::new();

        let mut args = vec![
            "ls-files".to_owned(),
            "--full-name".to_owned(),
            "--sparse".to_owned(),
            "-v".to_owned(),
            "-z".to_owned(),
            "--".to_owned(),
        ];
        args.extend(scope.iter().cloned());
        let ok = {
            let mut input = GitInput::new(operation, cwd, args);
            input.max_output_bytes = 4_096;
            input.output_mode = OutputMode::Truncate;
            input.on_stdout_chunk = Some(Box::new(|chunk: &[u8]| {
                let mut start = 0;
                while start < chunk.len() {
                    let end = chunk[start..]
                        .iter()
                        .position(|&b| b == 0)
                        .map(|o| start + o);
                    if record_start {
                        keep = chunk[start] == b'S' || chunk[start] == b's';
                        record.clear();
                    }
                    if keep {
                        let piece = match end {
                            Some(e) => &chunk[start..e],
                            None => &chunk[start..],
                        };
                        record.extend_from_slice(piece);
                        if end.is_some() {
                            if record.len() >= 2 {
                                let entry = &record[2..];
                                if entry.last() != Some(&b'/')
                                    && let Ok(text) = std::str::from_utf8(entry)
                                {
                                    skipped.push(text.to_owned());
                                }
                            }
                            record.clear();
                        }
                    }
                    record_start = end.is_some();
                    let Some(e) = end else {
                        break;
                    };
                    start = e + 1;
                }
            }));
            self.process.run_git(input).await.is_ok()
        };
        if !ok || skipped.is_empty() {
            return Vec::new();
        }
        let mut stdin = skipped.join("\0");
        stdin.push('\0');
        let stdin_len = stdin.len();
        let mut cr_input = GitInput::new(
            operation,
            cwd,
            vec![
                "sparse-checkout".to_owned(),
                "check-rules".to_owned(),
                "-z".to_owned(),
            ],
        );
        cr_input.stdin = Some(stdin.into_bytes());
        cr_input.max_output_bytes = stdin_len.max(1);
        cr_input.output_mode = OutputMode::Error;
        match self.process.run_git(cr_input).await {
            Ok(rules) => rules
                .stdout
                .split('\0')
                .filter(|entry| !entry.is_empty())
                .map(str::to_owned)
                .collect(),
            Err(_) => Vec::new(),
        }
    }

    /// `GitVcsDriver.checkpoints.diffCheckpoints`.
    pub async fn diff_checkpoints(
        &self,
        input: &DiffCheckpointsInput<'_>,
    ) -> Result<String, VcsError> {
        let operation = "GitVcsDriver.checkpoints.diffCheckpoints";
        if input.file_paths.is_some_and(|paths| paths.is_empty()) {
            return Ok(String::new());
        }
        let diff_exclusions = input
            .exclude_paths
            .map(excluded_pathspecs)
            .unwrap_or_default();

        let mut from_revision = match input.range {
            Some(range) => range.from.clone(),
            None => {
                self.resolve_turn_start(
                    input.cwd,
                    input.from_checkpoint_ref,
                    input.to_checkpoint_ref,
                )
                .await?
            }
        };
        if input.fallback_from_to_head && input.range.is_none() {
            let resolved_from = self
                .resolve_checkpoint_commit(input.cwd, input.from_checkpoint_ref)
                .await?;
            if resolved_from.is_none() {
                let Some(head_commit) = self.resolve_head_commit(input.cwd).await? else {
                    return Err(VcsError::Exit {
                        operation: operation.to_owned(),
                        command: "git diff".to_owned(),
                        cwd: input.cwd.to_owned(),
                        exit_code: 1,
                        detail: "Checkpoint ref is unavailable for diff operation.".to_owned(),
                        retryable: false,
                    });
                };
                from_revision = head_commit;
            }
        }

        let to_revision = input
            .range
            .map_or(input.to_checkpoint_ref, |r| r.to.as_str());

        let mut args = vec![
            "-c".to_owned(),
            "diff.relative=false".to_owned(),
            "-c".to_owned(),
            "diff.suppressBlankEmpty=false".to_owned(),
            "diff".to_owned(),
        ];
        match input.format {
            DiffFormat::Numstat => {
                args.push("--numstat".to_owned());
                args.push("-z".to_owned());
            }
            DiffFormat::Patch => {
                args.push("--patch".to_owned());
            }
        }
        args.extend([
            "--no-color".to_owned(),
            "--no-ext-diff".to_owned(),
            "--no-textconv".to_owned(),
            "--submodule=short".to_owned(),
        ]);
        args.extend(PATCH_RENDER_PREFIX_ARGS.iter().map(|s| (*s).to_owned()));
        if input.ignore_whitespace {
            args.push("--ignore-all-space".to_owned());
        }
        args.push(format!("{from_revision}^{{commit}}"));
        args.push(format!("{to_revision}^{{commit}}"));
        if let Some(file_paths) = input.file_paths {
            args.push("--".to_owned());
            for file in file_paths {
                args.push(format!(":(top,literal){file}"));
            }
            args.extend(diff_exclusions);
        } else if !diff_exclusions.is_empty() {
            args.push("--".to_owned());
            args.push(":(top)".to_owned());
            args.extend(diff_exclusions);
        }

        let mut git_input = GitInput::new(operation, input.cwd, args);
        git_input.allow_non_zero_exit = true;
        git_input.max_output_bytes = input
            .max_output_bytes
            .unwrap_or(CHECKPOINT_DIFF_MAX_OUTPUT_BYTES);
        git_input.output_mode = match input.format {
            DiffFormat::Numstat => OutputMode::Error,
            DiffFormat::Patch => OutputMode::Truncate,
        };
        let result = self.process.run_git(git_input).await?;
        if result.exit_code != 0 {
            let detail = result.stderr.trim();
            return Err(VcsError::Exit {
                operation: operation.to_owned(),
                command: "git diff".to_owned(),
                cwd: input.cwd.to_owned(),
                exit_code: result.exit_code,
                detail: if detail.is_empty() {
                    "Checkpoint ref is unavailable for diff operation.".to_owned()
                } else {
                    detail.to_owned()
                },
                retryable: false,
            });
        }
        Ok(result.stdout)
    }

    /// `GitVcsDriver.checkpoints.listAuthoredPaths`.
    /// Returns `Ok(None)` when HEAD is unchanged or unrecorded (all changed paths belong to turn).
    pub async fn list_authored_paths(
        &self,
        cwd: &str,
        from_checkpoint_ref: &str,
        to_checkpoint_ref: &str,
        range: Option<&CheckpointRange>,
    ) -> Result<Option<HashSet<String>>, VcsError> {
        let operation = "GitVcsDriver.checkpoints.listAuthoredPaths";
        let (turn_start, to, captured_at, start_head, end_head) = match range {
            Some(r) => (
                r.from.clone(),
                r.to.clone(),
                r.from_captured_at.clone(),
                r.start_head.clone(),
                r.end_head.clone(),
            ),
            None => {
                let turn_start = self
                    .resolve_turn_start(cwd, from_checkpoint_ref, to_checkpoint_ref)
                    .await?;
                let heads = self
                    .process
                    .run_git(GitInput::new(
                        operation,
                        cwd,
                        vec![
                            "log".to_owned(),
                            "--no-walk=unsorted".to_owned(),
                            "--format=%ct %P".to_owned(),
                            format!("{turn_start}^{{commit}}"),
                            format!("{to_checkpoint_ref}^{{commit}}"),
                        ],
                    ))
                    .await?;
                let mut lines = heads.stdout.trim_end().split('\n');
                let from_line = lines.next().unwrap_or("");
                let to_line = lines.next().unwrap_or("");
                let mut from_parts = from_line.split(' ');
                let captured_at = from_parts.next().unwrap_or("").to_owned();
                let start_head = from_parts.next().unwrap_or("").to_owned();
                let end_head = to_line.split(' ').nth(1).unwrap_or("").to_owned();
                (
                    turn_start,
                    to_checkpoint_ref.to_owned(),
                    captured_at,
                    start_head,
                    end_head,
                )
            }
        };

        if start_head.is_empty() || end_head.is_empty() || start_head == end_head {
            return Ok(None);
        }

        let remerge = self.supports_remerge_diff(cwd).await?;

        let recent_commits_fut = self.list_lines(
            operation,
            cwd,
            vec![
                "rev-list".to_owned(),
                format!("--max-age={captured_at}"),
                format!("{start_head}..{end_head}"),
            ],
            None,
            None,
        );
        let diff_start_fut = self.list_paths(
            operation,
            cwd,
            vec![
                "diff".to_owned(),
                start_head.clone(),
                format!("{turn_start}^{{commit}}"),
            ],
            None,
        );
        let diff_end_fut = self.list_paths(
            operation,
            cwd,
            vec![
                "diff".to_owned(),
                end_head.clone(),
                format!("{to}^{{commit}}"),
            ],
            None,
        );
        let rev_commits_fut = self.list_commit_paths(
            operation,
            cwd,
            remerge,
            vec![format!("{end_head}..{start_head}")],
            None,
        );

        let (recent_commits, diff_start, diff_end, rev_commits) = tokio::try_join!(
            recent_commits_fut,
            diff_start_fut,
            diff_end_fut,
            rev_commits_fut
        )?;

        let mut unproven: HashSet<String> = recent_commits.iter().cloned().collect();
        if !recent_commits.is_empty() && recent_commits.len() <= HEAD_MOVES_SCAN_LIMIT {
            match self
                .list_lines(
                    operation,
                    cwd,
                    vec![
                        "log".to_owned(),
                        "--walk-reflogs".to_owned(),
                        format!("--max-count={HEAD_MOVES_SCAN_LIMIT}"),
                        "HEAD".to_owned(),
                        format!("--since=@{captured_at}"),
                        "--format=%H %gD %gs".to_owned(),
                    ],
                    None,
                    Some(Duration::from_secs(1)),
                )
                .await
            {
                Ok(lines) => {
                    for line in lines {
                        let entry = parse_checkpoint_reflog_entry(&line);
                        if is_local_reflog_creation(&entry) {
                            unproven.remove(&entry.commit);
                        }
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        operation,
                        error_tag = error.tag(),
                        "local authorship probe failed; using full reflogs"
                    );
                }
            }
        }

        let imported: HashSet<String> = if unproven.is_empty() {
            HashSet::new()
        } else {
            self.list_imported_commits(operation, cwd, &unproven, &captured_at, &start_head)
                .await
                .unwrap_or_default()
        };

        let own_commits: Vec<String> = recent_commits
            .into_iter()
            .filter(|commit| !imported.contains(commit))
            .collect();
        let own_commit_paths = if own_commits.is_empty() {
            Vec::new()
        } else {
            let mut stdin = own_commits.join("\n");
            stdin.push('\n');
            self.list_commit_paths(
                operation,
                cwd,
                remerge,
                vec!["--no-walk=unsorted".to_owned(), "--stdin".to_owned()],
                Some(stdin),
            )
            .await?
        };

        let mut authored = HashSet::new();
        for path in diff_start
            .into_iter()
            .chain(diff_end)
            .chain(rev_commits)
            .chain(own_commit_paths)
        {
            if !path.is_empty() {
                authored.insert(path);
            }
        }
        Ok(Some(authored))
    }

    /// `GitVcsDriver.checkpoints.deleteCheckpointRefs`.
    pub fn delete_checkpoint_refs<'a>(
        &'a self,
        cwd: &'a str,
        checkpoint_refs: &'a [String],
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), VcsError>> + Send + 'a>>
    {
        Box::pin(async move {
            let former = checkpoint_refs
                .iter()
                .filter_map(|checkpoint_ref| ids::former_checkpoint_ref(checkpoint_ref));
            for checkpoint_ref in checkpoint_refs.iter().cloned().chain(former) {
                let mut input = GitInput::new(
                    "GitVcsDriver.checkpoints.deleteCheckpointRefs",
                    cwd,
                    vec!["update-ref".to_owned(), "-d".to_owned(), checkpoint_ref],
                );
                input.allow_non_zero_exit = true;
                self.process.run_git(input).await?;
            }
            if let Ok(submodules) = self.list_submodules(cwd).await {
                for sub_cwd in submodules {
                    self.delete_checkpoint_refs(&sub_cwd, checkpoint_refs)
                        .await?;
                }
            }
            Ok(())
        })
    }

    async fn list_lines(
        &self,
        operation: &str,
        cwd: &str,
        args: Vec<String>,
        stdin: Option<String>,
        timeout: Option<Duration>,
    ) -> Result<Vec<String>, VcsError> {
        let mut full = vec!["-c".to_owned(), "log.showSignature=false".to_owned()];
        full.extend(args);
        let mut input = GitInput::new(operation, cwd, full);
        input.stdin = stdin.map(String::into_bytes);
        if let Some(t) = timeout {
            input.timeout = t;
        }
        input.max_output_bytes = CHECKPOINT_DIFF_MAX_OUTPUT_BYTES;
        input.output_mode = OutputMode::Error;
        let out = self.process.run_git(input).await?;
        Ok(out
            .stdout
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect())
    }

    async fn list_paths(
        &self,
        operation: &str,
        cwd: &str,
        args: Vec<String>,
        stdin: Option<String>,
    ) -> Result<Vec<String>, VcsError> {
        let mut full = vec![
            "-c".to_owned(),
            "diff.relative=false".to_owned(),
            "-c".to_owned(),
            "log.showSignature=false".to_owned(),
        ];
        full.extend(args);
        full.extend([
            "--name-only".to_owned(),
            "-z".to_owned(),
            "--no-renames".to_owned(),
            "--no-ext-diff".to_owned(),
        ]);
        let mut input = GitInput::new(operation, cwd, full);
        input.stdin = stdin.map(String::into_bytes);
        input.max_output_bytes = CHECKPOINT_DIFF_MAX_OUTPUT_BYTES;
        input.output_mode = OutputMode::Error;
        let out = self.process.run_git(input).await?;
        Ok(out.stdout.split('\0').map(str::to_owned).collect())
    }

    async fn list_commit_paths(
        &self,
        operation: &str,
        cwd: &str,
        remerge: bool,
        args: Vec<String>,
        stdin: Option<String>,
    ) -> Result<Vec<String>, VcsError> {
        if remerge {
            let mut full = vec!["log".to_owned()];
            full.extend(args);
            full.extend(["--format=".to_owned(), "--diff-merges=remerge".to_owned()]);
            return self.list_paths(operation, cwd, full, stdin).await;
        }
        let mut cc_args = vec!["log".to_owned()];
        cc_args.extend(args.iter().cloned());
        cc_args.extend(["--format=".to_owned(), "--cc".to_owned()]);
        let cc_fut = self.list_paths(operation, cwd, cc_args, stdin.clone());
        let shared_fut = self.list_merge_shared_paths(operation, cwd, args, stdin);
        let (mut cc, shared) = tokio::try_join!(cc_fut, shared_fut)?;
        cc.extend(shared);
        Ok(cc)
    }

    async fn list_merge_shared_paths(
        &self,
        operation: &str,
        cwd: &str,
        args: Vec<String>,
        stdin: Option<String>,
    ) -> Result<Vec<String>, VcsError> {
        let mut rev_args = vec![
            "rev-list".to_owned(),
            "--merges".to_owned(),
            "--parents".to_owned(),
        ];
        rev_args.extend(args);
        let merges = self
            .list_lines(operation, cwd, rev_args, stdin, None)
            .await?;
        let mut result = Vec::new();
        for merge in merges {
            let parents: Vec<String> = merge.split(' ').skip(1).map(str::to_owned).collect();
            if parents.len() < 2 {
                continue;
            }
            let mut mb_args = vec!["merge-base".to_owned(), "--octopus".to_owned()];
            mb_args.extend(parents.iter().cloned());
            let Ok(bases) = self.list_lines(operation, cwd, mb_args, None, None).await else {
                continue;
            };
            let Some(base) = bases.first() else {
                continue;
            };
            let mut counts: HashMap<String, usize> = HashMap::new();
            for parent in &parents {
                let paths = self
                    .list_paths(
                        operation,
                        cwd,
                        vec!["diff".to_owned(), base.clone(), parent.clone()],
                        None,
                    )
                    .await?;
                let unique: HashSet<String> = paths.into_iter().filter(|p| !p.is_empty()).collect();
                for path in unique {
                    *counts.entry(path).or_insert(0) += 1;
                }
            }
            for (path, count) in counts {
                if count > 1 {
                    result.push(path);
                }
            }
        }
        Ok(result)
    }

    async fn list_refs_containing(
        &self,
        operation: &str,
        cwd: &str,
        commits: &HashSet<String>,
        namespace: &str,
    ) -> Result<(Vec<String>, Vec<String>), VcsError> {
        let mut stdin: String = commits.iter().map(|c| format!("{c}\n")).collect();
        if stdin.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let lines = self
            .list_lines(
                operation,
                cwd,
                vec![
                    "rev-list".to_owned(),
                    "--no-walk=unsorted".to_owned(),
                    "--parents".to_owned(),
                    "--stdin".to_owned(),
                ],
                Some(std::mem::take(&mut stdin)),
                None,
            )
            .await?;
        let roots: Vec<String> = lines
            .into_iter()
            .filter_map(|line| {
                let mut parts = line.split(' ');
                let commit = parts.next()?.to_owned();
                if parts.any(|parent| commits.contains(parent)) {
                    None
                } else {
                    Some(commit)
                }
            })
            .collect();
        let mut refs_set = HashSet::new();
        for chunk in roots.chunks(256) {
            let mut args = vec!["for-each-ref".to_owned(), "--format=%(refname)".to_owned()];
            for commit in chunk {
                args.push("--contains".to_owned());
                args.push(commit.clone());
            }
            args.push(namespace.to_owned());
            let mut input = GitInput::new(operation, cwd, args);
            input.max_output_bytes = CHECKPOINT_DIFF_MAX_OUTPUT_BYTES;
            input.output_mode = OutputMode::Error;
            let output = self.process.run_git(input).await?;
            if output.stdout_invalid_utf8 {
                let flag = if namespace == "refs/heads" {
                    "--branches"
                } else {
                    "--remotes"
                };
                return Ok((vec![flag.to_owned()], Vec::new()));
            }
            for r in output.stdout.split('\n') {
                if !r.is_empty() {
                    refs_set.insert(r.to_owned());
                }
            }
        }
        Ok((Vec::new(), refs_set.into_iter().collect()))
    }

    async fn walk_reflogs(
        &self,
        operation: &str,
        cwd: &str,
        captured_at: &str,
        revision_args: &[String],
        refs: &[String],
    ) -> Result<Vec<ReflogEntry>, VcsError> {
        let mut args = vec!["log".to_owned(), "--walk-reflogs".to_owned()];
        args.extend(revision_args.iter().cloned());
        args.extend([
            format!("--max-age={captured_at}"),
            "--format=%H %gD %gs".to_owned(),
            "--ignore-missing".to_owned(),
            "--stdin".to_owned(),
        ]);
        let mut stdin = refs.join("\n");
        stdin.push('\n');
        let lines = self
            .list_lines(operation, cwd, args, Some(stdin), None)
            .await?;
        Ok(lines
            .iter()
            .map(|line| parse_checkpoint_reflog_entry(line))
            .collect())
    }

    async fn list_imported_commits(
        &self,
        operation: &str,
        cwd: &str,
        candidates: &HashSet<String>,
        captured_at: &str,
        start_head: &str,
    ) -> Result<HashSet<String>, VcsError> {
        let (remote_rev_args, remote_refs) = self
            .list_refs_containing(operation, cwd, candidates, "refs/remotes")
            .await?;
        if remote_rev_args.is_empty() && remote_refs.is_empty() {
            return Ok(HashSet::new());
        }
        let fetched_tips: HashSet<String> = self
            .walk_reflogs(operation, cwd, captured_at, &remote_rev_args, &remote_refs)
            .await?
            .into_iter()
            .filter(|entry| entry.fetched && entry.subject != "update by push")
            .map(|entry| entry.commit)
            .collect();
        if fetched_tips.is_empty() {
            return Ok(HashSet::new());
        }
        let mut stdin = String::new();
        for tip in &fetched_tips {
            stdin.push_str(tip);
            stdin.push('\n');
        }
        stdin.push('^');
        stdin.push_str(start_head);
        stdin.push('\n');
        let fetched: HashSet<String> = self
            .list_lines(
                operation,
                cwd,
                vec![
                    "rev-list".to_owned(),
                    format!("--max-age={captured_at}"),
                    "--stdin".to_owned(),
                ],
                Some(stdin),
                None,
            )
            .await?
            .into_iter()
            .filter(|commit| candidates.contains(commit))
            .collect();
        if fetched.is_empty() {
            return Ok(HashSet::new());
        }
        let (local_rev_args, local_refs) = self
            .list_refs_containing(operation, cwd, &fetched, "refs/heads")
            .await?;
        let mut walk_args = vec!["--exclude=refs/*".to_owned(), "--all".to_owned()];
        walk_args.extend(local_rev_args);
        let created_here: HashSet<String> = self
            .walk_reflogs(operation, cwd, captured_at, &walk_args, &local_refs)
            .await?
            .into_iter()
            .filter(is_local_reflog_creation)
            .map(|entry| entry.commit)
            .collect();
        Ok(fetched
            .into_iter()
            .filter(|commit| !created_here.contains(commit))
            .collect())
    }

    async fn supports_remerge_diff(&self, cwd: &str) -> Result<bool, VcsError> {
        if let Some(cached) = *self
            .remerge_diff_supported
            .lock()
            .map_err(|_| super::state_error(cwd))?
        {
            return Ok(cached);
        }
        let Ok(out) = self
            .process
            .run_git(GitInput::new(
                "GitVcsDriver.version",
                cwd,
                vec!["version".to_owned()],
            ))
            .await
        else {
            return Ok(false);
        };
        let supported = git_supports_remerge_diff(&out.stdout);
        *self
            .remerge_diff_supported
            .lock()
            .map_err(|_| super::state_error(cwd))? = Some(supported);
        Ok(supported)
    }

    async fn resolve_turn_start(
        &self,
        cwd: &str,
        from_checkpoint_ref: &str,
        to_checkpoint_ref: &str,
    ) -> Result<String, VcsError> {
        let mut input = GitInput::new(
            "GitVcsDriver.checkpoints.resolveTurnStart",
            cwd,
            vec![
                "-c".to_owned(),
                "log.showSignature=false".to_owned(),
                "log".to_owned(),
                "--no-walk=unsorted".to_owned(),
                "--format=%H %P".to_owned(),
                format!("{from_checkpoint_ref}^{{commit}}"),
                format!("{to_checkpoint_ref}^2"),
            ],
        );
        input.allow_non_zero_exit = true;
        let result = self.process.run_git(input).await?;
        if result.exit_code != 0 {
            return Ok(from_checkpoint_ref.to_owned());
        }
        let mut lines = result.stdout.trim_end().split('\n');
        let from_line = lines.next().unwrap_or("");
        let start_line = lines.next().unwrap_or("");
        let from_oid = from_line.split(' ').next().unwrap_or("");
        let mut start_parts = start_line.split(' ');
        let start = start_parts.next().unwrap_or("");
        let _parent1 = start_parts.next();
        let started_from = start_parts.next().unwrap_or("");
        if !start.is_empty() && !from_oid.is_empty() && started_from == from_oid {
            Ok(start.to_owned())
        } else {
            Ok(from_checkpoint_ref.to_owned())
        }
    }

    async fn resolve_head_commit(&self, cwd: &str) -> Result<Option<String>, VcsError> {
        let mut input = GitInput::new(
            "GitVcsDriver.checkpoints.resolveHeadCommit",
            cwd,
            vec![
                "rev-parse".to_owned(),
                "--verify".to_owned(),
                "--quiet".to_owned(),
                "HEAD^{commit}".to_owned(),
            ],
        );
        input.allow_non_zero_exit = true;
        let result = self.process.run_git(input).await?;
        if result.exit_code != 0 {
            return Ok(None);
        }
        let commit = result.stdout.trim();
        Ok((!commit.is_empty()).then(|| commit.to_owned()))
    }

    async fn has_head_commit(
        &self,
        cwd: &str,
        env: Option<&[(String, Option<String>)]>,
    ) -> Result<bool, VcsError> {
        let mut input = GitInput::new(
            "GitVcsDriver.checkpoints.hasHeadCommit",
            cwd,
            vec![
                "rev-parse".to_owned(),
                "--verify".to_owned(),
                "HEAD".to_owned(),
            ],
        );
        input.allow_non_zero_exit = true;
        if let Some(env) = env {
            input.env = env.to_vec();
        }
        let result = self.process.run_git(input).await?;
        Ok(result.exit_code == 0)
    }

    /// The name `checkpoint_ref` has in the repository: the former one when only that is there.
    pub async fn stored_checkpoint_ref(&self, cwd: &str, checkpoint_ref: String) -> String {
        let Some(former) = ids::former_checkpoint_ref(&checkpoint_ref) else {
            return checkpoint_ref;
        };
        // A failed lookup leaves today's name, whose own use then says what went wrong.
        if matches!(self.resolve_ref(cwd, &checkpoint_ref).await, Ok(None))
            && matches!(self.resolve_ref(cwd, &former).await, Ok(Some(_)))
        {
            return former;
        }
        checkpoint_ref
    }

    /// The commit a checkpoint's ref names, under today's name or the former one.
    async fn resolve_checkpoint_commit(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
    ) -> Result<Option<String>, VcsError> {
        let commit = self.resolve_ref(cwd, checkpoint_ref).await?;
        match ids::former_checkpoint_ref(checkpoint_ref) {
            Some(former) if commit.is_none() => self.resolve_ref(cwd, &former).await,
            _ => Ok(commit),
        }
    }

    async fn resolve_ref(
        &self,
        cwd: &str,
        checkpoint_ref: &str,
    ) -> Result<Option<String>, VcsError> {
        let mut input = GitInput::new(
            "GitVcsDriver.checkpoints.resolveCheckpointCommit",
            cwd,
            vec![
                "rev-parse".to_owned(),
                "--verify".to_owned(),
                "--quiet".to_owned(),
                format!("{checkpoint_ref}^{{commit}}"),
            ],
        );
        input.env = vec![("LC_ALL".to_owned(), Some("C".to_owned()))];
        input.allow_non_zero_exit = true;
        let result = self.process.run_git(input).await?;
        if result.exit_code == 1 && !has_stderr_line(&result.stderr, &["error:", "fatal:"]) {
            return Ok(None);
        }
        if result.exit_code != 0 {
            let detail = result.stderr.trim();
            return Err(VcsError::Exit {
                operation: "GitVcsDriver.checkpoints.resolveCheckpointCommit".to_owned(),
                command: "git rev-parse".to_owned(),
                cwd: cwd.to_owned(),
                exit_code: result.exit_code,
                detail: if detail.is_empty() {
                    "git rev-parse failed".to_owned()
                } else {
                    detail.to_owned()
                },
                retryable: false,
            });
        }
        let commit = result.stdout.trim();
        Ok((!commit.is_empty()).then(|| commit.to_owned()))
    }

    async fn resolve_git_common_dir(&self, cwd: &str) -> Result<String, VcsError> {
        let result = self
            .process
            .run_git(GitInput::new(
                "GitVcsDriver.checkpoints.resolveGitCommonDir",
                cwd,
                vec!["rev-parse".to_owned(), "--git-common-dir".to_owned()],
            ))
            .await?;
        let common = result.stdout.strip_suffix('\n').unwrap_or(&result.stdout);
        if node::is_absolute(common) {
            return Ok(node::normalize(common));
        }
        let physical = tern_server_files::canonicalize(cwd)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| cwd.to_owned());
        Ok(node::resolve(&[&physical, common]).unwrap_or_else(|| node::join(&[&physical, common])))
    }

    async fn resolve_capture_repository(&self, cwd: &str) -> Result<CaptureRepository, VcsError> {
        let mut input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            cwd,
            vec![
                "rev-parse".to_owned(),
                "--path-format=absolute".to_owned(),
                "--git-common-dir".to_owned(),
                "--git-path".to_owned(),
                "index".to_owned(),
                "--show-toplevel".to_owned(),
                "--show-prefix".to_owned(),
                "--verify".to_owned(),
                "--quiet".to_owned(),
                "HEAD".to_owned(),
            ],
        );
        input.allow_non_zero_exit = true;
        let result = self.process.run_git(input).await?;
        let head_exists = result.exit_code == 0;
        let head_checked = head_exists || result.exit_code == 1;
        let lines: Vec<&str> = result.stdout.split('\n').collect();
        let expected_lines = if head_exists { 6 } else { 5 };
        if head_checked && lines.len() == expected_lines && lines.last() == Some(&"") {
            return Ok(CaptureRepository {
                git_common_dir: lines[0].to_owned(),
                index_path: Some(lines[1].to_owned()),
                top_level: Some(lines[2].to_owned()),
                prefix: lines[3].to_owned(),
                head_exists,
                head: head_exists.then(|| lines[4].to_owned()),
            });
        }
        let fallback_common_dir = self.resolve_git_common_dir(cwd).await?;
        let prefix_out = self
            .process
            .run_git(GitInput::new(
                CHECKPOINT_CAPTURE_OPERATION,
                cwd,
                vec!["rev-parse".to_owned(), "--show-prefix".to_owned()],
            ))
            .await?;
        let head_exists = if head_checked {
            head_exists
        } else {
            self.has_head_commit(cwd, None).await?
        };
        Ok(CaptureRepository {
            git_common_dir: fallback_common_dir,
            index_path: None,
            top_level: None,
            prefix: prefix_out
                .stdout
                .strip_suffix('\n')
                .unwrap_or(&prefix_out.stdout)
                .to_owned(),
            head_exists,
            head: None,
        })
    }

    async fn read_head_moves(&self, cwd: &str) -> Vec<HeadMove> {
        let mut input = GitInput::new(
            CHECKPOINT_CAPTURE_OPERATION,
            cwd,
            vec![
                "-c".to_owned(),
                "log.showSignature=false".to_owned(),
                "log".to_owned(),
                "--walk-reflogs".to_owned(),
                "-n".to_owned(),
                HEAD_MOVES_SCAN_LIMIT.to_string(),
                "--date=unix".to_owned(),
                "--format=%H %gd %gs".to_owned(),
                "HEAD".to_owned(),
                "--".to_owned(),
            ],
        );
        input.allow_non_zero_exit = true;
        let Ok(result) = self.process.run_git(input).await else {
            return Vec::new();
        };
        if result.exit_code != 0 {
            return Vec::new();
        }
        #[expect(
            clippy::expect_used,
            reason = "the fixed reflog selector escapes its braces and balances all three captures"
        )]
        static LINE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^([0-9a-f]+) HEAD@\{(\d+)\} (.*)$").expect("valid regex")
        });
        result
            .stdout
            .split('\n')
            .filter_map(|line| {
                let caps = LINE.captures(line)?;
                Some(HeadMove {
                    to: caps.get(1)?.as_str().to_owned(),
                    at: caps.get(2)?.as_str().to_owned(),
                    reason: caps.get(3)?.as_str().to_owned(),
                })
            })
            .collect()
    }

    async fn list_submodules(&self, cwd: &str) -> Result<Vec<String>, VcsError> {
        let result = self
            .process
            .run_git(GitInput::new(
                "GitVcsDriver.checkpoints.listSubmodules",
                cwd,
                vec![
                    "submodule".to_owned(),
                    "foreach".to_owned(),
                    "--quiet".to_owned(),
                    r#"printf "%s\0" "$displaypath""#.to_owned(),
                ],
            ))
            .await?;
        Ok(result
            .stdout
            .split('\0')
            .filter(|entry| !entry.is_empty() && !entry.starts_with("../"))
            .map(|entry| node::join(&[cwd, entry]))
            .collect())
    }

    async fn filter_ignored_paths(
        &self,
        cwd: &str,
        relative_paths: &[String],
    ) -> Result<Vec<String>, VcsError> {
        if relative_paths.is_empty() {
            return Ok(Vec::new());
        }
        let prefixed: Vec<String> = relative_paths.iter().map(|p| format!("./{p}")).collect();
        let chunks = chunk_paths_for_git_check_ignore(&prefixed);
        let mut ignored: HashSet<String> = HashSet::new();
        for chunk in chunks {
            let mut args: Vec<String> = WORKSPACE_GIT_HARDENED_CONFIG_ARGS
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            args.extend([
                "check-ignore".to_owned(),
                "--no-index".to_owned(),
                "-z".to_owned(),
                "--stdin".to_owned(),
            ]);
            let mut stdin = chunk.join("\0");
            stdin.push('\0');
            let mut input = GitInput::new("GitVcsDriver.filterIgnoredPaths", cwd, args);
            input.stdin = Some(stdin.into_bytes());
            input.allow_non_zero_exit = true;
            input.timeout = Duration::from_secs(20);
            input.max_output_bytes = WORKSPACE_FILES_MAX_OUTPUT_BYTES;
            let result = self.process.run_git(input).await?;
            if result.exit_code != 0 && result.exit_code != 1 {
                let detail = result.stderr.trim();
                return Err(VcsError::Exit {
                    operation: "GitVcsDriver.filterIgnoredPaths".to_owned(),
                    command: "git check-ignore".to_owned(),
                    cwd: cwd.to_owned(),
                    exit_code: result.exit_code,
                    detail: if detail.is_empty() {
                        "git check-ignore failed".to_owned()
                    } else {
                        detail.to_owned()
                    },
                    retryable: false,
                });
            }
            for path in split_null_separated_paths(&result) {
                if let Some(stripped) = path.strip_prefix("./") {
                    ignored.insert(stripped.to_owned());
                }
            }
        }
        if ignored.is_empty() {
            return Ok(relative_paths.to_vec());
        }
        Ok(relative_paths
            .iter()
            .filter(|p| !ignored.contains(p.as_str()))
            .cloned()
            .collect())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CollectKind {
    Flagged,
    Skipped,
}

enum CaptureFail {
    Vcs(VcsError),
    StaleIndex,
}

impl From<VcsError> for CaptureFail {
    fn from(value: VcsError) -> Self {
        Self::Vcs(value)
    }
}

struct CaptureRepository {
    git_common_dir: String,
    index_path: Option<String>,
    top_level: Option<String>,
    prefix: String,
    head_exists: bool,
    head: Option<String>,
}

struct HeadMove {
    to: String,
    at: String,
    reason: String,
}

struct PreviousCheckpoint {
    commit: String,
    tree: String,
    captured_at: String,
    head: String,
    message: String,
}

struct TurnStart {
    commit: String,
    tree: String,
    landed_on: String,
}

struct ReflogEntry {
    commit: String,
    fetched: bool,
    subject: String,
}

fn parse_checkpoint_reflog_entry(line: &str) -> ReflogEntry {
    let mut parts = line.split(' ');
    let commit = parts.next().unwrap_or("").to_owned();
    let selector = parts.next().unwrap_or("");
    let subject: Vec<&str> = parts.collect();
    ReflogEntry {
        commit,
        fetched: selector.starts_with("refs/remotes/"),
        subject: subject.join(" "),
    }
}

fn is_local_reflog_creation(entry: &ReflogEntry) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed reflog alternatives balance groups and escape literal parentheses"
    )]
    static REF_MOVE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:$|(?:checkout|reset|branch|clone|fetch)\b|[^:]*\((?:start|finish|abort|reset)\): |(?:merge|pull|rebase|cherry-pick)\b[^()]*: fast-forward$)",
        )
        .expect("valid regex")
    });
    !entry.fetched && !REF_MOVE.is_match(&entry.subject)
}

fn marked_move(message: &str, head_moves: &[HeadMove]) -> Option<usize> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed trailer alternatives and both digit captures are balanced"
    )]
    static TRAILER: LazyLock<Regex> =
        // A checkpoint from before #910 has the second.
        LazyLock::new(|| {
            Regex::new(r"(?m)^(?:Tern|T3)-Head-Moved-At: (\d+) (\d+)$").expect("valid regex")
        });
    let captures = TRAILER.captures(message)?;
    let at = captures.get(1)?.as_str();
    let count = captures.get(2)?.as_str().parse::<usize>().ok()?;
    let oldest = head_moves.iter().rposition(|m| m.at == at)?;
    // The scan may have stopped in the middle of the marked second.
    if oldest == HEAD_MOVES_SCAN_LIMIT - 1 {
        return None;
    }
    let index = (oldest + 1).checked_sub(count)?;
    head_moves.get(index).filter(|m| m.at == at).map(|_| index)
}

fn git_supports_remerge_diff(version_output: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the two fixed digit captures are separated by an escaped dot"
    )]
    static VERSION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^git version (\d+)\.(\d+)").expect("valid regex"));
    let Some(caps) = VERSION.captures(version_output) else {
        return false;
    };
    let number = |index| caps.get(index)?.as_str().parse::<u32>().ok();
    matches!((number(1), number(2)), (Some(major), Some(minor)) if (major, minor) >= (2, 36))
}

fn has_stderr_line(stderr: &str, prefixes: &[&str]) -> bool {
    stderr
        .split('\n')
        .any(|line| prefixes.iter().any(|prefix| line.starts_with(prefix)))
}

fn excluded_pathspecs(exclude_paths: &[String]) -> Vec<String> {
    exclude_paths
        .iter()
        .map(|relative| format!(":(exclude,literal){relative}"))
        .collect()
}

fn split_null_separated_paths(output: &VcsOutput) -> Vec<String> {
    let parts: Vec<&str> = output.stdout.split('\0').collect();
    let keep = if output.stdout_truncated && parts.len() > 1 {
        &parts[..parts.len() - 1]
    } else {
        &parts[..]
    };
    keep.iter()
        .filter(|entry| !entry.is_empty())
        .map(|entry| (*entry).to_owned())
        .collect()
}

fn chunk_paths_for_git_check_ignore(relative_paths: &[String]) -> Vec<Vec<String>> {
    let mut chunks = Vec::new();
    let mut chunk = Vec::new();
    let mut chunk_bytes = 0usize;
    for path in relative_paths {
        let bytes = path.len() + 1;
        if !chunk.is_empty() && chunk_bytes + bytes > GIT_CHECK_IGNORE_MAX_STDIN_BYTES {
            chunks.push(std::mem::take(&mut chunk));
            chunk_bytes = 0;
        }
        chunk.push(path.clone());
        chunk_bytes += bytes;
        if chunk_bytes >= GIT_CHECK_IGNORE_MAX_STDIN_BYTES {
            chunks.push(std::mem::take(&mut chunk));
            chunk_bytes = 0;
        }
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

fn collect_lfs_objects(root: &str, dir: &str, out: &mut Vec<String>) -> std::io::Result<()> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed path uses bounded hex repetitions and escaped separators"
    )]
    static LFS_PATH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[0-9a-f]{2}[\\/][0-9a-f]{2}[\\/][0-9a-f]{64}$").expect("valid regex")
    });
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_lfs_objects(root, &path.to_string_lossy(), out)?;
        } else {
            let rel = node::relative(root, &path.to_string_lossy());
            if LFS_PATH.is_match(&rel) {
                out.push(rel);
            }
        }
    }
    Ok(())
}

fn publish_git_objects(
    cwd: &str,
    private_objects: &str,
    shared_objects: &str,
) -> Result<(), VcsError> {
    let operation = CHECKPOINT_CAPTURE_OPERATION;
    let map_err = |error: std::io::Error| VcsError::Storage {
        operation: operation.to_owned(),
        cwd: cwd.to_owned(),
        stage: "publish",
        detail: error.to_string(),
    };
    #[expect(
        clippy::expect_used,
        reason = "the fixed directory pattern repeats an ordered hex class twice"
    )]
    static FANOUT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[0-9a-f]{2}$").expect("valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the two fixed hex alternatives have bounded widths of 38 and 62"
    )]
    static LOOSE_NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{38}|[0-9a-f]{62})$").expect("valid regex"));
    #[expect(
        clippy::expect_used,
        reason = "the fixed hex alternatives have bounded widths and the extension dot is escaped"
    )]
    static PACK_NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^pack-(?:[0-9a-f]{40}|[0-9a-f]{64})\.pack$").expect("valid regex")
    });

    for entry in std::fs::read_dir(private_objects).map_err(map_err)? {
        let entry = entry.map_err(map_err)?;
        let directory = entry.file_name().to_string_lossy().into_owned();
        if directory != "pack" && !FANOUT.is_match(&directory) {
            continue;
        }
        let source = node::join(&[private_objects, &directory]);
        let destination = node::join(&[shared_objects, &directory]);
        if !Path::new(&destination).exists() {
            match std::fs::create_dir(&destination) {
                Ok(()) => {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        if let Ok(meta) = std::fs::metadata(&source) {
                            let mode = meta.permissions().mode() & 0o7777;
                            let _ = std::fs::set_permissions(
                                &destination,
                                std::fs::Permissions::from_mode(mode),
                            );
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(map_err(error)),
            }
        }

        let mut names = Vec::new();
        for child in std::fs::read_dir(&source).map_err(map_err)? {
            let child = child.map_err(map_err)?;
            names.push(child.file_name().to_string_lossy().into_owned());
        }

        let link_object = |name: &str| -> Result<(), VcsError> {
            let from = node::join(&[&source, name]);
            let to = node::join(&[&destination, name]);
            match std::fs::hard_link(&from, &to) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
                Err(_) => {
                    if Path::new(&to).exists() {
                        return Ok(());
                    }
                    std::fs::rename(&from, &to).map_err(map_err)
                }
            }
        };

        if directory != "pack" {
            for name in &names {
                if LOOSE_NAME.is_match(name) {
                    link_object(name)?;
                }
            }
            continue;
        }

        let files: HashSet<&str> = names.iter().map(String::as_str).collect();
        for name in &names {
            if !PACK_NAME.is_match(name) {
                continue;
            }
            let base = &name[..name.len() - 5];
            if !files.contains(format!("{base}.idx").as_str()) {
                continue;
            }
            for ext in [".keep", ".promisor", ".rev", ".idx", ".pack"] {
                let file = format!("{base}{ext}");
                if files.contains(file.as_str()) {
                    link_object(&file)?;
                }
            }
        }
    }
    Ok(())
}

/// `quoteGitPatchPath` from `@t3tools/shared/gitPatchPath`.
pub fn quote_git_patch_path(path: &str) -> String {
    let mut body = String::with_capacity(path.len());
    let mut quoting = false;
    for ch in path.chars() {
        let escaped = match ch {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\u{0007}' => Some("\\a"),
            '\u{0008}' => Some("\\b"),
            '\t' => Some("\\t"),
            '\n' => Some("\\n"),
            '\u{000b}' => Some("\\v"),
            '\u{000c}' => Some("\\f"),
            '\r' => Some("\\r"),
            _ => None,
        };
        if let Some(esc) = escaped {
            body.push_str(esc);
            quoting = true;
            continue;
        }
        let code = ch as u32;
        if code < 0x20 || code == 0x7f {
            body.push_str(&format!("\\{code:03o}"));
            quoting = true;
            continue;
        }
        body.push(ch);
    }
    if quoting {
        format!("\"{body}\"")
    } else {
        path.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_git_patch_paths_as_upstream_does() {
        assert_eq!(quote_git_patch_path("/a/b/c"), "/a/b/c");
        assert_eq!(quote_git_patch_path("/a/b\"c"), "\"/a/b\\\"c\"");
        assert_eq!(quote_git_patch_path("/a/b\nc"), "\"/a/b\\nc\"");
    }

    #[test]
    fn only_complete_head_marks_select_a_move() {
        let moves = ["3", "2", "2", "1"].map(|at| HeadMove {
            at: at.into(),
            to: String::new(),
            reason: String::new(),
        });
        assert_eq!(marked_move("Tern-Head-Moved-At: 2 1", &moves), Some(2));
        assert_eq!(marked_move("T3-Head-Moved-At: 2 2", &moves), Some(1));
        for count in ["0", "3", "bad", "18446744073709551616"] {
            assert_eq!(
                marked_move(&format!("Tern-Head-Moved-At: 2 {count}"), &moves),
                None
            );
        }
    }

    #[test]
    fn detects_git_remerge_version() {
        assert!(!git_supports_remerge_diff(
            "git version 3.99999999999999999999"
        ));
        assert!(git_supports_remerge_diff("git version 2.36.0"));
        assert!(git_supports_remerge_diff("git version 2.45.1.windows.1"));
        assert!(git_supports_remerge_diff("git version 3.0.0"));
        assert!(!git_supports_remerge_diff("git version 2.35.9"));
    }

    #[test]
    fn classifies_local_reflog_creations() {
        let commit = parse_checkpoint_reflog_entry("abc HEAD@{0} commit: add feature");
        assert!(is_local_reflog_creation(&commit));
        let checkout =
            parse_checkpoint_reflog_entry("abc HEAD@{0} checkout: moving from main to feat");
        assert!(!is_local_reflog_creation(&checkout));
        let remote = parse_checkpoint_reflog_entry("abc refs/remotes/origin/main@{0} fetch");
        assert!(!is_local_reflog_creation(&remote));
        let ff = parse_checkpoint_reflog_entry("abc HEAD@{0} pull: Fast-forward");
        assert!(!is_local_reflog_creation(&ff));
    }
}
