use jiff::Timestamp;
use serde_json::json;
use tern_core::RpcError;
use tern_protocol::ids::ProjectId;
use tern_protocol::workflow::{
    WorkflowAnswerInput, WorkflowCancelInput, WorkflowDecision, WorkflowDecisionOutcome,
    WorkflowErrorReason, WorkflowQuestionRef, WorkflowRequestError, WorkflowRunRef,
    WorkflowRunStatus, WorkflowStartInput, WorkflowStartResult, WorkflowWithdrawInput,
    WorkflowWorktree, WorkflowWorktreeState,
};

use super::*;
use crate::testing::{workflow_run, workflow_runs};
use crate::workflows::State;

pub(super) fn now() -> Timestamp {
    "2026-12-23T09:00:00Z".parse().unwrap()
}

pub(super) fn id(run: &str) -> WorkflowRunId {
    WorkflowRunId(run.into())
}

pub(super) fn question(question: &str) -> WorkflowQuestionId {
    WorkflowQuestionId(question.into())
}

pub(super) fn runs(revision: u64) -> WorkflowRunsSnapshot {
    WorkflowRunsSnapshot {
        revision,
        ..workflow_runs(now())
    }
}

pub(super) fn detail(revision: u64) -> WorkflowRunDetail {
    WorkflowRunDetail {
        revision,
        ..workflow_run(now())
    }
}

fn config(environment: &str, workflows: bool) -> ServerConfig {
    serde_json::from_value(json!({
        "providers": [],
        "environment": {
            "environmentId": environment,
            "capabilities": {"workflows": workflows},
        },
    }))
    .unwrap()
}

pub(super) fn connect(workflows: &mut Workflows, environment: &str) {
    workflows.status(&ConnectionStatus::Connecting);
    workflows.status(&ConnectionStatus::Connected);
    workflows.config(&config(environment, true));
}

pub(super) fn lose(workflows: &mut Workflows) {
    workflows.status(&ConnectionStatus::Disconnected("the network went".into()));
}

pub(super) fn receive(workflows: &mut Workflows, runs: WorkflowRunsSnapshot) {
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
}

pub(super) fn receive_run(workflows: &mut Workflows, detail: WorkflowRunDetail) {
    workflows.receive(WorkflowEvent::Run(Box::new(detail)));
}

/// A server whose runs came, with `run-1` on screen.
pub(super) fn loaded() -> Workflows {
    let mut workflows = Workflows::default();
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(10));
    workflows.open(Some(id("run-1")));
    receive_run(&mut workflows, detail(10));
    workflows
}

fn listed(workflows: &Workflows, filter: Filter) -> Vec<&str> {
    let listed = workflows.list(filter);
    listed.iter().map(|row| row.run.run_id.as_str()).collect()
}

fn asked(workflows: &Workflows) -> Vec<&str> {
    let questions = workflows.questions();
    questions
        .map(|question| question.question_id.as_str())
        .collect()
}

fn answer(choice: &str) -> Command {
    Command::Answer(WorkflowAnswerInput {
        run_id: id("run-1"),
        name: "decide".into(),
        question_id: question("question-1"),
        choice: choice.into(),
        reason: None,
    })
}

fn cancel(run: &str, asked: Option<&str>) -> Command {
    Command::Cancel(WorkflowCancelInput {
        run_id: id(run),
        question: asked.map(|asked| WorkflowQuestionRef {
            name: "decide".into(),
            question_id: question(asked),
        }),
    })
}

pub(super) fn decision() -> WorkflowDecision {
    WorkflowDecision {
        outcome: WorkflowDecisionOutcome::Answered,
        choice: Some("second".into()),
        reason: None,
        by: Some("Another Mac".into()),
        automatic: false,
        at: "2026-12-23T08:59:00Z".into(),
    }
}

pub(super) fn refusal(reason: WorkflowErrorReason) -> WorkflowRequestError {
    WorkflowRequestError {
        message: "The server says why.".into(),
        reason,
        decision: None,
    }
}

pub(super) fn finish(
    workflows: &mut Workflows,
    command: CommandId,
    result: Result<Done, Failure>,
) -> Option<Done> {
    workflows.finish(Answer { command, result })
}

#[test]
fn the_first_runs_end_the_loading() {
    let mut workflows = Workflows::default();
    assert_eq!(*workflows.standing(), Standing::Loading);
    connect(&mut workflows, "home");
    assert_eq!(*workflows.standing(), Standing::Loading);
    assert!(!workflows.is_stale(), "nothing came before");
    assert!(workflows.list(Filter::All).is_empty());

    receive(&mut workflows, runs(10));
    assert_eq!(*workflows.standing(), Standing::Loaded);
    assert!(!workflows.is_stale());
    assert_eq!(workflows.templates().len(), 3);
    assert_eq!(asked(&workflows), ["question-1"]);
    assert!(workflows.open_run().is_none());
}

#[test]
fn lists_put_what_needs_a_person_first_and_the_last_change_first() {
    let mut workflows = loaded();
    assert_eq!(listed(&workflows, Filter::NeedsYou), ["run-1", "run-3"]);
    assert_eq!(listed(&workflows, Filter::Running), ["run-2"]);
    assert_eq!(
        listed(&workflows, Filter::All),
        ["run-1", "run-3", "run-2", "run-4", "run-5"]
    );
    assert_eq!(workflows.list(Filter::NeedsYou)[0].questions.len(), 1);

    // A status this version of tern does not know ends the run all the same.
    let mut later = runs(11);
    let run = later.runs.iter_mut().find(|run| run.run_id == id("run-2"));
    let run = run.unwrap();
    run.status = WorkflowRunStatus::Unknown;
    run.ended_at = Some(run.updated_at.clone());
    receive(&mut workflows, later);
    assert!(listed(&workflows, Filter::Running).is_empty());
}

#[test]
fn a_list_opens_with_what_matters_most_or_with_what_holds_the_open_run() {
    let mut workflows = loaded();
    workflows.open(None);
    assert_eq!(workflows.opening_filter(), Filter::NeedsYou);
    for (run, filter) in [
        ("run-1", Filter::NeedsYou),
        ("run-2", Filter::Running),
        ("run-4", Filter::All),
        ("a run that ended long ago", Filter::All),
    ] {
        workflows.open(Some(id(run)));
        assert_eq!(workflows.opening_filter(), filter, "{run}");
    }

    workflows.open(None);
    let mut later = runs(11);
    later.runs.retain(|run| run.run_id != id("run-3"));
    later.questions.clear();
    receive(&mut workflows, later.clone());
    assert_eq!(workflows.opening_filter(), Filter::Running);
    later.revision = 12;
    later.runs.retain(has_ended);
    receive(&mut workflows, later);
    assert_eq!(workflows.opening_filter(), Filter::All);
}

#[test]
fn a_run_is_said_to_need_a_person_only_while_it_does() {
    let mut workflows = loaded();
    let state = |workflows: &Workflows, run: &str| workflows.listed(&id(run)).unwrap().state();
    for (run, expected) in [
        ("run-1", State::NeedsYou),
        ("run-2", State::Working),
        ("run-3", State::Paused),
        ("run-4", State::Completed),
        ("run-5", State::Cancelled),
    ] {
        assert_eq!(state(&workflows, run), expected, "{run}");
    }

    // The answer was taken, and the runs still say what the run waited on.
    let id = workflows.begin(answer("first")).unwrap();
    finish(&mut workflows, id, Ok(Done::Decided(decision())));
    assert_eq!(state(&workflows, "run-1"), State::Working);
}

#[test]
fn a_step_stays_picked_until_another_run_is_opened() {
    let mut workflows = Workflows::default();
    let picked = |workflows: &Workflows| {
        let open = workflows.open_run().unwrap();
        open.step().map(str::to_owned)
    };
    // The run is opened from its step's thread before the server is heard.
    workflows.open(Some(id("run-1")));
    workflows.pick_step(Some("compare".into()));
    connect(&mut workflows, "home");
    receive_run(&mut workflows, detail(10));
    receive_run(&mut workflows, detail(11));
    assert_eq!(picked(&workflows).as_deref(), Some("compare"));
    workflows.open(Some(id("run-1")));
    connect(&mut workflows, "another");
    assert_eq!(picked(&workflows).as_deref(), Some("compare"));

    workflows.open(Some(id("run-2")));
    assert_eq!(picked(&workflows), None);
}

#[test]
fn a_lost_connection_leaves_everything_stale_until_the_next_brings_it_again() {
    let mut workflows = loaded();
    lose(&mut workflows);
    assert_eq!(*workflows.standing(), Standing::Disconnected);
    assert!(workflows.is_stale());
    assert!(workflows.open_run().unwrap().is_stale());
    assert_eq!(listed(&workflows, Filter::All).len(), 5);

    // Trying again is still being without a connection.
    workflows.status(&ConnectionStatus::Connecting);
    assert_eq!(*workflows.standing(), Standing::Disconnected);
    workflows.status(&ConnectionStatus::Connected);
    workflows.config(&config("home", true));
    assert_eq!(*workflows.standing(), Standing::Loading);
    assert!(workflows.is_stale());

    // Nothing changed meanwhile, so the same revision comes again.
    receive(&mut workflows, runs(10));
    assert_eq!(*workflows.standing(), Standing::Loaded);
    assert!(!workflows.is_stale());
    assert!(workflows.open_run().unwrap().is_stale());
    receive_run(&mut workflows, detail(10));
    assert!(!workflows.open_run().unwrap().is_stale());

    // A connection that moves elsewhere goes without saying it was lost.
    workflows.status(&ConnectionStatus::Connecting);
    assert_eq!(*workflows.standing(), Standing::Loading);
    assert!(workflows.is_stale());
    assert!(workflows.open_run().unwrap().is_stale());
}

#[test]
fn an_ended_run_still_changes_with_the_worktrees_it_left() {
    let mut workflows = loaded();
    let mut ended = detail(11);
    ended.run.status = WorkflowRunStatus::Completed;
    ended.worktrees = vec![WorkflowWorktree {
        key: "first".into(),
        state: WorkflowWorktreeState::Kept,
        project_id: ProjectId("project-1".into()),
        path: "/worktrees/sample".into(),
        branch: "tern/first".into(),
        base_ref: "main".into(),
        base_commit: "0123456".into(),
        steps: vec!["first-answer".into()],
    }];
    receive_run(&mut workflows, ended.clone());
    lose(&mut workflows);
    assert!(workflows.open_run().unwrap().is_stale());

    // Another client removed it meanwhile.
    connect(&mut workflows, "home");
    ended.revision = 12;
    ended.worktrees[0].state = WorkflowWorktreeState::Removed;
    receive_run(&mut workflows, ended.clone());
    let open = workflows.open_run().unwrap();
    assert!(!open.is_stale());
    assert_eq!(open.detail(), Some(&ended));
}

#[test]
fn an_older_read_changes_nothing_and_the_same_one_again_neither() {
    let mut workflows = loaded();
    let mut older = runs(9);
    older.runs.clear();
    older.questions.clear();
    receive(&mut workflows, older);
    assert_eq!(listed(&workflows, Filter::All).len(), 5);
    assert_eq!(asked(&workflows), ["question-1"]);

    let mut older = detail(9);
    older.steps.clear();
    receive_run(&mut workflows, older);
    assert_eq!(*workflows.open_run().unwrap().detail().unwrap(), detail(10));

    receive(&mut workflows, runs(10));
    receive(&mut workflows, runs(10));
    receive_run(&mut workflows, detail(10));
    assert_eq!(listed(&workflows, Filter::All).len(), 5);
    assert_eq!(asked(&workflows), ["question-1"]);

    // Also from the next connection, which then has not brought them yet.
    lose(&mut workflows);
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(9));
    assert!(workflows.is_stale());
}

#[test]
fn a_later_read_of_the_open_run_counts_over_the_runs() {
    let mut workflows = loaded();
    let mut decided = detail(12);
    decided.run.status = WorkflowRunStatus::Running;
    let ask = decided.steps.last_mut().unwrap();
    ask.status = WorkflowStepStatus::Completed;
    receive_run(&mut workflows, decided);
    assert!(asked(&workflows).is_empty());
    assert_eq!(listed(&workflows, Filter::NeedsYou), ["run-3"]);
    assert_eq!(listed(&workflows, Filter::Running), ["run-2", "run-1"]);
    assert_eq!(
        workflows.run(&id("run-1")).unwrap().status,
        WorkflowRunStatus::Running
    );

    // The runs, read after it, count again.
    receive(&mut workflows, runs(13));
    assert_eq!(asked(&workflows), ["question-1"]);
    assert_eq!(
        workflows.run(&id("run-1")).unwrap().status,
        WorkflowRunStatus::Waiting
    );
}

#[test]
fn each_server_keeps_its_own_and_only_the_run_on_screen_is_let_go() {
    let mut home = loaded();
    let mut away = Workflows::default();
    connect(&mut away, "away");
    receive(&mut away, runs(3));

    // The user goes to the other server while `run-1` is on its way.
    home.open(None);
    receive_run(&mut home, detail(11));
    assert!(home.open_run().is_none());
    assert!(away.open_run().is_none());

    // The runs of the server left go on coming.
    let mut later = runs(12);
    later.questions.clear();
    receive(&mut home, later);
    assert!(asked(&home).is_empty());
    assert_eq!(asked(&away), ["question-1"]);

    // Back again, no run is open until the user opens one, which loads anew.
    assert!(home.open_run().is_none());
    home.open(Some(id("run-2")));
    receive_run(&mut home, detail(12));
    let open = home.open_run().unwrap();
    assert_eq!(*open.id(), id("run-2"));
    assert!(open.detail().is_none(), "run-1 was left");
}

#[test]
fn a_server_without_workflows_has_none_to_show() {
    let mut workflows = loaded();
    lose(&mut workflows);
    workflows.status(&ConnectionStatus::Connected);
    workflows.config(&config("home", false));
    assert_eq!(*workflows.standing(), Standing::Unsupported);
    assert!(!workflows.is_stale());
    assert!(workflows.list(Filter::All).is_empty());

    // As one from before environments, which says nothing of itself.
    let mut older = Workflows::default();
    older.status(&ConnectionStatus::Connected);
    older.config(&serde_json::from_value(json!({"providers": []})).unwrap());
    assert_eq!(*older.standing(), Standing::Unsupported);
}

#[test]
fn another_server_at_the_same_address_starts_over() {
    let mut workflows = loaded();
    workflows.begin(answer("first")).unwrap();
    lose(&mut workflows);
    connect(&mut workflows, "home-reinstalled");
    assert!(workflows.list(Filter::All).is_empty());
    assert!(workflows.commands().is_empty());
    assert!(workflows.open_run().unwrap().detail().is_none());

    // Its revisions start over too.
    receive(&mut workflows, runs(1));
    assert_eq!(*workflows.standing(), Standing::Loaded);
    let gone = serde_json::to_value(refusal(WorkflowErrorReason::NotFound)).unwrap();
    workflows.receive(WorkflowEvent::RunFailed(
        id("run-1"),
        RpcError::Failed(gone),
    ));
    assert_eq!(
        workflows.open_run().unwrap().failure(),
        Some(&Failure::Refused(refusal(WorkflowErrorReason::NotFound)))
    );
}

#[test]
fn runs_that_fail_to_come_say_why_and_can_be_asked_for_again() {
    let mut workflows = loaded();
    assert!(!workflows.reload(), "nothing failed");
    workflows.receive(WorkflowEvent::RunsFailed(RpcError::Decode(
        "a missing field".into(),
    )));
    assert!(matches!(
        workflows.standing(),
        Standing::Failed(Failure::Failed(why)) if why.contains("a missing field")
    ));
    assert!(workflows.is_stale());
    assert_eq!(listed(&workflows, Filter::All).len(), 5);
    assert!(!workflows.open_run().unwrap().is_stale());

    assert!(workflows.reload());
    assert_eq!(*workflows.standing(), Standing::Loading);
    receive(&mut workflows, runs(10));
    assert_eq!(*workflows.standing(), Standing::Loaded);

    workflows.receive(WorkflowEvent::RunFailed(id("run-2"), RpcError::Interrupted));
    assert!(workflows.open_run().unwrap().failure().is_none(), "not it");
    workflows.receive(WorkflowEvent::RunFailed(id("run-1"), RpcError::Interrupted));
    let open = workflows.open_run().unwrap();
    assert!(open.is_stale() && open.failure().is_some());
    workflows.open(Some(id("run-1")));
    let open = workflows.open_run().unwrap();
    assert!(open.detail().is_some() && open.failure().is_none());
}

#[test]
fn a_decision_is_on_its_way_once_and_then_its_question_is_gone() {
    let mut workflows = loaded();
    let sent = workflows.begin(answer("first")).unwrap();
    assert!(workflows.is_deciding(&question("question-1")));
    assert_eq!(asked(&workflows), ["question-1"], "not decided yet");
    assert!(workflows.begin(answer("second")).is_none());
    assert!(
        workflows
            .begin(Command::Withdraw(WorkflowWithdrawInput {
                run_id: id("run-1"),
                name: "decide".into(),
                question_id: question("question-1"),
                reason: None,
            }))
            .is_none()
    );
    assert!(
        workflows
            .begin(cancel("run-1", Some("question-1")))
            .is_none()
    );
    // Not what the question is about: the user can end the run meanwhile.
    assert!(workflows.begin(cancel("run-1", None)).is_some());
    assert_eq!(workflows.commands_on(&id("run-1")).count(), 2);
    workflows.dismiss(sent);
    assert_eq!(workflows.commands().len(), 2, "still on its way");

    let done = Done::Decided(decision());
    assert_eq!(
        finish(&mut workflows, sent, Ok(done.clone())),
        Some(done.clone())
    );
    assert!(!workflows.is_deciding(&question("question-1")));
    assert_eq!(workflows.commands().len(), 1);
    assert!(asked(&workflows).is_empty());
    // Runs read before the decision can still come after its answer.
    receive(&mut workflows, runs(11));
    assert!(asked(&workflows).is_empty());
    assert_eq!(
        finish(&mut workflows, sent, Ok(done)),
        None,
        "taken in once"
    );
}

#[test]
fn a_cancelled_run_asks_nothing_more() {
    let mut workflows = loaded();
    let sent = workflows.begin(cancel("run-1", None)).unwrap();
    assert_eq!(asked(&workflows), ["question-1"]);
    finish(&mut workflows, sent, Ok(Done::Cancelled));
    assert!(asked(&workflows).is_empty());
}

#[test]
fn a_failed_command_stays_until_it_is_sent_again_or_put_away() {
    let mut workflows = loaded();
    let resume = Command::Resume(WorkflowRunRef {
        run_id: id("run-3"),
    });
    let sent = workflows.begin(resume.clone()).unwrap();
    let off = Failure::Refused(refusal(WorkflowErrorReason::Off));
    assert_eq!(finish(&mut workflows, sent, Err(off.clone())), None);

    // Neither what the server sends nor a new connection takes it away.
    receive(&mut workflows, runs(11));
    lose(&mut workflows);
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(12));
    let failed = &workflows.commands()[0];
    assert_eq!((failed.id(), failed.command()), (sent, &resume));
    assert_eq!(failed.failure(), Some(&off));

    let again = workflows.begin(resume).unwrap();
    assert_eq!(workflows.commands().len(), 1);
    assert_eq!(workflows.commands()[0].failure(), None);
    assert_eq!(
        finish(&mut workflows, again, Ok(Done::Resumed(false))),
        Some(Done::Resumed(false))
    );
    assert!(workflows.commands().is_empty());
}

#[test]
fn a_start_answers_the_one_that_asked_and_leaves_nothing_behind() {
    let start = || {
        Command::Start(WorkflowStartInput {
            workflow: "second-opinion".into(),
            version: 1,
            input: serde_json::Map::new(),
            idempotency_key: "start-1".into(),
            title: None,
        })
    };
    let answered = |workflows: &mut Workflows, result: Result<Done, Failure>| {
        let command = workflows.begin(start()).unwrap();
        assert!(workflows.begin(start()).is_none(), "one is on its way");
        workflows.finish_asked(Answer { command, result })
    };
    let mut workflows = loaded();
    assert_eq!(
        answered(&mut workflows, Err(Failure::Offline)),
        Err(Failure::Offline)
    );
    assert!(workflows.commands().is_empty());

    let started = WorkflowStartResult {
        run_id: id("run-6"),
        started: true,
    };
    let done = Done::Started(started);
    assert_eq!(answered(&mut workflows, Ok(done.clone())), Ok(done.clone()));
    assert!(workflows.commands().is_empty());

    // The run it made is on a server that is not there any more.
    let command = workflows.begin(start()).unwrap();
    connect(&mut workflows, "home-reinstalled");
    let result = Ok(done);
    assert_eq!(
        workflows.finish_asked(Answer { command, result }),
        Err(Failure::Unanswered)
    );
}

#[test]
fn a_question_someone_else_decided_is_gone_and_the_refusal_says_how() {
    let mut workflows = loaded();
    let sent = workflows.begin(answer("first")).unwrap();
    let decided = WorkflowRequestError {
        decision: Some(Box::new(decision())),
        ..refusal(WorkflowErrorReason::Decided)
    };
    let error = RpcError::Failed(serde_json::to_value(&decided).unwrap());
    finish(&mut workflows, sent, Err(Failure::undone(&error)));
    assert!(asked(&workflows).is_empty());
    assert_eq!(
        workflows.commands()[0].failure(),
        Some(&Failure::Refused(decided))
    );

    // One the server refused for itself leaves the question open.
    let mut workflows = loaded();
    let sent = workflows.begin(answer("none")).unwrap();
    let invalid = Failure::Refused(refusal(WorkflowErrorReason::Invalid));
    finish(&mut workflows, sent, Err(invalid));
    assert_eq!(asked(&workflows), ["question-1"]);
}

#[test]
fn a_command_the_connection_took_along_does_not_look_done() {
    let mut workflows = loaded();
    let sent = workflows.begin(answer("first")).unwrap();
    lose(&mut workflows);
    assert!(!workflows.is_deciding(&question("question-1")));
    assert_eq!(
        workflows.commands()[0].failure(),
        Some(&Failure::Unanswered)
    );
    assert_eq!(asked(&workflows), ["question-1"]);
    connect(&mut workflows, "home");
    receive(&mut workflows, runs(10));
    assert_eq!(
        workflows.commands()[0].failure(),
        Some(&Failure::Unanswered)
    );

    // An answer that did come is taken in after the loss was.
    let done = Done::Decided(decision());
    assert_eq!(finish(&mut workflows, sent, Ok(done.clone())), Some(done));
    assert!(workflows.commands().is_empty());
    assert!(asked(&workflows).is_empty());
}

#[test]
fn only_an_error_that_leaves_it_open_counts_as_unanswered() {
    for error in [
        RpcError::Interrupted,
        RpcError::Closed("gone".into()),
        RpcError::Decode("odd".into()),
    ] {
        assert_eq!(Failure::undone(&error), Failure::Unanswered);
    }
    let scope = json!({"_tag": "EnvironmentAuthorizationError", "message": "Ask for access."});
    assert!(matches!(
        Failure::undone(&RpcError::Failed(scope)),
        Failure::Failed(why) if why.contains("Ask for access.")
    ));
    assert!(matches!(
        Failure::undone(&RpcError::Defect("Unknown request tag".into())),
        Failure::Failed(_)
    ));
}
