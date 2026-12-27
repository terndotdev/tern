use serde_json::json;
use tern_protocol::workflow::{WorkflowErrorReason, WorkflowRequestError};

use super::*;
use crate::testing::{workflow_run, workflow_runs};
use crate::workflows::state::tests::{
    connect, decision, detail, finish, id, loaded, lose, now, question, receive, receive_run,
    refusal, runs,
};
use crate::workflows::{Done, Failure};

const ASKED: &str = "question-1";

/// The questions on screen, each by its id with where it stands.
fn shown(workflows: &Workflows) -> Vec<(&str, Stage<'_>)> {
    let asked = workflows.asked().into_iter();
    asked
        .map(|(question, stage)| (question.question_id.as_str(), stage))
        .collect()
}

/// The only question on screen.
fn stage(workflows: &Workflows) -> Stage<'_> {
    let [(_, stage)] = shown(workflows)[..] else {
        panic!("one question is on screen");
    };
    stage
}

/// Runs in which `question-1` is no longer open.
fn decided_runs(revision: u64) -> tern_protocol::workflow::WorkflowRunsSnapshot {
    let mut runs = runs(revision);
    runs.questions.clear();
    runs
}

/// `run-1` after someone decided its question.
fn decided_detail(revision: u64) -> tern_protocol::workflow::WorkflowRunDetail {
    let mut detail = detail(revision);
    let ask = detail.steps.last_mut().unwrap();
    ask.status = WorkflowStepStatus::Completed;
    ask.decision = Some(decision());
    detail
}

/// Sends the user's answer, which `workflows` can give.
fn send(workflows: &mut Workflows, choice: &str) -> crate::workflows::state::CommandId {
    let answer = workflows.answer(&question(ASKED), choice).unwrap();
    workflows.begin(answer).unwrap()
}

fn already_decided() -> Failure {
    Failure::Refused(WorkflowRequestError {
        decision: Some(Box::new(decision())),
        ..refusal(WorkflowErrorReason::Decided)
    })
}

#[test]
fn a_choice_that_needs_a_reason_is_not_sent_without_one() {
    let mut workflows = loaded();
    let asked = question(ASKED);
    assert_eq!(workflows.answer(&asked, "none"), None);
    let draft = workflows.draft(&asked).unwrap();
    assert_eq!(draft.unexplained(), Some("none"));

    // Blanks are none.
    workflows.write_reason(&asked, " \n".into());
    assert_eq!(workflows.answer(&asked, "none"), None);
    workflows.write_reason(&asked, " Neither is measured. ".into());
    let draft = workflows.draft(&asked).unwrap();
    assert_eq!((draft.picked(), draft.unexplained()), (Some("none"), None));
    let Some(Command::Answer(answer)) = workflows.answer(&asked, "none") else {
        panic!("it has its reason");
    };
    assert_eq!(answer.reason.as_deref(), Some("Neither is measured."));

    // Neither is a choice nobody offered, or a question nobody asked.
    assert_eq!(workflows.answer(&asked, "third"), None);
    assert_eq!(workflows.answer(&question("question-9"), "first"), None);
}

#[test]
fn a_reason_goes_only_with_the_choice_it_was_written_for() {
    let mut runs = runs(11);
    runs.questions[0].choices[1].require_reason = true;
    let mut workflows = loaded();
    receive(&mut workflows, runs);
    let asked = question(ASKED);
    assert_eq!(workflows.answer(&asked, "none"), None);
    workflows.write_reason(&asked, "Neither is measured.".into());

    let Some(Command::Answer(answer)) = workflows.answer(&asked, "first") else {
        panic!("it needs no reason");
    };
    assert_eq!((answer.choice.as_str(), answer.reason), ("first", None));

    // Another that needs one is not sent with it unseen.
    assert_eq!(workflows.answer(&asked, "second"), None);
    let draft = workflows.draft(&asked).unwrap();
    assert_eq!(draft.picked(), Some("second"));
    assert_eq!(draft.reason(), "Neither is measured.");
    let Some(Command::Answer(answer)) = workflows.answer(&asked, "second") else {
        panic!("it has its reason");
    };
    assert_eq!(answer.reason.as_deref(), Some("Neither is measured."));
}

#[test]
fn a_question_comes_with_what_the_steps_it_names_said() {
    let mut workflows = Workflows::default();
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(10));
    workflows.open(Some(id("run-1")));
    let found = |workflows: &Workflows| -> Vec<(String, bool, Option<String>)> {
        let asked = workflows.asked()[0].0;
        let evidence = workflows.evidence(asked).into_iter();
        evidence
            .map(|evidence| {
                let text = match evidence.result {
                    Finding::Unread => None,
                    Finding::Nothing => Some(String::new()),
                    Finding::Text(text) => Some(text.into_owned()),
                };
                (evidence.step.to_owned(), evidence.thread.is_some(), text)
            })
            .collect()
    };
    // The threads can be opened before the steps came.
    let unread = |step: &str| (step.to_owned(), true, None);
    let steps = ["first-answer", "second-answer", "compare"];
    assert_eq!(found(&workflows), steps.map(unread));

    let mut detail = detail(10);
    detail.steps[0].result = Some(json!({"choice": 1}));
    detail.steps[1].said = Some("I would index it.".into());
    detail.steps[2].result = None;
    receive_run(&mut workflows, detail);
    let texts: Vec<_> = found(&workflows).into_iter().map(|found| found.2).collect();
    assert_eq!(
        texts,
        [
            Some("```json\n{\n  \"choice\": 1\n}\n```".into()),
            Some("I would index it.".into()),
            Some(String::new()),
        ]
    );
}

#[test]
fn a_reason_longer_than_the_server_keeps_says_so() {
    let mut workflows = loaded();
    let asked = question(ASKED);
    // Counted as the server does: two units for each of these.
    workflows.write_reason(&asked, "🦀".repeat(REASON_KEPT / 2));
    assert!(!workflows.draft(&asked).unwrap().is_too_long());
    workflows.write_reason(&asked, "🦀".repeat(REASON_KEPT / 2 + 1));
    assert!(workflows.draft(&asked).unwrap().is_too_long());
}

#[test]
fn a_half_written_answer_stays_while_its_question_is_open() {
    let mut workflows = Workflows::default();
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(10));
    workflows.open(Some(id("run-1")));
    let asked = question(ASKED);
    let reason = |workflows: &Workflows| {
        let draft = workflows.draft(&asked);
        draft.map(|draft| draft.reason().to_owned())
    };

    // The question can be answered before the steps came, and they come
    // while the user writes.
    assert_eq!(shown(&workflows), [(ASKED, Stage::Open)]);
    workflows.write_reason(&asked, "Because".into());
    receive_run(&mut workflows, detail(10));
    receive(&mut workflows, runs(11));
    assert_eq!(reason(&workflows).as_deref(), Some("Because"));

    // So it does while the user looks elsewhere, and across a lost
    // connection.
    workflows.open(Some(id("run-2")));
    assert!(shown(&workflows).is_empty());
    lose(&mut workflows);
    assert!(!workflows.can_decide());
    workflows.open(Some(id("run-1")));
    assert_eq!(shown(&workflows), [(ASKED, Stage::Open)]);
    connect(&mut workflows, "home");
    assert!(!workflows.can_decide(), "what is on screen can be old");
    receive(&mut workflows, runs(12));
    assert!(workflows.can_decide());
    assert_eq!(reason(&workflows).as_deref(), Some("Because"));

    // It is of no use once the question is gone, or on another server.
    receive(&mut workflows, decided_runs(13));
    assert_eq!(reason(&workflows), None);
    workflows.write_reason(&asked, "Too late".into());
    assert_eq!(reason(&workflows), None);
    let mut workflows = loaded();
    workflows.write_reason(&asked, "Because".into());
    lose(&mut workflows);
    connect(&mut workflows, "home-reinstalled");
    receive(&mut workflows, runs(1));
    assert_eq!(reason(&workflows), None);
}

#[test]
fn an_answer_is_sent_once_and_its_decision_stays_on_screen() {
    let mut workflows = loaded();
    let asked = question(ASKED);
    assert_eq!(workflows.answer(&asked, "none"), None);
    workflows.write_reason(&asked, "Neither is measured.".into());
    let sent = send(&mut workflows, "none");
    let Stage::Sent(Command::Answer(answer)) = stage(&workflows) else {
        panic!("the server has not answered");
    };
    assert_eq!(answer.reason.as_deref(), Some("Neither is measured."));
    let again = workflows.answer(&asked, "second").unwrap();
    assert!(workflows.begin(again).is_none());

    finish(&mut workflows, sent, Ok(Done::Decided(decision())));
    let own = Stage::Decided {
        decision: &decision(),
        own: true,
    };
    assert_eq!(stage(&workflows), own);
    assert_eq!(workflows.draft(&asked), None);
    receive(&mut workflows, decided_runs(11));
    receive_run(&mut workflows, decided_detail(11));
    assert_eq!(stage(&workflows), own);

    // Coming back to the run later, its steps say it.
    workflows.open(None);
    workflows.open(Some(id("run-1")));
    assert!(shown(&workflows).is_empty());
}

#[test]
fn of_two_clients_the_second_sees_what_the_first_decided() {
    let theirs = Stage::Decided {
        decision: &decision(),
        own: false,
    };

    // The other client's answer lands while this one's is on its way.
    let mut workflows = loaded();
    let sent = send(&mut workflows, "first");
    receive(&mut workflows, decided_runs(11));
    receive_run(&mut workflows, decided_detail(11));
    assert!(matches!(stage(&workflows), Stage::Sent(_)));
    finish(&mut workflows, sent, Err(already_decided()));
    assert_eq!(stage(&workflows), theirs);
    let failed = workflows.failed_answer(&question(ASKED)).unwrap();
    assert_eq!(failed.failure(), Some(&already_decided()));
    assert!(workflows.failures().is_empty(), "its question tells of it");

    // The refusal is first to say so.
    let mut workflows = loaded();
    let sent = send(&mut workflows, "first");
    finish(&mut workflows, sent, Err(already_decided()));
    assert_eq!(stage(&workflows), theirs);

    // This one has not answered at all.
    let mut workflows = loaded();
    workflows.write_reason(&question(ASKED), "Because".into());
    receive(&mut workflows, decided_runs(11));
    assert_eq!(stage(&workflows), Stage::Closed);
    receive_run(&mut workflows, decided_detail(11));
    assert_eq!(stage(&workflows), theirs);

    // Told on screen, it is not told again.
    let mut workflows = loaded();
    let sent = send(&mut workflows, "first");
    finish(&mut workflows, sent, Err(already_decided()));
    workflows.open(None);
    assert!(workflows.commands().is_empty());
}

#[test]
fn a_question_asked_again_takes_the_place_of_the_one_before() {
    let mut workflows = loaded();
    let sent = send(&mut workflows, "first");
    let stale = Failure::Refused(refusal(WorkflowErrorReason::Stale));
    finish(&mut workflows, sent, Err(stale.clone()));
    assert_eq!(stage(&workflows), Stage::Closed);
    assert_eq!(
        workflows.failed_answer(&question(ASKED)).unwrap().failure(),
        Some(&stale)
    );

    let mut again = runs(11);
    again.questions[0].question_id = question("question-2");
    receive(&mut workflows, again);
    assert_eq!(shown(&workflows), [("question-2", Stage::Open)]);
    // The answer went to neither, which the run says now.
    let failures = workflows.failures();
    assert_eq!(failures.len(), 1);
    assert_eq!(failures[0].failure(), Some(&stale));
}

#[test]
fn an_answer_that_failed_leaves_the_question_to_be_answered_again() {
    let mut workflows = loaded();
    let asked = question(ASKED);
    workflows.write_reason(&asked, "Because".into());
    let sent = send(&mut workflows, "first");
    lose(&mut workflows);
    finish(&mut workflows, sent, Err(Failure::Unanswered));
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(10));
    assert_eq!(stage(&workflows), Stage::Open);
    assert_eq!(
        workflows.failed_answer(&asked).unwrap().failure(),
        Some(&Failure::Unanswered)
    );
    assert_eq!(workflows.draft(&asked).unwrap().reason(), "Because");
    let again = send(&mut workflows, "first");
    assert!(workflows.failed_answer(&asked).is_none());
    finish(&mut workflows, again, Ok(Done::Decided(decision())));

    // The server took one it could not say so for.
    let mut workflows = loaded();
    send(&mut workflows, "second");
    lose(&mut workflows);
    connect(&mut workflows, "home");
    receive(&mut workflows, decided_runs(11));
    receive_run(&mut workflows, decided_detail(11));
    assert!(matches!(stage(&workflows), Stage::Decided { .. }));
}

#[test]
fn ending_a_run_is_bound_to_the_question_it_was_decided_on() {
    let mut workflows = loaded();
    let run = id("run-1");
    let Some(Command::Cancel(cancel)) = workflows.cancel(&run) else {
        panic!("the run has not ended");
    };
    assert_eq!(cancel.run_id, run);
    assert_eq!(cancel.question.unwrap().question_id, question(ASKED));

    // Someone answered meanwhile. The run goes on, which the refusal of the
    // cancel says beside the answer.
    let sent = workflows.begin(workflows.cancel(&run).unwrap()).unwrap();
    assert!(matches!(stage(&workflows), Stage::Sent(Command::Cancel(_))));
    finish(&mut workflows, sent, Err(already_decided()));
    assert!(matches!(
        stage(&workflows),
        Stage::Decided { own: false, .. }
    ));
    assert_eq!(workflows.failed_answer(&question(ASKED)), None);
    assert_eq!(workflows.failures().len(), 1);

    // Without a question it ends whatever the run is at, also of one that is
    // not open.
    let Some(Command::Cancel(cancel)) = workflows.cancel(&id("run-2")) else {
        panic!("the run has not ended");
    };
    assert_eq!((cancel.run_id, cancel.question), (id("run-2"), None));
    assert_eq!(workflows.cancel(&id("run-4")), None);
}

#[test]
fn a_run_that_ends_takes_its_question_along() {
    let mut workflows = loaded();
    let cancel = workflows.cancel(&id("run-1")).unwrap();
    let sent = workflows.begin(cancel).unwrap();
    finish(&mut workflows, sent, Ok(Done::Cancelled));
    assert_eq!(stage(&workflows), Stage::Closed);
    let mut ended = decided_runs(11);
    let run = ended.runs.iter_mut().find(|run| run.run_id == id("run-1"));
    run.unwrap().status = WorkflowRunStatus::Cancelled;
    receive(&mut workflows, ended);
    assert_eq!(stage(&workflows), Stage::RunEnded);
}

#[test]
fn only_a_paused_run_whose_workflow_is_there_goes_on() {
    let mut workflows = loaded();
    let waits = workflows.resume(&id("run-1"));
    assert_eq!(waits, None, "it waits for an answer");
    let run = id("run-3");
    let resume = Command::Resume(WorkflowRunRef {
        run_id: run.clone(),
    });
    assert_eq!(workflows.resume(&run), Some(resume));
    let mut retired = runs(11);
    let listed = retired.runs.iter_mut().find(|listed| listed.run_id == run);
    listed.unwrap().retired = true;
    receive(&mut workflows, retired);
    assert_eq!(workflows.resume(&run), None);
}

#[test]
fn what_a_cancel_stops_and_a_resume_starts_again_is_known_only_from_a_fresh_read() {
    let mut workflows = loaded();
    workflows.open(Some(id("run-2")));
    let open = workflows.open_run().unwrap();
    assert_eq!((open.working_agents(), open.steps_to_rerun()), (None, None));

    let mut running = workflow_run(now());
    running.run = workflow_runs(now()).runs.remove(0);
    running.steps[0].status = WorkflowStepStatus::Running;
    running.steps[1].status = WorkflowStepStatus::Queued;
    running.steps[2].status = WorkflowStepStatus::Failed;
    // A question is at work too, but no agent.
    running.steps[3].status = WorkflowStepStatus::Running;
    receive_run(&mut workflows, running);
    let names = |steps: Option<Vec<&WorkflowStep>>| -> Vec<String> {
        let steps = steps.unwrap().into_iter();
        steps.map(|step| step.name.clone()).collect()
    };
    let open = workflows.open_run().unwrap();
    assert_eq!(names(open.working_agents()), ["first-answer"]);
    assert_eq!(names(open.steps_to_rerun()), ["compare"]);

    lose(&mut workflows);
    assert_eq!(workflows.open_run().unwrap().working_agents(), None);
}
