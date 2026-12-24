use jiff::Timestamp;
use tern_protocol::workflow::{
    WorkflowPath, WorkflowPlanStep, WorkflowRunStatus, WorkflowStepKind, WorkflowStepStatus,
};

use super::*;
use crate::testing::{
    branching_run, joined_run, sequential_run, split, split_run, splitting_run, workflow_run,
};

const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 60.,
    column_gap: 40.,
    row_gap: 40.,
};
/// From a column to the next.
const COLUMN: f32 = 240.;

fn now() -> Timestamp {
    "2026-12-23T09:00:00Z".parse().unwrap()
}

/// A run of each shape.
fn runs() -> [WorkflowRunDetail; 6] {
    [
        sequential_run,
        branching_run,
        joined_run,
        workflow_run,
        splitting_run,
        split_run,
    ]
    .map(|run| run(now()))
}

/// The run of a plan that starts with the first of `steps`, each with the
/// steps that each of its paths leads to. None has started.
fn planned(steps: &[(&str, &[&[&str]])]) -> WorkflowRunDetail {
    let names = |steps: &[&str]| steps.iter().map(|&step| step.to_owned()).collect();
    let mut detail = sequential_run(now());
    detail.steps.clear();
    detail.plan = Some(WorkflowPlan {
        start: vec![steps[0].0.into()],
        steps: steps
            .iter()
            .map(|(name, paths)| WorkflowPlanStep {
                name: (*name).into(),
                kind: WorkflowStepKind::Step,
                model_selection: None,
                access: None,
                agent_editable: false,
                agent_lock: None,
                fan_out: None,
                question: None,
                next: paths
                    .iter()
                    .map(|to| WorkflowPath {
                        when: None,
                        steps: names(to),
                        ends: None,
                    })
                    .collect(),
            })
            .collect(),
    });
    detail
}

fn step(detail: &mut WorkflowRunDetail, name: &str, status: WorkflowStepStatus) {
    let mut step = workflow_run(now()).steps.remove(0);
    step.kind = WorkflowStepKind::Step;
    step.name = name.into();
    step.status = status;
    detail.steps.push(step);
}

/// Where each step sits, by its column and the middle of its height.
fn places<'a>(flow: &Flow<'a>) -> Vec<(&'a str, f32, f32)> {
    let nodes = flow.nodes.iter();
    nodes
        .map(|node| {
            (
                node.step.name,
                node.x / COLUMN,
                node.y + METRICS.step_height / 2.,
            )
        })
        .collect()
}

fn points(flow: &Flow, from: &str, to: &str) -> Vec<(f32, f32)> {
    let edge = flow
        .edges
        .iter()
        .find(|edge| flow.nodes[edge.from].step.name == from && flow.nodes[edge.to].step.name == to)
        .unwrap();
    edge.points.iter().map(|point| (point.x, point.y)).collect()
}

/// The geometry of a flow, without how its steps stand: where each step sits,
/// how each edge runs, and the size.
fn shape(flow: &Flow) -> Vec<Vec<Point>> {
    let point = |x, y| vec![Point { x, y }];
    let nodes = flow.nodes.iter().map(|node| point(node.x, node.y));
    let edges = flow.edges.iter().map(|edge| edge.points.clone());
    let size = point(flow.width, flow.height);
    nodes.chain(edges).chain([size]).collect()
}

/// What every flow keeps to: each step inside it, apart from the others and
/// right of those that lead to it, and no edge through a step.
fn check(flow: &Flow, metrics: &Metrics) {
    let inside = |x: f32, y: f32| {
        (-0.5..=flow.width + 0.5).contains(&x) && (-0.5..=flow.height + 0.5).contains(&y)
    };
    for (at, node) in flow.nodes.iter().enumerate() {
        assert!(inside(node.x, node.y), "{} is outside", node.step.name);
        assert!(inside(
            node.x + metrics.step_width,
            node.y + metrics.step_height
        ));
        for other in &flow.nodes[at + 1..] {
            let beside = (node.x - other.x).abs() > metrics.step_width + metrics.column_gap - 0.5;
            let below = (node.y - other.y).abs() > metrics.step_height + metrics.row_gap - 0.5;
            assert!(
                beside || below,
                "{} is too close to {}",
                node.step.name,
                other.step.name
            );
        }
    }
    for edge in &flow.edges {
        let (from, to) = (&flow.nodes[edge.from], &flow.nodes[edge.to]);
        assert!(from.x < to.x);
        for ends in edge.points.windows(2) {
            let [one, other] = ends else { unreachable!() };
            assert!(one.x == other.x || one.y == other.y);
            assert!(one.x <= other.x, "an edge never goes back");
            assert!(inside(one.x, one.y) && inside(other.x, other.y));
            let through = flow.nodes.iter().find(|node| {
                one.x.max(other.x) > node.x + 0.5
                    && one.x.min(other.x) < node.x + metrics.step_width - 0.5
                    && one.y.max(other.y) > node.y
                    && one.y.min(other.y) < node.y + metrics.step_height
            });
            assert_eq!(
                through.map(|node| node.step.name),
                None,
                "{} to {}",
                from.step.name,
                to.step.name
            );
        }
    }
}

#[test]
fn steps_after_each_other_run_straight_across() {
    let run = sequential_run(now());
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("setup", 0., 30.),
            ("implementation", 1., 30.),
            ("checks", 2., 30.)
        ]
    );
    assert_eq!((flow.width, flow.height), (680., 60.));
    assert_eq!(
        points(&flow, "setup", "implementation"),
        [(200., 30.), (240., 30.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn branches_sit_above_each_other_and_what_joins_them_right_of_their_middle() {
    let run = joined_run(now());
    let flow = Flow::new(&run, &METRICS);
    // Each branch is in one row, in the order the plan names them.
    assert_eq!(
        places(&flow),
        [
            ("first-setup", 0., 30.),
            ("second-setup", 0., 130.),
            ("first-implementation", 1., 30.),
            ("second-implementation", 1., 130.),
            ("first-checks", 2., 30.),
            ("second-checks", 2., 130.),
            ("comparison", 3., 80.),
        ]
    );
    assert_eq!(
        points(&flow, "first-checks", "comparison"),
        [(680., 30.), (700., 30.), (700., 80.), (720., 80.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn a_join_sits_right_of_the_longest_branch() {
    let run = planned(&[
        ("start", &[&["long", "short"]]),
        ("long", &[&["upper", "lower"]]),
        ("upper", &[&["inner"]]),
        ("lower", &[&["inner"]]),
        ("inner", &[&["join"]]),
        ("short", &[&["join"]]),
        ("join", &[]),
    ]);
    let flow = Flow::new(&run, &METRICS);
    // Branches inside a branch make it higher, and never reach into another.
    assert_eq!(
        places(&flow),
        [
            ("start", 0., 130.),
            ("long", 1., 80.),
            ("upper", 2., 30.),
            ("lower", 2., 130.),
            ("inner", 3., 80.),
            ("short", 1., 230.),
            ("join", 4., 130.),
        ]
    );
    // The short branch stays in its own row until the join.
    assert_eq!(
        points(&flow, "short", "join"),
        [(440., 230.), (940., 230.), (940., 130.), (960., 130.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn a_path_that_passes_a_step_over_runs_below_it() {
    let run = branching_run(now());
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("implementation", 0., 30.),
            ("review", 1., 30.),
            ("fixes", 2., 30.),
            ("approval", 3., 30.),
            ("merge", 4., 30.),
        ]
    );
    assert_eq!(
        points(&flow, "review", "approval"),
        [
            (440., 30.),
            (460., 30.),
            (460., 72.),
            (700., 72.),
            (700., 30.),
            (720., 30.)
        ]
    );
    assert_eq!(flow.height, 72.);
    check(&flow, &METRICS);
}

#[test]
fn paths_that_pass_the_same_steps_keep_apart() {
    let run = planned(&[
        ("a", &[&["b"], &["c"]]),
        ("b", &[&["c"], &["d"]]),
        ("c", &[&["d"], &["e"]]),
        ("d", &[&["e"]]),
        ("e", &[]),
    ]);
    let flow = Flow::new(&run, &METRICS);
    let lanes = [("a", "c"), ("b", "d"), ("c", "e")].map(|(from, to)| points(&flow, from, to)[2].1);
    assert!((lanes[0] - lanes[1]).abs() >= LANE, "{lanes:?}");
    assert!((lanes[1] - lanes[2]).abs() >= LANE, "{lanes:?}");
    check(&flow, &METRICS);
}

#[test]
fn outcomes_that_lead_to_the_same_step_share_an_edge() {
    let mut run = branching_run(now());
    let approval = &mut run.plan.as_mut().unwrap().steps[3];
    approval.next[1].steps = vec!["merge".into()];
    let flow = Flow::new(&run, &METRICS);
    let ways: Vec<_> = flow
        .edges
        .iter()
        .map(|edge| {
            (
                flow.nodes[edge.from].step.name,
                flow.nodes[edge.to].step.name,
                &edge.when[..],
            )
        })
        .collect();
    assert_eq!(
        ways,
        [
            ("implementation", "review", &[None][..]),
            ("review", "fixes", &[Some("changes")]),
            ("review", "approval", &[None]),
            ("fixes", "approval", &[None]),
            ("approval", "merge", &[Some("merge"), Some("stop")]),
        ]
    );
}

#[test]
fn an_edge_says_whether_the_run_went_that_way() {
    let taken = |run: &WorkflowRunDetail| {
        let flow = Flow::new(run, &METRICS);
        let name = |step: usize| flow.nodes[step].step.name.to_owned();
        let edges = flow.edges.iter().filter(|edge| edge.taken);
        edges
            .map(|edge| (name(edge.from), name(edge.to)))
            .collect::<Vec<_>>()
    };
    let way = |from: &str, to: &str| (from.to_owned(), to.to_owned());
    let mut run = branching_run(now());
    assert_eq!(
        taken(&run),
        [way("implementation", "review"), way("review", "approval")]
    );

    // The review asked for changes, so the approval came by way of them.
    step(&mut run, "fixes", WorkflowStepStatus::Completed);
    run.steps[3].started_at = run.steps[1].ended_at.clone().unwrap();
    run.steps[2].started_at = now().to_string();
    assert_eq!(
        taken(&run),
        [
            way("implementation", "review"),
            way("review", "fixes"),
            way("fixes", "approval"),
        ]
    );
    run.steps.clear();
    assert_eq!(taken(&run), []);
}

#[test]
fn a_plan_is_laid_out_as_the_run_that_follows_it() {
    for run in runs() {
        let plan = run.plan.as_ref().unwrap();
        let flow = Flow::of_plan(plan, &METRICS);
        assert_eq!(shape(&flow), shape(&Flow::new(&run, &METRICS)));
        assert!(flow.edges.iter().all(|edge| !edge.taken));
    }
}

#[test]
fn nothing_moves_while_a_run_goes_on() {
    for mut run in runs() {
        let shown = run.clone();
        let before = Flow::new(&shown, &METRICS);
        check(&before, &METRICS);
        let long = "A name, a model or a reason far too long for its card. ".repeat(20);

        // From before its first step to after its last, whatever each took.
        run.steps.clear();
        assert_eq!(shape(&Flow::new(&run, &METRICS)), shape(&before));
        for name in before.nodes.iter().map(|node| node.step.name) {
            step(&mut run, name, WorkflowStepStatus::Failed);
            assert_eq!(shape(&Flow::new(&run, &METRICS)), shape(&before));
            let record = run.steps.last_mut().unwrap();
            record.status = WorkflowStepStatus::Completed;
            record.attempts = 12;
            record.detail = Some(long.clone());
        }
        // A step that is started again is the last of them.
        run.steps.reverse();
        for step in &mut run.plan.as_mut().unwrap().steps {
            step.model_selection = None;
            step.question = None;
        }
        run.run.status = WorkflowRunStatus::Completed;
        run.run.ended_at = Some(now().to_string());
        assert_eq!(shape(&Flow::new(&run, &METRICS)), shape(&before));

        // Names decide nothing but which step is which.
        let mut text = serde_json::to_string(&shown.plan).unwrap();
        for name in before.nodes.iter().map(|node| node.step.name) {
            text = text.replace(&format!("\"{name}\""), &format!("\"{name} {long}\""));
        }
        run.steps.clear();
        run.plan = serde_json::from_str(&text).unwrap();
        assert_eq!(shape(&Flow::new(&run, &METRICS)), shape(&before));
    }
}

#[test]
fn workers_take_the_place_of_the_step_that_stood_for_them() {
    let mut run = splitting_run(now());
    let before = run.clone();
    let flow = Flow::new(&before, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("split", 0., 30.),
            ("worker", 1., 30.),
            ("changes", 2., 30.),
            ("merge", 3., 30.),
        ]
    );
    let width = flow.width;

    // They sit above each other in its column, in the order of their numbers,
    // and what comes before and after them stays in its own.
    split(&mut run, 3);
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("split", 0., 130.),
            ("worker-1", 1., 30.),
            ("worker-2", 1., 130.),
            ("worker-3", 1., 230.),
            ("changes", 2., 130.),
            ("merge", 3., 130.),
        ]
    );
    assert_eq!((flow.width, flow.height), (width, 260.));
    assert_eq!(flow.edges.len(), 7);
    assert_eq!(flow.right_of(2), Some(4));
    check(&flow, &METRICS);

    // As many as there can be still fit.
    let mut run = splitting_run(now());
    split(&mut run, 20);
    check(&Flow::new(&run, &METRICS), &METRICS);

    // With nothing in the list, the steps before and after it stand alone.
    let mut run = splitting_run(now());
    split(&mut run, 0);
    let flow = Flow::new(&run, &METRICS);
    assert!(flow.nodes.iter().all(|node| node.step.name != "worker"));
    check(&flow, &METRICS);
}

#[test]
fn a_step_is_found_by_its_name_wherever_the_run_is() {
    let mut run = joined_run(now());
    let place = |run: &WorkflowRunDetail| {
        let flow = Flow::new(run, &METRICS);
        let node = flow.node("second-implementation").unwrap();
        (node.x, node.y, node.step.taken.map(|step| step.attempts))
    };
    assert_eq!(place(&run), (240., 100., Some(2)));
    run.steps.clear();
    assert_eq!(place(&run), (240., 100., None));
    assert_eq!(Flow::new(&run, &METRICS).node("gone"), None);
}

#[test]
fn the_arrows_follow_the_ways_to_the_nearest_step() {
    let run = joined_run(now());
    let flow = Flow::new(&run, &METRICS);
    let named = |name: &str| {
        let steps = flow.nodes.iter();
        steps
            .map(|node| node.step.name)
            .position(|step| step == name)
    };
    let right = |name: &str| flow.right_of(named(name)?);
    let left = |name: &str| flow.left_of(named(name)?);
    assert_eq!(right("second-setup"), named("second-implementation"));
    assert_eq!(right("second-checks"), named("comparison"));
    assert_eq!(right("comparison"), None);
    // Both branches are as near, and the first in the plan counts.
    assert_eq!(left("comparison"), named("first-checks"));
    assert_eq!(left("second-setup"), None);

    // A way that passes a step over leads further than the one that does not.
    let run = branching_run(now());
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(flow.right_of(1), Some(2));
    assert_eq!(flow.left_of(3), Some(2));
    // A branch that ends still has steps beside it.
    let run = planned(&[
        ("a", &[&["b"], &["c"]]),
        ("b", &[&["d"]]),
        ("c", &[]),
        ("d", &[]),
    ]);
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(flow.right_of(2), Some(3));
}

#[test]
fn without_a_plan_the_steps_stand_after_each_other() {
    let mut run = joined_run(now());
    run.plan = None;
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("first-setup", 0., 30.),
            ("second-setup", 1., 30.),
            ("first-implementation", 2., 30.),
            ("first-checks", 3., 30.),
            ("second-implementation", 4., 30.),
        ]
    );
    assert_eq!(flow.edges, []);
    assert_eq!((flow.right_of(1), flow.left_of(1)), (Some(2), Some(0)));
    assert_eq!((flow.width, flow.height), (1160., 60.));
    check(&flow, &METRICS);

    // Before its first step there is nothing to show.
    run.steps.clear();
    let flow = Flow::new(&run, &METRICS);
    assert!(flow.nodes.is_empty());
    assert_eq!((flow.width, flow.height), (0., 0.));
}

#[test]
fn a_plan_the_server_would_refuse_still_shows_every_step() {
    // A path back, one to no step, and a step no path leads to.
    let mut run = planned(&[
        ("a", &[&["b"], &["gone"]]),
        ("d", &[&["c"]]),
        ("b", &[&["a"], &["b"], &["c"]]),
        ("c", &[&["a", "c"]]),
    ]);
    step(&mut run, "newer", WorkflowStepStatus::Running);
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("a", 0., 30.),
            ("d", 3., 30.),
            ("b", 1., 30.),
            ("c", 2., 30.),
            ("newer", 4., 30.),
        ]
    );
    assert_eq!(flow.edges.len(), 2);
    check(&flow, &METRICS);
}

#[test]
fn steps_never_overlap_and_edges_never_cross_one_in_any_plan() {
    // A pseudorandom sequence, the same each time.
    let mut last = 1_u32;
    let mut random = |below: u32| {
        last = last.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (last >> 16) % below
    };
    for _ in 0..500 {
        let count = 2 + random(14) as usize;
        let names: Vec<String> = (0..count).map(|step| format!("step-{step}")).collect();
        let ways: Vec<Vec<Vec<&str>>> = (0..count)
            .map(|step| {
                let later = (count - step - 1) as u32;
                if later == 0 {
                    return Vec::new();
                }
                let mut path = || vec![names[step + 1 + random(later) as usize].as_str()];
                (0..1 + step % 3).map(|_| path()).collect()
            })
            .collect();
        let ways: Vec<Vec<&[&str]>> = ways
            .iter()
            .map(|paths| paths.iter().map(Vec::as_slice).collect())
            .collect();
        let steps: Vec<(&str, &[&[&str]])> = names
            .iter()
            .zip(&ways)
            .map(|(name, paths)| (name.as_str(), paths.as_slice()))
            .collect();
        let run = planned(&steps);
        // Sizes at another font size are no whole numbers.
        let scale = 1. + random(100) as f32 / 97.;
        let metrics = Metrics {
            step_width: METRICS.step_width * scale,
            step_height: METRICS.step_height * scale,
            column_gap: METRICS.column_gap * scale,
            row_gap: METRICS.row_gap * scale,
        };
        let flow = Flow::new(&run, &metrics);
        assert_eq!(flow.nodes.len(), count);
        check(&flow, &metrics);
    }
}
