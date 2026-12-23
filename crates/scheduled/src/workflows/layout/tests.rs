use jiff::Timestamp;
use tern_protocol::workflow::{
    WorkflowPath, WorkflowPlanStep, WorkflowRunStatus, WorkflowStepKind, WorkflowStepStatus,
};

use super::*;
use crate::testing::{branching_run, joined_run, sequential_run, workflow_run};

const METRICS: Metrics = Metrics {
    step_width: 200.,
    step_height: 60.,
    column_gap: 40.,
    row_gap: 40.,
};
/// From a row to the next.
const ROW: f32 = 100.;

fn now() -> Timestamp {
    "2026-12-23T09:00:00Z".parse().unwrap()
}

/// A run of each shape.
fn runs() -> [WorkflowRunDetail; 4] {
    [sequential_run, branching_run, joined_run, workflow_run].map(|run| run(now()))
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

/// Where each step sits, by its middle and its row.
fn places<'a>(flow: &Flow<'a>) -> Vec<(&'a str, f32, f32)> {
    let nodes = flow.nodes.iter();
    nodes
        .map(|node| {
            (
                node.step.name,
                node.x + METRICS.step_width / 2.,
                node.y / ROW,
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
/// below those that lead to it, and no edge through a step.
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
        assert!(from.y < to.y);
        for ends in edge.points.windows(2) {
            let [one, other] = ends else { unreachable!() };
            assert!(one.x == other.x || one.y == other.y);
            assert!(one.y <= other.y, "an edge only goes down");
            assert!(inside(one.x, one.y) && inside(other.x, other.y));
            let through = flow.nodes.iter().find(|node| {
                one.x.max(other.x) > node.x
                    && one.x.min(other.x) < node.x + metrics.step_width
                    && one.y.max(other.y) > node.y + 0.5
                    && one.y.min(other.y) < node.y + metrics.step_height - 0.5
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
fn steps_after_each_other_run_straight_down() {
    let run = sequential_run(now());
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("setup", 100., 0.),
            ("implementation", 100., 1.),
            ("checks", 100., 2.)
        ]
    );
    assert_eq!((flow.width, flow.height), (200., 260.));
    assert_eq!(
        points(&flow, "setup", "implementation"),
        [(100., 60.), (100., 100.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn branches_sit_side_by_side_and_what_joins_them_centered_below() {
    let run = joined_run(now());
    let flow = Flow::new(&run, &METRICS);
    // Each branch is in one column, in the order the plan names them.
    assert_eq!(
        places(&flow),
        [
            ("first-setup", 100., 0.),
            ("second-setup", 340., 0.),
            ("first-implementation", 100., 1.),
            ("second-implementation", 340., 1.),
            ("first-checks", 100., 2.),
            ("second-checks", 340., 2.),
            ("comparison", 220., 3.),
        ]
    );
    assert_eq!(
        points(&flow, "first-checks", "comparison"),
        [(100., 260.), (100., 280.), (220., 280.), (220., 300.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn a_join_sits_below_the_longest_branch() {
    let run = planned(&[
        ("start", &[&["long", "short"]]),
        ("long", &[&["left", "right"]]),
        ("left", &[&["inner"]]),
        ("right", &[&["inner"]]),
        ("inner", &[&["join"]]),
        ("short", &[&["join"]]),
        ("join", &[]),
    ]);
    let flow = Flow::new(&run, &METRICS);
    // Branches inside a branch widen it, and never reach into the one beside.
    assert_eq!(
        places(&flow),
        [
            ("start", 340., 0.),
            ("long", 220., 1.),
            ("left", 100., 2.),
            ("right", 340., 2.),
            ("inner", 220., 3.),
            ("short", 580., 1.),
            ("join", 340., 4.),
        ]
    );
    // The short branch goes down its own column until the join.
    assert_eq!(
        points(&flow, "short", "join"),
        [(580., 160.), (580., 380.), (340., 380.), (340., 400.)]
    );
    check(&flow, &METRICS);
}

#[test]
fn a_path_that_passes_a_step_over_runs_beside_it() {
    let run = branching_run(now());
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("implementation", 100., 0.),
            ("review", 100., 1.),
            ("fixes", 100., 2.),
            ("approval", 100., 3.),
            ("merge", 100., 4.),
        ]
    );
    assert_eq!(
        points(&flow, "review", "approval"),
        [
            (100., 160.),
            (100., 180.),
            (212., 180.),
            (212., 280.),
            (100., 280.),
            (100., 300.)
        ]
    );
    assert_eq!(flow.width, 212.);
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
    let lanes = [("a", "c"), ("b", "d"), ("c", "e")].map(|(from, to)| points(&flow, from, to)[2].0);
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
fn without_a_plan_the_steps_stand_below_each_other() {
    let mut run = joined_run(now());
    run.plan = None;
    let flow = Flow::new(&run, &METRICS);
    assert_eq!(
        places(&flow),
        [
            ("first-setup", 100., 0.),
            ("second-setup", 100., 1.),
            ("first-implementation", 100., 2.),
            ("first-checks", 100., 3.),
            ("second-implementation", 100., 4.),
        ]
    );
    assert_eq!(flow.edges, []);
    assert_eq!((flow.width, flow.height), (200., 460.));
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
            ("a", 100., 0.),
            ("d", 100., 3.),
            ("b", 100., 1.),
            ("c", 100., 2.),
            ("newer", 100., 4.),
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
