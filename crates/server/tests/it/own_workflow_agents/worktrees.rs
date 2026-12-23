//! Agent steps in worktrees their run owns, in a repository whose path has a space and Korean in
//! it: who shares one, what stays apart from the user's checkout, what pauses a run, and what a
//! person can remove afterwards.

use std::process::Command;

use tern_server_scheduled::workflows::WorktreeState;
use tern_server_scheduled::workflows::agent::StepWorktree;
use tern_server_scheduled::workflows::plan::InputKind;
use tern_server_scheduled::workflows::workspace::{RemoveError, Worktree};

use super::*;
use crate::common::git;

pub(super) const WORKFLOW: &str = "implement";

/// The steps of the run's `steps`, each after the last and named for the worktree it works in
/// (`build-1` in `build`), or side by side when the run says `parallel`, and then a report from
/// the project's own folder.
pub(super) fn plan(input: &Value) -> Result<Plan, String> {
    let ask = |id: &str, worktree: Option<StepWorktree>| {
        AgentStep {
            project_id: Source::Value(json!("p")),
            model_selection: Source::Value(model("codex", "gpt-5.4")),
            runtime_mode: Source::Value(json!("full-access")),
            interaction_mode: Source::Value(json!("default")),
            prompt: Source::Value(json!(id)),
            timeout_minutes: None,
            worktree,
        }
        .plan(id)
    };
    let names: Vec<&str> = input["steps"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let parallel = input["parallel"] == true;
    let mut steps = vec![ask("report", None)];
    for (at, name) in names.iter().enumerate() {
        let next = match names.get(at + 1) {
            Some(next) if !parallel => next,
            _ => "report",
        };
        let worktree = StepWorktree {
            name: name.split('-').next().unwrap_or_default().to_owned(),
            base: input.get("base").map(|_| Source::input("/base")),
        };
        // A run's input named like a folder is an input the step does not read.
        let step = ask(name, Some(worktree)).input(
            "worktreePath",
            InputKind::Any,
            Source::Value(input["worktreePath"].clone()),
        );
        steps.push(step.then(Transition::To(Target::step(next))));
    }
    let start = match parallel {
        true => Target::fork(&names, "report"),
        false => Target::step(names[0]),
    };
    Ok(Plan::new(start, steps))
}

/// What Git answers in `dir`.
pub(super) fn said(dir: &Path, args: &[&str]) -> TestResult<String> {
    let output = Command::new("git").arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("git {args:?} in {}: {error}", dir.display()).into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// A server whose project is a repository, with a change of the user's own that is not committed.
pub(super) struct Repository {
    pub(super) server: Server,
    pub(super) root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Repository {
    pub(super) async fn new() -> TestResult<Self> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().join("작업 공간");
        let project = root.join("project");
        std::fs::create_dir_all(&project)?;
        git(&project, &["init", "-q"])?;
        std::fs::write(project.join("README.md"), "tern\n")?;
        git(&project, &["add", "."])?;
        git(&project, &["commit", "-q", "-m", "first"])?;
        std::fs::write(project.join("README.md"), "the user's own\n")?;
        std::fs::write(project.join("메모.txt"), "the user's own\n")?;
        Ok(Self {
            server: Server::start(&root, json!({})).await?,
            root,
            _dir: dir,
        })
    }

    pub(super) fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    /// The user's checkout is as `new` left it, on `main`.
    pub(super) fn is_untouched(&self) -> TestResult {
        let project = self.project();
        assert_eq!(said(&project, &["branch", "--show-current"])?, "main");
        assert_eq!(
            said(&project, &["-c", "core.quotePath=false", "status", "-s"])?,
            "M README.md\n?? 메모.txt"
        );
        let readme = std::fs::read_to_string(project.join("README.md"))?;
        assert_eq!(readme, "the user's own\n");
        Ok(())
    }

    async fn run(&self, input: Value) -> TestResult<String> {
        self.server.run_of(WORKFLOW, input).await
    }

    /// Has Git run `script` at the end of making a worktree, and answers the file to remove.
    fn once_checked_out(&self, script: &str) -> TestResult<PathBuf> {
        let hooks = self.project().join(".git").join("hooks");
        std::fs::create_dir_all(&hooks)?;
        let hook = hooks.join("post-checkout");
        std::fs::write(&hook, format!("#!/bin/sh\n{script}\n"))?;
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
        Ok(hook)
    }

    pub(super) fn worktrees(&self, run: &str) -> TestResult<Vec<Worktree>> {
        Ok(self.server.engine.store().worktrees(run)?)
    }

    /// The run's only worktree.
    pub(super) fn worktree(&self, run: &str) -> TestResult<Worktree> {
        let [worktree] = self
            .worktrees(run)?
            .try_into()
            .map_err(|made| format!("the run has the worktrees {made:?}"))?;
        Ok(worktree)
    }

    /// The next turn, with the folder its thread works in.
    pub(super) async fn turn(&mut self) -> TestResult<(Turn, PathBuf)> {
        let turn = self.server.turn().await?;
        let thread = self.server.thread(&turn.thread)?.ok_or("no thread")?;
        let folder = thread["worktreePath"]
            .as_str()
            .map_or_else(|| self.project(), PathBuf::from);
        Ok((turn, folder))
    }

    pub(super) async fn refused(&self, run: &str, key: &str) -> TestResult<String> {
        match self.server.worktrees.remove(run, key).await {
            Ok(worktree) => Err(format!("{worktree:?} was removed").into()),
            Err(error) => Ok(error.to_string()),
        }
    }
}

fn commit(folder: &Path, text: &str) -> TestResult {
    std::fs::write(folder.join("새 파일.txt"), text)?;
    git(folder, &["add", "."])?;
    git(folder, &["commit", "-q", "-m", text])?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn steps_that_name_one_worktree_share_it_and_leave_the_users_checkout() -> TestResult {
    let mut repository = Repository::new().await?;
    let elsewhere = repository.root.join("elsewhere");
    let run = repository
        .run(json!({ "steps": ["build-1", "build-2"], "worktreePath": elsewhere }))
        .await?;

    let (first, folder) = repository.turn().await?;
    let worktree = repository.worktree(&run)?;
    assert_eq!(worktree.state, WorktreeState::Kept);
    assert_eq!(folder, Path::new(&worktree.path));
    assert!(folder.starts_with(tern_server_files::canonicalize(
        repository.root.join("home/.tern/worktrees")
    )?));
    let project = repository.project();
    assert_eq!(worktree.base_ref, "main");
    assert_eq!(
        worktree.base_commit,
        said(&project, &["rev-parse", "main"])?
    );
    assert_eq!(
        said(&folder, &["branch", "--show-current"])?,
        worktree.branch
    );
    assert_eq!(worktree.branch, format!("tern/build-{}", &run[..8]));
    // None of the user's changes came along.
    assert_eq!(said(&folder, &["status", "-s"])?, "");
    commit(&folder, "built")?;
    // A branch renamed on the way is still the run's.
    git(&folder, &["branch", "-m", "기능/빌드"])?;
    let first_thread = first.thread.clone();
    first.answer("Built.").await?;

    let (second, shared) = repository.turn().await?;
    assert_ne!(second.thread, first_thread);
    assert_eq!(shared, folder);
    let shown = repository.server.thread(&second.thread)?;
    assert_eq!(shown.ok_or("no thread")?["branch"], "기능/빌드");
    second.answer("Checked.").await?;
    let (report, folder) = repository.turn().await?;
    assert_eq!(folder, project);
    report.answer("Done.").await?;

    repository.server.run_is(&run, RunStatus::Completed).await?;
    let worktree = repository.worktree(&run)?;
    assert_eq!(worktree.steps, ["build-1", "build-2"]);
    assert_eq!(worktree.branch, "기능/빌드");
    assert_eq!(worktree.state, WorktreeState::Kept);
    assert!(Path::new(&worktree.path).join("새 파일.txt").exists());
    assert!(!elsewhere.exists());
    repository.is_untouched()
}

#[tokio::test(flavor = "multi_thread")]
async fn parallel_branches_work_apart_from_one_commit() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository
        .run(json!({ "steps": ["api", "ui", "docs"], "parallel": true, "base": "main" }))
        .await?;
    let (one, one_folder) = repository.turn().await?;
    let (two, two_folder) = repository.turn().await?;
    assert_ne!(one_folder, two_folder);
    commit(&one_folder, "one")?;
    commit(&two_folder, "two")?;
    for (folder, text) in [(&one_folder, "one"), (&two_folder, "two")] {
        assert_eq!(std::fs::read_to_string(folder.join("새 파일.txt"))?, text);
        assert_eq!(said(folder, &["rev-list", "--count", "main..HEAD"])?, "1");
    }

    // The third waits for an agent's place, and still starts where the others did.
    let main = said(&repository.project(), &["rev-parse", "main"])?;
    let meanwhile = ["commit", "-q", "--allow-empty", "-m", "meanwhile"];
    git(&repository.project(), &meanwhile)?;
    one.answer("One.").await?;
    let (three, folder) = repository.turn().await?;
    assert_eq!(said(&folder, &["rev-parse", "HEAD"])?, main);
    let made = repository.worktrees(&run)?;
    assert_eq!(made.len(), 3);
    assert!(made.iter().all(|made| made.base_commit == main));
    two.answer("Two.").await?;
    three.answer("Three.").await?;
    let (report, _) = repository.turn().await?;
    report.answer("All three.").await?;
    repository.server.run_is(&run, RunStatus::Completed).await?;
    repository.is_untouched()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_base_that_names_no_commit_makes_nothing() -> TestResult {
    let repository = Repository::new().await?;
    let run = repository
        .run(json!({ "steps": ["build"], "base": "../project" }))
        .await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("Base ref \"../project\" does not resolve to a commit"),
        "{detail}"
    );
    assert_eq!(repository.worktrees(&run)?, []);
    assert_eq!(repository.server.thread_count()?, 0);
    assert_eq!(
        said(&repository.project(), &["branch", "--list"])?,
        "* main"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_run_keeps_its_work_until_a_person_can_remove_it() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.run(json!({ "steps": ["build"] })).await?;
    let (_turn, folder) = repository.turn().await?;
    let key = repository.worktree(&run)?.key;
    std::fs::write(folder.join("새 파일.txt"), "half done")?;
    let refused = repository.refused(&run, &key).await?;
    assert!(refused.contains("has not ended"), "{refused}");

    repository.server.engine.cancel(&run).await?;
    repository.server.run_is(&run, RunStatus::Cancelled).await?;
    let half = std::fs::read_to_string(folder.join("새 파일.txt"))?;
    assert_eq!(half, "half done");
    assert_eq!(repository.worktree(&run)?.state, WorktreeState::Kept);

    // Someone else at work there, and a project of the user's in it, keep it too.
    let thread = repository.server.step(&run, "build")?;
    let thread = linked(&thread)?.thread_id;
    repository.server.person_asks(&thread, "m-person").await;
    let (person, _) = repository.turn().await?;
    let refused = repository.refused(&run, &key).await?;
    assert!(refused.contains("is at work in the worktree"), "{refused}");
    person.answer("They pass.").await?;
    repository
        .server
        .runs_are(&thread, &["interrupted", "completed"])
        .await?;
    let project = |kind: &str, id: &str| {
        json!({
            "type": kind, "commandId": id, "projectId": "inside", "title": "Inside",
            "workspaceRoot": folder,
        })
    };
    let projects = repository.server.own.projects.clone();
    let added = projects.mutate(&project("project.create", "add")).await;
    added.map_err(|error| error.to_string())?;
    let refused = repository.refused(&run, &key).await?;
    assert!(refused.contains("The folder of the project"), "{refused}");
    let gone = projects.mutate(&project("project.delete", "delete")).await;
    gone.map_err(|error| error.to_string())?;

    let refused = repository.refused(&run, &key).await?;
    assert!(
        refused.contains("a file in it has changes that are not committed"),
        "{refused}"
    );
    commit(&folder, "whole")?;
    let refused = repository.refused(&run, &key).await?;
    assert!(
        refused.contains("its branch has a commit that no remote has"),
        "{refused}"
    );
    assert!(folder.join("새 파일.txt").exists());

    let remote = repository.root.join("원격.git");
    let remote = remote.to_str().ok_or("the remote's path is not UTF-8")?;
    git(&repository.project(), &["init", "-q", "--bare", remote])?;
    git(&folder, &["remote", "add", "origin", remote])?;
    git(&folder, &["push", "-q", "-u", "origin", "HEAD"])?;
    let removed = repository.server.worktrees.remove(&run, &key).await?;
    assert_eq!(removed.state, WorktreeState::Removed);
    assert!(!folder.exists());
    assert_eq!(
        said(&repository.project(), &["branch", "--list"])?,
        "* main"
    );
    assert_eq!(repository.worktree(&run)?, removed);
    let again = repository.server.worktrees.remove(&run, &key).await?;
    assert_eq!(again, removed);
    let refused = repository.refused(&run, "other/1").await?;
    assert!(refused.contains("made no worktree other/1"), "{refused}");
    repository.is_untouched()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_being_made_for_a_cancelled_run_is_kept_for_a_person() -> TestResult {
    let mut repository = Repository::new().await?;
    let hook = repository.once_checked_out(
        r#"touch "$(dirname "$0")/waiting"
        until [ -e "$(dirname "$0")/go" ]; do sleep 0.1; done"#,
    )?;
    let run = repository.run(json!({ "steps": ["build"] })).await?;
    let deadline = std::time::Instant::now() + PATIENCE;
    while !hook.with_file_name("waiting").exists() {
        assert!(std::time::Instant::now() < deadline, "Git made nothing");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    repository.server.engine.cancel(&run).await?;
    let refused = repository.refused(&run, "build/1").await?;
    assert!(refused.contains("still making"), "{refused}");

    std::fs::write(hook.with_file_name("go"), "")?;
    repository
        .server
        .until("the worktree being kept", |server| {
            let made = server.engine.store().worktrees(&run)?;
            Ok((made[0].state == WorktreeState::Kept).then_some(()))
        })
        .await?;
    // No agent started in it, and it can go as soon as tern is done with it.
    let mut removed = repository.server.worktrees.remove(&run, "build/1").await;
    while matches!(removed, Err(RemoveError::Held(_))) {
        tokio::task::yield_now().await;
        removed = repository.server.worktrees.remove(&run, "build/1").await;
    }
    assert_eq!(removed?.state, WorktreeState::Removed);
    assert_eq!(repository.server.thread_count()?, 0);
    assert!(repository.server.turns.try_recv().is_err());
    repository.is_untouched()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_that_is_missing_or_not_the_runs_pauses_it() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository
        .run(json!({ "steps": ["build-1", "build-2", "build-3"] }))
        .await?;
    let (first, folder) = repository.turn().await?;
    commit(&folder, "built")?;
    let branch = repository.worktree(&run)?.branch;
    let aside = repository.root.join("aside");
    std::fs::rename(&folder, &aside)?;
    first.answer("Built.").await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("its folder is gone") && detail.contains(&branch),
        "{detail}"
    );
    // Nothing took its place.
    assert!(!folder.exists());
    assert_eq!(repository.worktrees(&run)?.len(), 1);

    std::fs::rename(&aside, &folder)?;
    assert!(repository.server.engine.resume(&run).await?);
    let (second, again) = repository.turn().await?;
    assert_eq!(again, folder);
    git(&folder, &["checkout", "-q", "-b", "mine"])?;
    second.answer("Checked.").await?;
    let detail = repository.server.held(&run).await?;
    let other = "it now has the branch mine checked out";
    assert!(detail.contains(other), "{detail}");
    repository.server.engine.cancel(&run).await?;
    let refused = repository.refused(&run, "build/1").await?;
    assert!(refused.contains(other), "{refused}");
    assert_eq!(said(&folder, &["branch", "--show-current"])?, "mine");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_goes_on_with_a_worktree_that_was_being_made() -> TestResult {
    let mut repository = Repository::new().await?;
    // Git makes the worktree and then reports a failure, so the run never hears it is whole.
    let hook = repository.once_checked_out("exit 1")?;
    let run = repository.run(json!({ "steps": ["build"] })).await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("tern could not make its worktree"),
        "{detail}"
    );
    let begun = repository.worktree(&run)?;
    assert_eq!(begun.state, WorktreeState::Making);
    assert_eq!(repository.server.thread_count()?, 0);

    std::fs::remove_file(&hook)?;
    let base = repository.server.killed(&repository.root)?;
    repository.server = Server::restarted(&repository.root, &base).await?;
    assert!(repository.server.engine.resume(&run).await?);
    let (turn, folder) = repository.turn().await?;
    let worktree = repository.worktree(&run)?;
    assert_eq!(worktree.state, WorktreeState::Kept);
    assert_eq!(folder, Path::new(&worktree.path));
    assert_eq!(
        (&worktree.key, &worktree.branch),
        (&begun.key, &begun.branch)
    );
    turn.answer("Built.").await?;
    let (report, _) = repository.turn().await?;
    report.answer("Done.").await?;
    repository.server.run_is(&run, RunStatus::Completed).await?;
    repository.is_untouched()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worktree_left_in_pieces_stays_and_another_is_made() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository
        .run(json!({ "steps": ["build-1", "build-2"] }))
        .await?;
    let (first, folder) = repository.turn().await?;
    first.finish("completed").await?;
    repository.server.held(&run).await?;
    // As a server killed while Git was checking the files out has it.
    let base = repository.server.killed(&repository.root)?;
    let made = repository.worktree(&run)?;
    std::fs::remove_file(folder.join("README.md"))?;
    let database = base.join("userdata").join(
        repository
            .server
            .own
            .db
            .path()
            .file_name()
            .ok_or("no database file")?,
    );
    let database = Connection::open(database)?;
    database.execute("UPDATE workflow_run_references SET state = 'making'", [])?;
    database.execute(
        "UPDATE workflow_steps SET thread_id = NULL, turn_id = NULL",
        [],
    )?;
    drop(database);

    repository.server = Server::restarted(&repository.root, &base).await?;
    assert!(repository.server.engine.resume(&run).await?);
    let (_turn, another) = repository.turn().await?;
    assert_ne!(another, folder);
    let worktrees = repository.worktrees(&run)?;
    let states: Vec<_> = worktrees
        .iter()
        .map(|made| (&*made.key, made.state))
        .collect();
    assert_eq!(
        states,
        [
            ("build/1", WorktreeState::Unfinished),
            ("build/2", WorktreeState::Kept)
        ]
    );
    assert_eq!(worktrees[0].branch, made.branch);
    assert_eq!(worktrees[1].branch, format!("{}-2", made.branch));
    assert!(folder.exists());
    Ok(())
}
