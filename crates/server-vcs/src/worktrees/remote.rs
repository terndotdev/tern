//! A worktree's base on a remote, as upstream's `GitVcsDriverCore` finds and fetches it:
//! `resolveWorktreeBaseRemote`, `fetchRemote` for one branch, `fetchWorktreeBaseCommit`,
//! `resolveDefaultBranchName` and the primary remote.

use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde_json::json;

use super::Worktrees;
use super::run::{Call, Error, Result};
use crate::git::{remote_names_in_git_order, trim};

/// `FETCH_REMOTE_TIMEOUT_MS`.
const FETCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// `STATUS_UPSTREAM_REFRESH_ENV`: a fetch never stops to ask for credentials.
const NO_PROMPTS: &[(&str, &str)] = &[
    ("GCM_INTERACTIVE", "never"),
    ("GIT_ASKPASS", ""),
    ("GIT_TERMINAL_PROMPT", "0"),
    ("SSH_ASKPASS", ""),
    ("SSH_ASKPASS_REQUIRE", "never"),
];

/// A branch on a remote: `<remote>/<branch>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteBranch {
    pub remote_name: String,
    pub branch_name: String,
}

/// A base fetched from its remote: the commit and the tracking ref's short name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchedBase {
    pub commit_sha: String,
    pub remote_ref_name: String,
}

/// `parseRemoteRefWithRemoteNames`: the first remote in `remote_names` that prefixes `reference`.
pub(super) fn split_remote_ref(reference: &str, remote_names: &[String]) -> Option<RemoteBranch> {
    let reference = trim(reference);
    if reference.is_empty() {
        return None;
    }
    let remote_name = remote_names
        .iter()
        .find(|name| reference.starts_with(&format!("{name}/")))?;
    let branch_name = &reference[remote_name.len() + 1..];
    (!branch_name.is_empty()).then(|| RemoteBranch {
        remote_name: remote_name.clone(),
        branch_name: branch_name.to_owned(),
    })
}

/// Remote names, longest first, so `a/b` wins over `a` as a prefix.
fn longest_first(mut names: Vec<String>) -> Vec<String> {
    names.sort_by_key(|name| std::cmp::Reverse(name.encode_utf16().count()));
    names
}

/// Whether a name can be a branch on a remote: not its `HEAD` pointer, not an option, not a
/// revision expression.
fn is_branch_name(name: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed ref character class escapes the bracket and backslash"
    )]
    static EXPRESSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\x00-\x20\x7f~^:?*\[\\]|\.\.|@\{").expect("a valid pattern")
    });
    name != "HEAD" && !name.starts_with('-') && !EXPRESSION.is_match(name)
}

/// `isRefLockFailure`: another fetch won the race for a tracking ref.
fn is_ref_lock_failure(stderr: &str) -> bool {
    #[expect(
        clippy::expect_used,
        reason = "the fixed lock diagnostic uses balanced groups and escaped punctuation"
    )]
    static LOCK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?i)^(?:(?:error|fatal): cannot lock ref\b|fatal: Unable to create ['"].+\.lock['"]:|error: fetching ref \S+ failed: (?:incorrect old value provided|reference already exists)$)"#,
        ).expect("a valid pattern")
    });
    stderr.split('\n').any(|line| LOCK.is_match(trim(line)))
}

/// `fetchFailureDetail`: what a person can do about a failed fetch, never Git's own words.
fn fetch_failure_detail(stderr: &str) -> Option<&'static str> {
    #[expect(
        clippy::expect_used,
        reason = "the fixed authentication alternatives escape the literal opening parenthesis"
    )]
    static AUTH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:fatal: (?:Authentication failed|could not read (?:Username|Password))\b|\S+: Permission denied \(publickey)",
        ).expect("a valid pattern")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed host and connection alternatives use balanced groups and valid flags"
    )]
    static UNREACHABLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:(?:fatal: |ssh: )?Could not resolve host(?:name)?\b|fatal: unable to access .+: (?:Could not resolve host|Failed to connect)\b|ssh: connect to host \S+ port \d+: (?:Connection timed out|Connection refused|Network is unreachable)\b)",
        ).expect("a valid pattern")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed repository alternatives use balanced groups and escaped dots"
    )]
    static MISSING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:remote: Repository not found\.?$|fatal: repository .+ not found$|fatal: .+ does not appear to be a git repository$)",
        ).expect("a valid pattern")
    });
    #[expect(
        clippy::expect_used,
        reason = "the fixed ref prefix uses only a case flag, anchor and literal text"
    )]
    static BAD_REF: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^fatal: bad object refs/").expect("a valid pattern"));
    let lines: Vec<&str> = stderr
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line).trim())
        .collect();
    let any = |pattern: &Regex| lines.iter().any(|line| pattern.is_match(line));
    if any(&AUTH) {
        Some(
            "Git could not authenticate with the remote. Check Git credentials or SSH access on the server, then retry.",
        )
    } else if any(&UNREACHABLE) {
        Some(
            "Git could not reach the remote. Check the server's network connection and remote host, then retry.",
        )
    } else if any(&MISSING) {
        Some(
            "Git could not access the remote repository. Check the remote URL and repository permissions on the server.",
        )
    } else if is_ref_lock_failure(stderr) {
        Some(
            "Git could not update a local reference. Another Git operation or a stale lock may be blocking the fetch; check the repository on the server, then retry.",
        )
    } else if any(&BAD_REF) {
        Some(
            "Git found a broken local ref. Check the local repository on the server for a damaged or stray ref, then retry.",
        )
    } else {
        None
    }
}

impl Worktrees {
    /// `listRemoteNames`, in Git's order.
    pub(super) async fn remote_names(&self, cwd: &str) -> Result<Vec<String>> {
        let stdout = self
            .stdout(Call::new("GitVcsDriver.listRemoteNames", cwd, &["remote"]))
            .await?;
        Ok(remote_names_in_git_order(&stdout))
    }

    /// `findPrimaryRemoteName`: `origin` when it exists, else the first remote, else `None`.
    pub(super) async fn primary_remote(&self, cwd: &str) -> Result<Option<String>> {
        let names = self.remote_names(cwd).await?;
        if names.is_empty() {
            return Ok(None);
        }
        let origin = self
            .git(
                Call::new(
                    "GitVcsDriver.remoteExists",
                    cwd,
                    &["remote", "get-url", "--", "origin"],
                )
                .lenient(),
            )
            .await?;
        if origin.exit_code == 0 {
            return Ok(Some("origin".to_owned()));
        }
        Ok(names.into_iter().next())
    }

    /// `remoteBranchExists`.
    pub(super) async fn remote_branch_exists(
        &self,
        cwd: &str,
        remote_name: &str,
        ref_name: &str,
    ) -> Result<bool> {
        let reference = format!("refs/remotes/{remote_name}/{ref_name}");
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.remoteBranchExists",
                    cwd,
                    &["show-ref", "--verify", "--quiet", &reference],
                )
                .lenient(),
            )
            .await?;
        Ok(out.exit_code == 0)
    }

    /// `resolveDefaultBranchName`: the branch `refs/remotes/<remote>/HEAD` points at, unless
    /// the remote deleted it.
    pub(super) async fn default_branch(
        &self,
        cwd: &str,
        remote_name: &str,
    ) -> Result<Option<String>> {
        let head = format!("refs/remotes/{remote_name}/HEAD");
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.resolveDefaultBranchName",
                    cwd,
                    &[
                        "rev-parse",
                        "--verify",
                        "--quiet",
                        "--symbolic-full-name",
                        &head,
                    ],
                )
                .lenient(),
            )
            .await?;
        if out.exit_code != 0 {
            return Ok(None);
        }
        let prefix = format!("refs/remotes/{remote_name}/");
        Ok(trim(&out.stdout)
            .strip_prefix(&prefix)
            .filter(|name| !name.is_empty() && *name != "HEAD")
            .map(str::to_owned))
    }

    /// `resolveWorktreeBaseRemote`: the remote branch a base names, by the local branch's
    /// upstream when there is one, or by a remote's prefix; `None` when it is no remote's
    /// branch.
    pub(super) async fn base_remote(
        &self,
        cwd: &str,
        ref_name: &str,
    ) -> Result<Option<RemoteBranch>> {
        let remote_names = longest_first(self.remote_names(cwd).await?);
        let local = format!("refs/heads/{ref_name}");
        let stdout = self
            .stdout(Call::new(
                "GitVcsDriver.resolveWorktreeBaseRemote",
                cwd,
                &[
                    "for-each-ref",
                    "--format=%(refname)\t%(upstream:remotename)\t%(upstream:remoteref)",
                    &local,
                ],
            ))
            .await?;
        let tracked = stdout
            .split('\n')
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .find(|fields| fields[0] == local);
        let target = match tracked {
            Some(fields) => {
                // A remote of "." tracks another local branch; it is no remote.
                let remote = fields.get(1).copied().unwrap_or_default();
                let merge = fields.get(2).copied().unwrap_or_default();
                match merge.strip_prefix("refs/heads/") {
                    Some(branch) if remote_names.iter().any(|name| name == remote) => {
                        Some(RemoteBranch {
                            remote_name: remote.to_owned(),
                            branch_name: branch.to_owned(),
                        })
                    }
                    _ => None,
                }
            }
            None => split_remote_ref(ref_name, &remote_names),
        };
        let target = target.unwrap_or_else(|| RemoteBranch {
            remote_name: "origin".to_owned(),
            branch_name: ref_name.to_owned(),
        });
        Ok(
            (remote_names.contains(&target.remote_name) && is_branch_name(&target.branch_name))
                .then_some(target),
        )
    }

    /// `fetchRemote` for one branch: `false` when the remote has no such branch.
    async fn fetch_branch(&self, cwd: &str, target: &RemoteBranch) -> Result<bool> {
        let RemoteBranch {
            remote_name,
            branch_name,
        } = target;
        let refspec = format!("+refs/heads/{branch_name}:refs/remotes/{remote_name}/{branch_name}");
        let args = [
            "fetch",
            "--quiet",
            "--no-tags",
            "--",
            remote_name,
            refspec.as_str(),
        ];
        let fallback = format!("git fetch {remote_name} failed");
        let run = || {
            self.git(
                Call::new("GitVcsDriver.fetchRemote", cwd, &args)
                    .lenient()
                    .env(NO_PROMPTS)
                    .timeout(FETCH_TIMEOUT),
            )
        };
        // A background fetch can win the race for the tracking ref; the ref is free again by the
        // time a rerun needs it.
        let mut out = run().await?;
        if out.exit_code != 0 && is_ref_lock_failure(&out.stderr) {
            out = run().await?;
        }
        if out.exit_code == 0 {
            return Ok(true);
        }
        let missing = format!("fatal: couldn't find remote ref refs/heads/{branch_name}");
        if out
            .stderr
            .split('\n')
            .any(|line| line.strip_suffix('\r').unwrap_or(line) == missing)
        {
            return Ok(false);
        }
        let detail = fetch_failure_detail(&out.stderr).unwrap_or(&fallback);
        Err(Error::git(
            "GitVcsDriver.fetchRemote",
            "git",
            cwd,
            detail,
            &[
                ("argumentCount", json!(args.len())),
                ("exitCode", json!(out.exit_code)),
                ("stdoutLength", json!(out.stdout.encode_utf16().count())),
                ("stderrLength", json!(out.stderr.encode_utf16().count())),
            ],
        ))
    }

    /// `fetchWorktreeBaseCommit`: the base's branch fetched from its remote and the commit it
    /// is at there, or `None` when it is no remote's branch or the remote lacks it. A stale
    /// tracking ref is never read.
    pub(super) async fn fetch_base(
        &self,
        cwd: &str,
        ref_name: &str,
        remote: Option<RemoteBranch>,
    ) -> Result<Option<FetchedBase>> {
        let target = match remote {
            Some(remote) => remote,
            None => match self.base_remote(cwd, ref_name).await? {
                Some(remote) => remote,
                None => return Ok(None),
            },
        };
        if !self.fetch_branch(cwd, &target).await? {
            return Ok(None);
        }
        let remote_ref_name = format!("{}/{}", target.remote_name, target.branch_name);
        let commit = format!("refs/remotes/{remote_ref_name}^{{commit}}");
        let out = self
            .git(
                Call::new(
                    "GitVcsDriver.fetchWorktreeBaseCommit",
                    cwd,
                    &["rev-parse", "--verify", "--quiet", &commit],
                )
                .lenient(),
            )
            .await?;
        Ok((out.exit_code == 0).then(|| FetchedBase {
            commit_sha: trim(&out.stdout).to_owned(),
            remote_ref_name,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_ref_splits_at_the_longest_remote_that_prefixes_it() {
        let names = longest_first(vec!["a".into(), "a/b".into()]);
        assert_eq!(
            split_remote_ref("a/b/main", &names),
            Some(RemoteBranch {
                remote_name: "a/b".into(),
                branch_name: "main".into()
            })
        );
        assert_eq!(split_remote_ref("a/", &names), None);
        assert_eq!(split_remote_ref("main", &names), None);
    }

    #[test]
    fn only_a_branch_name_is_fetched_as_a_base() {
        for name in ["main", "fix/build", "release-1.2"] {
            assert!(is_branch_name(name), "{name}");
        }
        for name in ["HEAD", "-x", "HEAD~1", "@{-1}", ":/text", "a..b", "a b"] {
            assert!(!is_branch_name(name), "{name}");
        }
    }

    #[test]
    fn a_failed_fetch_says_what_to_check_without_gits_words() {
        assert!(
            fetch_failure_detail("fatal: Authentication failed for 'https://x'\n")
                .unwrap()
                .starts_with("Git could not authenticate")
        );
        assert!(
            fetch_failure_detail("error: cannot lock ref 'refs/remotes/o/m': x\n")
                .unwrap()
                .starts_with("Git could not update a local reference")
        );
        assert_eq!(fetch_failure_detail("fatal: something else\n"), None);
    }
}
