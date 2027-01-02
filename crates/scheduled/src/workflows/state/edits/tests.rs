use serde_json::json;
use tern_core::RpcError;
use tern_core::server_events::WorkflowEvent;
use tern_protocol::workflow::{WorkflowErrorReason, WorkflowRunsSnapshot};

use super::super::tests::{detail, finish, id, loaded, receive, receive_run, refusal, runs};
use super::*;
use crate::testing::keep_definitions;
use crate::workflows::state::CommandId;
use crate::workflows::{Done, Failure};

/// [`loaded`], on a server that can edit runs or on an older one.
fn server(edits: bool) -> Workflows {
    let mut workflows = loaded();
    keep_definitions(&mut workflows, edits);
    receive(&mut workflows, runs(10));
    workflows
}

/// The runs as they are once a person changed one that had ended.
fn changed(revision: u64, change: impl FnOnce(&mut Vec<WorkflowRun>)) -> WorkflowRunsSnapshot {
    let mut runs = runs(revision);
    runs.history_revision = revision;
    change(&mut runs.runs);
    runs
}

fn delete(workflows: &mut Workflows, run: &str) -> CommandId {
    let command = workflows.delete(&id(run)).unwrap();
    workflows.begin(command).unwrap()
}

#[test]
fn an_older_server_is_asked_for_none_of_it() {
    let workflows = server(false);
    assert!(!workflows.edits_runs());
    assert_eq!(workflows.pin(&id("run-2"), true), None);
    assert_eq!(workflows.rename(&id("run-2"), "Another"), None);
    assert_eq!(workflows.delete(&id("run-4")), None);
}

#[test]
fn only_a_run_that_ended_can_be_deleted_and_only_a_change_is_sent() {
    let mut workflows = server(true);
    let mut later = runs(11);
    let named = later.runs.iter_mut().find(|run| run.run_id == id("run-2"));
    let named = named.unwrap();
    named.started_title = Some(std::mem::replace(&mut named.title, "The queue".into()));
    named.pinned_at = Some("2026-12-23T08:00:00Z".into());
    receive(&mut workflows, later);

    for run in ["run-1", "run-2", "run-3", "a run that is gone"] {
        assert_eq!(workflows.delete(&id(run)), None, "{run}");
    }
    assert!(workflows.delete(&id("run-4")).is_some());
    let pins = |run: &str, pinned| workflows.pin(&id(run), pinned).is_some();
    assert_eq!((pins("run-2", true), pins("run-2", false)), (false, true));
    assert_eq!((pins("run-4", true), pins("run-4", false)), (true, false));
    let renamed = |run: &str, title| match workflows.rename(&id(run), title) {
        Some(Command::Rename(input)) => Some(input.title),
        _ => None,
    };
    assert_eq!(renamed("run-2", " The queue "), None);
    assert_eq!(renamed("run-2", " Queues "), Some("Queues".into()));
    assert_eq!(renamed("run-2", "  "), Some(String::new()));
    assert_eq!(
        renamed("run-4", ""),
        None,
        "it has the title it started with"
    );
}

#[test]
fn a_deleted_run_takes_what_was_asked_of_it_along_and_does_not_come_back() {
    let mut workflows = server(true);
    let pin = workflows.pin(&id("run-4"), true).unwrap();
    let pin = workflows.begin(pin).unwrap();
    finish(&mut workflows, pin, Err(Failure::Offline));
    let sent = delete(&mut workflows, "run-4");
    let gone = changed(12, |runs| runs.retain(|run| run.run_id != id("run-4")));
    receive(&mut workflows, gone.clone());
    let done = finish(&mut workflows, sent, Ok(Done::Deleted));
    assert_eq!(done, Some(Done::Deleted));
    assert!(workflows.commands().is_empty());

    // What the server read before that can still come, and the next connection
    // starts with what it has now.
    receive(&mut workflows, runs(11));
    assert!(workflows.listed(&id("run-4")).is_none());
    super::super::tests::lose(&mut workflows);
    assert!(workflows.listed(&id("run-4")).is_none());
    keep_definitions(&mut workflows, true);
    receive(&mut workflows, gone);
    assert!(workflows.listed(&id("run-4")).is_none());
}

#[test]
fn the_open_run_is_asked_for_again_once_it_may_be_gone() {
    let open = |workflows: &mut Workflows| {
        workflows.open(Some(id("run-4")));
        let mut ended = detail(10);
        ended.run = workflows.run(&id("run-4")).unwrap().clone();
        receive_run(workflows, ended);
    };
    let without = |run: &'static str| {
        move |runs: &mut Vec<WorkflowRun>| runs.retain(|held| held.run_id != id(run))
    };
    let mut workflows = server(true);
    open(&mut workflows);
    receive(&mut workflows, changed(11, without("run-5")));
    assert_eq!(workflows.take_recheck(), None, "it is still there");
    receive(&mut workflows, changed(12, without("run-4")));
    assert_eq!(workflows.take_recheck(), Some(id("run-4")));
    assert_eq!(workflows.take_recheck(), None, "once is enough");

    let error = json!(refusal(WorkflowErrorReason::NotFound));
    let error = RpcError::Failed(error);
    workflows.receive(WorkflowEvent::RunFailed(id("run-4"), error));
    let open_run = workflows.open_run().unwrap();
    assert!(open_run.failure().unwrap().is_not_found());
    assert_eq!(open_run.detail(), None);
    assert!(workflows.listed(&id("run-4")).is_none());

    // Whoever deletes it themselves hears it from the answer.
    let mut workflows = server(true);
    open(&mut workflows);
    delete(&mut workflows, "run-4");
    receive(&mut workflows, changed(12, without("run-4")));
    assert_eq!(workflows.take_recheck(), None);
}
