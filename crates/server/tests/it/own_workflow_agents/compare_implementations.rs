//! tern's Compare implementations template in a real repository, with fake models that make
//! different changes as agents would: that both start from one commit and stay apart, what the
//! comparison learns of each, and what a failure, a restart and each way to decide leave behind.

use tern_server_scheduled::workflows::WorktreeState;
use tern_server_scheduled::workflows::templates::compare_implementations::{
    A, B, COMPARE, DECIDE, KEEP_BOTH, RESULTS, WORKFLOW,
};

use super::worktrees::Repository;
use super::*;
use crate::common::{git, said};

const BRIEF: &str = "Greet people by name.";
const CRITERIA: &str = "The greeting's tests pass.";
const APPROACH_A: &str = "Keep the names in a file.";
const APPROACH_B: &str = "Ask for the name.";

fn model_a() -> Value {
    model("codex", "gpt-5.4")
}

fn model_b() -> Value {
    model("codex", "gpt-5.3")
}

fn comparer() -> Value {
    model("codex", "gpt-5.5")
}

/// The two implementations' turns, each with the folder it works in.
struct Both {
    a: (Turn, PathBuf),
    b: (Turn, PathBuf),
}

impl Repository {
    async fn compare(&self, key: &str) -> TestResult<String> {
        let start = json!({
            "workflow": WORKFLOW, "version": 1, "idempotencyKey": key, "title": "Greeting",
            "input": {
                "project": "p", "brief": BRIEF, "verification": CRITERIA,
                "modelA": model_a(), "instructionsA": APPROACH_A,
                "modelB": model_b(), "instructionsB": APPROACH_B,
                "comparisonModel": comparer(),
            },
        });
        let started = self.server.asked("start", start).await?;
        let started = started.map_err(|refusal| refusal.to_string())?;
        Ok(started["runId"].as_str().ok_or("no run id")?.to_owned())
    }

    /// The turns of A and B, whichever starts first.
    async fn both(&mut self) -> TestResult<Both> {
        let (one, other) = (self.turn().await?, self.turn().await?);
        let (a, b) = match one.0.input["modelSelection"] == model_a() {
            true => (one, other),
            false => (other, one),
        };
        assert_eq!(a.0.input["modelSelection"], model_a());
        assert_eq!(b.0.input["modelSelection"], model_b());
        Ok(Both { a, b })
    }

    /// Has both make their change and say that it was checked.
    async fn both_made(&mut self) -> TestResult {
        let Both { a, b } = self.both().await?;
        std::fs::write(a.1.join("names.txt"), "윤진\n")?;
        std::fs::write(b.1.join("ask.txt"), "Your name?\n")?;
        a.0.answer("Listed.\n\nVerification: passed").await?;
        b.0.answer("Asked.\n\nVerification: passed").await
    }

    /// The comparison's turn, which only reads, in the user's own folder.
    async fn comparing(&mut self) -> TestResult<Turn> {
        let (turn, folder) = self.turn().await?;
        assert_eq!(turn.input["modelSelection"], comparer());
        let policy = &turn.input["runtimePolicy"];
        assert_eq!(policy["runtimeMode"], "approval-required");
        assert_eq!(folder, self.project());
        Ok(turn)
    }

    /// Both implementations are still in their worktrees, each with its own `files` and none of
    /// the other's, and the user's checkout is as it was.
    fn both_stay(&self, run: &str, files: [&str; 2]) -> TestResult {
        let made = self.worktrees(run)?;
        assert_eq!(made.len(), 2);
        for (one, file, other) in [(A, files[0], files[1]), (B, files[1], files[0])] {
            let worktree = made.iter().find(|made| made.name == one.worktree);
            let worktree = worktree.ok_or("an implementation has no worktree")?;
            assert_eq!(worktree.state, WorktreeState::Kept);
            assert_eq!(worktree.steps, [one.step]);
            let folder = Path::new(&worktree.path);
            assert!(folder.join(file).exists(), "{file}");
            assert!(!folder.join(other).exists(), "{other}");
        }
        self.is_untouched()
    }
}

/// What `told` quotes of the implementation.
fn quoted<'a>(told: &'a str, tag: &str) -> TestResult<&'a str> {
    let (_, rest) = told
        .split_once(&format!("\n\n<{tag}>\n"))
        .ok_or_else(|| format!("{tag} is not quoted: {told}"))?;
    let (quote, _) = rest
        .split_once(&format!("\n</{tag}>"))
        .ok_or("the quote does not end")?;
    Ok(quote)
}

#[tokio::test(flavor = "multi_thread")]
async fn two_implementations_of_one_commit_are_weighed_by_what_they_changed() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.compare("one").await?;
    let main = said(&repository.project(), &["rev-parse", "main"])?;
    let Both { a, b } = repository.both().await?;
    let ((a, a_folder), (b, b_folder)) = (a, b);

    // Apart from each other and from the user, from the same commit.
    assert_ne!(a.thread, b.thread);
    assert_ne!(a_folder, b_folder);
    for (turn, folder) in [(&a, &a_folder), (&b, &b_folder)] {
        assert_ne!(*folder, repository.project());
        assert_eq!(said(folder, &["rev-parse", "HEAD"])?, main);
        assert_eq!(said(folder, &["status", "-s"])?, "");
        let policy = &turn.input["runtimePolicy"];
        assert_eq!(policy["runtimeMode"], "auto-accept-edits");
    }
    let (asked_a, asked_b) = (prompt(&a)?, prompt(&b)?);
    assert!(
        asked_a.contains(BRIEF) && asked_a.contains(CRITERIA),
        "{asked_a}"
    );
    // Only what each is asked on its own differs.
    assert!(!asked_a.contains(APPROACH_B), "{asked_a}");
    assert_eq!(asked_a.replace(APPROACH_A, APPROACH_B), asked_b);

    // A commits a part of its change, and B says that all is well without saying how it checked.
    std::fs::write(a_folder.join("README.md"), "tern greets\n")?;
    git(&a_folder, &["commit", "-q", "-am", "greet"])?;
    std::fs::write(a_folder.join("names.txt"), "윤진\n")?;
    std::fs::write(b_folder.join("ask.txt"), "Your name?\n")?;
    a.answer("I listed them.\n\nVerification: passed").await?;
    repository.server.engine.sweep().await?;
    assert!(repository.server.turns.try_recv().is_err());
    b.answer("I ask for it. All the tests pass.").await?;

    let compare = repository.comparing().await?;
    let told = prompt(&compare)?;
    for part in [BRIEF, CRITERIA, APPROACH_A, APPROACH_B] {
        assert!(told.contains(part), "{part}: {told}");
    }
    for model in ["gpt-5.4", "gpt-5.3"] {
        assert!(!told.contains(model), "{told}");
    }
    let (made_a, claimed_a) = quoted(&told, "implementation_a")?
        .split_once("What its agent reports, which tern did not check:")
        .ok_or("the report is not told apart")?;
    let (made_b, claimed_b) = quoted(&told, "implementation_b")?
        .split_once("What its agent reports, which tern did not check:")
        .ok_or("the report is not told apart")?;
    for part in ["-tern\n+tern greets", "+윤진", "in 2 files", &main] {
        assert!(made_a.contains(part), "{part}: {made_a}");
    }
    assert!(made_b.contains("+Your name?"), "{made_b}");
    assert!(
        !made_a.contains("Your name?") && !made_b.contains("윤진"),
        "{told}"
    );
    // What only an agent says stays its claim, and checks nobody reported are missing.
    assert!(claimed_a.contains("Checks: passed\n\n<report>\nI listed them."));
    assert!(claimed_b.contains("Checks: not reported\n\n<report>\nI ask for it."));
    compare.answer("A does it, and B is not verified.").await?;

    let question = repository.server.question(&run, DECIDE).await?;
    let choices = question.choices.iter();
    let choices: Vec<_> = choices.map(|choice| choice.value.as_str()).collect();
    assert_eq!(choices, [A.keep, B.keep, KEEP_BOTH]);
    let text = question.text.clone().unwrap_or_default();
    let lines: Vec<_> = text.lines().collect();
    let [line_a, line_b] = lines[..] else {
        return Err(format!("not one line for each: {text}").into());
    };
    assert!(line_a.starts_with("A: +2 −1 lines in 2 files"), "{line_a}");
    assert!(
        line_a.ends_with("Verification passed, says its agent."),
        "{line_a}"
    );
    assert!(line_b.starts_with("B: +1 −0 lines in 1 file"), "{line_b}");
    assert!(line_b.contains("Not verified"), "{line_b}");
    let references = question.references.iter();
    let references: Vec<_> = references.map(|reference| &*reference.step).collect();
    assert_eq!(references, [A.step, B.step, COMPARE]);

    // Clients follow what each changed and how it was checked, without the patches.
    let detail = repository.server.engine.detail(&run).await?;
    let results = detail.steps.iter().find(|step| step.name == RESULTS);
    let results = results.and_then(|step| step.result.clone());
    let results = results.ok_or("the results are not shown")?;
    assert_eq!(results.get("patch"), None);
    for (one, folder, checks) in [(A, &a_folder, "passed"), (B, &b_folder, "not reported")] {
        let result = &results[one.result];
        assert_eq!(result["baseCommit"], main);
        assert_eq!(result["verification"], checks);
        assert_eq!(
            result["branch"],
            said(folder, &["branch", "--show-current"])?
        );
    }

    repository
        .server
        .decided(&question, A.keep, "It is checked.")
        .await?;
    let ended = repository.server.run_is(&run, RunStatus::Completed).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(
        (&result["choice"], &result["reason"]),
        (&json!(A.keep), &json!("It is checked."))
    );
    assert!(repository.server.turns.try_recv().is_err());
    // Nothing was merged into the one that was kept, or committed for either.
    assert_eq!(
        said(&a_folder, &["rev-list", "--count", "main..HEAD"])?,
        "1"
    );
    assert_eq!(said(&b_folder, &["rev-parse", "HEAD"])?, main);
    repository.both_stay(&run, ["names.txt", "ask.txt"])
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_waits_for_a_place_still_starts_where_the_other_did() -> TestResult {
    let mut repository = Repository::new().await?;
    let other = repository
        .server
        .run_of(worktrees::WORKFLOW, json!({ "steps": ["build"] }))
        .await?;
    let (busy, _) = repository.turn().await?;
    let run = repository.compare("two").await?;
    let main = said(&repository.project(), &["rev-parse", "main"])?;
    let (first, _) = repository.turn().await?;
    // Two agents work at once, and one of them is another run's.
    repository.server.engine.sweep().await?;
    assert!(repository.server.turns.try_recv().is_err());

    let meanwhile = ["commit", "-q", "--allow-empty", "-m", "meanwhile"];
    git(&repository.project(), &meanwhile)?;
    repository.server.engine.cancel(&other).await?;
    drop(busy);
    let (second, folder) = repository.turn().await?;
    assert_ne!(second.thread, first.thread);
    assert_eq!(said(&folder, &["rev-parse", "HEAD"])?, main);
    let made = repository.worktrees(&run)?;
    assert_eq!(made.len(), 2);
    assert!(made.iter().all(|made| made.base_commit == main));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_fails_is_asked_again_beside_what_the_other_made() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.compare("one").await?;
    let Both { a, b } = repository.both().await?;
    let ((a, a_folder), (b, b_folder)) = (a, b);
    let failed = b.thread.clone();
    let overloaded = json!({ "class": "provider_error", "message": "Overloaded", "code": null, "retryable": true });
    b.fail(overloaded).await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("Step implement-b failed: Overloaded."),
        "{detail}"
    );
    // The other goes on, and what it makes waits for the one that failed.
    std::fs::write(a_folder.join("names.txt"), "윤진\n")?;
    a.answer("Listed.\n\nVerification: failed").await?;
    repository
        .server
        .step_is(&run, A.step, StepStatus::Completed)
        .await?;
    assert!(repository.server.step(&run, RESULTS).is_err());
    assert!(repository.server.turns.try_recv().is_err());

    assert!(repository.server.engine.resume(&run).await?);
    let (again, folder) = repository.turn().await?;
    assert_eq!((&again.thread, &folder), (&failed, &b_folder));
    // Nothing came of it, which the comparison is told as plainly as a change.
    again
        .answer("I found no way.\n\nVerification: not run")
        .await?;
    let compare = repository.comparing().await?;
    let told = prompt(&compare)?;
    let (made_a, made_b) = (
        quoted(&told, "implementation_a")?,
        quoted(&told, "implementation_b")?,
    );
    assert!(
        made_a.contains("+윤진") && made_a.contains("Checks: failed"),
        "{made_a}"
    );
    assert!(
        made_b.contains("Nothing: its files are as they were")
            && made_b.contains("Checks: not run"),
        "{made_b}"
    );
    compare.answer("Only A made something.").await?;
    let question = repository.server.question(&run, DECIDE).await?;
    let text = question.text.clone().unwrap_or_default();
    for part in [
        "Verification failed, says its agent.",
        "B: nothing changed",
        "Not verified: its agent says that it did not run every check.",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(repository.server.step(&run, A.step)?.attempts, 1);
    assert_eq!(repository.server.step(&run, B.step)?.attempts, 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn one_whose_worktree_is_gone_is_not_compared_as_if_it_changed_nothing() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.compare("one").await?;
    let Both { a, b } = repository.both().await?;
    std::fs::write(b.1.join("ask.txt"), "Your name?\n")?;
    let aside = repository.root.join("aside");
    std::fs::rename(&b.1, &aside)?;
    a.0.answer("Listed.\n\nVerification: passed").await?;
    b.0.answer("Asked.\n\nVerification: passed").await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("Step results failed: tern cannot tell what B changed")
            && detail.contains("its folder is gone"),
        "{detail}"
    );
    assert!(repository.server.turns.try_recv().is_err());

    std::fs::rename(&aside, &b.1)?;
    assert!(repository.server.engine.resume(&run).await?);
    let told = prompt(&repository.comparing().await?)?;
    assert!(told.contains("+Your name?"), "{told}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_goes_on_with_the_comparison_and_both_can_be_kept() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.compare("one").await?;
    repository.both_made().await?;
    let cut = repository.comparing().await?;
    let compared = cut.thread.clone();
    repository.server.begun(&compared).await?;
    let base = repository.server.killed(&repository.root)?;

    repository.server = Server::restarted(&repository.root, &base).await?;
    let continued = repository.comparing().await?;
    assert_eq!(continued.thread, compared);
    continued.answer("They differ in how they ask.").await?;
    let question = repository.server.question(&run, DECIDE).await?;
    // Neither was made or read again.
    for step in repository.server.engine.store().steps(&run)? {
        assert_eq!(step.attempts, 1, "{}", step.name);
    }
    assert_eq!(repository.server.thread_count()?, 3);

    repository.server.decided(&question, KEEP_BOTH, "").await?;
    let ended = repository.server.run_is(&run, RunStatus::Completed).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(result["choice"], KEEP_BOTH);
    repository.both_stay(&run, ["names.txt", "ask.txt"])
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_one_or_neither_leaves_the_other_until_a_person_removes_it() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.compare("one").await?;
    repository.both_made().await?;
    let compare = repository.comparing().await?;
    compare.answer("B asks.").await?;
    let question = repository.server.question(&run, DECIDE).await?;
    repository.server.decided(&question, B.keep, "").await?;
    let ended = repository.server.run_is(&run, RunStatus::Completed).await?;
    let detail = ended.summary.detail.unwrap_or_default();
    assert!(
        detail.starts_with("B was kept. A is still in its worktree"),
        "{detail}"
    );
    repository.both_stay(&run, ["names.txt", "ask.txt"])?;

    // The one that was not kept goes only when a person asks, and never with work in it.
    let made = repository.worktrees(&run)?;
    let left = made.iter().find(|made| made.name == A.worktree);
    let left = left.ok_or("A has no worktree")?;
    let refused = repository.refused(&run, &left.key).await?;
    assert!(refused.contains("not committed"), "{refused}");
    std::fs::remove_file(Path::new(&left.path).join("names.txt"))?;
    let removed = repository.server.worktrees.remove(&run, &left.key).await?;
    assert_eq!(removed.state, WorktreeState::Removed);
    let kept = repository.worktrees(&run)?;
    let kept = kept.iter().find(|made| made.name == B.worktree);
    let kept = kept.ok_or("B has no worktree")?;
    assert_eq!(kept.state, WorktreeState::Kept);
    assert!(Path::new(&kept.path).join("ask.txt").exists());

    let run = repository.compare("two").await?;
    repository.both_made().await?;
    let compare = repository.comparing().await?;
    compare.answer("Neither is right.").await?;
    let open = repository.server.question(&run, DECIDE).await?;
    let withdraw = json!({ "runId": run, "name": DECIDE, "questionId": open.id });
    let withdrawn = repository.server.asked("withdraw", withdraw).await?;
    assert!(withdrawn.is_ok(), "{withdrawn:?}");
    let ended = repository.server.run_is(&run, RunStatus::Stopped).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(result.get("choice"), None);
    repository.both_stay(&run, ["names.txt", "ask.txt"])
}
