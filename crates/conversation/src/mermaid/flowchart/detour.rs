//! Ways for the edges the usual ones leave behind a node or under a label:
//! out of any side and into any other, through the gaps between the ranks
//! and between the nodes of a rank. They are routed last, around all the
//! others and their labels.

use selkie::layout::Point;

use super::{
    CLEARANCE, Candidate, Edge, MARGIN, NEAR, Node, Placed, Port, RADIUS, SPREAD, STUB, comes_near,
    crosses, gap_after, gap_before, label_point, length, runs,
};

/// How near a node an edge may pass before it reads as touching it.
const BESIDE: f64 = 10.;

/// How far out of its way an edge goes to save a turn.
const TURN: f64 = 40.;

/// How much further out than it must a way around every node runs, for when
/// other routes are there, or, for the last two, labels on them.
const FURTHER: [f64; 5] = [0., SPREAD, 2. * SPREAD, 28., 56.];

/// The most gaps between nodes an edge is tried in, the nearest first.
const GAPS: usize = 4;

/// The box of a label on an edge, in the frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Label {
    center: Point,
    /// Half its width and half its height.
    half: Point,
}

impl Label {
    /// The label of an edge along `points`, `half` as large as its box.
    pub(super) fn on(points: &[Point], half: Point) -> Self {
        Self {
            center: label_point(points),
            half,
        }
    }

    /// Whether it lies over a part of the box from `low` to `high`.
    fn over(&self, low: Point, high: Point) -> bool {
        self.center.x + self.half.x > low.x
            && self.center.x - self.half.x < high.x
            && self.center.y + self.half.y > low.y
            && self.center.y - self.half.y < high.y
    }

    /// Whether it covers a part of the way along `points`.
    pub(super) fn covers(&self, points: &[Point]) -> bool {
        points.windows(2).any(|run| {
            let (a, b) = (run[0], run[1]);
            self.over(
                Point::new(a.x.min(b.x), a.y.min(b.y)),
                Point::new(a.x.max(b.x), a.y.max(b.y)),
            )
        })
    }

    pub(super) fn overlaps(&self, other: &Label) -> bool {
        let (center, half) = (other.center, other.half);
        self.over(
            Point::new(center.x - half.x, center.y - half.y),
            Point::new(center.x + half.x, center.y + half.y),
        )
    }

    fn over_node(&self, node: &Node) -> bool {
        self.over(
            Point::new(node.left, node.top),
            Point::new(node.right, node.bottom),
        )
    }
}

/// How a way does, less being better: the nodes it runs behind, then what it
/// runs too close to read (routes along it, nodes beside it, labels on it),
/// then the routes it crosses.
type Tangles = (usize, usize, usize);

/// The best way for `edge` around the nodes and what is `placed`: with the
/// fewest [`Tangles`], then the shortest, where a turn and a side it shares
/// count as longer.
pub(super) fn choose(edge: &Edge, placed: &Placed) -> Option<Candidate> {
    let mut candidates = edge.plan.candidates.clone();
    // A loop has ways of its own, and no other node to get to.
    if edge.source != edge.target {
        candidates.extend(ways(&edge.from, &edge.to, &edge.others));
    }
    // The shortest first, so the first with nothing in its way is the best.
    let mut candidates: Vec<(f64, Candidate)> = candidates
        .into_iter()
        .map(|way| (long(edge, &way, placed), way))
        .collect();
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut best: Option<(Tangles, Candidate)> = None;
    for (_, way) in candidates {
        let least = best.as_ref().map(|(least, _)| *least);
        if least == Some((0, 0, 0)) {
            break;
        }
        if let Some(fewer) = tangles(edge, &way, placed, least) {
            best = Some((fewer, way));
        }
    }
    best.map(|(_, way)| way)
}

/// How long `way` is, with what its turns and the sides it shares add.
fn long(edge: &Edge, way: &Candidate, placed: &Placed) -> f64 {
    let turns = way.points.len().saturating_sub(2);
    let shared = placed.shared(edge.source, edge.target, way.ports);
    let run: f64 = way.points.windows(2).map(|r| length(r[0], r[1])).sum();
    // To the pixel, so rounding in the layout does not decide.
    (run + (turns + shared) as f64 * TURN).round()
}

/// How `way` does, or `None` as soon as it does no better than `least`.
fn tangles(
    edge: &Edge,
    way: &Candidate,
    placed: &Placed,
    least: Option<Tangles>,
) -> Option<Tangles> {
    let better = |found: Tangles| least.is_none_or(|least| found < least);
    let (mut behind, mut close, mut crossings) = (0, 0, 0);
    for node in &edge.others {
        if comes_near(&way.points, node, BESIDE) {
            close += 1;
            behind += usize::from(comes_near(&way.points, node, MARGIN));
            if !better((behind, 0, 0)) {
                return None;
            }
        }
    }
    let own = edge.label.map(|half| Label::on(&way.points, half));
    if let Some(own) = own {
        let nodes = edge.others.iter().chain([&edge.from, &edge.to]);
        close += nodes.filter(|node| own.over_node(node)).count();
    }
    for label in &placed.labels {
        close += usize::from(label.covers(&way.points))
            + usize::from(own.is_some_and(|own| own.overlaps(label)));
    }
    let runs = runs(way, edge.source, edge.target);
    let reach = own.map_or(Point::new(0., 0.), |own| own.half);
    let reach = Point::new(reach.x.max(NEAR), reach.y.max(NEAR));
    for taken in placed.near(&way.points, reach) {
        let (a, b) = (taken.from, taken.to);
        if !better((behind, close, crossings)) {
            return None;
        }
        close += usize::from(own.is_some_and(|own| own.covers(&[a, b])));
        for run in &runs {
            close += usize::from(run.lies_along(taken));
            crossings += usize::from(crosses(run.from, run.to, a, b));
        }
    }
    let found = (behind, close, crossings);
    better(found).then_some(found)
}

/// The ways from `from` to `to`: out of each side to a gap beside the rank
/// or, from the top and the bottom, straight on, along at each level that is
/// free there, and into each side the same way.
fn ways(from: &Node, to: &Node, others: &[Node]) -> Vec<Candidate> {
    let mut ways = Vec::new();
    for (out, start, starts) in sides(from, others) {
        for (into, end, ends) in sides(to, others) {
            // The middle of both gaps, then beside it, for when a route runs
            // there.
            for k in 0..starts.len().max(ends.len()) {
                let (Some(x0), Some(x1)) = (
                    starts.get(k).or(starts.first()),
                    ends.get(k).or(ends.first()),
                ) else {
                    continue;
                };
                for y in levels(*x0, *x1, start, end, [from, to], others) {
                    let way = Candidate::new(
                        vec![
                            start,
                            Point::new(*x0, start.y),
                            Point::new(*x0, y),
                            Point::new(*x1, y),
                            Point::new(*x1, end.y),
                            end,
                        ],
                        (out, into),
                    );
                    if leaves(&way.points, from, out)
                        && leaves(
                            &way.points.iter().rev().copied().collect::<Vec<_>>(),
                            to,
                            into,
                        )
                    {
                        ways.push(way);
                    }
                }
            }
        }
    }
    ways
}

/// Each port of `node`, where it is, and where an edge leaving it can turn
/// along the rank: in the gap beside the rank, or right over the port.
fn sides(node: &Node, others: &[Node]) -> [(Port, Point, Vec<f64>); 4] {
    let beside = |gap: f64| {
        [0., SPREAD, -SPREAD]
            .into_iter()
            .map(|by| gap + by)
            .filter(|x| *x >= node.right + STUB || *x <= node.left - STUB)
            .collect()
    };
    [
        (Port::East, node.east, beside(gap_after(node, others))),
        (Port::West, node.west, beside(gap_before(node, others))),
        (Port::North, node.north, vec![node.north.x]),
        (Port::South, node.south, vec![node.south.x]),
    ]
}

/// Where an edge can run from `x0` to `x1`, across the ranks: level with one
/// of its ends, in the nearest gaps between the nodes there, and around all
/// of them.
fn levels(
    x0: f64,
    x1: f64,
    start: Point,
    end: Point,
    ends: [&Node; 2],
    others: &[Node],
) -> Vec<f64> {
    let (left, right) = (x0.min(x1), x0.max(x1));
    let mut between: Vec<(f64, f64)> = others
        .iter()
        .chain(ends)
        .filter(|node| node.right > left && node.left < right)
        .map(|node| (node.top, node.bottom))
        .collect();
    between.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut levels = vec![start.y, end.y];
    let Some(&(top, mut bottom)) = between.first() else {
        return levels;
    };
    let mut gaps = Vec::new();
    for (next, end) in &between {
        if next - bottom >= 2. * STUB {
            gaps.push((bottom + next) / 2.);
        }
        bottom = bottom.max(*end);
    }
    let middle = (start.y + end.y) / 2.;
    gaps.sort_by(|a, b| (a - middle).abs().total_cmp(&(b - middle).abs()));
    levels.extend(
        gaps.into_iter()
            .take(GAPS)
            .flat_map(|y| [y, y + SPREAD, y - SPREAD]),
    );
    levels.extend(
        FURTHER
            .iter()
            .flat_map(|by| [bottom + CLEARANCE + by, top - CLEARANCE - by]),
    );
    levels
}

/// Whether `points` leave `node` straight out of its `port`, far enough to
/// turn, and do not come back behind it.
fn leaves(points: &[Point], node: &Node, port: Port) -> bool {
    let [first, second, ..] = points else {
        return false;
    };
    let out = match port {
        Port::East => second.x - first.x,
        Port::West => first.x - second.x,
        Port::North => first.y - second.y,
        Port::South => second.y - first.y,
    };
    out >= 2. * RADIUS && !comes_near(&points[1..], node, MARGIN)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{assert_square, laid_out};
    use super::super::{Frame, Plan, Route, label_reach, tangle};
    use super::*;
    use selkie::layout::LayoutGraph;

    const DIRECTIONS: [&str; 4] = ["LR", "RL", "TD", "BT"];

    // "Pay again" back to "Ask to pay" ran up behind "Notify", which lies
    // under it, and read as two edges that are not there.
    #[test]
    fn an_edge_back_goes_around_the_node_beside_its_target() {
        for direction in DIRECTIONS {
            let (_, routes) = assert_square(&format!(
                "flowchart {direction}
                A[Order] --> B{{In stock?}}
                B -->|yes| C[Ask to pay]
                B -->|no| D[Notify]
                C --> E{{Paid?}}
                E -->|yes| F[Pack]
                E -->|declined| G[Pay again]
                F --> H[Delivered]
                G --> C"
            ));
            assert_eq!(tangled(&routes), (0, 0), "{direction}: {routes:?}");
        }
    }

    #[test]
    fn several_edges_back_go_around_the_nodes_off_each_other() {
        for direction in DIRECTIONS {
            let (_, routes) = assert_square(&format!(
                "flowchart {direction}
                A[Take] --> B[Look]
                B --> C{{Good?}}
                C -->|yes| D[Build]
                C -->|no| R[Reject]
                D --> E{{Test}}
                E -->|passed| F[Ship]
                E -->|failed| D
                R --> B
                F --> G{{Trouble?}}
                G -->|yes| H[Roll back]
                G -->|no| I[Done]
                H --> D
                H --> B"
            ));
            assert_eq!(tangled(&routes).0, 0, "{direction}: {routes:?}");
        }
    }

    #[test]
    fn an_edge_along_a_rank_goes_around_the_node_between() {
        for direction in DIRECTIONS {
            // A group laid out across the diagram has its nodes in one rank.
            let across = if matches!(direction, "LR" | "RL") {
                "TB"
            } else {
                "LR"
            };
            let (_, routes) = assert_square(&format!(
                "flowchart {direction}
                subgraph S [Group]
                  direction {across}
                  A[One] --> B[Two]
                  B --> C[Six]
                  C --> A
                end"
            ));
            assert_eq!(tangled(&routes), (0, 0), "{direction}: {routes:?}");
        }
    }

    /// How many pairs of runs of different routes lie along each other, and
    /// how many cross.
    fn tangled(routes: &[Route]) -> (usize, usize) {
        let mut count = (0, 0);
        for (i, first) in routes.iter().enumerate() {
            for second in &routes[i + 1..] {
                let (along, across) = tangle(&first.points, &second.points);
                count = (count.0 + along, count.1 + across);
            }
        }
        count
    }

    /// Checks that no label of `graph` lies on another or on the route of
    /// another edge.
    fn assert_labels_apart(graph: &LayoutGraph, routes: &[Route]) {
        let frame = Frame(graph.options.direction);
        let labels: Vec<(&Route, Vec<Point>, Label)> = routes
            .iter()
            .filter_map(|route| {
                let edge = graph.edges.iter().find(|edge| edge.id == route.id)?;
                let (width, height) = label_reach(edge.label.as_deref()?, false);
                let points: Vec<Point> = route.points.iter().map(|p| frame.to(*p)).collect();
                let label = Label::on(&points, frame.extent(width, height));
                Some((route, points, label))
            })
            .collect();
        assert_eq!(labels.len(), routes.len());
        for (i, (route, points, label)) in labels.iter().enumerate() {
            for (other, around, beside) in &labels[i + 1..] {
                let (id, other) = (&route.id, &other.id);
                assert!(!label.overlaps(beside), "{id} and {other}: {routes:?}");
                assert!(!label.covers(around), "{id} on {other}: {routes:?}");
                assert!(!beside.covers(points), "{other} on {id}: {routes:?}");
            }
        }
    }

    #[test]
    fn edges_between_the_same_nodes_keep_their_labels_apart() {
        let pairs = [
            "A -->|first| B\nA -->|second| B",
            "A -->|first| B\nA -->|second| B\nA -->|the third one| B",
            "A -->|there| B\nB -->|back| A",
            "A -->|there| B\nA -->|there again| B\nB -->|and back| A",
            "A -->|one| B\nA -->|two| B\nA -->|three| B\nA -->|four| B\nA -->|five| B",
        ];
        for direction in DIRECTIONS {
            for edges in pairs {
                let (graph, routes) = assert_square(&format!("flowchart {direction}\n{edges}"));
                assert_labels_apart(&graph, &routes);
            }
        }
    }

    #[test]
    fn the_same_layout_gets_the_same_routes() {
        let source = "flowchart LR
            A -->|one| B\nA -->|two| B\nB --> C\nB --> D\nC --> E\nD --> E\nE --> C\nE --> B";
        let (graph, routes, _) = laid_out(source);
        for _ in 0..4 {
            let again = super::super::route(&mut graph.clone(), &Default::default(), false);
            assert_eq!(again, routes);
        }
    }

    fn node(left: f64, top: f64, right: f64, bottom: f64) -> Node {
        let (x, y) = ((left + right) / 2., (top + bottom) / 2.);
        Node {
            left,
            top,
            right,
            bottom,
            east: Point::new(right, y),
            west: Point::new(left, y),
            north: Point::new(x, top),
            south: Point::new(x, bottom),
        }
    }

    // The renderer can lay one node over another, and then no way is clear.
    #[test]
    fn with_no_clear_way_an_edge_runs_behind_the_fewest_nodes() {
        let (from, to) = (node(0., 0., 40., 40.), node(200., 0., 240., 40.));
        let over_target = node(190., -10., 250., 50.);
        let between = node(100., -10., 140., 50.);
        let straight = Candidate::new(vec![from.east, to.west], (Port::East, Port::West));
        let edge = Edge {
            index: 0,
            source: "A",
            target: "B",
            plan: Plan {
                candidates: vec![straight],
                fallback: 0,
                order: (0, 0.),
            },
            from,
            to,
            others: vec![over_target, between],
            label: None,
        };
        let Some(way) = choose(&edge, &Placed::default()) else {
            panic!("the edge has a way");
        };
        assert!(comes_near(&way.points, &over_target, MARGIN));
        assert!(!comes_near(&way.points, &between, MARGIN), "{way:?}");
    }
}
