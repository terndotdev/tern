use serde_json::json;
use tern_protocol::workflow::WorkflowStepStatus;

use super::*;
use crate::testing::{
    WORKER, change_workflow_run, open_workflow_run, receive_older_workflow_run, shaped_workflows,
    split, workflow_library,
};
use crate::workflows::Done;
use crate::workflows::state::tests::{
    connect, finish, id, lose, now, receive, receive_run, refusal, runs,
};

/// Rounds of the same steps: `implement` is done, `review` works, and `fix-2`,
/// `review-2`, `fix-3` and `review-3` have not started.
const ROUNDS: &str = "run-11";
/// One step after another, of which `implementation` works.
const SEQUENCE: &str = "run-8";
/// Work that is still being split, with one step for all the workers.
const SPLITTING: &str = "run-12";
/// Five parts, of which `worker-4` and `worker-5` have not started.
const SPLIT: &str = "run-13";

fn opened(run: &str) -> Workflows {
    let mut workflows = shaped_workflows(now());
    open_workflow_run(&mut workflows, Some(id(run)), now());
    workflows
}

/// Connects again after a loss, up to where the open run is read again.
fn reconnect(workflows: &mut Workflows) {
    connect(workflows, "home");
    receive(workflows, runs(20));
}

/// [`ROUNDS`] with `step` picked.
fn at(step: &str) -> Workflows {
    let mut workflows = opened(ROUNDS);
    workflows.pick_step(Some(step.into()));
    workflows
}

/// [`SEQUENCE`] after `implementation` failed, with that step picked.
fn failed() -> Workflows {
    let mut workflows = opened(SEQUENCE);
    workflows.pick_step(Some("implementation".into()));
    set_step(&mut workflows, "implementation", WorkflowStepStatus::Failed);
    workflows
}

/// Has `step` of the open run come to `status`, which pauses the run when it
/// failed.
fn set_step(workflows: &mut Workflows, step: &str, status: WorkflowStepStatus) {
    change_workflow_run(workflows, |detail| {
        let taken = detail.steps.iter().position(|taken| taken.name == step);
        let index = taken.unwrap_or_else(|| {
            let mut started = detail.steps[detail.steps.len() - 1].clone();
            started.name = step.to_owned();
            detail.steps.push(started);
            detail.steps.len() - 1
        });
        detail.steps[index].status = status;
        detail.run.status = match status {
            WorkflowStepStatus::Failed => WorkflowRunStatus::Paused,
            _ => WorkflowRunStatus::Running,
        };
    });
}

fn agent(model: &str) -> ModelSelection {
    ModelSelection(json!({"instanceId": "claudeAgent", "model": model}))
}

fn pick(workflows: &mut Workflows, model: &str) {
    workflows.edit_agent(AgentEditing::Start);
    workflows.edit_agent(AgentEditing::Pick(Pick::Agent(agent(model))));
}

/// The model that the plan gives `step`.
fn planned(workflows: &Workflows, step: &str) -> Option<ModelSelection> {
    let detail = workflows.open_run().unwrap().detail().unwrap();
    let steps = &detail.plan.as_ref().unwrap().steps;
    let step = steps.iter().find(|planned| planned.name == step).unwrap();
    step.model_selection.clone()
}

/// The steps that the change to send names.
fn changed(workflows: &Workflows) -> Vec<String> {
    let command = workflows.change_agents();
    let input = command.as_ref().and_then(Command::agents);
    let changes = input.into_iter().flat_map(|input| &input.changes);
    changes.map(|change| change.step.clone()).collect()
}

fn missed(workflows: &Workflows) -> Option<Missed> {
    workflows.open_run().unwrap().missed()
}

fn refused(reason: WorkflowErrorReason) -> Failure {
    Failure::Refused(refusal(reason))
}

/// Has the server refuse the change the user picked.
fn refuse(workflows: &mut Workflows, reason: WorkflowErrorReason) {
    let command = workflows.change_agents().unwrap();
    let command = workflows.begin(command).unwrap();
    assert_eq!(finish(workflows, command, Err(refused(reason))), None);
}

#[test]
fn a_step_that_has_not_started_takes_another_agent() {
    let mut workflows = at("fix-2");
    assert!(workflows.can_pick_agent());
    let was = planned(&workflows, "fix-2");
    assert_eq!(workflows.picked_agent(), was.as_ref());

    // Looking for one is no change yet, and neither is the agent it has.
    workflows.edit_agent(AgentEditing::Start);
    assert_eq!(workflows.change_agents(), None);
    let same = Pick::Agent(was.clone().unwrap());
    workflows.edit_agent(AgentEditing::Pick(same));
    assert_eq!(workflows.change_agents(), None);

    pick(&mut workflows, "opus");
    assert_eq!(workflows.picked_agent(), Some(&agent("opus")));
    let command = workflows.change_agents().unwrap();
    let input = WorkflowStepAgentsInput {
        run_id: id(ROUNDS),
        changes: vec![WorkflowStepAgentChange {
            step: "fix-2".into(),
            expected: was,
            model_selection: Some(agent("opus")),
        }],
    };
    assert_eq!(command, Command::SetAgents(input));

    // What was sent stays as it is until the server answered.
    let command = workflows.begin(command).unwrap();
    assert!(workflows.is_changing_agents() && !workflows.can_pick_agent());
    workflows.edit_agent(AgentEditing::Leave);
    assert_eq!(workflows.picked_agent(), Some(&agent("opus")));
    let done = finish(&mut workflows, command, Ok(Done::AgentsChanged));
    assert_eq!(done, Some(Done::AgentsChanged));
    assert_eq!(workflows.agent_edit(), None);
    assert_eq!(missed(&workflows), None);
}

#[test]
fn a_step_that_started_keeps_its_agent() {
    for step in ["implement", "review", "decide"] {
        let mut workflows = at(step);
        assert!(!workflows.can_pick_agent(), "{step}");
        pick(&mut workflows, "opus");
        assert_eq!(workflows.agent_edit(), None, "{step}");
        assert_eq!(workflows.change_agents(), None, "{step}");
        assert!(workflows.steps_of_role().is_empty(), "{step}");
    }
}

#[test]
fn the_remaining_steps_of_a_role_change_together() {
    let mut workflows = at("review-2");
    pick(&mut workflows, "opus");
    assert_eq!(changed(&workflows), ["review-2"]);
    workflows.edit_agent(AgentEditing::Reach(Reach::Role));
    // Neither the review at work nor the fixes.
    assert_eq!(changed(&workflows), ["review-2", "review-3"]);

    // A step of the role that has the agent already goes along, so none of
    // them changes when it started meanwhile.
    change_workflow_run(&mut workflows, |detail| {
        let steps = &mut detail.plan.as_mut().unwrap().steps;
        let last = steps.iter_mut().find(|step| step.name == "review-3");
        last.unwrap().model_selection = Some(agent("opus"));
    });
    assert_eq!(changed(&workflows), ["review-2", "review-3"]);

    // One that starts while the user picks at another is no longer in it.
    workflows.pick_step(Some("fix-3".into()));
    pick(&mut workflows, "opus");
    workflows.edit_agent(AgentEditing::Reach(Reach::Role));
    assert_eq!(changed(&workflows), ["fix-2", "fix-3"]);
    set_step(&mut workflows, "fix-2", WorkflowStepStatus::Running);
    assert_eq!(changed(&workflows), ["fix-3"]);
    assert_eq!(missed(&workflows), None);
}

#[test]
fn a_step_goes_back_to_the_agent_of_the_plan() {
    let mut workflows = at("fix-2");
    workflows.edit_agent(AgentEditing::Pick(Pick::Planned));
    // Only the server knows which that is.
    assert_eq!(workflows.picked_agent(), None);
    let command = workflows.change_agents().unwrap();
    let [change] = &command.agents().unwrap().changes[..] else {
        panic!("one step changes");
    };
    assert_eq!(change.model_selection, None);
    assert_eq!(change.expected, planned(&workflows, "fix-2"));
}

#[test]
fn a_step_that_starts_while_the_user_picks_ends_the_picking() {
    let mut workflows = at("fix-2");
    pick(&mut workflows, "opus");
    set_step(&mut workflows, "fix-2", WorkflowStepStatus::Running);
    assert_eq!(workflows.agent_edit(), None);
    assert!(!workflows.can_pick_agent());
    assert_eq!(missed(&workflows), Some(Missed::Started));

    // It says so until the user puts it away or turns to another step.
    set_step(&mut workflows, "fix-2", WorkflowStepStatus::Completed);
    assert_eq!(missed(&workflows), Some(Missed::Started));
    workflows.edit_agent(AgentEditing::Leave);
    assert_eq!(missed(&workflows), None);

    // The run can end under them too.
    workflows.pick_step(Some("fix-3".into()));
    pick(&mut workflows, "opus");
    change_workflow_run(&mut workflows, |detail| {
        detail.run.status = WorkflowRunStatus::Cancelled;
    });
    assert_eq!(missed(&workflows), Some(Missed::NeverRuns));
    workflows.pick_step(Some("fix-2".into()));
    assert_eq!(missed(&workflows), None);
}

#[test]
fn a_server_that_refuses_a_step_that_started_ends_the_picking() {
    use WorkflowErrorReason::{Ended, Started};
    for (reach, reason, why) in [
        (Reach::Step, Started, Missed::Started),
        (Reach::Role, Started, Missed::OneStarted),
        (Reach::Step, Ended, Missed::NeverRuns),
    ] {
        let mut workflows = at("fix-2");
        pick(&mut workflows, "opus");
        workflows.edit_agent(AgentEditing::Reach(reach));
        refuse(&mut workflows, reason);
        assert_eq!(workflows.agent_edit(), None);
        assert_eq!(missed(&workflows), Some(why));
        // The step says it, so nothing else does.
        assert_eq!(workflows.failed_change(), None);
        assert!(workflows.failures().is_empty());
    }
}

#[test]
fn a_change_the_server_did_not_take_stays_to_send_again() {
    let mut workflows = at("fix-2");
    pick(&mut workflows, "opus");
    refuse(&mut workflows, WorkflowErrorReason::Stale);
    assert_eq!(workflows.picked_agent(), Some(&agent("opus")));
    let stale = refused(WorkflowErrorReason::Stale);
    assert_eq!(workflows.failed_change(), Some(&stale));
    assert!(workflows.failures().is_empty(), "the step tells of it");

    // Sent again, it goes by the agent someone else gave the step meanwhile.
    change_workflow_run(&mut workflows, |detail| {
        let steps = &mut detail.plan.as_mut().unwrap().steps;
        let step = steps.iter_mut().find(|step| step.name == "fix-2");
        step.unwrap().model_selection = Some(agent("sonnet"));
    });
    let command = workflows.change_agents().unwrap();
    let expected = &command.agents().unwrap().changes[0].expected;
    assert_eq!(*expected, Some(agent("sonnet")));
    workflows.begin(command).unwrap();
    assert_eq!(workflows.failed_change(), None);
}

#[test]
fn picking_another_agent_puts_a_failed_change_away() {
    let mut workflows = at("fix-2");
    for leave in [
        AgentEditing::Pick(Pick::Agent(agent("sonnet"))),
        AgentEditing::Leave,
    ] {
        pick(&mut workflows, "opus");
        refuse(&mut workflows, WorkflowErrorReason::Invalid);
        // Opening the picker again is no answer to it.
        workflows.edit_agent(AgentEditing::Start);
        assert!(workflows.failed_change().is_some());
        workflows.edit_agent(leave);
        assert_eq!(workflows.failed_change(), None);
        assert!(workflows.failures().is_empty());
    }
}

#[test]
fn a_change_nobody_answered_goes_once_the_run_has_it() {
    let mut workflows = at("fix-2");
    pick(&mut workflows, "opus");
    let command = workflows.change_agents().unwrap();
    let command = workflows.begin(command).unwrap();
    lose(&mut workflows);
    finish(&mut workflows, command, Err(Failure::Unanswered));
    // Without a connection what the user picked stays, and nothing is sent.
    assert_eq!(workflows.picked_agent(), Some(&agent("opus")));
    assert_eq!(workflows.failed_change(), Some(&Failure::Unanswered));
    assert_eq!(workflows.change_agents(), None);
    assert!(!workflows.can_pick_agent());

    reconnect(&mut workflows);
    change_workflow_run(&mut workflows, |detail| {
        let steps = &mut detail.plan.as_mut().unwrap().steps;
        let step = steps.iter_mut().find(|step| step.name == "fix-2");
        step.unwrap().model_selection = Some(agent("opus"));
    });
    assert_eq!(workflows.failed_change(), None);
    assert_eq!(workflows.agent_edit(), None);
    assert_eq!(missed(&workflows), None);
}

/// [`SPLITTING`] with the user picking an agent for all of its workers.
fn picking_for_all() -> Workflows {
    let mut workflows = opened(SPLITTING);
    workflows.pick_step(Some(WORKER.into()));
    pick(&mut workflows, "opus");
    assert_eq!(changed(&workflows), [WORKER]);
    workflows
}

#[test]
fn the_workers_that_have_not_started_change_together() {
    let mut workflows = opened(SPLIT);
    workflows.pick_step(Some("worker-2".into()));
    assert!(!workflows.can_pick_agent());
    workflows.pick_step(Some("worker-5".into()));
    pick(&mut workflows, "opus");
    assert_eq!(changed(&workflows), ["worker-5"]);
    workflows.edit_agent(AgentEditing::Reach(Reach::Role));
    assert_eq!(changed(&workflows), ["worker-4", "worker-5"]);
    // One that starts meanwhile is left out.
    set_step(&mut workflows, "worker-4", WorkflowStepStatus::Running);
    assert_eq!(changed(&workflows), ["worker-5"]);
}

#[test]
fn a_list_that_comes_while_the_user_picks_leads_to_its_workers() {
    let picked = |workflows: &Workflows| {
        let step = workflows.open_run().unwrap().step();
        step.map(str::to_owned)
    };
    let mut workflows = picking_for_all();
    change_workflow_run(&mut workflows, |detail| split(detail, 3));
    assert_eq!(picked(&workflows).as_deref(), Some("worker-1"));
    assert_eq!(workflows.agent_edit(), None);
    assert_eq!(missed(&workflows), Some(Missed::Divided));
    // It takes one of its own now.
    assert!(workflows.can_pick_agent());
    pick(&mut workflows, "opus");
    assert_eq!(changed(&workflows), ["worker-1"]);
    assert_eq!(missed(&workflows), None);

    // The server can know first, before the list came here or after it.
    for comes_first in [true, false] {
        let mut workflows = picking_for_all();
        let command = workflows.change_agents().unwrap();
        let command = workflows.begin(command).unwrap();
        let refusal = Err(refused(WorkflowErrorReason::Stale));
        if comes_first {
            change_workflow_run(&mut workflows, |detail| split(detail, 3));
            // What was sent stays until the server answered.
            assert_eq!(missed(&workflows), None);
            finish(&mut workflows, command, refusal);
        } else {
            finish(&mut workflows, command, refusal);
            change_workflow_run(&mut workflows, |detail| split(detail, 3));
        }
        assert_eq!(missed(&workflows), Some(Missed::Divided));
        assert_eq!(workflows.failed_change(), None);
        assert!(workflows.failures().is_empty());
    }

    // With nothing in the list no worker is left to pick one for.
    let mut workflows = picking_for_all();
    change_workflow_run(&mut workflows, |detail| split(detail, 0));
    assert_eq!(missed(&workflows), Some(Missed::NeverRuns));
}

#[test]
fn workers_that_have_the_agent_say_that_a_change_nobody_answered_was_made() {
    let mut workflows = picking_for_all();
    let command = workflows.change_agents().unwrap();
    let command = workflows.begin(command).unwrap();
    lose(&mut workflows);
    finish(&mut workflows, command, Err(Failure::Unanswered));
    reconnect(&mut workflows);
    change_workflow_run(&mut workflows, |detail| {
        split(detail, 3);
        for step in &mut detail.plan.as_mut().unwrap().steps {
            step.model_selection = Some(agent("opus"));
        }
    });
    assert_eq!(workflows.failed_change(), None);
    assert_eq!(missed(&workflows), None);
}

#[test]
fn a_step_that_failed_is_tried_again_by_another_agent() {
    let mut workflows = failed();
    let detail = workflows.open_run().unwrap().detail().unwrap();
    let steps = steps(detail);
    let step = steps.iter().find(|step| step.name == "implementation");
    assert_eq!(
        step.unwrap().agent(&detail.run),
        Some(StepAgent::OnRetry),
        "it is locked until the run is to go on"
    );
    // Not before the user asked to.
    assert!(!workflows.can_pick_agent());
    workflows.edit_agent(AgentEditing::Start);
    assert!(workflows.can_pick_agent());
    assert!(workflows.agent_edit().unwrap().is_retry());

    // Trying it again with the same agent is what resuming does.
    let same = planned(&workflows, "implementation").unwrap();
    workflows.edit_agent(AgentEditing::Pick(Pick::Agent(same)));
    assert_eq!(workflows.change_agents(), None);
    pick(&mut workflows, "opus");
    let command = workflows.change_agents().unwrap();
    assert!(matches!(command, Command::RetryWithAgents(_)));
    assert_eq!(changed(&workflows), ["implementation"]);

    // Both this and resuming have the run go on, so only one is sent.
    let resume = workflows.resume(&id(SEQUENCE)).unwrap();
    let resumed = workflows.begin(resume.clone()).unwrap();
    assert!(!workflows.can_pick_agent());
    assert_eq!(workflows.change_agents(), None);
    let failed = refused(WorkflowErrorReason::Failed);
    finish(&mut workflows, resumed, Err(failed));
    assert_eq!(workflows.change_agents().as_ref(), Some(&command));
    workflows.begin(command).unwrap();
    assert_eq!(workflows.begin(resume), None);
}

#[test]
fn a_run_that_went_on_already_leaves_no_step_to_try_again() {
    let mut workflows = failed();
    pick(&mut workflows, "opus");
    set_step(
        &mut workflows,
        "implementation",
        WorkflowStepStatus::Running,
    );
    assert_eq!(workflows.agent_edit(), None);
    assert_eq!(missed(&workflows), Some(Missed::GoesOn));

    let mut workflows = failed();
    pick(&mut workflows, "opus");
    refuse(&mut workflows, WorkflowErrorReason::Started);
    assert_eq!(missed(&workflows), Some(Missed::GoesOn));
}

#[test]
fn looking_without_picking_leaves_nothing() {
    let mut workflows = at("fix-2");
    workflows.edit_agent(AgentEditing::Start);
    workflows.edit_agent(AgentEditing::Stop);
    assert_eq!(workflows.agent_edit(), None);
    pick(&mut workflows, "opus");
    workflows.edit_agent(AgentEditing::Stop);
    assert_eq!(workflows.picked_agent(), Some(&agent("opus")));

    // The user asked to try a failed step again, so it stays open.
    let mut workflows = failed();
    workflows.edit_agent(AgentEditing::Start);
    workflows.edit_agent(AgentEditing::Stop);
    assert!(workflows.agent_edit().is_some());
}

#[test]
fn an_older_server_changes_no_agent_and_pauses_no_run() {
    let mut workflows = at("fix-2");
    assert!(workflows.pause(&id(ROUNDS)).is_some());
    receive_older_workflow_run(&mut workflows);
    let detail = workflows.open_run().unwrap().detail().unwrap();
    let agents = steps(detail).into_iter();
    let mut agents = agents.filter_map(|step| step.agent(&detail.run));
    assert_eq!(agents.next(), None);
    assert!(!workflows.can_pick_agent());
    assert!(workflows.steps_of_role().is_empty());
    assert_eq!(workflows.pause(&id(ROUNDS)), None);
    pick(&mut workflows, "opus");
    assert_eq!(workflows.agent_edit(), None);
}

#[test]
fn a_run_is_paused_while_it_goes_on() {
    let mut workflows = at("fix-2");
    let pause = workflows.pause(&id(ROUNDS)).unwrap();
    assert_eq!(pause.run(), Some(&id(ROUNDS)));
    let command = workflows.begin(pause).unwrap();
    let failed = refused(WorkflowErrorReason::Failed);
    finish(&mut workflows, command, Err(failed));
    assert_eq!(workflows.failures().len(), 1, "the run tells of it");

    // Paused, the steps to come take another agent all the same.
    change_workflow_run(&mut workflows, |detail| {
        detail.run.status = WorkflowRunStatus::Paused;
    });
    assert_eq!(workflows.pause(&id(ROUNDS)), None);
    assert!(workflows.can_pick_agent());
    pick(&mut workflows, "opus");
    assert_eq!(changed(&workflows), ["fix-2"]);
}

#[test]
fn a_run_that_is_not_open_is_paused_where_definitions_are_kept() {
    // Its steps did not come, and an older server does not say.
    assert_eq!(at("fix-2").pause(&id(SEQUENCE)), None);
    let workflows = workflow_library(now());
    let pause = workflows.pause(&id(SEQUENCE)).unwrap();
    assert_eq!(pause.run(), Some(&id(SEQUENCE)));
}

#[test]
fn a_run_read_again_keeps_what_the_user_picked() {
    let mut workflows = at("fix-2");
    pick(&mut workflows, "opus");
    let detail = workflows.open_run().unwrap().detail().unwrap().clone();
    lose(&mut workflows);
    assert!(!workflows.can_pick_agent());
    reconnect(&mut workflows);
    assert!(!workflows.can_pick_agent(), "it may have changed meanwhile");
    receive_run(&mut workflows, detail);
    assert!(workflows.can_pick_agent());
    assert_eq!(changed(&workflows), ["fix-2"]);
}
