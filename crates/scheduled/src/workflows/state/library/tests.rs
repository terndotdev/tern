use serde_json::json;
use tern_core::RpcError;
use tern_protocol::workflow::WorkflowRequestError;

use super::*;
use crate::testing::{
    browse_workflows, keep_definitions, workflow_definition, workflow_definitions, workflow_library,
};
use crate::workflows::Done;
use crate::workflows::server::Answer;
use crate::workflows::state::tests::now;
use tern_core::server_events::WorkflowEvent;

const DRAFT: &str = "custom/fix-and-review";
const CHANGED: &str = "custom/nightly-check";

fn opened(workflow: &str) -> Workflows {
    let mut workflows = workflow_library(now());
    browse(&mut workflows, Browsing::Open(workflow.into()));
    workflows
}

fn browse(workflows: &mut Workflows, browsing: Browsing) {
    browse_workflows(workflows, browsing, now());
}

fn open(workflows: &Workflows) -> &OpenEntry {
    workflows.library().unwrap().open().unwrap()
}

fn sample() -> Sample {
    Sample {
        project: ProjectId("project-1".into()),
        models: vec![ModelSelection(
            json!({"instanceId": "codex", "model": "gpt-5"}),
        )],
    }
}

/// What approves the open definition as it is on screen.
fn approval(workflows: &Workflows) -> Option<Command> {
    let hash = open(workflows).detail()?.definition.hash.clone()?;
    workflows.approve(&hash)
}

/// Sends the definitions again after `change`, at the revision after `after`.
fn send(workflows: &mut Workflows, after: u64, change: impl FnOnce(&mut Vec<WorkflowDefinition>)) {
    let mut definitions = workflow_definitions(now());
    definitions.revision += after;
    change(&mut definitions.definitions);
    workflows.receive(WorkflowEvent::Definitions(Box::new(definitions)));
}

fn refused(reason: WorkflowErrorReason) -> Failure {
    Failure::Refused(WorkflowRequestError {
        reason,
        message: "The draft was changed.".into(),
        decision: None,
    })
}

/// Sends `command` and takes in the server's answer.
fn answer(workflows: &mut Workflows, command: Command, result: Result<Done, Failure>) {
    let id = workflows.begin(command).unwrap();
    workflows.finish(Answer {
        command: id,
        result,
    });
}

/// `fix-and-review` once a person approved it.
fn approved() -> Box<WorkflowDefinitionDetail> {
    let mut detail = workflow_definition("fix-and-review", now()).unwrap();
    detail.revision += 1;
    approve(&mut detail.definition);
    Box::new(detail)
}

fn approve(definition: &mut WorkflowDefinition) {
    let last = workflow_definitions(now()).definitions[3].approved.clone();
    definition.status = WorkflowDefinitionStatus::Approved;
    definition.approved = last;
    definition.approved.as_mut().unwrap().hash = definition.hash.clone().unwrap();
}

#[test]
fn there_is_a_library_only_where_the_server_keeps_definitions() {
    let mut workflows = workflow_library(now());
    let names: Vec<_> = workflows.entries().iter().map(Entry::workflow).collect();
    assert_eq!(
        names,
        [
            DRAFT,
            CHANGED,
            "custom/old-report",
            "custom/release-notes",
            "custom/triage",
            "second-opinion",
            "implement-review",
            "compare-implementations"
        ]
    );
    // The server was replaced by an older one.
    keep_definitions(&mut workflows, false);
    assert!(workflows.library().is_none());
    assert!(workflows.approve("sha256:any").is_none());
}

#[test]
fn a_workflow_of_terns_own_is_listed_in_its_latest_version() {
    let mut runs = crate::testing::workflow_runs(now());
    let mut older = runs.workflows[0].clone();
    runs.workflows[0].version = 2;
    older.version = 1;
    runs.workflows.push(older);
    let latest = built_in(Some(&runs));
    assert_eq!(latest.len(), 3);
    assert_eq!(latest[0].version, 2);
}

#[test]
fn a_person_approves_what_they_read() {
    let mut workflows = opened(DRAFT);
    assert!(open(&workflows).content().is_some());
    // Not what was on screen.
    assert!(workflows.approve("sha256:other").is_none());
    let command = approval(&workflows).unwrap();
    let Command::Approve(input) = &command else {
        panic!("{command:?}")
    };
    let read = &open(&workflows).detail().unwrap().definition;
    assert_eq!(Some(&input.hash), read.hash.as_ref());

    answer(&mut workflows, command, Ok(Done::Approved(approved())));
    assert!(!workflows.can_approve());
    let listed = workflows.entry(DRAFT).unwrap();
    // Before the server sends its definitions again.
    assert!(matches!(
        listed,
        Entry::Definition(listed) if listed.status == WorkflowDefinitionStatus::Approved
    ));
}

#[test]
fn another_draft_takes_nothing_from_under_a_person_and_ends_the_approval() {
    let mut workflows = opened(DRAFT);
    browse(&mut workflows, Browsing::PickStep(Some("review".into())));
    let read = open(&workflows).said.clone();
    send(&mut workflows, 1, |definitions| {
        definitions[0].hash = Some("sha256:newer".into())
    });
    assert!(open(&workflows).is_outdated());
    assert_eq!(open(&workflows).said, read);
    assert!(!workflows.can_approve() && approval(&workflows).is_none());
    // It is not read again by itself either.
    assert_eq!(workflows.begin_read(Some(&sample())), None);

    // The user asks for the latest.
    workflows.browse(Browsing::Refresh);
    let (id, _) = workflows.begin_read(None).unwrap();
    let mut latest = workflow_definition("fix-and-review", now()).unwrap();
    latest.revision += 1;
    latest.definition.hash = Some("sha256:newer".into());
    workflows.take_read(Reading {
        id,
        result: Ok(Said::Definition(Box::new(latest))),
    });
    assert!(!open(&workflows).is_outdated());
    assert_eq!(open(&workflows).step(), Some("review"));
    let Some(Command::Approve(input)) = approval(&workflows) else {
        panic!("nothing to approve")
    };
    assert_eq!(input.hash, "sha256:newer");
}

#[test]
fn an_approval_refused_as_stale_asks_for_the_latest() {
    let read = workflow_definition("fix-and-review", now()).unwrap();
    // The file holds something else now, or again what it did.
    for hash in [Some("sha256:by-hand".into()), read.definition.hash.clone()] {
        let mut workflows = opened(DRAFT);
        let command = approval(&workflows).unwrap();
        // The file was edited by hand, which no one told the client.
        let stale = refused(WorkflowErrorReason::Stale);
        answer(&mut workflows, command, Err(stale.clone()));
        let failed = |workflows: &Workflows| {
            let sent = workflows.command_on_definition("fix-and-review");
            sent.and_then(Sent::failure).cloned()
        };
        assert!(open(&workflows).is_outdated());
        assert_eq!(failed(&workflows), Some(stale));

        workflows.browse(Browsing::Refresh);
        let (id, _) = workflows.begin_read(None).unwrap();
        let mut latest = read.clone();
        latest.definition.hash = hash.clone();
        workflows.take_read(Reading {
            id,
            result: Ok(Said::Definition(Box::new(latest))),
        });
        assert_eq!(failed(&workflows), None);
        assert!(workflows.can_approve());
        // The list, from before the edit, says the same as what was read.
        let Some(Entry::Definition(listed)) = workflows.entry(DRAFT) else {
            panic!("it is gone")
        };
        assert_eq!(listed.hash, hash);
    }
}

#[test]
fn a_definition_approved_elsewhere_is_read_again_where_it_is() {
    let mut workflows = opened(DRAFT);
    send(&mut workflows, 1, |definitions| {
        approve(&mut definitions[0])
    });
    assert!(!open(&workflows).is_outdated());
    assert!(open(&workflows).content().is_some());
    let (id, _) = workflows.begin_read(None).unwrap();
    workflows.take_read(Reading {
        id,
        result: Ok(Said::Definition(approved())),
    });
    assert!(!workflows.can_approve());
    assert_eq!(workflows.begin_read(None), None);
}

#[test]
fn the_version_approved_last_can_be_read_beside_its_draft_but_not_approved() {
    let mut workflows = opened(CHANGED);
    let version = |workflows: &Workflows| open(workflows).content().unwrap().template.version;
    assert!(open(&workflows).has_both_sides());
    assert_eq!(version(&workflows), 3);
    assert!(workflows.can_approve());

    browse(&mut workflows, Browsing::Show(Side::Approved));
    assert_eq!(version(&workflows), 2);
    assert!(!workflows.can_approve());

    // Without a file there is only what was approved.
    browse(&mut workflows, Browsing::Open("custom/old-report".into()));
    assert_eq!(open(&workflows).side(), Side::Approved);
    assert!(!open(&workflows).has_both_sides());
    assert!(!workflows.can_approve() && workflows.can_remove());

    // A file no run can follow has nothing to show, and can go.
    browse(&mut workflows, Browsing::Open("custom/triage".into()));
    assert_eq!(open(&workflows).plan(), None);
    assert!(!workflows.can_approve() && workflows.can_remove());
}

#[test]
fn a_workflow_of_terns_own_is_planned_with_a_project_of_the_server() {
    let mut workflows = workflow_library(now());
    workflows.browse(Browsing::Open("compare-implementations".into()));
    assert_eq!(workflows.begin_read(None), None);
    assert!(open(&workflows).needs_project());

    // The server has one now.
    let (id, ask) = workflows.begin_read(Some(&sample())).unwrap();
    assert!(!open(&workflows).needs_project());
    let Ask::Plan(_, asked) = ask else {
        panic!("{ask:?}")
    };
    let asked: Vec<_> = asked.keys().map(String::as_str).collect();
    let required = [
        "project",
        "brief",
        "modelA",
        "modelB",
        "verification",
        "comparisonModel",
    ];
    assert_eq!(asked, required);

    // Its answer comes after the user went on to another.
    browse(&mut workflows, Browsing::Open(DRAFT.into()));
    let shown = open(&workflows).clone();
    workflows.take_read(Reading {
        id,
        result: Err(Failure::Failed("too late".into())),
    });
    assert_eq!(*open(&workflows), shown);
}

#[test]
fn what_was_not_read_is_asked_for_once_the_connection_is_back() {
    let mut workflows = workflow_library(now());
    workflows.browse(Browsing::Open(DRAFT.into()));
    let (id, _) = workflows.begin_read(None).unwrap();
    workflows.status(&ConnectionStatus::Disconnected("the network went".into()));
    workflows.take_read(Reading {
        id,
        result: Err(Failure::Offline),
    });
    assert!(open(&workflows).is_reading());
    assert_eq!(workflows.begin_read(None), None);

    keep_definitions(&mut workflows, true);
    assert_eq!(workflows.begin_read(None), None);
    send(&mut workflows, 0, |_| {});
    let (id, _) = workflows.begin_read(None).unwrap();
    let gone = refused(WorkflowErrorReason::NotFound);
    workflows.take_read(Reading {
        id,
        result: Err(gone.clone()),
    });
    // It is not asked for over and over.
    assert_eq!(open(&workflows).failure(), Some(&gone));
    assert_eq!(workflows.begin_read(None), None);
}

#[test]
fn a_removed_definition_closes_and_an_answer_that_got_lost_is_made_out_later() {
    let mut workflows = opened(CHANGED);
    let command = workflows.remove_definition("nightly-check").unwrap();
    answer(&mut workflows, command, Ok(Done::Removed));
    assert!(workflows.library().unwrap().open().is_none());

    let mut workflows = opened(CHANGED);
    let command = workflows.remove_definition("nightly-check").unwrap();
    answer(&mut workflows, command, Err(Failure::Unanswered));
    assert!(workflows.command_on_definition("nightly-check").is_some());
    // The server had done it after all.
    send(&mut workflows, 1, |definitions| {
        definitions.remove(1);
    });
    assert!(workflows.command_on_definition("nightly-check").is_none());
    assert!(workflows.entry(CHANGED).is_none());

    let mut workflows = opened(DRAFT);
    let command = approval(&workflows).unwrap();
    answer(&mut workflows, command, Err(Failure::Unanswered));
    // It had not, so it still says so.
    send(&mut workflows, 1, |_| {});
    assert!(workflows.command_on_definition("fix-and-review").is_some());
    send(&mut workflows, 2, |definitions| {
        approve(&mut definitions[0])
    });
    assert!(workflows.command_on_definition("fix-and-review").is_none());
}

#[test]
fn what_agents_may_do_is_said_once_for_all_the_steps_it_is_for() {
    let changed = workflow_definition("nightly-check", now()).unwrap();
    let draft = changed.draft.unwrap();
    let said: Vec<_> = permissions(&draft.plan)
        .into_iter()
        .map(|known| (known.mode.unwrap(), known.publishes, known.steps))
        .collect();
    assert_eq!(
        said,
        [
            ("full-access", true, vec!["fix"]),
            ("approval-required", false, vec!["review"]),
            ("auto-accept-edits", false, vec!["again"]),
        ]
    );
    let approved = changed.approved.unwrap();
    let steps = permissions(&approved.plan);
    let steps: Vec<_> = steps.into_iter().map(|known| known.steps).collect();
    assert_eq!(steps, [vec!["fix", "again"], vec!["review"]]);
}

#[test]
fn definitions_that_fail_to_come_leave_those_from_before() {
    let mut workflows = opened(DRAFT);
    workflows.receive(WorkflowEvent::DefinitionsFailed(RpcError::Defect(json!(
        "no folder"
    ))));
    let library = workflows.library().unwrap();
    assert!(matches!(library.standing(), Standing::Failed(_)));
    assert!(library.is_stale());
    assert_eq!(library.definitions().len(), 5);
    assert!(!workflows.can_approve() && !workflows.can_remove());
    // The runs came all the same.
    assert_eq!(workflows.standing(), &Standing::Loaded);

    assert!(workflows.reload_definitions());
    let library = workflows.library().unwrap();
    assert_eq!(library.standing(), &Standing::Loading);
    assert!(!workflows.reload_definitions());
}
