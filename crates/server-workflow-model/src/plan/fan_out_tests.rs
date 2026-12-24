//! What a step that works through a list becomes, and when each of its workers starts.

use super::*;
use crate::plan::{Ask, Choice, End, Ending, InputKind, Next, Transition};

fn agent(id: &str, next: &str) -> PlanStep {
    PlanStep::new(id, StepKind::Agent, "agent").then(Transition::To(Target::step(next)))
}

fn tasks(at_once: Option<u32>) -> Each {
    Each {
        step: "split".to_owned(),
        pointer: "/returns/tasks".to_owned(),
        most: 5,
        at_once,
        own_worktrees: true,
        workers: None,
    }
}

/// An agent splits the work, one works on each part of it, another merges what they did, and a
/// person takes it.
fn split_and_merge(at_once: Option<u32>) -> Plan {
    let ended = || Target::End(End::new(Ending::Completed));
    let ask = Ask::new(Source::Value(json!("Take it?")), vec![Choice::new("yes")])
        .reference("worker")
        .reference("merge");
    Plan::new(
        Target::step("split"),
        vec![
            agent("split", "worker"),
            agent("worker", "merge")
                .each(tasks(at_once))
                .input("task", InputKind::Text, Source::Item("/title".to_owned()))
                .input("whole", InputKind::Any, Source::Item(String::new()))
                .input("why", InputKind::Text, Source::output("split", "/answer")),
            agent("merge", "decide").after("worker").input(
                "done",
                InputKind::List,
                Source::output("worker", "/workers"),
            ),
            PlanStep::ask("decide", ask)
                .after("worker")
                .after("merge")
                .then(Transition::choices(vec![("yes", ended())], ended())),
        ],
    )
}

fn outputs(of: &[(&str, Value)]) -> HashMap<String, Value> {
    of.iter()
        .map(|(step, output)| ((*step).to_owned(), output.clone()))
        .collect()
}

fn titles(titles: &[&str]) -> Value {
    let tasks: Vec<Value> = titles
        .iter()
        .map(|title| json!({ "title": title }))
        .collect();
    json!({ "answer": "Split.", "returns": { "tasks": tasks } })
}

/// The steps under way or to start past `outputs`.
fn ready(plan: Plan, mut outputs: HashMap<String, Value>) -> Vec<String> {
    match plan.unfolded(&mut outputs).next(&outputs) {
        Next::Steps(steps) => steps.iter().map(|step| step.id.clone()).collect(),
        Next::End(_) => vec!["the end".to_owned()],
    }
}

#[test]
fn a_step_becomes_one_for_each_item_and_the_same_ones_again() {
    let plan = split_and_merge(None);
    assert_eq!(plan.validate(), Ok(()));
    // Not before the list is there.
    let mut none = HashMap::new();
    assert_eq!(plan.clone().unfolded(&mut none), plan);

    let mut done = outputs(&[("split", titles(&["Parser", "Docs"]))]);
    let before = done.clone();
    let unfolded = plan.clone().unfolded(&mut done);
    assert_eq!(done, before);
    let ids: Vec<&str> = unfolded.steps.iter().map(|step| step.id.as_str()).collect();
    assert_eq!(
        ids,
        ["split", "worker", "worker-1", "worker-2", "merge", "decide"]
    );
    let second = unfolded.step("worker-2").unwrap();
    let number = |worker: Option<&Worker>| worker.map(|worker| (worker.of.clone(), worker.number));
    assert_eq!(
        number(second.worker.as_ref()),
        Some(("worker".to_owned(), 2))
    );
    assert_eq!(second.worktree.as_deref(), Some("worker-2"));
    let read: Vec<Value> = second
        .inputs
        .iter()
        .map(|input| input.from.resolve(&Value::Null, &done).unwrap())
        .collect();
    assert_eq!(
        read,
        [json!("Docs"), json!({ "title": "Docs" }), json!("Split.")]
    );
    let ask = unfolded.step("decide").and_then(|step| step.ask.as_ref());
    assert_eq!(ask.unwrap().references, ["worker-1", "worker-2", "merge"]);

    // A restarted server builds the plan again from what the run kept, however far it got.
    assert_eq!(plan.clone().unfolded(&mut before.clone()), unfolded);
    done.insert("worker-2".to_owned(), json!({ "answer": "Done." }));
    assert_eq!(plan.unfolded(&mut done), unfolded);
    // Taken twice, it stays as it is.
    assert_eq!(unfolded.clone().unfolded(&mut done), unfolded);
}

#[test]
fn as_many_work_at_once_as_the_plan_says_in_the_order_of_the_list() {
    let at = |at_once: Option<u32>, done: &[(&str, Value)]| {
        let split = ("split", titles(&["One", "Two", "Three", "Four"]));
        let done: Vec<_> = [split].into_iter().chain(done.iter().cloned()).collect();
        ready(split_and_merge(at_once), outputs(&done))
    };
    let said = |answer: &str| json!({ "answer": answer });
    assert_eq!(
        at(None, &[]),
        ["worker-1", "worker-2", "worker-3", "worker-4"]
    );
    assert_eq!(at(Some(2), &[]), ["worker-1", "worker-2"]);
    // The next one takes the place of whichever ended.
    let second = ("worker-2", said("2"));
    assert_eq!(
        at(Some(2), std::slice::from_ref(&second)),
        ["worker-1", "worker-3"]
    );
    let done = [("worker-3", said("3")), ("worker-4", said("4")), second];
    assert_eq!(at(Some(2), &done), ["worker-1"]);
    let all = [&done[..], &[("worker-1", said("1"))]].concat();
    assert_eq!(at(Some(2), &all), ["merge"]);
}

#[test]
fn what_the_workers_produced_is_read_in_the_order_of_the_list() {
    let returned = |part: &str| json!({ "answer": part, "returns": { "part": part } });
    let mut done = outputs(&[
        ("worker-2", returned("two")),
        ("split", titles(&["One", "Two"])),
        ("worker-1", returned("one")),
    ]);
    let plan = split_and_merge(None).unfolded(&mut done);
    assert_eq!(
        done["worker"],
        json!({
            "workers": [returned("one"), returned("two")],
            "returns": [{ "part": "one" }, { "part": "two" }],
            "worktrees": ["worker-1", "worker-2"],
        })
    );
    let merge = plan.step("merge").unwrap();
    let read = merge.inputs[0].from.resolve(&Value::Null, &done).unwrap();
    assert_eq!(read, done["worker"]["workers"]);
}

#[test]
fn a_run_goes_past_a_list_with_nothing_in_it() {
    let mut done = outputs(&[("split", titles(&[]))]);
    let plan = split_and_merge(Some(2)).unfolded(&mut done);
    assert_eq!(done["worker"]["workers"], json!([]));
    assert_eq!(
        plan.next(&done),
        Next::Steps(vec![plan.step("merge").unwrap()])
    );
    let ask = plan.step("decide").and_then(|step| step.ask.as_ref());
    assert_eq!(ask.unwrap().references, ["merge"]);
    // What is shown leads past it as well.
    assert_eq!(plan.leads(&Target::step("worker")), ["merge"]);
}

#[test]
fn workers_run_beside_the_other_branches_of_a_fork() {
    let mut plan = split_and_merge(None);
    plan.steps[0].next = Transition::To(Target::fork(&["worker", "docs"], "merge"));
    plan.steps.push(agent("docs", "merge").worktree("docs"));
    assert_eq!(plan.validate(), Ok(()));
    let split = ("split", titles(&["One", "Two"]));
    let said = json!({ "answer": "Done." });
    let mut done = outputs(&[split.clone(), ("worker-1", said.clone())]);
    assert_eq!(ready(plan.clone(), done.clone()), ["worker-2", "docs"]);
    done.insert("worker-2".to_owned(), said.clone());
    assert_eq!(ready(plan.clone(), done.clone()), ["docs"]);
    done.insert("docs".to_owned(), said);
    assert_eq!(ready(plan.clone(), done), ["merge"]);

    let unfolded = plan.unfolded(&mut outputs(&[split]));
    let Transition::To(fork) = &unfolded.steps[0].next else {
        panic!("the split leads to one target");
    };
    assert_eq!(unfolded.leads(fork), ["worker-1", "worker-2", "docs"]);
}

#[test]
fn lists_no_one_could_work_through_are_refused() {
    let with = |change: &dyn Fn(&mut Plan)| {
        let mut plan = split_and_merge(None);
        change(&mut plan);
        plan.validate()
    };
    let because = |found: Result<(), PlanError>| match found {
        Err(PlanError::BadList { step, why }) if step == "worker" => why,
        other => panic!("{other:?}"),
    };
    let each = |change: &dyn Fn(&mut Each)| {
        because(with(&|plan| {
            change(plan.steps[1].each.as_mut().unwrap());
        }))
    };
    assert!(each(&|each| each.most = WORKERS_MAX + 1).contains("more than tern starts"));
    assert!(each(&|each| each.at_once = Some(0)).contains("ever start"));
    let ends = with(&|plan| {
        plan.steps[1].next = Transition::Branch {
            on: "/returns".to_owned(),
            cases: Vec::new(),
            otherwise: Target::step("merge"),
        };
    });
    assert!(because(ends).contains("the one step that waits"));
    let shared = with(&|plan| plan.steps[1].worktree = Some("all".to_owned()));
    assert!(because(shared).contains("one worktree"));
    let asked = with(&|plan| plan.steps[1].kind = StepKind::Step);
    assert!(because(asked).contains("only an agent"));

    // The list of one step cannot be another's, whose workers are not known before it is done.
    let nested = with(&|plan| {
        let mut again = tasks(None);
        again.step = "worker".to_owned();
        plan.steps[2] = agent("merge", "decide").each(again);
    });
    assert!(matches!(nested, Err(PlanError::BadList { step, .. }) if step == "merge"));

    let undeclared = with(&|plan| plan.steps[1].after.clear());
    assert!(matches!(undeclared, Err(PlanError::Undeclared { .. })));
    let outside = with(&|plan| {
        let item = Source::Item(String::new());
        plan.steps[2] = plan.steps[2].clone().input("item", InputKind::Any, item);
    });
    assert_eq!(
        outside,
        Err(PlanError::NoItem("step merge's input item".to_owned()))
    );

    // A worker's name is no other step's and no other worktree's.
    let taken = |name: &str| {
        Err(PlanError::WorkerName {
            name: name.to_owned(),
            step: "worker".to_owned(),
        })
    };
    let named = with(&|plan| {
        plan.steps[0].next = Transition::To(Target::step("worker-2"));
        plan.steps.push(agent("worker-2", "worker"));
    });
    assert_eq!(named, taken("worker-2"));
    let worktree = with(&|plan| plan.steps[2].worktree = Some("worker-1".to_owned()));
    assert_eq!(worktree, taken("worker-1"));
    let beside = with(&|plan| plan.steps[2].worktree = Some("worker-all".to_owned()));
    assert_eq!(beside, Ok(()));
}
