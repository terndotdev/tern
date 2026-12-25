//! A run, or the plan of one, drawn as a flow from left to right, as GitHub
//! Actions draws one: where each of its steps sits and how they lead to each
//! other. How far each step is, [`super::steps`] says.
//!
//! - Where a step sits follows from the run's plan alone, whose steps and
//!   paths stay the same for as long as the run goes on. So no update, further
//!   attempt or long name moves a step, and what is selected or scrolled to
//!   stays where it is. Only a step that works through a list changes the plan,
//!   once: when the list is there, its workers take its place in its column.
//! - A step sits right of every step that leads to it. Branches sit one above
//!   the other in the order the plan names them, and the step that joins them
//!   right of them all, in the middle of their height.
//! - An edge that passes columns over runs above or below the steps in them,
//!   never through one.
//!
//! What is no run is drawn the same way when it is a tree ([`Flow::tree`]), as
//! the threads agents started ([`crate::coordination`]).

use std::collections::HashMap;

use tern_protocol::workflow::{WorkflowPlan, WorkflowPlanStep, WorkflowRunDetail};

use super::steps::{Step, planned, steps, went_on_to};

/// How far an edge keeps from a step it passes, and from another edge that
/// passes the same column.
const LANE: f32 = 12.;

/// How many steps of a tree that one leads to stand above each other. The next
/// ones go right of them, so a flow of many is not too high to read.
const STACK: usize = 8;

/// How large a view draws a flow, in pixels. Every step is as large as any
/// other, whatever its name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub step_width: f32,
    pub step_height: f32,
    /// Between a column and the next, where edges turn.
    pub column_gap: f32,
    /// Between steps in one column. An edge that passes the column runs between
    /// them where this is at least 24, and around them otherwise.
    pub row_gap: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// A step where it sits.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node<S> {
    pub step: S,
    /// Its left edge.
    pub x: f32,
    /// Its top edge.
    pub y: f32,
}

/// A way from a step to one right of it.
#[derive(Debug, Clone, PartialEq)]
pub struct Edge<'a> {
    /// The step it leaves, in [`Flow::nodes`].
    pub from: usize,
    /// The step it leads to, in [`Flow::nodes`].
    pub to: usize,
    /// The outcomes that take it, each as
    /// [`WorkflowPath::when`](tern_protocol::workflow::WorkflowPath::when).
    pub when: Vec<Option<&'a str>>,
    /// Whether the run went this way.
    pub taken: bool,
    /// From the middle of a step's right side to the middle of the next one's
    /// left, straight across, up or down between any two.
    pub points: Vec<Point>,
}

/// A run's steps, or others, and the ways between them, with the top left at
/// 0, 0.
#[derive(Debug, Clone, PartialEq)]
pub struct Flow<'a, S = Step<'a>> {
    /// In the order of [`steps`], as a list shows them.
    pub nodes: Vec<Node<S>>,
    pub edges: Vec<Edge<'a>>,
    pub width: f32,
    pub height: f32,
    /// How large it was made.
    pub metrics: Metrics,
}

impl<'a> Flow<'a> {
    /// The flow of the run in `detail`. Steps no path leads to, which are all
    /// of them when the server can no longer build the plan, stand right of
    /// the others, one after the other and without edges.
    pub fn new(detail: &'a WorkflowRunDetail, metrics: &Metrics) -> Self {
        let mut flow = Self::place(detail.plan.as_ref(), steps(detail), metrics);
        for edge in &mut flow.edges {
            let next = flow.nodes[edge.to].step;
            edge.taken = next.taken.is_some()
                && went_on_to(detail, &flow.nodes[edge.from].step)
                    .iter()
                    .any(|step| step == next.name);
        }
        flow
    }

    /// The flow of a run that would follow `plan`.
    pub fn of_plan(plan: &'a WorkflowPlan, metrics: &Metrics) -> Self {
        Self::place(Some(plan), planned(plan), metrics)
    }

    /// `steps`, those of `plan` first and in its order, where the plan has
    /// them.
    fn place(plan: Option<&'a WorkflowPlan>, steps: Vec<Step<'a>>, metrics: &Metrics) -> Self {
        let graph = Graph::new(plan);
        let columns = graph.columns();
        Self::arrange(&graph, &columns, steps, metrics)
    }

    /// The step named `name`, such as the one to select or scroll to when the
    /// flow is opened from that step's thread.
    pub fn node(&self, name: &str) -> Option<&Node<Step<'a>>> {
        self.nodes.iter().find(|node| node.step.name == name)
    }
}

impl<'a, S> Flow<'a, S> {
    /// `steps` as a tree, where `above` has the place of the one that leads to
    /// each. That comes before it, and those without one are the first.
    pub fn tree(steps: Vec<S>, above: &[Option<usize>], metrics: &Metrics) -> Self {
        let graph = Graph::tree(above);
        let columns = graph.stacked_columns();
        Self::arrange(&graph, &columns, steps, metrics)
    }

    /// `steps` in the `columns` of `graph`, and right of them those it has not.
    fn arrange(graph: &Graph<'a>, columns: &[usize], steps: Vec<S>, metrics: &Metrics) -> Self {
        let middles = graph.middles(columns, metrics);
        let pitch = metrics.step_width + metrics.column_gap;

        let mut places = vec![None; steps.len()];
        for (at, step) in graph.steps.iter().enumerate() {
            if let Some(step) = *step {
                places[step] = Some((columns[at], middles[at]));
            }
        }
        let mut last = columns.iter().copied().max().unwrap_or(0);
        let nodes: Vec<Node<S>> = steps
            .into_iter()
            .zip(places)
            .map(|(step, place)| {
                let (column, middle) = place.unwrap_or_else(|| {
                    last += 1;
                    (last, 0.)
                });
                Node {
                    step,
                    x: (column - 1) as f32 * pitch,
                    y: middle - metrics.step_height / 2.,
                }
            })
            .collect();

        let mut flow = Self {
            nodes,
            edges: graph.edges(columns, &middles, metrics),
            width: (last as f32 * pitch - metrics.column_gap).max(0.),
            height: 0.,
            metrics: *metrics,
        };
        flow.start_at_top();
        flow
    }

    /// The step an arrow to the right leads to from the one at `at` in
    /// [`Self::nodes`]: the nearest it leads to, else the nearest right of it.
    pub fn right_of(&self, at: usize) -> Option<usize> {
        let x = self.nodes.get(at)?.x;
        let led_to = self.edges.iter().filter(|edge| edge.from == at);
        let right = (0..self.nodes.len()).filter(|&other| self.nodes[other].x > x);
        self.nearest(at, led_to.map(|edge| edge.to))
            .or_else(|| self.nearest(at, right))
    }

    /// The step an arrow to the left leads to, as [`Self::right_of`]: the
    /// nearest that leads to it, else the nearest left of it.
    pub fn left_of(&self, at: usize) -> Option<usize> {
        let x = self.nodes.get(at)?.x;
        let from = self.edges.iter().filter(|edge| edge.to == at);
        let left = (0..self.nodes.len()).filter(|&other| self.nodes[other].x < x);
        self.nearest(at, from.map(|edge| edge.from))
            .or_else(|| self.nearest(at, left))
    }

    /// The step of `others` in the column nearest to that of the one at `at`,
    /// and nearest to it in height there.
    fn nearest(&self, at: usize, others: impl Iterator<Item = usize>) -> Option<usize> {
        let away = |other: usize| {
            let (from, to) = (&self.nodes[at], &self.nodes[other]);
            ((to.x - from.x).abs(), (to.y - from.y).abs())
        };
        others.min_by(|&one, &other| {
            let (one, other) = (away(one), away(other));
            one.0.total_cmp(&other.0).then(one.1.total_cmp(&other.1))
        })
    }

    /// Moves everything down until its topmost is at 0, and takes the height.
    fn start_at_top(&mut self) {
        let points = self.edges.iter().flat_map(|edge| &edge.points);
        let (top, bottom) = self
            .nodes
            .iter()
            .map(|node| (node.y, node.y + self.metrics.step_height))
            .chain(points.map(|point| (point.y, point.y)))
            .reduce(|(top, bottom), (from, to)| (top.min(from), bottom.max(to)))
            .unwrap_or_default();
        for node in &mut self.nodes {
            node.y -= top;
        }
        for point in self.edges.iter_mut().flat_map(|edge| &mut edge.points) {
            point.y -= top;
        }
        self.height = bottom - top;
    }
}

/// The steps of `plan` column by column, as a [`Flow`] places them, for a view
/// that shows a plan before it runs. Those in one column may run at the same
/// time. A step no path leads to is left out.
pub fn stages(plan: &WorkflowPlan) -> Vec<Vec<&WorkflowPlanStep>> {
    let graph = Graph::new(Some(plan));
    let columns = graph.columns();
    let last = columns.iter().copied().max().unwrap_or(0);
    let mut stages = vec![Vec::new(); last];
    for (step, column) in graph.steps.iter().zip(columns) {
        // The start alone is no step, and in the column before the first.
        if let Some(step) = *step {
            stages[column - 1].push(&plan.steps[step]);
        }
    }
    stages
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

/// An edge that passes columns, which others keep clear of.
struct Lane {
    y: f32,
    from: usize,
    to: usize,
}

impl<'a> Graph<'a> {
    /// Leaves out what a plan the server checked never has: a path to a step
    /// that does not exist, a second step of the same name, and a path back,
    /// which would put a step right of itself.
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

    /// The tree in which each step comes after the one at its place in `above`,
    /// which is before it.
    fn tree(above: &[Option<usize>]) -> Self {
        let mut below = vec![Vec::new(); above.len() + 1];
        for (at, above) in above.iter().enumerate() {
            // One that is not before it would lead back.
            let above = above.filter(|above| *above < at);
            below[above.map_or(0, |above| above + 1)].push(at + 1);
        }
        let paths = below
            .into_iter()
            .map(|steps| vec![Path { when: None, steps }]);
        Self {
            steps: (0..=above.len()).map(|at| at.checked_sub(1)).collect(),
            paths: paths.collect(),
        }
    }

    /// The steps that `at` leads to by any path. One that several lead to comes
    /// up for each.
    fn next(&self, at: usize) -> impl Iterator<Item = usize> {
        self.paths[at]
            .iter()
            .flat_map(|path| path.steps.iter().copied())
    }

    /// Each step's column: the one after the last step that leads to it. The
    /// start is in column 0.
    fn columns(&self) -> Vec<usize> {
        let mut columns = vec![0; self.steps.len()];
        for at in 0..columns.len() {
            for next in self.next(at) {
                columns[next] = columns[next].max(columns[at] + 1);
            }
        }
        columns
    }

    /// Each step's column in a tree: the one after the step that leads to it for
    /// the first [`STACK`] of those, and for the next ones the one after all that
    /// is below these. So one more never moves another to the next column.
    fn stacked_columns(&self) -> Vec<usize> {
        let mut columns = vec![0; self.steps.len()];
        self.stack_below(0, &mut columns);
        columns
    }

    /// Gives all that is below `at` its column and says which the last is.
    fn stack_below(&self, at: usize, columns: &mut [usize]) -> usize {
        let next: Vec<usize> = self.next(at).collect();
        let mut last = columns[at];
        for stack in next.chunks(STACK) {
            let column = last + 1;
            for &step in stack {
                columns[step] = column;
                last = last.max(self.stack_below(step, columns));
            }
        }
        last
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

    /// The middle of each step's height, from the middle of the flow.
    ///
    /// A step and all that is reached only through it make a block as high as
    /// they need. In it, blocks that share columns sit one above the other, and
    /// those right of them start in the middle again, so branches never overlap
    /// and what joins them is in the middle.
    fn middles(&self, columns: &[usize], metrics: &Metrics) -> Vec<f32> {
        let gates = self.gates();
        let mut last = columns.to_vec();
        let mut within = vec![Vec::new(); columns.len()];
        for at in (1..columns.len()).rev() {
            last[gates[at]] = last[gates[at]].max(last[at]);
            within[gates[at]].push(at);
        }

        let mut heights = vec![metrics.step_height; columns.len()];
        let mut shifts = vec![0.; columns.len()];
        // A step's blocks are of later steps, so they are as high as they get.
        for at in (0..columns.len()).rev() {
            within[at].sort_by_key(|&block| (columns[block], block));
            for stack in sharing_columns(&within[at], columns, &last) {
                let gaps = metrics.row_gap * (stack.len() - 1) as f32;
                let height = stack.iter().map(|&block| heights[block]).sum::<f32>() + gaps;
                let mut top = -height / 2.;
                for &block in stack {
                    shifts[block] = top + heights[block] / 2.;
                    top += heights[block] + metrics.row_gap;
                }
                heights[at] = heights[at].max(height);
            }
        }

        let mut middles = shifts;
        for at in 1..middles.len() {
            middles[at] += middles[gates[at]];
        }
        middles
    }

    /// The ways between the steps, where the middle of the flow's height is 0.
    fn edges(&self, columns: &[usize], middles: &[f32], metrics: &Metrics) -> Vec<Edge<'a>> {
        let pitch = metrics.step_width + metrics.column_gap;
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
                let lane = lane(from, to, columns, middles, metrics, &lanes);
                if columns[to] - columns[from] > 1 {
                    lanes.push(Lane { y: lane, from, to });
                }
                let (start, end) = (middles[from], middles[to]);
                let right = columns[from] as f32 * pitch - metrics.column_gap;
                let left = (columns[to] - 1) as f32 * pitch;
                let half = metrics.column_gap / 2.;
                edges.push(Edge {
                    from: step,
                    to: next,
                    when,
                    taken: false,
                    points: line([
                        (right, start),
                        (right + half, start),
                        (right + half, lane),
                        (left - half, lane),
                        (left - half, end),
                        (left, end),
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

/// Splits `blocks`, sorted by the column they start in, where one starts right
/// of all before it.
fn sharing_columns<'b>(
    blocks: &'b [usize],
    columns: &[usize],
    last: &[usize],
) -> impl Iterator<Item = &'b [usize]> {
    let mut end = 0;
    blocks.chunk_by(move |&block, &next| {
        end = last[block].max(end);
        columns[next] <= end
    })
}

/// How high the edge between two steps passes the columns between them: as near
/// to both as it can above or below the steps there and the edges in `lanes`.
/// Two edges that leave or lead to the same step may share their way.
fn lane(
    from: usize,
    to: usize,
    columns: &[usize],
    middles: &[f32],
    metrics: &Metrics,
    lanes: &[Lane],
) -> f32 {
    let beside_step = metrics.step_height / 2. + LANE;
    let between = |at: &usize| columns[from] < columns[*at] && columns[*at] < columns[to];
    let steps = (1..columns.len()).filter(between);
    let lanes = lanes.iter().filter(|lane| {
        let apart = lane.from != from && lane.to != to;
        apart && columns[lane.from] < columns[to] && columns[from] < columns[lane.to]
    });
    let passed: Vec<(f32, f32)> = steps
        .map(|at| (middles[at], beside_step))
        .chain(lanes.map(|lane| (lane.y, LANE)))
        .collect();

    let (start, end) = (middles[from], middles[to]);
    let beside = passed.iter().flat_map(|&(y, room)| [y + room, y - room]);
    // Half a pixel, as sizes that are no whole numbers do not add up exactly.
    let clear = |y: &f32| {
        passed
            .iter()
            .all(|(passed, room)| (y - passed).abs() > room - 0.5)
    };
    let length = |y: &f32| (y - start).abs() + (y - end).abs();
    [start, end]
        .into_iter()
        .chain(beside)
        .filter(clear)
        .min_by(|one, other| length(one).total_cmp(&length(other)))
        // The place below all that is passed is clear of all of it.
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
