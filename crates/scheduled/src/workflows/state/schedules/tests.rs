use jiff::Timestamp;
use tern_core::RpcError;
use tern_core::server_events::{ConnectionStatus, WorkflowEvent};

use super::*;
use crate::testing::{
    keep_definitions, send_workflow_command, take_schedule_command, workflow_library,
    workflow_schedules,
};
use crate::workflows::Done;
use crate::workflows::server::Answer;
use crate::workflows::state::Standing;

fn now() -> Timestamp {
    Timestamp::UNIX_EPOCH
}

fn id(id: &str) -> WorkflowTriggerId {
    WorkflowTriggerId(id.into())
}

fn is_on(workflows: &Workflows, trigger: &str) -> Option<bool> {
    Some(workflows.trigger(&id(trigger))?.enabled)
}

#[test]
fn a_schedule_shows_as_a_command_left_it_before_they_all_come_again() {
    let mut workflows = workflow_library(now());
    assert_eq!(workflows.switch_schedule(&id("nightly"), true), None);
    let off = workflows.switch_schedule(&id("nightly"), false).unwrap();
    let sent = send_workflow_command(&mut workflows, off).unwrap();
    assert_eq!(is_on(&workflows, "nightly"), Some(true), "not answered yet");
    take_schedule_command(&mut workflows, sent, now());
    assert_eq!(is_on(&workflows, "nightly"), Some(false));

    let delete = workflows.delete_schedule(&id("nightly")).unwrap();
    let sent = send_workflow_command(&mut workflows, delete).unwrap();
    take_schedule_command(&mut workflows, sent, now());
    assert_eq!(is_on(&workflows, "nightly"), None);
    assert_eq!(workflows.triggers().len(), 3);
}

#[test]
fn a_schedule_says_when_its_last_time_came_to_nothing() {
    let workflows = workflow_library(now());
    let states: Vec<_> = workflows.triggers().iter().map(ScheduleState::of).collect();
    use ScheduleState::{Off, On, Retired, Skipped};
    assert_eq!(states, [On, Skipped, Off, Retired]);
    // A run started since.
    let mut later = workflows.triggers()[1].clone();
    if let Some(run) = &mut later.last_run {
        run.due_at = now().to_string();
    }
    assert_eq!(ScheduleState::of(&later), On);
}

#[test]
fn an_answer_does_not_undo_what_the_server_said_since() {
    let mut workflows = workflow_library(now());
    let off = workflows.switch_schedule(&id("nightly"), false).unwrap();
    let sent = send_workflow_command(&mut workflows, off).unwrap();
    // Someone turned it on again before the answer came.
    let mut later = workflow_schedules(now());
    later.revision += 2;
    later.triggers[0].configuration_version += 2;
    let answered = WorkflowTrigger {
        configuration_version: later.triggers[0].configuration_version - 1,
        enabled: false,
        ..later.triggers[0].clone()
    };
    workflows.receive(WorkflowEvent::Triggers(Box::new(later)));
    workflows.finish(Answer {
        command: sent,
        result: Ok(Done::Scheduled(Box::new(answered))),
    });
    assert_eq!(is_on(&workflows, "nightly"), Some(true));
}

#[test]
fn a_change_whose_answer_got_lost_is_made_out_later() {
    let mut workflows = workflow_library(now());
    for command in [
        workflows.switch_schedule(&id("nightly"), false),
        workflows.switch_schedule(&id("answers"), false),
        workflows.delete_schedule(&id("notes")),
    ] {
        send_workflow_command(&mut workflows, command.unwrap()).unwrap();
    }
    workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    assert_eq!(workflows.commands().len(), 3);
    assert_eq!(workflows.switch_schedule(&id("answers"), false), None);
    assert!(workflows.schedules().unwrap().is_stale());

    keep_definitions(&mut workflows, true);
    let mut later = workflow_schedules(now());
    later.revision += 1;
    later.triggers[0].enabled = false;
    later.triggers.remove(2);
    workflows.receive(WorkflowEvent::Triggers(Box::new(later)));
    let left = workflows.commands().iter();
    let left: Vec<_> = left.map(|sent| sent.command().trigger()).collect();
    assert_eq!(left, [Some(&id("answers"))]);
}

#[test]
fn a_schedule_keeps_its_version_beside_the_one_approved_since() {
    let workflows = workflow_library(now());
    let newer = |trigger: &str| workflows.newer_version(workflows.trigger(&id(trigger)).unwrap());
    assert_eq!(newer("nightly"), None);
    assert_eq!(newer("notes"), Some(3));
    assert_eq!(newer("report"), None, "nothing of it can start any more");
}

#[test]
fn schedules_that_fail_to_come_leave_those_from_before_and_go_with_the_definitions() {
    let mut workflows = workflow_library(now());
    assert!(workflows.can_schedule() && workflows.reload_triggers());
    let refusal = RpcError::Defect("The disk is full.".into());
    workflows.receive(WorkflowEvent::TriggersFailed(refusal));
    assert!(!workflows.can_schedule());
    assert_eq!(workflows.triggers().len(), 4);
    assert!(workflows.reload_triggers());
    assert_eq!(
        *workflows.schedules().unwrap().standing(),
        Standing::Loading
    );
    keep_definitions(&mut workflows, false);
    assert!(workflows.schedules().is_none());
}
