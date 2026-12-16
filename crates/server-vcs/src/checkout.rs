//! `vcs.switchRef` and `vcs.createRef`: upstream's `GitVcsDriverCore.switchRef` and `createRef`,
//! behind `assertCheckoutIdle` (`upstream/apps/server/src/git/sharedCheckoutGuard.ts`), which
//! refuses to move a checkout a running thread works in.

use std::collections::HashSet;
use std::time::Duration;

use serde_json::{Value, json};

use super::git::{self, Call, Fail, Result};
use tern_server_files::node;
use tern_server_files::refs;
use tern_server_projection::shell::rows::is_silent_shell_run;
use tern_server_store::db::Database;

const SHORT_TIMEOUT: Duration = Duration::from_secs(5);

/// `assertCheckoutIdle`: fails when a thread with a run in progress works in the checkout of
/// `cwd`, in it directly or through a project rooted there.
pub fn assert_idle(db: &Database, operation: &str, cwd: &str) -> Result<()> {
    let root = refs::detect(cwd)
        .flatten()
        .map(|layout| node::normalize(&layout.root));
    let mut checkout_paths = vec![cwd.to_owned()];
    if let Some(root) = &root
        && root != cwd
    {
        checkout_paths.push(root.clone());
    }
    let titles = db
        .snapshot(|transaction| -> rusqlite::Result<Vec<String>> {
            let projects: Vec<(String, String)> = {
                let mut statement = transaction.prepare(
                    "SELECT project_id, workspace_root FROM projection_projects
                     WHERE deleted_at IS NULL ORDER BY created_at ASC, project_id ASC",
                )?;
                statement
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                    .collect::<rusqlite::Result<_>>()?
            };
            let mut project_ids: Vec<String> = Vec::new();
            for (id, workspace_root) in &projects {
                let shares = if checkout_paths.contains(workspace_root) {
                    true
                } else if let Some(root) = &root {
                    // A project rooted inside the checkout shares it, unless it is its own
                    // repository nested there.
                    workspace_root.starts_with(&format!("{root}/"))
                        && refs::detect(workspace_root)
                            .flatten()
                            .is_some_and(|layout| node::normalize(&layout.root) == *root)
                } else {
                    false
                };
                if shares {
                    project_ids.push(id.clone());
                }
            }
            let silent = is_silent_shell_run("r");
            let mut statement = transaction.prepare(&format!(
                "SELECT t.thread_id, t.title, t.project_id,
                        json_extract(t.payload_json, '$.worktreePath')
                 FROM orchestration_v2_projection_threads t
                 WHERE t.deleted_at IS NULL
                   AND EXISTS (
                     SELECT 1 FROM orchestration_v2_projection_runs r
                     WHERE r.thread_id = t.thread_id
                       AND r.status IN ('preparing', 'starting', 'running', 'waiting')
                       AND NOT {silent}
                   )
                 ORDER BY t.created_at ASC, t.thread_id ASC"
            ))?;
            let busy: Vec<(String, String, String, Option<String>)> = statement
                .query_map([], |row| {
                    Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut seen = HashSet::new();
            let mut titles = Vec::new();
            for (thread_id, title, project_id, worktree_path) in busy {
                let works_here = match &worktree_path {
                    None => project_ids.contains(&project_id),
                    Some(path) => checkout_paths.contains(path),
                };
                if works_here && seen.insert(thread_id) {
                    titles.push(title);
                }
            }
            Ok(titles)
        })
        .unwrap_or_default();
    if titles.is_empty() {
        return Ok(());
    }
    Err(Fail::Git(git::error(
        operation,
        "git checkout",
        cwd,
        &[("detail", busy_checkout(&titles).into())],
    )))
}

/// `describeBusyCheckout`.
fn busy_checkout(titles: &[String]) -> String {
    let quoted: Vec<String> = titles.iter().map(|title| format!("'{title}'")).collect();
    let names = if quoted.len() <= 2 {
        quoted.join(" and ")
    } else {
        format!("{} and {} more", quoted[..2].join(", "), quoted.len() - 2)
    };
    let (verb, pronoun) = if quoted.len() == 1 {
        ("is", "it")
    } else {
        ("are", "them")
    };
    format!(
        "{names} {verb} still working in this checkout. Wait for {pronoun} to finish, or use a worktree for a separate branch."
    )
}

fn exists(operation: &str, cwd: &str, reference: &str) -> Result<bool> {
    let args = ["show-ref", "--verify", "--quiet", reference];
    let out = Call::new(operation, cwd, &args)
        .timeout(SHORT_TIMEOUT)
        .run()?;
    match out.exit_code {
        0 => Ok(true),
        1 => Ok(false),
        _ => Err(Fail::Git(git::exit_error(
            operation,
            cwd,
            args.len(),
            git::classify_failure(&out.stderr),
            "Could not verify the Git ref. Check the repository and retry.",
            &out,
        ))),
    }
}

/// `parseRemoteNames`: longest first, so a remote whose name holds a slash matches before a
/// shorter one.
fn remote_names_longest_first(stdout: &str) -> Vec<String> {
    let mut names = git::remote_names_in_git_order(stdout);
    names.sort_by_key(|name| std::cmp::Reverse(name.encode_utf16().count()));
    names
}

/// `parseRemoteRefWithRemoteNames`'s branch name.
fn branch_of_remote_ref(name: &str, remotes: &[String]) -> Option<String> {
    remotes.iter().find_map(|remote| {
        name.strip_prefix(remote.as_str())
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|branch| !branch.is_empty())
            .map(str::to_owned)
    })
}

/// `deriveLocalBranchNameFromRemoteRef` in `GitVcsDriverCore.ts`.
fn local_name_of_remote_ref(name: &str) -> Option<String> {
    let separator = name.find('/')?;
    if separator == 0 || separator == name.len() - 1 {
        return None;
    }
    Some(name[separator + 1..].to_owned())
}

/// `parseTrackingBranchByUpstreamRef`.
fn tracking_branch(stdout: &str, upstream_ref: &str) -> Option<String> {
    stdout.split('\n').find_map(|line| {
        let line = git::trim(line);
        let mut parts = line.split('\t');
        let branch = parts.next().unwrap_or_default();
        let upstream = parts.next().unwrap_or_default();
        (!branch.is_empty() && !upstream.is_empty() && upstream == upstream_ref)
            .then(|| branch.to_owned())
    })
}

const REMOTE_EXISTS: &str = "GitVcsDriver.switchRef.remoteExists";

fn remote_worker_error(cwd: &str) -> Fail {
    Fail::Git(git::error(
        REMOTE_EXISTS,
        "git",
        cwd,
        &[(
            "detail",
            "Could not check the remote branch. Try switching branches again.".into(),
        )],
    ))
}

/// `switchRef`: checks out a local branch, or a remote one as a local branch that tracks it.
pub fn switch_ref(cwd: &str, ref_name: &str) -> Result<Value> {
    switch_ref_with_remote(cwd, ref_name, |reference| {
        exists(REMOTE_EXISTS, cwd, reference)
    })
}

fn switch_ref_with_remote(
    cwd: &str,
    ref_name: &str,
    lookup: impl FnOnce(&str) -> Result<bool> + Send,
) -> Result<Value> {
    let local_ref = format!("refs/heads/{ref_name}");
    let remote_ref = format!("refs/remotes/{ref_name}");
    let (local_exists, remote_exists) = std::thread::scope(|scope| {
        let remote = std::thread::Builder::new()
            .spawn_scoped(scope, || lookup(&remote_ref))
            .map_err(|_| remote_worker_error(cwd));
        let local = exists("GitVcsDriver.switchRef.localInputExists", cwd, &local_ref);
        // Join even on local failure so the scope cannot rethrow a worker panic.
        let remote =
            remote.and_then(|worker| worker.join().map_err(|_| remote_worker_error(cwd))?);
        (local, remote)
    });
    let (local_exists, remote_exists) = (local_exists?, remote_exists?);
    let tracking = if remote_exists && !local_exists {
        let out = Call::new(
            "GitVcsDriver.switchRef.localTrackingBranch",
            cwd,
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=2)\t%(upstream)",
                "refs/heads",
            ],
        )
        .timeout(SHORT_TIMEOUT)
        .checked()
        .run()?;
        tracking_branch(&out.stdout, &remote_ref)
    } else {
        None
    };
    let candidate = if remote_exists && !local_exists && tracking.is_none() {
        let out = Call::new("GitVcsDriver.switchRef.remoteNames", cwd, &["remote"])
            .timeout(SHORT_TIMEOUT)
            .stdout()?;
        let remotes = remote_names_longest_first(&out);
        branch_of_remote_ref(ref_name, &remotes).or_else(|| local_name_of_remote_ref(ref_name))
    } else {
        None
    };
    let candidate_exists = match &candidate {
        Some(candidate) => exists(
            "GitVcsDriver.switchRef.localTrackedBranchTargetExists",
            cwd,
            &format!("refs/heads/{candidate}"),
        )?,
        None => false,
    };
    let new_tracking = candidate.clone().filter(|_| !candidate_exists);

    let checkout: Vec<String> = if local_exists {
        vec!["checkout".into(), ref_name.into()]
    } else if let Some(branch) = &new_tracking {
        vec!["checkout".into(), branch.clone()]
    } else if remote_exists && tracking.is_none() {
        match &candidate {
            Some(candidate) => vec![
                "checkout".into(),
                "--track".into(),
                "-b".into(),
                candidate.clone(),
                remote_ref.clone(),
            ],
            None => vec!["checkout".into(), "--track".into(), ref_name.into()],
        }
    } else if let Some(branch) = &tracking {
        vec!["checkout".into(), branch.clone()]
    } else {
        vec!["checkout".into(), ref_name.into()]
    };
    let last = checkout.last().map(String::as_str).unwrap_or_default();
    if last != "-" && last.starts_with('-') {
        return Err(Fail::Git(git::error(
            "GitVcsDriver.switchRef",
            "git",
            cwd,
            &[("detail", "Ref names cannot start with '-'.".into())],
        )));
    }

    if let Some(branch) = &new_tracking {
        Call::new(
            "GitVcsDriver.switchRef.createTrackingBranch",
            cwd,
            &["branch", "--no-track", "--", branch, &remote_ref],
        )
        .fallback("git branch create failed")
        .checked()
        .run()?;
        let upstream = format!("--set-upstream-to={remote_ref}");
        let tracked = Call::new(
            "GitVcsDriver.switchRef.trackRemote",
            cwd,
            &["branch", &upstream, "--", branch],
        )
        .checked()
        .run();
        if let Err(error) = tracked {
            let created = format!("refs/heads/{branch}");
            let _ = Call::new(
                "GitVcsDriver.switchRef.removeUntrackedBranch",
                cwd,
                &["update-ref", "-d", &created, &remote_ref],
            )
            .run();
            return Err(error);
        }
    }

    let mut args: Vec<&str> = checkout.iter().map(String::as_str).collect();
    args.push("--");
    let out = Call::new("GitVcsDriver.switchRef.checkout", cwd, &args)
        .timeout(git::NO_TIMEOUT)
        .run()?;
    if out.exit_code != 0 {
        let reason = git::classify_failure(&out.stderr);
        return Err(Fail::Git(git::exit_error(
            "GitVcsDriver.switchRef.checkout",
            cwd,
            args.len(),
            reason,
            checkout_failure_detail(&out.stderr),
            &out,
        )));
    }
    let current = Call::new(
        "GitVcsDriver.switchRef.currentBranch",
        cwd,
        &["branch", "--show-current"],
    )
    .stdout()?;
    let current = git::trim(&current);
    Ok(json!({ "refName": (!current.is_empty()).then_some(current) }))
}

/// `checkoutFailureDetail`: the one fixed diagnosis that may replace the generic message.
fn checkout_failure_detail(stderr: &str) -> &'static str {
    let overwritten = stderr.split('\n').any(|line| {
        line.starts_with(
            "error: Your local changes to the following files would be overwritten by checkout:",
        )
    });
    if overwritten {
        "Your local changes would be overwritten by switching branches. Commit, stash, or discard them, then switch again."
    } else {
        "git checkout failed"
    }
}

/// `createRef`: a branch at HEAD, checked out when asked.
pub fn create_ref(cwd: &str, ref_name: &str, switch: bool) -> Result<Value> {
    Call::new("GitVcsDriver.createRef", cwd, &["branch", "--", ref_name])
        .timeout(Duration::from_secs(10))
        .fallback("git branch create failed")
        .checked()
        .run()?;
    if switch {
        switch_ref(cwd, ref_name)?;
    }
    Ok(json!({ "refName": ref_name }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(cwd: &str, args: &[&str]) -> String {
        Call::new("test", cwd, args).stdout().unwrap()
    }

    #[test]
    fn failed_remote_worker_stops_before_checkout_and_allows_retry() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        git(cwd, &["init", "-b", "main"]);
        git(cwd, &["config", "user.name", "Test"]);
        git(cwd, &["config", "user.email", "test@example.invalid"]);
        git(cwd, &["commit", "--allow-empty", "-m", "initial"]);
        git(cwd, &["branch", "topic"]);
        let file = repo.path().join("note");
        std::fs::write(&file, "local edit").unwrap();

        let error =
            switch_ref_with_remote(cwd, "topic", |_| panic!("private payload")).unwrap_err();
        assert_eq!(error, remote_worker_error(cwd));
        assert_eq!(git(cwd, &["branch", "--show-current"]).trim(), "main");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "local edit");
        assert_eq!(
            switch_ref(cwd, "topic").unwrap(),
            json!({"refName":"topic"})
        );

        git(cwd, &["remote", "add", "origin", "."]);
        git(cwd, &["update-ref", "refs/remotes/origin/feature", "HEAD"]);
        assert_eq!(
            switch_ref(cwd, "origin/feature").unwrap(),
            json!({"refName":"feature"})
        );
        assert_eq!(
            git(cwd, &["rev-parse", "--symbolic-full-name", "@{upstream}"]).trim(),
            "refs/remotes/origin/feature"
        );

        let Err(Fail::Git(error)) = switch_ref(cwd, "missing") else {
            panic!("expected checkout failure");
        };
        assert_eq!(error["operation"], "GitVcsDriver.switchRef.checkout");
        let checkout = Call::new("test", cwd, &["checkout", "missing", "--"])
            .run()
            .unwrap();
        assert_ne!(checkout.exit_code, 0);
        assert_eq!(error["exitCode"], checkout.exit_code);
        assert_eq!(git(cwd, &["branch", "--show-current"]).trim(), "feature");
    }

    #[test]
    fn lookup_errors_keep_git_details_and_local_failure_takes_priority() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        git(cwd, &["init", "-b", "main"]);
        let failure = || {
            Call::new(REMOTE_EXISTS, cwd, &["rev-parse", "--verify", "missing"])
                .checked()
                .run()
                .map(|_| true)
        };
        let expected = failure().unwrap_err();
        assert_eq!(
            switch_ref_with_remote(cwd, "topic", |_| failure()),
            Err(expected)
        );

        let missing = repo.path().join("missing");
        let cwd = missing.to_str().unwrap();
        let Err(Fail::Git(error)) =
            switch_ref_with_remote(cwd, "topic", |_| panic!("worker stopped"))
        else {
            panic!("expected local lookup failure");
        };
        assert_eq!(
            error["operation"],
            "GitVcsDriver.switchRef.localInputExists"
        );
    }

    #[test]
    fn broken_ref_lookup_preserves_exit_status_and_checkout() {
        let repo = tempfile::tempdir().unwrap();
        let cwd = repo.path().to_str().unwrap();
        git(cwd, &["init", "-b", "main"]);
        git(
            cwd,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        );
        git(cwd, &["branch", "topic"]);
        let broken = repo.path().join(".git/refs/remotes/origin");
        std::fs::create_dir_all(&broken).unwrap();
        let reference = broken.join("topic");
        std::fs::write(&reference, format!("{}\n", "a".repeat(40))).unwrap();
        let Err(Fail::Git(error)) = switch_ref(cwd, "origin/topic") else {
            panic!("expected a broken ref error")
        };
        assert_eq!(error["operation"], REMOTE_EXISTS);
        assert_eq!(error["exitCode"], 128);
        assert_eq!(git(cwd, &["branch", "--show-current"]).trim(), "main");
        std::fs::remove_file(reference).unwrap();
        assert_eq!(
            switch_ref(cwd, "topic").unwrap(),
            json!({"refName":"topic"})
        );
    }

    #[test]
    fn describes_busy_checkouts_as_upstream_does() {
        assert_eq!(
            busy_checkout(&["Fix".to_owned()]),
            "'Fix' is still working in this checkout. Wait for it to finish, or use a worktree for a separate branch."
        );
        assert_eq!(
            busy_checkout(&[
                "A".to_owned(),
                "B".to_owned(),
                "C".to_owned(),
                "D".to_owned()
            ]),
            "'A', 'B' and 2 more are still working in this checkout. Wait for them to finish, or use a worktree for a separate branch."
        );
    }

    #[test]
    fn picks_the_local_name_of_a_remote_branch() {
        let remotes = remote_names_longest_first("origin\nteam/fork\n");
        assert_eq!(
            branch_of_remote_ref("team/fork/feature", &remotes).as_deref(),
            Some("feature")
        );
        assert_eq!(local_name_of_remote_ref("origin/x").as_deref(), Some("x"));
        assert_eq!(local_name_of_remote_ref("origin/"), None);
        assert_eq!(
            tracking_branch(
                "main\trefs/remotes/origin/main\nfix\t\n",
                "refs/remotes/origin/main"
            )
            .as_deref(),
            Some("main")
        );
    }

    #[test]
    fn only_the_fixed_checkout_diagnosis_replaces_the_detail() {
        assert!(
            checkout_failure_detail(
                "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\n"
            )
            .starts_with("Your local changes")
        );
        assert_eq!(checkout_failure_detail("fatal: x\n"), "git checkout failed");
    }
}
