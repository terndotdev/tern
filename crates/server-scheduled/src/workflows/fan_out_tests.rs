//! Steps that work through a list an agent returned, one agent for each item: which there are after
//! a restart, how many work at once, and which agent does each.

use tern_protocol::workflow::{WorkflowAgentLock, WorkflowFanOut, WorkflowPlan};

use super::agents_tests::{agent, change, give, locked, open, shown, worked};
use super::parallel_tests::{done, gated, until_step};
use super::*;
use crate::workflows::agents::{AgentChange, AgentError, Lock, When};
use crate::workflows::definitions::{compiled, format};

const SPLIT: &str = include_str!("definitions/split.json");
const ALL: [&str; 5] = ["Parser", "Views", "Docs", "Tests", "Release"];

/// A definition that splits the work into at most six parts, has at most three made at once, and
/// merges them.
pub(super) fn template() -> Template {
    let content = serde_json::from_str(SPLIT).unwrap();
    compiled("split", 1, format::read(content).unwrap())
}

async fn split(engine: &Arc<Engine>, fake: &Fake, key: &str, titles: &[&str]) -> String {
    fake.script("split", Script::Done(parts(titles)));
    begun(engine, key).await
}

async fn begun(engine: &Arc<Engine>, key: &str) -> String {
    let run = NewRun {
        workflow: "split".to_owned(),
        input: json!({
            "project": "p", "brief": "Make it.", "lead": agent("lead"), "worker": agent("maker"),
        }),
        ..new_run(key, "")
    };
    engine.start(run).await.unwrap().0.summary.id
}

/// What the agent that splits the work returns.
fn parts(titles: &[&str]) -> Value {
    let task = |title: &&str| json!({ "title": title, "instructions": format!("Make {title}.") });
    let tasks: Vec<Value> = titles.iter().map(task).collect();
    json!({ "answer": "Split.", "returns": { "verdict": "ready", "tasks": tasks } })
}

fn said(text: &str) -> StepOutcome {
    done(json!({ "answer": text }))
}

async fn planned(engine: &Engine, run: &str) -> WorkflowPlan {
    engine.detail(run).await.unwrap().plan.unwrap()
}

fn names(plan: &WorkflowPlan) -> Vec<&str> {
    plan.steps.iter().map(|step| step.name.as_str()).collect()
}

/// Waits until the workers are under way, and no other is. A step's record says so a little before
/// its agent is asked, so this waits for that too.
async fn at_work(engine: &Engine, fake: &Fake, run: &str, workers: &[&str]) {
    for worker in workers {
        until_step(engine, run, worker, StepStatus::Running).await;
        until_called(fake, worker, 1).await;
    }
    let running = statuses(engine, run).into_iter();
    let running: Vec<String> = running
        .filter(|(_, status, _)| *status != StepStatus::Completed)
        .map(|(step, _, _)| step)
        .collect();
    assert_eq!(running, workers);
}

#[test]
fn a_restarted_server_goes_on_with_the_same_workers() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    let (run, before) = limited_life(dir.path(), &[1], &fake, &clock, 5, async |engine| {
        let gate = gated(&fake, "split", done(parts(&ALL)));
        let run = begun(&engine, "k").await;
        until_step(&engine, &run, "split", StepStatus::Running).await;
        // One step stands for all of them until the list is there.
        let plan = planned(&engine, &run).await;
        let whole = ["split", "worker", "changes", "merge", "merged", "decide"];
        assert_eq!(names(&plan), whole);
        let mut fan_out = WorkflowFanOut {
            step: "worker".to_owned(),
            worker: None,
            most: 6,
            at_once: Some(3),
        };
        assert_eq!(plan.steps[1].fan_out, Some(fan_out.clone()));
        let access = plan.steps[1].access.as_ref().unwrap();
        assert_eq!(access.worktree.as_deref(), Some("worker"));

        // The second worker ends out of turn, and its place goes to the next.
        fake.script("worker-1", Script::Hang);
        fake.script("worker-2", Script::Gate(gate.clone(), said("Two.")));
        fake.script("worker-3", Script::Hang);
        fake.script("worker-4", Script::Hang);
        gate.notify_one();
        at_work(&engine, &fake, &run, &["worker-1", "worker-2", "worker-3"]).await;
        gate.notify_one();
        until_step(&engine, &run, "worker-4", StepStatus::Running).await;
        at_work(&engine, &fake, &run, &["worker-1", "worker-3", "worker-4"]).await;
        assert_eq!(fake.most_agents(), 3);

        let plan = planned(&engine, &run).await;
        let workers = ["worker-1", "worker-2", "worker-3", "worker-4", "worker-5"];
        assert_eq!(names(&plan)[..6], [&["split"][..], &workers].concat());
        assert_eq!(plan.steps[0].next[1].steps, workers);
        fan_out.worker = Some(5);
        let last = &plan.steps[5];
        assert_eq!(last.fan_out, Some(fan_out));
        assert_eq!(last.next[0].steps, ["changes"]);
        let access = last.access.as_ref().unwrap();
        assert_eq!(access.worktree.as_deref(), Some("worker-5"));
        assert_eq!((last.agent_editable, last.agent_lock), (true, None));
        (run, plan)
    });
    let first = fake.given("worker-1");
    assert_eq!(first.worktree.as_deref(), Some("worker-1"));
    assert_eq!(first.input["quoted:title"], "Parser");

    // Nothing tells the server how the three it lost sight of ended.
    limited_life(dir.path(), &[1], &fake, &clock, 5, async |engine| {
        engine.idle().await;
        assert_eq!(planned(&engine, &run).await.steps[1].name, "worker-1");
        assert_eq!(names(&planned(&engine, &run).await), names(&before));
        let again = fake.given("worker-1");
        assert_eq!(
            (&again.input, &again.worktree),
            (&first.input, &first.worktree)
        );
        assert_eq!(summary(&engine, &run).await.status, RunStatus::Paused);

        fake.script("worker-1", Script::Done(json!({ "answer": "One." })));
        fake.script("changes", Script::Done(json!({ "patch": "All." })));
        fake.script("merged", Script::Done(json!({ "revision": {} })));
        fake.script("merge", Script::Done(json!({ "answer": "Merged." })));
        engine.resume(&run).await.unwrap();
        engine.idle().await;
        // Neither the split nor a worker that had completed is done again.
        assert_eq!((fake.called("split"), fake.called("worker-2")), (1, 1));
        assert_eq!(fake.called("worker-5"), 1);
        let reports = fake.given("merge").input["quoted:reports"]["workers"].clone();
        assert_eq!(reports.as_array().unwrap().len(), 5);
        assert_eq!(reports[0]["answer"], "One.");
        assert_eq!(reports[1]["answer"], "Two.");
        let own = &fake.given("changes").input["worktrees"];
        assert_eq!(own[4], "worker-5");
        let question = engine.questions().await.unwrap().remove(0);
        let read = question.references.iter();
        let read: Vec<&str> = read.map(|reference| reference.step.as_str()).collect();
        assert_eq!(read.len(), 6);
        assert_eq!((read[0], read[5]), ("worker-1", "merge"));
    });
}

#[test]
fn a_run_goes_on_past_a_list_with_nothing_in_it_and_a_part_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    life(dir.path(), &[1], &fake, &clock, async |engine| {
        for _ in 0..2 {
            fake.script("changes", Script::Done(json!({ "patch": "All." })));
        }
        let run = split(&engine, &fake, "none", &[]).await;
        until_step(&engine, &run, "merge", StepStatus::Completed).await;
        assert_eq!(
            names(&planned(&engine, &run).await)[..2],
            ["split", "changes"]
        );
        assert_eq!(fake.given("changes").input["worktrees"], json!([]));

        // The one beside it finishes, and only what failed is done again.
        fake.script("worker-1", Script::Fail("The provider refused."));
        let run = split(&engine, &fake, "two", &ALL[..2]).await;
        until_step(&engine, &run, "worker-2", StepStatus::Completed).await;
        engine.idle().await;
        let paused = summary(&engine, &run).await;
        assert_eq!((paused.status, paused.held), (RunStatus::Paused, true));
        let detail = paused.detail.unwrap();
        assert!(detail.starts_with("Step worker-1 failed: The provider refused."));
        engine.resume(&run).await.unwrap();
        until_step(&engine, &run, "merge", StepStatus::Completed).await;
        assert_eq!((fake.called("worker-1"), fake.called("worker-2")), (2, 1));
    });
}

#[test]
fn workers_have_the_agent_of_their_step_until_each_is_given_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (fake, clock) = (Fake::new(), TestClock::new());
    limited_life(dir.path(), &[1], &fake, &clock, 1, async |engine| {
        let gate = gated(&fake, "split", done(parts(&ALL[..4])));
        let run = begun(&engine, "k").await;
        until_step(&engine, &run, "split", StepStatus::Running).await;
        assert_eq!(shown(&engine, &run, "worker").await, open("maker"));
        let whole = [change("worker", "maker", "other")];
        give(&engine, &run, When::Ahead, &whole).await.unwrap();
        assert_eq!(shown(&engine, &run, "worker").await, open("other"));

        let gates = ["worker-1", "worker-2"].map(|step| gated(&fake, step, said("Done.")));
        gate.notify_one();
        until_step(&engine, &run, "worker-1", StepStatus::Running).await;
        // From then on the step has its workers' agents, each until it starts.
        let refused = give(
            &engine,
            &run,
            When::Ahead,
            &[change("worker", "other", "maker")],
        )
        .await;
        assert!(matches!(refused, Err(AgentError::Unfolded(step)) if step == "worker"));
        let running = locked("other", WorkflowAgentLock::Running);
        assert_eq!(shown(&engine, &run, "worker-1").await, running);
        let refused = give(
            &engine,
            &run,
            When::Ahead,
            &[change("worker-1", "other", "maker")],
        )
        .await;
        assert!(matches!(
            refused,
            Err(AgentError::Started { step, lock: Lock::Running }) if step == "worker-1"
        ));
        assert_eq!(shown(&engine, &run, "worker-2").await, open("other"));
        let stale = give(
            &engine,
            &run,
            When::Ahead,
            &[change("worker-2", "maker", "last")],
        )
        .await;
        assert!(matches!(stale, Err(AgentError::Stale(step)) if step == "worker-2"));
        // One takes another agent, and one goes back to the agent its plan gives the step.
        let back = AgentChange {
            agent: None,
            ..change("worker-3", "other", "")
        };
        let changes = [change("worker-2", "other", "third"), back];
        give(&engine, &run, When::Ahead, &changes).await.unwrap();
        for (worker, agent) in [
            ("worker-2", "third"),
            ("worker-3", "maker"),
            ("worker-4", "other"),
        ] {
            assert_eq!(shown(&engine, &run, worker).await, open(agent));
        }

        for gate in gates {
            gate.notify_one();
        }
        until_step(&engine, &run, "worker-4", StepStatus::Completed).await;
        let of = |step: &str| worked(&fake, step);
        assert_eq!(of("worker-1"), agent("other"));
        assert_eq!(of("worker-2"), agent("third"));
        assert_eq!(of("worker-3"), agent("maker"));
        assert_eq!(of("worker-4"), agent("other"));
    });
}
