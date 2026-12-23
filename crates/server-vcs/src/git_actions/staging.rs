//! A commit preview stages in a private index and object directory. The live index is
//! staged only once the message is ready, using literal paths from the repository root.

use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use tern_server_files::wire;

use super::{Failure, GitActions, Request, Result, at, command};
use crate::checkpoints::process::{GitInput, OutputMode, VcsOutput};

const METADATA_LIMIT: usize = 16 * 1024 * 1024;
const PATCH_LIMIT: usize = 49_000;
const PREPARE: &str = "GitVcsDriver.prepareCommitContext";
const COMMIT: &str = "GitVcsDriver.commit";
type Env = [(String, Option<String>)];

pub(super) struct Context {
    pub summary: String,
    pub patch: String,
}

pub(super) struct Stage<'a> {
    cwd: &'a str,
    files: &'a [&'a str],
    from_stdin: bool,
}

impl<'a> Stage<'a> {
    pub async fn new(actions: &GitActions, request: &'a Request<'a>) -> Self {
        let from_stdin = if request.files.is_empty() {
            false
        } else {
            actions
                .git("GitVcsDriver.version", request.cwd, &["version"])
                .await
                .ok()
                .and_then(|out| {
                    let mut parts = out.stdout.split_whitespace().nth(2)?.split('.');
                    Some((
                        parts.next()?.parse::<u32>().ok()?,
                        parts.next()?.parse::<u32>().ok()?,
                    ))
                })
                .is_some_and(|version| version >= (2, 25))
        };
        Self {
            cwd: request.cwd,
            files: &request.files,
            from_stdin,
        }
    }

    fn selected(&self, mut command: GitInput<'a>) -> GitInput<'a> {
        let pathspecs = self
            .files
            .iter()
            .map(|file| format!(":(top,literal){file}"));
        if self.from_stdin {
            command.args.extend([
                "--pathspec-from-file=-".to_owned(),
                "--pathspec-file-nul".to_owned(),
            ]);
            command.stdin = Some(
                pathspecs
                    .flat_map(|path| path.into_bytes().into_iter().chain([0]))
                    .collect(),
            );
        } else {
            command.args.push("--".to_owned());
            command.args.extend(pathspecs);
        }
        command
    }

    pub async fn preview(
        &self,
        actions: &GitActions,
        include_patch: bool,
    ) -> Result<Option<Context>> {
        let paths = actions
            .git(
                "GitVcsDriver.prepareCommitContext.gitPaths",
                self.cwd,
                &["rev-parse", "--git-path", "index", "--git-path", "objects"],
            )
            .await?;
        let (index_path, object_path) =
            paths.stdout.trim_end().split_once('\n').ok_or_else(|| {
                Failure::git(
                    PREPARE,
                    self.cwd,
                    "Git did not report its index and object paths.",
                )
            })?;
        let cwd = tokio::fs::canonicalize(self.cwd)
            .await
            .map(tern_server_files::plain)
            .map_err(|error| self.temp_failure(error))?;
        let index_path = cwd.join(index_path);
        let object_path = cwd.join(object_path);
        let scratch = tempfile::Builder::new()
            .prefix("tern-commit-index-")
            .tempdir()
            .map_err(|error| self.temp_failure(error))?;
        let index = scratch.path().join("index");
        let objects = scratch.path().join("objects");
        tokio::fs::create_dir(&objects)
            .await
            .map_err(|error| self.temp_failure(error))?;
        let count = actions
            .git(
                "GitVcsDriver.prepareCommitContext.alternates",
                self.cwd,
                &["count-objects", "-v"],
            )
            .await?;
        let env = vec![
            (
                "GIT_INDEX_FILE".into(),
                Some(index.to_string_lossy().into_owned()),
            ),
            (
                "GIT_OBJECT_DIRECTORY".into(),
                Some(objects.to_string_lossy().into_owned()),
            ),
            (
                "GIT_ALTERNATE_OBJECT_DIRECTORIES".into(),
                Some(alternates(&object_path, &count.stdout)),
            ),
        ];
        let temporary = [
            "-c",
            "core.splitIndex=false",
            "-c",
            "splitIndex.sharedIndexExpire=never",
        ];

        if self.files.is_empty() {
            let initialize = match tokio::fs::metadata(&index_path).await {
                Ok(metadata) => {
                    tokio::fs::copy(&index_path, &index)
                        .await
                        .map_err(|error| self.temp_failure(error))?;
                    let time = metadata
                        .modified()
                        .map_err(|error| self.temp_failure(error))?
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_secs();
                    tokio::fs::OpenOptions::new()
                        .write(true)
                        .open(&index)
                        .await
                        .map_err(|error| self.temp_failure(error))?
                        .into_std()
                        .await
                        .set_modified(UNIX_EPOCH + Duration::from_secs(time))
                        .map_err(|error| self.temp_failure(error))?;
                    ["update-index", "--no-split-index"]
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    ["read-tree", "--empty"]
                }
                Err(error) => return Err(self.temp_failure(error)),
            };
            self.scratch_git(actions, PREPARE, &temporary, &initialize, &env)
                .await?;
            self.add_all(actions, &temporary, &env).await?;
        } else {
            let mut verify = command(
                "GitVcsDriver.prepareCommitContext.head",
                self.cwd,
                &["rev-parse", "--verify", "--quiet", "HEAD"],
            );
            verify.allow_non_zero_exit = true;
            let head = actions.run_git(verify).await?.exit_code == 0;
            self.scratch_git(
                actions,
                "GitVcsDriver.prepareCommitContext.readTree",
                &temporary,
                &["read-tree", if head { "HEAD" } else { "--empty" }],
                &env,
            )
            .await?;
            self.add_selected(actions, &temporary, &env).await?;
        }

        let summary = self
            .scratch_git(
                actions,
                "GitVcsDriver.prepareCommitContext.stagedSummary",
                &[],
                &[
                    "-c",
                    "diff.relative=false",
                    "diff",
                    "--cached",
                    "--name-status",
                ],
                &env,
            )
            .await?;
        let summary = wire::js_trim(&summary.stdout).to_owned();
        if summary.is_empty() && !self.in_progress(actions, "MERGE_HEAD").await? {
            return Ok(None);
        }

        let mut patch = String::new();
        if include_patch {
            let mut input = command(
                "GitVcsDriver.prepareCommitContext.stagedPatch",
                self.cwd,
                &[
                    "-c",
                    "diff.relative=false",
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--cached",
                    "--patch",
                    "--minimal",
                ],
            );
            input.env.clone_from(&env);
            input.max_output_bytes = PATCH_LIMIT;
            let out = actions.run_git(input).await?;
            patch = out.stdout;
            if out.stdout_truncated {
                patch.push_str("\n\n[truncated]");
            }
        }
        Ok(Some(Context { summary, patch }))
    }

    async fn scratch_git(
        &self,
        actions: &GitActions,
        operation: &'static str,
        config: &[&str],
        args: &[&str],
        env: &Env,
    ) -> Result<VcsOutput> {
        let mut input = command(operation, self.cwd, &[config, args].concat());
        input.env = env.to_vec();
        input.max_output_bytes = METADATA_LIMIT;
        input.output_mode = OutputMode::Error;
        actions.run_git(input).await
    }

    fn temp_failure(&self, error: std::io::Error) -> Failure {
        Failure::git(
            PREPARE,
            self.cwd,
            format!("Failed to prepare the temporary commit index: {error}"),
        )
    }

    async fn add_selected(&self, actions: &GitActions, config: &[&str], env: &Env) -> Result<()> {
        let mut input = self.selected(command(
            "GitVcsDriver.commit.addSelected",
            self.cwd,
            &[config, &["add", "-A"]].concat(),
        ));
        input.env = env.to_vec();
        actions.run_git(input).await?;
        Ok(())
    }

    async fn add_all(&self, actions: &GitActions, config: &[&str], env: &Env) -> Result<()> {
        self.reject_conflict_markers(actions, env).await?;
        self.scratch_git(
            actions,
            "GitVcsDriver.commit.addAll",
            config,
            &["add", "-A"],
            env,
        )
        .await?;
        Ok(())
    }

    async fn in_progress(&self, actions: &GitActions, name: &str) -> Result<bool> {
        let path = actions
            .git(
                "GitVcsDriver.commit.mergeHead",
                self.cwd,
                &["rev-parse", "--git-path", name],
            )
            .await?;
        if tokio::fs::try_exists(at(self.cwd, &path.stdout))
            .await
            .map_err(|error| Failure::git(COMMIT, self.cwd, error.to_string()))?
        {
            return Ok(true);
        }
        // Operation refs may move into reftable, where --git-path won't name an existing file.
        if name == "sequencer" {
            return Ok(false);
        }
        let mut input = command(
            "GitVcsDriver.commit.mergeHead",
            self.cwd,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                "--symbolic-full-name",
                name,
            ],
        );
        input.allow_non_zero_exit = true;
        Ok(wire::js_trim(&actions.run_git(input).await?.stdout) == name)
    }

    async fn unmerged_paths(&self, actions: &GitActions, env: &Env) -> Result<String> {
        let result = self
            .scratch_git(
                actions,
                "GitVcsDriver.commit.unmergedPaths",
                &[],
                &[
                    "-c",
                    "diff.relative=false",
                    "diff",
                    "--cached",
                    "--name-only",
                    "--diff-filter=U",
                    "-z",
                ],
                env,
            )
            .await?;
        Ok(result.stdout)
    }

    async fn reject_conflict_markers(&self, actions: &GitActions, env: &Env) -> Result<()> {
        let unmerged = self.unmerged_paths(actions, env).await?;
        let mut conflicted = Vec::new();
        let mut empty_tree: Option<String> = None;
        for path in unmerged.split_terminator('\0') {
            let pathspec = format!(":(top,literal){path}");
            let mut input = command(
                "GitVcsDriver.commit.conflictMarkers",
                self.cwd,
                &[
                    "-c",
                    "diff.relative=false",
                    "diff",
                    "--check",
                    "--no-color",
                    "--",
                    &pathspec,
                ],
            );
            input.env = env.to_vec();
            input.allow_non_zero_exit = true;
            input.max_output_bytes = METADATA_LIMIT;
            input.output_mode = OutputMode::Error;
            let out = actions.run_git(input).await?;
            let reported: std::collections::HashSet<usize> = out
                .stdout
                .lines()
                .filter_map(|line| line.strip_suffix(": leftover conflict marker"))
                .filter_map(|line| line.rsplit_once(':')?.1.parse().ok())
                .collect();
            if reported.is_empty() {
                continue;
            }
            let hash = match &empty_tree {
                Some(hash) => hash,
                None => {
                    let mut input = command(
                        "GitVcsDriver.emptyTree",
                        self.cwd,
                        &["hash-object", "-t", "tree", "--stdin"],
                    );
                    input.stdin = Some(Vec::new());
                    empty_tree.insert(actions.run_git(input).await?.stdout)
                }
            };
            // Match the lines as Git's diff sees them after filters and working-tree encoding.
            // A lone ======= is valid content and does not indicate an unresolved conflict.
            let empty_tree = wire::js_trim(hash);
            if !matches!(empty_tree.len(), 40 | 64)
                || !empty_tree.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Err(Failure::git(
                    "GitVcsDriver.emptyTree",
                    self.cwd,
                    "Git returned an invalid empty tree hash. Check the repository and retry.",
                ));
            }
            let diff = self
                .scratch_git(
                    actions,
                    "GitVcsDriver.commit.conflictMarkers",
                    &[],
                    &[
                        "-c",
                        "diff.relative=false",
                        "diff",
                        "--no-color",
                        "--no-ext-diff",
                        "--no-textconv",
                        "--text",
                        empty_tree,
                        "--",
                        &pathspec,
                    ],
                    env,
                )
                .await?;
            let mut starts = false;
            let mut ends = false;
            for (index, line) in diff
                .stdout
                .lines()
                .skip_while(|line| !line.starts_with("@@"))
                .filter_map(|line| line.strip_prefix('+'))
                .enumerate()
            {
                if reported.contains(&(index + 1)) {
                    starts |= line.starts_with('<');
                    ends |= line.starts_with('>');
                }
            }
            if starts && ends {
                conflicted.push(path);
            }
        }
        if conflicted.is_empty() {
            return Ok(());
        }
        let files = conflicted.join(", ");
        Err(Failure::git(
            COMMIT,
            self.cwd,
            format!(
                "Cannot commit with unresolved merge conflicts in {files}. Resolve them, then commit."
            ),
        ))
    }

    pub async fn stage_live(&self, actions: &GitActions) -> Result<bool> {
        if self.files.is_empty() {
            self.add_all(actions, &[], &[]).await?;
            return Ok(false);
        }
        for (reference, operation) in [
            ("MERGE_HEAD", "merge"),
            ("CHERRY_PICK_HEAD", "cherry-pick"),
            ("REVERT_HEAD", "revert"),
            ("sequencer", "cherry-pick or revert"),
        ] {
            if self.in_progress(actions, reference).await? {
                return Err(Failure::git(
                    COMMIT,
                    self.cwd,
                    format!(
                        "Cannot commit selected files during a {operation}. Commit all files to finish the {operation}."
                    ),
                ));
            }
        }
        let preserve_conflicts = self
            .unmerged_paths(actions, &[])
            .await?
            .split_terminator('\0')
            .any(|path| !self.files.contains(&path));
        if !preserve_conflicts {
            actions
                .git("GitVcsDriver.commit.reset", self.cwd, &["reset", "--quiet"])
                .await?;
        }
        self.add_selected(actions, &[], &[]).await?;
        Ok(preserve_conflicts)
    }

    pub async fn staged_changes(&self, actions: &GitActions, only: bool) -> Result<bool> {
        let prefix = [
            "-c",
            "diff.relative=false",
            "diff",
            "--cached",
            "--no-ext-diff",
            "--no-textconv",
        ];
        let mut input = command("GitVcsDriver.commit.stagedChanges", self.cwd, &prefix);
        let found = if only {
            input
                .args
                .extend(["--no-renames", "--name-only", "-z"].map(str::to_owned));
            input.max_output_bytes = METADATA_LIMIT;
            input.output_mode = OutputMode::Error;
            actions
                .run_git(input)
                .await?
                .stdout
                .split_terminator('\0')
                .any(|path| self.files.contains(&path))
        } else {
            input.args.push("--quiet".to_owned());
            input.allow_non_zero_exit = true;
            let out = actions.run_git(input).await?;
            match out.exit_code {
                0 => false,
                1 => true,
                _ => return Err(Failure::git(COMMIT, self.cwd, out.stderr)),
            }
        };
        Ok(found || self.in_progress(actions, "MERGE_HEAD").await?)
    }

    pub fn commit_command(&self, subject: &str, body: &str, only: bool) -> GitInput<'a> {
        let mut input = command(
            "GitVcsDriver.commit.commit",
            self.cwd,
            &["commit", "-m", subject],
        );
        if !body.is_empty() {
            input.args.extend(["-m".to_owned(), body.to_owned()]);
        }
        input.timeout = Duration::from_secs(10 * 60);
        input.allow_non_zero_exit = true; // The failed command's output is streamed before its error.
        if only {
            input.args.push("--only".to_owned());
            input = self.selected(input);
        }
        input
    }

    pub async fn sync_selected(&self, actions: &GitActions) -> Result<()> {
        let input = self.selected(command(
            "GitVcsDriver.commit.syncSelectedIndex",
            self.cwd,
            &["reset", "--quiet", "HEAD"],
        ));
        actions.run_git(input).await?;
        Ok(())
    }
}

fn alternates(object_path: &Path, count_objects: &str) -> String {
    fn quote(path: &str) -> String {
        format!("\"{}\"", path.replace('\\', "\\\\").replace('"', "\\\""))
    }
    let mut paths = vec![quote(&object_path.to_string_lossy())];
    paths.extend(
        count_objects
            .lines()
            .filter_map(|line| line.strip_prefix("alternate: "))
            .map(|path| {
                if path.starts_with('"') {
                    path.to_owned()
                } else {
                    quote(path)
                }
            }),
    );
    // Git reads the list as the OS writes one, since a drive has a colon.
    paths.join(if cfg!(windows) { ";" } else { ":" })
}
