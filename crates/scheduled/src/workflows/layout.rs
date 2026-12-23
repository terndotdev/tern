//! A run drawn as a flow from top to bottom: where each of its steps sits and
//! how they lead to each other. How far each step is, [`super::steps`] says.
//!
//! - Where a step sits follows from the run's plan alone, whose steps and
//!   paths stay the same for as long as the run goes on. So no update, further
//!   attempt or long name moves a step, and what is selected or scrolled to
//!   stays where it is.
//! - A step sits below every step that leads to it. Branches sit side by side
//!   in the order the plan names them, and the step that joins them below them
//!   all, centered.
//! - An edge that passes over rows runs down beside the steps in them, never
//!   through one.

use std::collections::HashMap;

use tern_protocol::workflow::{WorkflowPlan, WorkflowRunDetail};

use super::steps::{Step, steps};

/// How far an edge keeps from a step it passes, and from another edge that
/// passes the same row.
const LANE: f32 = 12.;

/// How large a view draws a flow, in pixels. Every step is as large as any
/// other, whatever its name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub step_width: f32,
    pub step_height: f32,
    /// Between steps side by side. An edge that passes their row runs between
    /// them where this is at least 24, and around them otherwise.
    pub column_gap: f32,
    /// Between a row and the next, where edges turn.
    pub row_gap: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// A step where it sits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node<'a> {
    pub step: Step<'a>,
    /// Its left edge.
    pub x: f32,
    /// Its top edge.
    pub y: f32,
}

/// A way from a step to one below it.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge<'a> {
    /// The step it leaves, in [`Flow::nodes`].
    pub from: usize,
    /// The step it leads to, in [`Flow::nodes`].
    pub to: usize,
    /// The outcomes that take it, each as
    /// [`WorkflowPath::when`](tern_protocol::workflow::WorkflowPath::when).
    pub when: Vec<Option<&'a str>>,
    /// From the middle of a step's bottom to the middle of the next one's top,
    /// straight down or across between any two.
    pub points: Vec<Point>,
}

/// A run's steps and the ways between them, with the top left at 0, 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow<'a> {
    /// In the order of [`steps`], as a list shows them.
    pub nodes: Vec<Node<'a>>,
    pub edges: Vec<Edge<'a>>,
    pub width: f32,
    pub height: f32,
}

impl<'a> Flow<'a> {
    /// The flow of the run in `detail`. Steps no path leads to, which are all
    /// of them when the server can no longer build the plan, stand below the
    /// others in a column without edges.
    pub fn new(detail: &'a WorkflowRunDetail, metrics: &Metrics) -> Self {
        let graph = Graph::new(detail.plan.as_ref());
        let rows = graph.rows();
        let centers = graph.centers(&rows, metrics);
        let pitch = metrics.step_height + metrics.row_gap;

        let steps = steps(detail);
        let mut places = vec![None; steps.len()];
        for (at, step) in graph.steps.iter().enumerate() {
            if let Some(step) = *step {
                places[step] = Some((centers[at], rows[at]));
            }
        }
        let mut last = rows.iter().copied().max().unwrap_or(0);
        let nodes: Vec<Node<'a>> = steps
            .into_iter()
            .zip(places)
            .map(|(step, place)| {
                let (center, row) = place.unwrap_or_else(|| {
                    last += 1;
                    (0., last)
                });
                Node {
                    step,
                    x: center - metrics.step_width / 2.,
                    y: (row - 1) as f32 * pitch,
                }
            })
            .collect();

        let mut flow = Self {
            nodes,
            edges: graph.edges(&rows, &centers, metrics),
            width: 0.,
            height: (last as f32 * pitch - metrics.row_gap).max(0.),
        };
        flow.start_at_left(metrics);
        flow
    }

    /// The step named `name`, such as the one to select or scroll to when the
    /// flow is opened from that step's thread.
    pub fn node(&self, name: &str) -> Option<&Node<'a>> {
        self.nodes.iter().find(|node| node.step.name == name)
    }

    /// Moves everything right until its leftmost is at 0, and takes the width.
    fn start_at_left(&mut self, metrics: &Metrics) {
        let points = self.edges.iter().flat_map(|edge| &edge.points);
        let (left, right) = self
            .nodes
            .iter()
            .map(|node| (node.x, node.x + metrics.step_width))
            .chain(points.map(|point| (point.x, point.x)))
            .reduce(|(left, right), (from, to)| (left.min(from), right.max(to)))
            .unwrap_or_default();
        for node in &mut self.nodes {
            node.x -= left;
        }
        for point in self.edges.iter_mut().flat_map(|edge| &mut edge.points) {
            point.x -= left;
        }
        self.width = right - left;
    }
}

/// The steps that paths lead to from the run's start, which is 0. Every step
/// comes after those that lead to it, and the branches of a step in the order
/// the plan names them.
struct Graph<'a> {
    /// Each step's place in the plan's list. `None` for the start alone.
    steps: Vec<Option<usize>>,
    paths: Vec<Vec<Path<'a>>>,
}

struct Path<'a> {
    when: Option<&'a str>,
    /// The steps it starts, each later than the one it leaves.
    steps: Vec<usize>,
}

/// An edge that passes rows, which others keep clear of.
struct Lane {
    x: f32,
    from: usize,
    to: usize,
}

impl<'a> Graph<'a> {
    /// Leaves out what a plan the server checked never has: a path to a step
    /// that does not exist, a second step of the same name, and a path back,
    /// which would put a step below itself.
    fn new(plan: Option<&'a WorkflowPlan>) -> Self {
        let mut graph = Self {
            steps: vec![None],
            paths: vec![Vec::new()],
        };
        let Some(plan) = plan else { return graph };

        let mut index: HashMap<&str, usize> = HashMap::new();
        for (at, step) in plan.steps.iter().enumerate() {
            index.entry(&step.name).or_insert(at + 1);
        }
        let known = |steps: &[String]| -> Vec<usize> {
            let found = steps.iter().filter_map(|step| index.get(step.as_str()));
            found.copied().collect()
        };
        let mut paths = vec![vec![Path {
            when: None,
            steps: known(&plan.start),
        }]];
        paths.extend(plan.steps.iter().map(|step| {
            let paths = step.next.iter().map(|path| Path {
                when: path.when.as_deref(),
                steps: known(&path.steps),
            });
            paths.collect()
        }));

        let order = order(&paths);
        let mut place = vec![None; paths.len()];
        for (at, &step) in order.iter().enumerate() {
            place[step] = Some(at);
        }
        graph.steps = order.iter().map(|step| step.checked_sub(1)).collect();
        graph.paths = order
            .iter()
            .enumerate()
            .map(|(at, &step)| {
                let mut paths = std::mem::take(&mut paths[step]);
                for path in &mut paths {
                    let later = path.steps.iter().filter_map(|&to| place[to]);
                    path.steps = later.filter(|&to| to > at).collect();
                }
                paths
            })
            .collect();
        graph
    }

    /// The steps that `at` leads to by any path. One that several lead to comes
    /// up for each.
    fn next(&self, at: usize) -> impl Iterator<Item = usize> {
        self.paths[at]
            .iter()
            .flat_map(|path| path.steps.iter().copied())
    }

    /// Each step's row: the one below the lowest step that leads to it. The
    /// start is in row 0.
    fn rows(&self) -> Vec<usize> {
        let mut rows = vec![0; self.steps.len()];
        for at in 0..rows.len() {
            for next in self.next(at) {
                rows[next] = rows[next].max(rows[at] + 1);
            }
        }
        rows
    }

    /// The last step that every path to a step runs through, for each step: the
    /// one that branches, for the step that joins the branches. The start for
    /// itself.
    fn gates(&self) -> Vec<usize> {
        let mut gates: Vec<Option<usize>> = vec![None; self.steps.len()];
        for at in 0..gates.len() {
            for next in self.next(at) {
                // A gate comes before its step, so the later of two that
                // differ is never the one they share.
                let (mut one, mut other) = (gates[next].unwrap_or(at), at);
                while one != other {
                    let later = if one > other { &mut one } else { &mut other };
                    *later = gates[*later].unwrap_or(0);
                }
                gates[next] = Some(one);
            }
        }
        gates
            .into_iter()
            .map(|gate| gate.unwrap_or_default())
            .collect()
    }

    /// The middle of each step, from the middle of the flow.
    ///
    /// A step and all that is reached only through it make a block as wide as
    /// they need. In it, blocks that share rows sit side by side, and those
    /// below them start in the middle again, so branches never overlap and what
    /// joins them is centered.
    fn centers(&self, rows: &[usize], metrics: &Metrics) -> Vec<f32> {
        let gates = self.gates();
        let mut last = rows.to_vec();
        let mut within = vec![Vec::new(); rows.len()];
        for at in (1..rows.len()).rev() {
            last[gates[at]] = last[gates[at]].max(last[at]);
            within[gates[at]].push(at);
        }

        let mut widths = vec![metrics.step_width; rows.len()];
        let mut shifts = vec![0.; rows.len()];
        // A step's blocks are of later steps, so they are as wide as they get.
        for at in (0..rows.len()).rev() {
            within[at].sort_by_key(|&block| (rows[block], block));
            for beside in sharing_rows(&within[at], rows, &last) {
                let gaps = metrics.column_gap * (beside.len() - 1) as f32;
                let width = beside.iter().map(|&block| widths[block]).sum::<f32>() + gaps;
                let mut left = -width / 2.;
                for &block in beside {
                    shifts[block] = left + widths[block] / 2.;
                    left += widths[block] + metrics.column_gap;
                }
                widths[at] = widths[at].max(width);
            }
        }

        let mut centers = shifts;
        for at in 1..centers.len() {
            centers[at] += centers[gates[at]];
        }
        centers
    }

    /// The ways between the steps, where the flow's middle is at 0.
    fn edges(&self, rows: &[usize], centers: &[f32], metrics: &Metrics) -> Vec<Edge<'a>> {
        let pitch = metrics.step_height + metrics.row_gap;
        let mut edges = Vec::new();
        let mut lanes = Vec::new();
        for (from, paths) in self.paths.iter().enumerate() {
            // The start is no step, so no edge leaves it.
            let Some(step) = self.steps[from] else {
                continue;
            };
            let mut ways: Vec<(usize, Vec<Option<&'a str>>)> = Vec::new();
            for path in paths {
                for &to in &path.steps {
                    match ways.iter_mut().find(|(known, _)| *known == to) {
                        Some((_, when)) => when.push(path.when),
                        None => ways.push((to, vec![path.when])),
                    }
                }
            }
            for (to, when) in ways {
                let Some(next) = self.steps[to] else { continue };
                let lane = lane(from, to, rows, centers, metrics, &lanes);
                if rows[to] - rows[from] > 1 {
                    lanes.push(Lane { x: lane, from, to });
                }
                let (start, end) = (centers[from], centers[to]);
                let bottom = rows[from] as f32 * pitch - metrics.row_gap;
                let top = (rows[to] - 1) as f32 * pitch;
                let turns = (bottom + metrics.row_gap / 2., top - metrics.row_gap / 2.);
                edges.push(Edge {
                    from: step,
                    to: next,
                    when,
                    points: line([
                        (start, bottom),
                        (start, turns.0),
                        (lane, turns.0),
                        (lane, turns.1),
                        (end, turns.1),
                        (end, top),
                    ]),
                });
            }
        }
        edges
    }
}

/// The steps that `paths` lead to from the start, which is 0 and the first of
/// them: each after those that lead to it, and otherwise in the order they are
/// named. Only a path that leads back goes against it.
fn order(paths: &[Vec<Path>]) -> Vec<usize> {
    let next = |at: usize| -> Vec<usize> {
        let paths = paths[at].iter();
        paths.flat_map(|path| path.steps.iter().copied()).collect()
    };
    let mut seen = vec![false; paths.len()];
    seen[0] = true;
    // Depth first, the last named first. A step is done after all it leads to,
    // so the order is that of being done, backwards.
    let mut order = Vec::new();
    let mut open = vec![(0, next(0))];
    while let Some((at, left)) = open.last_mut() {
        match left.pop() {
            Some(step) if !seen[step] => {
                seen[step] = true;
                open.push((step, next(step)));
            }
            Some(_) => {}
            None => {
                order.push(*at);
                open.pop();
            }
        }
    }
    order.reverse();
    order
}

/// Splits `blocks`, sorted by the row they start in, where one starts below
/// all before it.
fn sharing_rows<'b>(
    blocks: &'b [usize],
    rows: &[usize],
    last: &[usize],
) -> impl Iterator<Item = &'b [usize]> {
    let mut bottom = 0;
    blocks.chunk_by(move |&block, &next| {
        bottom = last[block].max(bottom);
        rows[next] <= bottom
    })
}

/// Where the edge between two steps runs down past the rows between them: as
/// near to both as it can beside the steps there and the edges in `lanes`. Two
/// edges that leave or lead to the same step may share their way.
fn lane(
    from: usize,
    to: usize,
    rows: &[usize],
    centers: &[f32],
    metrics: &Metrics,
    lanes: &[Lane],
) -> f32 {
    let beside_step = metrics.step_width / 2. + LANE;
    let steps = (1..rows.len()).filter(|&at| rows[from] < rows[at] && rows[at] < rows[to]);
    let lanes = lanes.iter().filter(|lane| {
        let apart = lane.from != from && lane.to != to;
        apart && rows[lane.from] < rows[to] && rows[from] < rows[lane.to]
    });
    let passed: Vec<(f32, f32)> = steps
        .map(|at| (centers[at], beside_step))
        .chain(lanes.map(|lane| (lane.x, LANE)))
        .collect();

    let (start, end) = (centers[from], centers[to]);
    let beside = passed.iter().flat_map(|&(x, room)| [x + room, x - room]);
    // Half a pixel, as sizes that are no whole numbers do not add up exactly.
    let clear = |x: &f32| {
        passed
            .iter()
            .all(|(passed, room)| (x - passed).abs() > room - 0.5)
    };
    let length = |x: &f32| (x - start).abs() + (x - end).abs();
    [start, end]
        .into_iter()
        .chain(beside)
        .filter(clear)
        .min_by(|one, other| length(one).total_cmp(&length(other)))
        // The place right of all that is passed is clear of all of it.
        .unwrap_or(start)
}

/// The line through `points`, without those it does not turn at.
fn line(points: [(f32, f32); 6]) -> Vec<Point> {
    let mut line: Vec<Point> = Vec::new();
    for (x, y) in points {
        let point = Point { x, y };
        if line.last() == Some(&point) {
            continue;
        }
        if let [.., before, last] = line[..]
            && (before.x == last.x && last.x == x || before.y == last.y && last.y == y)
        {
            line.pop();
        }
        line.push(point);
    }
    line
}

#[cfg(test)]
mod tests;
