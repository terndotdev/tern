//! tern's Implement and review template in a real repository, with fake models that edit the
//! worktree as agents would: what each round passes on, when it goes on by itself, what an approval
//! holds for, and that nothing leaves the worktree.

use tern_server_scheduled::workflows::WorktreeState;
use tern_server_scheduled::workflows::templates::implement_review::{
    ACCEPT, ANOTHER, CHANGES, DECIDE, IMPLEMENT, REVIEW, STOP, WORKFLOW,
};

use super::worktrees::{Repository, said};
use super::*;
use crate::common::git;

const BRIEF: &str = "Greet people by name.";
const CHECK: &str = "Run the greeting's tests.";

fn maker() -> Value {
    model("codex", "gpt-5.4")
}

fn reviewer() -> Value {
    model("codex", "gpt-5.5")
}

impl Repository {
    /// A run on `main`, in a repository with a remote that has nothing yet.
    async fn implement(&self) -> TestResult<String> {
        let remote = self.remote();
        let remote = remote.to_str().ok_or("the remote's path is not UTF-8")?;
        git(&self.project(), &["init", "-q", "--bare", remote])?;
        git(&self.project(), &["remote", "add", "origin", remote])?;
        let start = json!({
            "workflow": WORKFLOW, "version": 1, "idempotencyKey": "one", "title": "Greeting",
            "input": {
                "project": "p", "base": "main", "brief": BRIEF, "verification": CHECK,
                "implementationModel": maker(), "reviewModel": reviewer(),
            },
        });
        let started = self.server.asked("start", start).await?;
        let started = started.map_err(|refusal| refusal.to_string())?;
        Ok(started["runId"].as_str().ok_or("no run id")?.to_owned())
    }

    fn remote(&self) -> PathBuf {
        self.root.join("원격.git")
    }

    /// The implementation agent's next turn, in the run's worktree.
    async fn working(&mut self) -> TestResult<(Turn, PathBuf)> {
        let (turn, folder) = self.turn().await?;
        assert_eq!(turn.input["modelSelection"], maker());
        let policy = &turn.input["runtimePolicy"];
        assert_eq!(policy["runtimeMode"], "auto-accept-edits");
        Ok((turn, folder))
    }

    /// The next review, which only reads.
    async fn reviewing(&mut self) -> TestResult<Turn> {
        let (turn, _) = self.turn().await?;
        assert_eq!(turn.input["modelSelection"], reviewer());
        let policy = &turn.input["runtimePolicy"];
        assert_eq!(policy["runtimeMode"], "approval-required");
        Ok(turn)
    }

    /// Nothing went to the remote, the user's checkout is as it was, and the work is still there.
    fn kept_to_itself(&self, run: &str) -> TestResult {
        assert_eq!(said(&self.remote(), &["for-each-ref"])?, "");
        let worktree = self.worktree(run)?;
        assert_eq!(worktree.state, WorktreeState::Kept);
        assert!(Path::new(&worktree.path).join("greet.txt").exists());
        self.is_untouched()
    }
}

fn choices(question: &Question) -> Vec<&str> {
    let choices = question.choices.iter();
    choices.map(|choice| choice.value.as_str()).collect()
}

/// Why the server did not record a decision.
fn refusal(answer: Result<Value, Value>) -> TestResult<String> {
    let refused = answer.err().ok_or("it was decided")?;
    assert_eq!(refused["reason"], "invalid");
    Ok(refused["message"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_clean_review_leads_to_an_approval_of_exactly_what_was_reviewed() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;

    let (made, folder) = repository.working().await?;
    let worktree = repository.worktree(&run)?;
    assert_eq!(folder, Path::new(&worktree.path));
    assert_eq!(worktree.base_ref, "main");
    let asked = prompt(&made)?;
    assert!(asked.contains(BRIEF) && asked.contains(CHECK), "{asked}");
    std::fs::write(folder.join("README.md"), "tern greets\n")?;
    std::fs::write(folder.join("greet.txt"), "Hello, 세상\n")?;
    let maker_thread = made.thread.clone();
    made.answer("I greeted everyone.\n\nVerification: passed")
        .await?;

    // The reviewer gets the brief and every change, and not what was said of them.
    let review = repository.reviewing().await?;
    assert_ne!(review.thread, maker_thread);
    let thread = repository.server.thread(&review.thread)?;
    assert_eq!(
        thread.ok_or("no thread")?["worktreePath"],
        json!(worktree.path)
    );
    let told = prompt(&review)?;
    for part in [BRIEF, "-tern\n+tern greets", "+Hello, 세상", "2 files"] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("I greeted everyone"), "{told}");
    review
        .answer("Nothing is missing.\n\nReview: clean")
        .await?;

    let question = repository.server.question(&run, DECIDE).await?;
    assert_eq!(choices(&question), [ACCEPT, ANOTHER, STOP]);
    let text = question.text.clone().unwrap_or_default();
    for part in [
        "+2 −1 lines in 2 files",
        "Verification: passed",
        "found nothing to fix",
        "Nothing is missing.",
        "I greeted everyone.",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let references = question.references.iter();
    let references: Vec<_> = references.map(|reference| &*reference.step).collect();
    assert_eq!(references, [IMPLEMENT, REVIEW]);

    // An approval does not hold for anything else than what was reviewed.
    std::fs::write(folder.join("greet.txt"), "Hello, world\n")?;
    let refused = repository.server.picked(&question, ACCEPT, "").await?;
    let refused = refusal(refused)?;
    assert!(
        refused.contains("files in it were changed since")
            && refused.contains("The question is still open."),
        "{refused}"
    );
    std::fs::write(folder.join("greet.txt"), "Hello, 세상\n")?;
    git(&folder, &["add", "."])?;
    git(&folder, &["commit", "-q", "-m", "greet"])?;
    let refused = repository.server.picked(&question, ACCEPT, "").await?;
    let refused = refusal(refused)?;
    assert!(refused.contains("at another commit since"), "{refused}");
    assert_eq!(repository.server.question(&run, DECIDE).await?, question);
    repository.server.run_is(&run, RunStatus::Waiting).await?;

    // Back as it was reviewed, it can be approved. What is staged does not matter.
    git(&folder, &["reset", "-q", "--soft", "HEAD~1"])?;
    repository
        .server
        .decided(&question, ACCEPT, "Friendly.")
        .await?;
    let ended = repository.server.run_is(&run, RunStatus::Completed).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    let main = said(&repository.project(), &["rev-parse", "main"])?;
    let tree = said(&folder, &["write-tree"])?;
    assert_eq!(
        result["approves"],
        json!({ "worktree": "implement", "commit": main, "tree": tree })
    );
    assert_eq!(result["reason"], "Friendly.");
    // Clients follow what changed without the patch.
    let detail = repository.server.engine.detail(&run).await?;
    let changes = detail.steps.iter().find(|step| step.name == CHANGES);
    let changes = changes.and_then(|step| step.result.clone());
    let changes = changes.ok_or("the changes are not shown")?;
    assert_eq!((&changes["files"], changes.get("patch")), (&json!(2), None));
    assert!(repository.server.turns.try_recv().is_err());
    repository.kept_to_itself(&run)
}

#[tokio::test(flavor = "multi_thread")]
async fn findings_go_back_once_by_themselves_and_then_only_when_a_person_asks() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    let maker_thread = made.thread.clone();
    std::fs::write(folder.join("greet.txt"), "Hello\n")?;
    made.answer("Done.\n\nVerification: passed").await?;
    let first = repository.reviewing().await?;
    let first_thread = first.thread.clone();
    first.answer("It names nobody.\n\nReview: findings").await?;

    let (fix, again) = repository.working().await?;
    assert_eq!((&fix.thread, &again), (&maker_thread, &folder));
    let told = prompt(&fix)?;
    assert!(
        told.contains("<review>\nIt names nobody.") && !told.contains("<request>"),
        "{told}"
    );
    std::fs::write(folder.join("greet.txt"), "Hello, you\n")?;
    fix.answer("Named.\n\nVerification: passed").await?;

    let second = repository.reviewing().await?;
    assert_ne!(second.thread, first_thread);
    let told = prompt(&second)?;
    assert!(
        told.contains("<earlier_review>\nIt names nobody.") && told.contains("+Hello, you"),
        "{told}"
    );
    second
        .answer("\"You\" is no name.\n\nReview: findings")
        .await?;

    // The one repair round is used up, so what is left goes to the person.
    let question = repository.server.question(&run, "decide-2").await?;
    assert!(repository.server.turns.try_recv().is_err());
    assert_eq!(choices(&question), [ACCEPT, ANOTHER, STOP]);
    let text = question.text.clone().unwrap_or_default();
    assert!(
        text.contains("found something to fix") && text.contains("\"You\" is no name."),
        "{text}"
    );
    let unsaid = repository.server.picked(&question, ANOTHER, " ").await?;
    assert!(refusal(unsaid)?.contains("needs a reason"));
    repository
        .server
        .decided(&question, ANOTHER, "Ask for the name.")
        .await?;

    let (fix, _) = repository.working().await?;
    assert_eq!(fix.thread, maker_thread);
    let told = prompt(&fix)?;
    assert!(
        told.contains("\"You\" is no name.")
            && told.ends_with("<request>\nAsk for the name.\n</request>"),
        "{told}"
    );
    std::fs::write(folder.join("greet.txt"), "Hello, {name}\n")?;
    fix.answer("Asked.\n\nVerification: not run").await?;
    let third = repository.reviewing().await?;
    third.answer("I am not sure.").await?;

    // No round is left, whatever the review says.
    let question = repository.server.question(&run, "decide-3").await?;
    assert_eq!(choices(&question), [ACCEPT, STOP]);
    let text = question.text.clone().unwrap_or_default();
    for part in ["last round", "did not say", "Verification: not run"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    repository.server.decided(&question, STOP, "").await?;
    let ended = repository.server.run_is(&run, RunStatus::Stopped).await?;
    let result = ended.summary.result.ok_or("the run produced nothing")?;
    assert_eq!(
        (&result["choice"], result.get("approves")),
        (&json!(STOP), None)
    );
    let greeting = std::fs::read_to_string(folder.join("greet.txt"))?;
    assert_eq!(greeting, "Hello, {name}\n");
    assert_eq!(repository.server.thread_count()?, 4);
    repository.kept_to_itself(&run)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fix_given_another_model_gets_a_thread_of_its_own_in_the_same_worktree() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    let maker_thread = made.thread.clone();
    std::fs::write(folder.join("greet.txt"), "Hello\n")?;
    made.answer("Done.\n\nVerification: passed").await?;
    let review = repository.reviewing().await?;

    // Decided on before the review sends the work back.
    let other = model("codex", "gpt-5.3");
    let change = json!({ "runId": run, "changes": [
        { "step": "fix-2", "expected": maker(), "modelSelection": other },
    ] });
    let changed = repository.server.asked("setStepAgents", change).await?;
    assert_eq!(changed, Ok(Value::Null));
    review
        .answer("It names nobody.\n\nReview: findings")
        .await?;

    let (fix, again) = repository.turn().await?;
    assert_eq!(fix.input["modelSelection"], other);
    assert_ne!(fix.thread, maker_thread);
    assert_eq!(again, folder);
    let thread = repository.server.thread(&fix.thread)?.ok_or("no thread")?;
    assert_eq!(thread["workflowRun"]["step"], "fix-2");
    // It was not there for the work, and is told all it needs of it.
    let told = prompt(&fix)?;
    for part in [BRIEF, CHECK, "<review>\nIt names nobody."] {
        assert!(told.contains(part), "{part}: {told}");
    }
    std::fs::write(folder.join("greet.txt"), "Hello, you\n")?;
    fix.answer("Named.\n\nVerification: passed").await?;
    let review = repository.reviewing().await?;
    assert!(prompt(&review)?.contains("+Hello, you"));
    review.answer("Fine.\n\nReview: clean").await?;
    repository.server.question(&run, "decide-2").await?;

    // What has run goes on showing the model it ran on, and only that round has the other one.
    let detail = repository.server.engine.detail(&run).await?;
    let steps = detail.plan.ok_or("no plan")?.steps;
    let shown = |name: &str| {
        let step = steps.iter().find(|step| step.name == name);
        step.and_then(|step| step.model_selection.as_ref())
            .map(|model| &model.0)
    };
    assert_eq!(shown(IMPLEMENT), Some(&maker()));
    assert_eq!(shown("fix-2"), Some(&other));
    assert_eq!(shown("fix-3"), Some(&maker()));
    repository.kept_to_itself(&run)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_check_is_fixed_once_and_then_shown_to_the_person() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    std::fs::write(folder.join("greet.txt"), "Hello\n")?;
    made.answer("A test fails.\n\nVerification: failed").await?;
    let review = repository.reviewing().await?;
    review.answer("Fine.\n\nReview: clean").await?;

    let (fix, _) = repository.working().await?;
    fix.answer("It still fails.\n\nVerification: failed")
        .await?;
    let review = repository.reviewing().await?;
    review.answer("Fine.\n\nReview: clean").await?;
    let question = repository.server.question(&run, "decide-2").await?;
    let text = question.text.unwrap_or_default();
    assert!(
        text.contains("Verification: failed") && text.contains("It still fails."),
        "{text}"
    );
    assert!(repository.server.turns.try_recv().is_err());
    repository.kept_to_itself(&run)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_person_can_ask_for_more_after_a_clean_review_and_a_restart() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    let maker_thread = made.thread.clone();
    std::fs::write(folder.join("greet.txt"), "Hello\n")?;
    made.answer("Done.\n\nVerification: passed").await?;
    let review = repository.reviewing().await?;
    review.answer("Fine.\n\nReview: clean").await?;
    let question = repository.server.question(&run, DECIDE).await?;

    let base = repository.server.killed(&repository.root)?;
    repository.server = Server::restarted(&repository.root, &base).await?;
    repository.server.engine.sweep().await?;
    assert_eq!(repository.server.question(&run, DECIDE).await?, question);
    repository
        .server
        .decided(&question, ANOTHER, "Say goodbye as well.")
        .await?;
    let (fix, _) = repository.working().await?;
    assert_eq!(fix.thread, maker_thread);
    let told = prompt(&fix)?;
    assert!(
        told.ends_with("<request>\nSay goodbye as well.\n</request>"),
        "{told}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_are_neither_read_nor_approved_while_someone_works_on_them() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    let thread = made.thread.clone();
    repository.server.person_asks(&thread, "m-first").await;
    made.answer("Done.\n\nVerification: passed").await?;

    // The review waits for what a person asked for in the meantime, and gets it.
    let (person, _) = repository.turn().await?;
    assert_eq!(person.thread, thread);
    let running = repository
        .server
        .until("the changes being read", |server| {
            Ok(server.step(&run, CHANGES).ok())
        })
        .await?;
    assert_eq!(running.status, StepStatus::Running);
    assert!(repository.server.turns.try_recv().is_err());
    std::fs::write(folder.join("greet.txt"), "Hello from a person\n")?;
    person.answer("Added.").await?;
    let review = repository.reviewing().await?;
    let told = prompt(&review)?;
    assert!(told.contains("+Hello from a person"), "{told}");
    review.answer("Fine.\n\nReview: clean").await?;

    let question = repository.server.question(&run, DECIDE).await?;
    repository.server.person_asks(&thread, "m-second").await;
    let (person, _) = repository.turn().await?;
    let refused = repository.server.picked(&question, ACCEPT, "").await?;
    let refused = refusal(refused)?;
    assert!(refused.contains("is at work in the worktree"), "{refused}");
    person.answer("They pass.").await?;
    let done = ["completed", "completed", "completed"];
    repository.server.runs_are(&thread, &done).await?;
    repository.server.decided(&question, ACCEPT, "").await?;
    repository.server.run_is(&run, RunStatus::Completed).await?;
    repository.kept_to_itself(&run)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_changed_nothing_waits_for_a_person_instead_of_a_review() -> TestResult {
    let mut repository = Repository::new().await?;
    let run = repository.implement().await?;
    let (made, folder) = repository.working().await?;
    made.answer("Which people?\n\nVerification: not run")
        .await?;
    let detail = repository.server.held(&run).await?;
    assert!(
        detail.contains("Step changes failed") && detail.contains("has no changes"),
        "{detail}"
    );
    assert!(repository.server.turns.try_recv().is_err());

    // Once there is something to review, the run goes on with that.
    std::fs::write(folder.join("greet.txt"), "Hello\n")?;
    assert!(repository.server.engine.resume(&run).await?);
    let told = prompt(&repository.reviewing().await?)?;
    assert!(told.contains("+Hello"), "{told}");
    Ok(())
}
