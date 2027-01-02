//! A flowchart drawn as draw.io draws one: each edge leaves and enters a
//! node square on at one of its four ports, the middle of a side or a
//! diamond's corner, and turns at right angles with rounded corners. The
//! renderer lays the nodes out; the edges are routed here.

use std::collections::{HashMap, HashSet};

use selkie::diagrams::flowchart::FlowchartDb;
use selkie::layout::{
    CharacterSizeEstimator, LayoutDirection, LayoutGraph, LayoutNode, NodeShape, Point,
    SizeEstimator, ToLayoutGraph, layout,
};
use selkie::render::{RenderConfig, SvgRenderer};

use super::{style, text};
use detour::Label;

mod detour;
mod spread;

/// The radius of a turn.
const RADIUS: f64 = 7.;

/// How far a loop back runs clear of the nodes it passes.
const CLEARANCE: f64 = 20.;

/// The shortest straight run into a node, so its arrowhead lies on a line.
const STUB: f64 = 16.;

/// The shortest run a label sits on.
const LABEL_RUN: f64 = 40.;

/// The room kept around a node an edge passes.
const MARGIN: f64 = 4.;

/// How far apart two routes running side by side are kept.
const SPREAD: f64 = 8.;

/// How close two parallel runs may come before they read as one line.
const NEAR: f64 = 4.;

/// The SVG of `db` with its edges routed square, or `None` when it cannot
/// be laid out or drawn. With `wide`, its labels get the room wide letters
/// take; without, it keeps the renderer's own layout.
pub(super) fn render(db: &FlowchartDb, config: &RenderConfig, wide: bool) -> Option<String> {
    let sizes: &dyn SizeEstimator = if wide {
        &text::Sizes
    } else {
        &CharacterSizeEstimator::default()
    };
    let graph = db.to_layout_graph(sizes).ok()?;
    let mut graph = layout(graph).ok()?;
    let clusters: HashSet<&str> = db.subgraphs().iter().map(|s| s.id.as_str()).collect();
    let routes = route(&mut graph, &clusters, wide);
    // The renderer draws an edge as the first one with its id or between the
    // same nodes, which gave every edge between two nodes the label, arrows
    // and stroke of the first. Without nodes, it goes by the id.
    for edge in &mut graph.edges {
        edge.sources.clear();
        edge.targets.clear();
    }
    let svg = SvgRenderer::new(config.clone())
        .render_flowchart(db, &graph)
        .ok()?;
    let svg = draw_routes(svg, &routes);
    Some(if wide { style::widen_labels(&svg) } else { svg })
}

/// An edge's route: the edge's id and its points, in the diagram's frame.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Route {
    pub id: String,
    pub points: Vec<Point>,
}

/// Where a node's edges meet it, in the frame where ranks run left to right.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Node {
    /// The node's box: left, top, right, bottom.
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    /// Its four ports: toward the next rank, the previous one, and either
    /// side of the rank.
    east: Point,
    west: Point,
    north: Point,
    south: Point,
}

impl Node {
    fn center(&self) -> Point {
        Point::new((self.left + self.right) / 2., (self.top + self.bottom) / 2.)
    }
}

/// The frame where ranks run left to right, from the diagram's direction.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Frame(LayoutDirection);

impl Frame {
    /// `p` in the frame.
    fn to(self, p: Point) -> Point {
        match self.0 {
            LayoutDirection::LeftToRight => p,
            LayoutDirection::RightToLeft => Point::new(-p.x, p.y),
            LayoutDirection::TopToBottom => Point::new(p.y, p.x),
            LayoutDirection::BottomToTop => Point::new(-p.y, p.x),
        }
    }

    /// `p`, in the frame, back in the diagram.
    fn from(self, p: Point) -> Point {
        match self.0 {
            LayoutDirection::LeftToRight => p,
            LayoutDirection::RightToLeft => Point::new(-p.x, p.y),
            LayoutDirection::TopToBottom => Point::new(p.y, p.x),
            LayoutDirection::BottomToTop => Point::new(p.y, -p.x),
        }
    }

    /// A `width` and a `height` in the frame.
    fn extent(self, width: f64, height: f64) -> Point {
        match self.0 {
            LayoutDirection::LeftToRight | LayoutDirection::RightToLeft => {
                Point::new(width, height)
            }
            LayoutDirection::TopToBottom | LayoutDirection::BottomToTop => {
                Point::new(height, width)
            }
        }
    }

    /// `node`'s box and ports in the frame.
    fn node(self, node: &LayoutNode) -> Option<Node> {
        let (x, y) = (node.x?, node.y?);
        let (w, h) = (node.width, node.height);
        if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
            return None;
        }
        let (cx, cy) = (x + w / 2., y + h / 2.);
        // How far the shape's left and right sides sit inside its box, at
        // its middle, as the renderer draws it.
        let (half_w, half_h, inset_left, inset_right) = match node.shape {
            NodeShape::Circle | NodeShape::DoubleCircle => {
                let r = w.max(h) / 2.;
                (r, r, 0., 0.)
            }
            NodeShape::Trapezoid
            | NodeShape::InvTrapezoid
            | NodeShape::LeanRight
            | NodeShape::LeanLeft => (w / 2., h / 2., w * 0.075, w * 0.075),
            NodeShape::Odd => (w / 2., h / 2., 0., w * 0.15),
            _ => (w / 2., h / 2., 0., 0.),
        };
        let ports = [
            Point::new(cx - half_w + inset_left, cy),
            Point::new(cx + half_w - inset_right, cy),
            Point::new(cx, cy - half_h),
            Point::new(cx, cy + half_h),
        ]
        .map(|p| self.to(p));
        let corners = [
            self.to(Point::new(cx - half_w, cy - half_h)),
            self.to(Point::new(cx + half_w, cy + half_h)),
        ];
        let pick = |key: fn(&Point) -> f64, most: bool| {
            ports
                .into_iter()
                .reduce(|a, b| if (key(&b) > key(&a)) == most { b } else { a })
                .unwrap_or_default()
        };
        Some(Node {
            left: corners[0].x.min(corners[1].x),
            right: corners[0].x.max(corners[1].x),
            top: corners[0].y.min(corners[1].y),
            bottom: corners[0].y.max(corners[1].y),
            east: pick(|p| p.x, true),
            west: pick(|p| p.x, false),
            north: pick(|p| p.y, false),
            south: pick(|p| p.y, true),
        })
    }
}

/// Routes `graph`'s edges square, sets each edge's points and label to its
/// route, and moves the diagram so every route fits in it. Edges to a
/// cluster, `clusters`, keep the renderer's own path. `wide` is as in
/// [`render`].
fn route(graph: &mut LayoutGraph, clusters: &HashSet<&str>, wide: bool) -> Vec<Route> {
    let frame = Frame(graph.options.direction);
    let nodes: Vec<(String, Node)> = graph
        .nodes
        .iter()
        .filter(|node| !node.is_dummy)
        .filter_map(|node| Some((node.id.clone(), frame.node(node)?)))
        .collect();
    let find = |id: &str| nodes.iter().find(|(node, _)| node == id).map(|(_, n)| *n);
    let obstacles: Vec<(&str, Node)> = nodes
        .iter()
        .filter(|(id, _)| !clusters.contains(id.as_str()))
        .map(|(id, node)| (id.as_str(), *node))
        .collect();

    // Every edge's ways around the nodes, best first.
    let mut edges: Vec<Edge> = Vec::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        if edge.id.contains("_dummy_") {
            continue;
        }
        let (Some(source), Some(target)) = (edge.source(), edge.target()) else {
            continue;
        };
        if clusters.contains(source) || clusters.contains(target) {
            continue;
        }
        let (Some(from), Some(to)) = (find(source), find(target)) else {
            continue;
        };
        let others: Vec<Node> = obstacles
            .iter()
            .filter(|(id, _)| *id != source && *id != target)
            .map(|(_, node)| *node)
            .collect();
        // The renderer's own route, whose bends run where it kept room
        // between the ranks it crosses.
        let lanes: Vec<f64> = edge.bend_points.iter().map(|p| frame.to(*p).y).collect();
        edges.push(Edge {
            index,
            source,
            target,
            plan: plan(&from, &to, source == target, &others, &lanes),
            from,
            to,
            others,
            label: edge.label.as_deref().map(|text| {
                let (width, height) = label_reach(text, wide);
                frame.extent(width, height)
            }),
        });
    }

    // Edges between neighbouring ranks first, then the longer ones, then
    // loops and edges back: the short ones take the ports facing each other
    // and the rest find their way around them.
    edges.sort_by(|a, b| {
        a.plan
            .order
            .0
            .cmp(&b.plan.order.0)
            .then(a.plan.order.1.total_cmp(&b.plan.order.1))
    });
    let outlines: HashMap<&str, (Node, spread::Shape)> = graph
        .nodes
        .iter()
        .filter_map(|node| {
            let (_, box_) = nodes.iter().find(|(id, _)| *id == node.id)?;
            Some((node.id.as_str(), (*box_, spread::outline(frame, node))))
        })
        .collect();
    // Only a flowchart with a fault is routed again, so the others stay as
    // they are.
    let mut taken = take_ways(&edges, &outlines, None);
    let faults = Faults::of(&taken);
    if !faults.edges.is_empty() {
        let around = take_ways(&edges, &outlines, Some(&faults.edges));
        if Faults::of(&around).count() < faults.count() {
            taken = around;
        }
    }
    let planned: Vec<(usize, Vec<Point>)> = taken
        .into_iter()
        .map(|(edge, points)| (edge.index, points))
        .collect();

    // Back in the diagram's frame, with labels halfway along.
    let mut routes: Vec<(usize, Vec<Point>, Point)> = planned
        .into_iter()
        .map(|(index, points)| {
            let label = label_point(&points);
            let points = points.into_iter().map(|p| frame.from(p)).collect();
            (index, points, frame.from(label))
        })
        .collect();

    let labels: Vec<Option<String>> = routes
        .iter()
        .map(|(index, _, _)| graph.edges.get(*index).and_then(|edge| edge.label.clone()))
        .collect();
    fit(graph, &mut routes, &labels, wide);

    routes
        .into_iter()
        .filter_map(|(index, points, label)| {
            let edge = graph.edges.get_mut(index)?;
            edge.bend_points.clone_from(&points);
            edge.label_position = Some(label);
            Some(Route {
                id: edge.id.clone(),
                points,
            })
        })
        .collect()
}

/// The way each of `edges` takes, spread apart from the others where it meets
/// a node. An edge with no clear way runs behind a node, unless there are
/// edges to route `around`, by their index: then it goes around everything
/// else, as they do.
fn take_ways<'e, 'a>(
    edges: &'e [Edge<'a>],
    outlines: &HashMap<&str, (Node, spread::Shape)>,
    around: Option<&HashSet<usize>>,
) -> Vec<(&'e Edge<'a>, Vec<Point>)> {
    let mut placed = Placed::default();
    let mut chosen: Vec<(&Edge, Candidate)> = Vec::with_capacity(edges.len());
    let mut left: Vec<&Edge> = Vec::new();
    for edge in edges {
        let candidate = match around {
            Some(around) if around.contains(&edge.index) => None,
            Some(_) => placed.choose(edge),
            None => placed
                .choose(edge)
                .or_else(|| edge.plan.candidates.get(edge.plan.fallback)),
        };
        match candidate {
            Some(candidate) => {
                placed.add(edge, candidate);
                chosen.push((edge, candidate.clone()));
            }
            None => left.push(edge),
        }
    }
    let usual = chosen.len();
    for edge in left {
        if let Some(candidate) = detour::choose(edge, &placed) {
            placed.add(edge, &candidate);
            chosen.push((edge, candidate));
        }
    }

    // Edges meeting a node on the same side, each on its own point of it.
    let mut routes: Vec<spread::Route> = chosen
        .iter()
        .enumerate()
        .map(|(at, (edge, candidate))| spread::Route {
            source: edge.source,
            target: edge.target,
            ports: candidate.ports,
            points: candidate.points.clone(),
            others: &edge.others,
            detour: at >= usual,
        })
        .collect();
    spread::spread(&mut routes, outlines);
    let points: Vec<Vec<Point>> = routes.into_iter().map(|route| route.points).collect();
    chosen
        .into_iter()
        .map(|(edge, _)| edge)
        .zip(points)
        .collect()
}

/// What keeps the routes taken from being read.
struct Faults {
    /// The edges to route again, by their index.
    edges: HashSet<usize>,
    /// How many nodes edges run behind.
    behind: usize,
    /// How many edges have a label that could be another's.
    mislabeled: usize,
}

impl Faults {
    fn of(taken: &[(&Edge, Vec<Point>)]) -> Self {
        let mut faults = Self {
            edges: HashSet::new(),
            behind: 0,
            mislabeled: 0,
        };
        type Labeled<'r> = (&'r [Point], Option<Label>);
        // The routes with their labels, by the nodes they are between.
        let mut between: HashMap<[&str; 2], Vec<Labeled>> = HashMap::new();
        for (edge, points) in taken {
            let behind = |node: &&Node| comes_near(points, node, MARGIN);
            let behind = edge.others.iter().filter(behind).count();
            // An edge between the same two nodes, in either direction, whose
            // label lies on this one's or on its route, or the other way
            // around.
            let own = edge.label.map(|half| Label::on(points, half));
            let ends = [edge.source.min(edge.target), edge.source.max(edge.target)];
            let before = between.entry(ends).or_default();
            let mislabeled = before.iter().any(|(other, label)| {
                own.is_some_and(|own| own.covers(other))
                    || label.is_some_and(|label| {
                        label.covers(points) || own.is_some_and(|own| own.overlaps(&label))
                    })
            });
            before.push((points, own));
            if behind > 0 || mislabeled {
                faults.edges.insert(edge.index);
            }
            faults.behind += behind;
            faults.mislabeled += usize::from(mislabeled);
        }
        faults
    }

    fn count(&self) -> (usize, usize) {
        (self.behind, self.mislabeled)
    }
}

/// Moves the diagram right and down when a route or its label, `labels`,
/// runs above or left of it, and widens it when one runs past it, so none
/// is cut off. `wide` is as in [`render`].
fn fit(
    graph: &mut LayoutGraph,
    routes: &mut [(usize, Vec<Point>, Point)],
    labels: &[Option<String>],
    wide: bool,
) {
    let reach = |label: &Option<String>| {
        label
            .as_deref()
            .map_or((0., 0.), |text| label_reach(text, wide))
    };
    let extents: Vec<(Point, Point)> = routes
        .iter()
        .zip(labels)
        .flat_map(|((_, points, label), text)| {
            let (w, h) = reach(text);
            points
                .iter()
                .map(|p| (*p, *p))
                .chain([(
                    Point::new(label.x - w, label.y - h),
                    Point::new(label.x + w, label.y + h),
                )])
                .collect::<Vec<_>>()
        })
        .collect();
    let (min_x, min_y) = extents.iter().fold((0f64, 0f64), |(x, y), (low, _)| {
        (x.min(low.x), y.min(low.y))
    });
    let (max_x, max_y) = extents.iter().fold((0f64, 0f64), |(x, y), (_, high)| {
        (x.max(high.x), y.max(high.y))
    });
    let (dx, dy) = (-min_x, -min_y);
    if dx > 0. || dy > 0. {
        for node in &mut graph.nodes {
            node.x = node.x.map(|x| x + dx);
            node.y = node.y.map(|y| y + dy);
        }
        // The edges left on the renderer's own path move with the nodes.
        for edge in &mut graph.edges {
            for p in edge
                .bend_points
                .iter_mut()
                .chain(edge.label_position.as_mut())
            {
                p.x += dx;
                p.y += dy;
            }
        }
        for (_, points, label) in routes.iter_mut() {
            for p in points.iter_mut().chain([label]) {
                p.x += dx;
                p.y += dy;
            }
        }
    }
    graph.width = Some((graph.width.unwrap_or_default() + dx).max(max_x + dx));
    graph.height = Some((graph.height.unwrap_or_default() + dy).max(max_y + dy));
}

/// Half the width and height of the box of the label `text`, as
/// `style::widen_labels` sizes it when `wide` or else as the renderer does,
/// with a little to spare.
fn label_reach(text: &str, wide: bool) -> (f64, f64) {
    if wide {
        (style::label_width(text) / 2. + 2., 13.)
    } else {
        (text.chars().count() as f64 * 3.6 + 6., 13.)
    }
}

/// A side of a node an edge meets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Port {
    East,
    West,
    North,
    South,
}

/// A way an edge can run, and the ports it leaves and enters by.
#[derive(Debug, Clone, PartialEq)]
struct Candidate {
    points: Vec<Point>,
    ports: (Port, Port),
}

impl Candidate {
    fn new(points: Vec<Point>, ports: (Port, Port)) -> Self {
        Self {
            points: simplify(points),
            ports,
        }
    }
}

/// The ways an edge can run, best first.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    candidates: Vec<Candidate>,
    /// The candidate taken at first when none keeps clear of the nodes.
    fallback: usize,
    /// When the edge is routed: edges across a rank and forward, the
    /// shortest first, then loops, then edges back.
    order: (u8, f64),
}

/// An edge to route, and what it has to keep clear of.
struct Edge<'a> {
    index: usize,
    source: &'a str,
    target: &'a str,
    plan: Plan,
    from: Node,
    to: Node,
    /// The nodes it neither leaves nor enters.
    others: Vec<Node>,
    /// Half the size of its label's box.
    label: Option<Point>,
}

/// A run of a route, and the sides of nodes it meets when it is the
/// route's first or last run.
struct Run<'a> {
    from: Point,
    to: Point,
    sides: [Option<(&'a str, Port)>; 2],
}

impl Run<'_> {
    /// Whether this run and `other` lie along each other, and are not spread
    /// apart later.
    fn lies_along(&self, other: &Run) -> bool {
        along(self.from, self.to, other.from, other.to) && !self.meets_beside(other)
    }

    /// Whether this run and `other` end on the same side of a node, where
    /// they are spread apart once every route is taken.
    fn meets_beside(&self, other: &Run) -> bool {
        self.sides
            .iter()
            .flatten()
            .any(|side| other.sides.iter().flatten().any(|other| other == side))
    }
}

/// The runs of `candidate`, from `source` to `target`.
fn runs<'a>(candidate: &Candidate, source: &'a str, target: &'a str) -> Vec<Run<'a>> {
    let last = candidate.points.len().saturating_sub(2);
    candidate
        .points
        .windows(2)
        .enumerate()
        .map(|(i, run)| Run {
            from: run[0],
            to: run[1],
            sides: [
                (i == 0).then_some((source, candidate.ports.0)),
                (i == last).then_some((target, candidate.ports.1)),
            ],
        })
        .collect()
}

/// The routes taken so far: their runs, the ports they meet and their labels.
#[derive(Default)]
struct Placed<'a> {
    runs: Vec<Run<'a>>,
    ports: HashSet<(&'a str, Port)>,
    labels: Vec<Label>,
}

impl<'a> Placed<'a> {
    /// The best of `edge`'s candidates: of those clear of the nodes, the
    /// one running along the fewest routes already taken, then crossing
    /// the fewest, then sharing the fewest of their ports, then the
    /// earliest. Runs into the same side of a node do not count as running
    /// along each other, as they are spread apart along it. `None` when none
    /// is clear.
    fn choose<'e>(&self, edge: &'e Edge) -> Option<&'e Candidate> {
        let mut best: Option<((usize, usize, usize), &Candidate)> = None;
        for candidate in &edge.plan.candidates {
            let least = best.map(|(least, _)| least);
            if least == Some((0, 0, 0)) {
                break;
            }
            if clear(&candidate.points, &edge.others)
                && let Some(fewer) = self.tangles(edge, candidate, least)
            {
                best = Some((fewer, candidate));
            }
        }
        best.map(|(_, candidate)| candidate)
    }

    /// How many runs of the routes taken `candidate` runs along, how many it
    /// crosses, and how many of their ports it shares, or `None` as soon as
    /// that is no better than `least`.
    fn tangles(
        &self,
        edge: &Edge,
        candidate: &Candidate,
        least: Option<(usize, usize, usize)>,
    ) -> Option<(usize, usize, usize)> {
        let better = |found| least.is_none_or(|least| found < least);
        let shared = self.shared(edge.source, edge.target, candidate.ports);
        let runs = runs(candidate, edge.source, edge.target);
        let mut found = (0, 0, shared);
        for taken in self.near(&candidate.points, Point::new(NEAR, NEAR)) {
            for run in &runs {
                found.0 += usize::from(run.lies_along(taken));
                found.1 += usize::from(crosses(run.from, run.to, taken.from, taken.to));
            }
            if !better(found) {
                return None;
            }
        }
        better(found).then_some(found)
    }

    /// The runs of the routes taken in the box around `points`, `reach`
    /// further out. Most are nowhere near, which is quicker to tell here than
    /// for each run between the points.
    fn near(&self, points: &[Point], reach: Point) -> impl Iterator<Item = &Run<'a>> {
        let none = (
            Point::new(f64::MAX, f64::MAX),
            Point::new(f64::MIN, f64::MIN),
        );
        let (low, high) = points.iter().fold(none, |(low, high), p| {
            (
                Point::new(low.x.min(p.x), low.y.min(p.y)),
                Point::new(high.x.max(p.x), high.y.max(p.y)),
            )
        });
        self.runs.iter().filter(move |run| {
            let (a, b) = (run.from, run.to);
            a.x.max(b.x) >= low.x - reach.x
                && a.x.min(b.x) <= high.x + reach.x
                && a.y.max(b.y) >= low.y - reach.y
                && a.y.min(b.y) <= high.y + reach.y
        })
    }

    /// How many of `ports`, on `source` and `target`, a route taken meets.
    fn shared(&self, source: &str, target: &str, ports: (Port, Port)) -> usize {
        [(source, ports.0), (target, ports.1)]
            .into_iter()
            .filter(|key| self.ports.contains(key))
            .count()
    }

    fn add(&mut self, edge: &Edge<'a>, candidate: &Candidate) {
        let (source, target) = (edge.source, edge.target);
        self.runs.extend(runs(candidate, source, target));
        self.ports.insert((source, candidate.ports.0));
        self.ports.insert((target, candidate.ports.1));
        self.labels
            .extend(edge.label.map(|half| Label::on(&candidate.points, half)));
    }
}

/// How many pairs of runs of `first` and `second` lie along each other,
/// and how many cross.
fn tangle(first: &[Point], second: &[Point]) -> (usize, usize) {
    let mut count = (0, 0);
    for a in first.windows(2) {
        for b in second.windows(2) {
            count.0 += usize::from(along(a[0], a[1], b[0], b[1]));
            count.1 += usize::from(crosses(a[0], a[1], b[0], b[1]));
        }
    }
    count
}

/// Whether the runs `a` to `b` and `c` to `d` lie along each other: both
/// level or both upright, less than [`NEAR`] apart, and side by side for
/// more than a pixel.
fn along(a: Point, b: Point, c: Point, d: Point) -> bool {
    let level = |p: Point, q: Point| (p.y - q.y).abs() < 0.01;
    let upright = |p: Point, q: Point| (p.x - q.x).abs() < 0.01;
    let side_by_side = |p0: f64, p1: f64, q0: f64, q1: f64| {
        p0.max(p1).min(q0.max(q1)) - p0.min(p1).max(q0.min(q1)) > 1.
    };
    if level(a, b) && level(c, d) && (a.y - c.y).abs() < NEAR {
        side_by_side(a.x, b.x, c.x, d.x)
    } else if upright(a, b) && upright(c, d) && (a.x - c.x).abs() < NEAR {
        side_by_side(a.y, b.y, c.y, d.y)
    } else {
        false
    }
}

/// Whether the runs `a` to `b` and `c` to `d`, one level and one upright,
/// cross inside both.
fn crosses(a: Point, b: Point, c: Point, d: Point) -> bool {
    let inside = |v: f64, p: f64, q: f64| v > p.min(q) + 0.5 && v < p.max(q) - 0.5;
    let level = |p: Point, q: Point| (p.y - q.y).abs() < 0.01 && (p.x - q.x).abs() >= 0.01;
    let upright = |p: Point, q: Point| (p.x - q.x).abs() < 0.01 && (p.y - q.y).abs() >= 0.01;
    if level(a, b) && upright(c, d) {
        inside(c.x, a.x, b.x) && inside(a.y, c.y, d.y)
    } else if upright(a, b) && level(c, d) {
        inside(a.x, c.x, d.x) && inside(c.y, a.y, b.y)
    } else {
        false
    }
}

/// The ways an edge from `from` to `to` can run square around `others`.
/// `lanes` are where the renderer's own route crosses the ranks between,
/// tried before going around every node.
fn plan(from: &Node, to: &Node, self_loop: bool, others: &[Node], lanes: &[f64]) -> Plan {
    let (a, b) = (from.center(), to.center());
    if self_loop {
        return Plan {
            candidates: self_loops(from),
            fallback: 0,
            order: (1, 0.),
        };
    }
    let span = to.left - from.right;
    if span >= 2. * STUB {
        // Forward: straight when level, else an elbow.
        let mut candidates = Vec::new();
        if (b.y - a.y).abs() < 0.5 {
            candidates.push(Candidate::new(
                vec![from.east, to.west],
                (Port::East, Port::West),
            ));
        }
        if (b.y - a.y).abs() > (from.bottom - a.y) && to.west.x - a.x >= STUB {
            let (port, start) = if b.y < a.y {
                (Port::North, from.north)
            } else {
                (Port::South, from.south)
            };
            candidates.push(Candidate::new(
                vec![start, Point::new(a.x, to.west.y), to.west],
                (port, Port::West),
            ));
        }
        // Along, then into the side of `to` facing `from`, when `to` lies
        // off to that side.
        let (port, end) = if b.y > a.y {
            (Port::North, to.north)
        } else {
            (Port::South, to.south)
        };
        if (end.y - from.east.y).abs() >= STUB
            && (end.y > from.east.y) == (b.y > a.y)
            && end.x - from.east.x >= STUB
        {
            candidates.push(Candidate::new(
                vec![from.east, Point::new(end.x, from.east.y), end],
                (Port::East, port),
            ));
        }
        let (after, before) = (gap_after(from, others), gap_before(to, others));
        let middle = (from.right + to.left) / 2.;
        let beside = [1., -1., 2., -2.]
            .map(|k| middle + k * SPREAD)
            .into_iter()
            .filter(|x| *x >= from.right + RADIUS && *x <= to.left - STUB);
        for x in [middle, before, after].into_iter().chain(beside) {
            candidates.push(Candidate::new(
                vec![
                    from.east,
                    Point::new(x, from.east.y),
                    Point::new(x, to.west.y),
                    to.west,
                ],
                (Port::East, Port::West),
            ));
        }
        // Across several ranks: out into the gap after `from`, along a lane
        // between the ranks' nodes, and in from the gap before `to`.
        let around = others
            .iter()
            .chain([from, to])
            .filter(|node| node.right > after && node.left < before);
        let (top, bottom) = around.fold((f64::MAX, f64::MIN), |(top, bottom), node| {
            (top.min(node.top), bottom.max(node.bottom))
        });
        let mut ways: Vec<f64> = lanes.to_vec();
        let middle = (a.y + b.y) / 2.;
        ways.sort_by(|p, q| (p - middle).abs().total_cmp(&(q - middle).abs()));
        // With no node between, there is nothing to go around.
        let outer = if top <= bottom {
            vec![(bottom + CLEARANCE, 1.), (top - CLEARANCE, -1.)]
        } else {
            Vec::new()
        };
        ways.extend(outer.iter().map(|(y, _)| *y));
        let lane = |y: f64| {
            Candidate::new(
                vec![
                    from.east,
                    Point::new(after, from.east.y),
                    Point::new(after, y),
                    Point::new(before, y),
                    Point::new(before, to.west.y),
                    to.west,
                ],
                (Port::East, Port::West),
            )
        };
        candidates.extend(ways.into_iter().map(lane));
        // The candidate taken when none keeps clear, as the outermost lane.
        let fallback = candidates.len().saturating_sub(1);
        // Beside the lanes when another route runs along one.
        let spread = lanes.iter().flat_map(|y| [y + SPREAD, y - SPREAD]).chain(
            [1., 2.]
                .into_iter()
                .flat_map(|k| outer.iter().map(move |(y, out)| y + out * k * SPREAD)),
        );
        candidates.extend(spread.map(lane));
        // Out into the gap after `from`, and along under or over `to` into
        // its side.
        for (y, end, port) in [
            (to.bottom + CLEARANCE, to.south, Port::South),
            (to.top - CLEARANCE, to.north, Port::North),
        ] {
            candidates.push(Candidate::new(
                vec![
                    from.east,
                    Point::new(after, from.east.y),
                    Point::new(after, y),
                    Point::new(end.x, y),
                    end,
                ],
                (Port::East, port),
            ));
        }
        // Out of a side and around every node between, into the same side.
        let below = b.y >= a.y;
        candidates.extend(loops_around(from, to, below, others));
        return Plan {
            candidates,
            fallback,
            order: (0, span),
        };
    }
    if to.left < from.right && to.right > from.left {
        // Across the same rank: out of the side facing the other node.
        let (start, end, ports) = if b.y >= a.y {
            (from.south, to.north, (Port::South, Port::North))
        } else {
            (from.north, to.south, (Port::North, Port::South))
        };
        let y = (start.y + end.y) / 2.;
        return Plan {
            candidates: vec![Candidate::new(
                vec![start, Point::new(start.x, y), Point::new(end.x, y), end],
                ports,
            )],
            fallback: 0,
            order: (0, span),
        };
    }
    // Back to an earlier rank: around, on the side `from` lies toward.
    let below = a.y >= b.y;
    Plan {
        candidates: loops_around(from, to, below, others),
        fallback: 0,
        order: (2, 0.),
    }
}

/// The ways a loop from a node back into itself can run: out of the top
/// or bottom and around a corner into a side, the side edges from the rank
/// before come in by first.
fn self_loops(node: &Node) -> Vec<Candidate> {
    let (left, right) = (node.left - CLEARANCE, node.right + CLEARANCE);
    let (top, bottom) = (node.top - CLEARANCE, node.bottom + CLEARANCE);
    [
        (node.north, Port::North, top, node.west, Port::West, left),
        (node.south, Port::South, bottom, node.west, Port::West, left),
        (node.north, Port::North, top, node.east, Port::East, right),
        (
            node.south,
            Port::South,
            bottom,
            node.east,
            Port::East,
            right,
        ),
    ]
    .into_iter()
    .map(|(start, out, y, end, into, x)| {
        Candidate::new(
            vec![
                start,
                Point::new(start.x, y),
                Point::new(x, y),
                Point::new(x, end.y),
                end,
            ],
            (out, into),
        )
    })
    .collect()
}

/// The ways an edge can run around every node between `from` and `to`:
/// out of a side and into the same side of `to`, below first when `below`,
/// each also a little further out for when another route runs there.
fn loops_around(from: &Node, to: &Node, below: bool, others: &[Node]) -> Vec<Candidate> {
    [below, !below]
        .into_iter()
        .flat_map(|below| {
            [0., 1., 2.].map(|k| {
                let ports = if below {
                    (Port::South, Port::South)
                } else {
                    (Port::North, Port::North)
                };
                Candidate::new(loop_back(from, to, below, k * SPREAD, others), ports)
            })
        })
        .collect()
}

/// The middle of the gap between `node`'s rank and the next, where an
/// edge leaving it turns.
fn gap_after(node: &Node, others: &[Node]) -> f64 {
    let rank = others
        .iter()
        .filter(|other| (other.center().x - node.center().x).abs() < 1.)
        .fold(node.right, |right, other| right.max(other.right));
    let next = others
        .iter()
        .filter(|other| other.left > rank)
        .fold(f64::MAX, |left, other| left.min(other.left));
    if next == f64::MAX {
        rank + STUB * 1.5
    } else {
        (rank + next) / 2.
    }
}

/// The middle of the gap between `node`'s rank and the one before, where
/// an edge entering it turns.
fn gap_before(node: &Node, others: &[Node]) -> f64 {
    let rank = others
        .iter()
        .filter(|other| (other.center().x - node.center().x).abs() < 1.)
        .fold(node.left, |left, other| left.min(other.left));
    let previous = others
        .iter()
        .filter(|other| other.right < rank)
        .fold(f64::MIN, |right, other| right.max(other.right));
    if previous == f64::MIN {
        rank - STUB * 1.5
    } else {
        (rank + previous) / 2.
    }
}

/// The route of an edge around every node between: out of `from`'s
/// bottom, under them, `spread` further out than it must, and up into
/// `to`'s bottom, or the same over the top when not `below`.
fn loop_back(from: &Node, to: &Node, below: bool, spread: f64, others: &[Node]) -> Vec<Point> {
    let (left, right) = (from.left.min(to.left), from.right.max(to.right));
    let between = others
        .iter()
        .chain([from, to])
        .filter(|node| node.right > left && node.left < right);
    let (start, end) = if below {
        let y = between.fold(f64::MIN, |y, node| y.max(node.bottom)) + CLEARANCE + spread;
        (
            vec![from.south, Point::new(from.south.x, y)],
            vec![Point::new(to.south.x, y), to.south],
        )
    } else {
        let y = between.fold(f64::MAX, |y, node| y.min(node.top)) - CLEARANCE - spread;
        (
            vec![from.north, Point::new(from.north.x, y)],
            vec![Point::new(to.north.x, y), to.north],
        )
    };
    start.into_iter().chain(end).collect()
}

/// Whether `points` keep clear of `others`.
fn clear(points: &[Point], others: &[Node]) -> bool {
    points
        .windows(2)
        .all(|run| !others.iter().any(|node| run_meets(run, node, MARGIN)))
}

/// Whether `points` run behind `node`, or no further from it than `margin`.
fn comes_near(points: &[Point], node: &Node, margin: f64) -> bool {
    points.windows(2).any(|run| run_meets(run, node, margin))
}

/// Whether `run`, its two ends, lies behind `node` or no further from it than
/// `margin`.
fn run_meets(run: &[Point], node: &Node, margin: f64) -> bool {
    let (a, b) = (run[0], run[1]);
    a.x.max(b.x) >= node.left - margin
        && a.x.min(b.x) <= node.right + margin
        && a.y.max(b.y) >= node.top - margin
        && a.y.min(b.y) <= node.bottom + margin
}

/// `points` without repeats and without points in the middle of a straight
/// run.
fn simplify(points: Vec<Point>) -> Vec<Point> {
    let mut out: Vec<Point> = Vec::with_capacity(points.len());
    for p in points {
        if out.last().is_some_and(|last| close(*last, p)) {
            continue;
        }
        if let [.., a, b] = out.as_slice()
            && ((a.x - b.x).abs() < 0.01 && (b.x - p.x).abs() < 0.01
                || (a.y - b.y).abs() < 0.01 && (b.y - p.y).abs() < 0.01)
        {
            out.pop();
        }
        out.push(p);
    }
    out
}

fn close(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01
}

/// Where a label sits on `points`: halfway along, as draw.io places one,
/// unless that falls on a run too short to hold it, then the middle of the
/// longest run.
fn label_point(points: &[Point]) -> Point {
    let total: f64 = points.windows(2).map(|run| length(run[0], run[1])).sum();
    let mut left = total / 2.;
    for run in points.windows(2) {
        let (a, b) = (run[0], run[1]);
        let len = length(a, b);
        if len > 0. && left <= len {
            if len >= LABEL_RUN {
                return Point::new(
                    a.x + (b.x - a.x) * left / len,
                    a.y + (b.y - a.y) * left / len,
                );
            }
            break;
        }
        left -= len;
    }
    let mut longest: Option<(Point, Point)> = None;
    for run in points.windows(2) {
        if longest.is_none_or(|(a, b)| length(run[0], run[1]) > length(a, b)) {
            longest = Some((run[0], run[1]));
        }
    }
    longest.map_or_else(
        || points.first().copied().unwrap_or_default(),
        |(a, b)| Point::new((a.x + b.x) / 2., (a.y + b.y) / 2.),
    )
}

fn length(a: Point, b: Point) -> f64 {
    (b.x - a.x).hypot(b.y - a.y)
}

/// The SVG path through `points`, its corners rounded.
pub(super) fn rounded_path(points: &[Point]) -> String {
    let mut d = String::new();
    let Some(first) = points.first() else {
        return d;
    };
    d.push_str(&format!("M {:.2} {:.2}", first.x, first.y));
    for (i, corner) in points.iter().enumerate().skip(1) {
        let Some(next) = points.get(i + 1) else {
            d.push_str(&format!(" L {:.2} {:.2}", corner.x, corner.y));
            break;
        };
        let prev = points[i - 1];
        let r = RADIUS
            .min(length(prev, *corner) / 2.)
            .min(length(*corner, *next) / 2.);
        let toward = |from: Point, to: Point, by: f64| {
            let len = length(from, to);
            if len == 0. {
                from
            } else {
                Point::new(
                    from.x + (to.x - from.x) * by / len,
                    from.y + (to.y - from.y) * by / len,
                )
            }
        };
        let (a, b) = (toward(*corner, prev, r), toward(*corner, *next, r));
        d.push_str(&format!(
            " L {:.2} {:.2} Q {:.2} {:.2} {:.2} {:.2}",
            a.x, a.y, corner.x, corner.y, b.x, b.y
        ));
    }
    d
}

/// `svg` with each routed edge drawn along its route, its corners rounded.
/// An end with an arrowhead stops inside it, [`style::INSET`] short of
/// the port, and takes the arrowhead whose tip reaches the port, so the
/// line's square end never shows past the point.
fn draw_routes(mut svg: String, routes: &[Route]) -> String {
    for route in routes {
        let id = format!("id=\"edge-{}\"", escape(&route.id));
        let Some(group) = svg.find(&id) else {
            continue;
        };
        let Some(start) = svg[group..].find("<path ").map(|at| group + at) else {
            continue;
        };
        let Some(end) = svg[start..].find("/>").map(|at| start + at) else {
            continue;
        };
        let tag = &svg[start..end];
        let (head, tail) = (
            tag.contains(style::START_ARROW),
            tag.contains(style::END_ARROW),
        );
        let points = inset(&route.points, head, tail);
        let Some(d) = tag.find(" d=\"").map(|at| at + 4) else {
            continue;
        };
        let Some(d_end) = tag[d..].find('"').map(|at| d + at) else {
            continue;
        };
        let tag = format!("{}{}{}", &tag[..d], rounded_path(&points), &tag[d_end..])
            // A plain edge as thick as the nodes' outlines.
            .replace(" stroke-width=\"1\"", " stroke-width=\"1.5\"")
            .replace(style::START_ARROW, style::START_ARROW_INSET)
            .replace(style::END_ARROW, style::END_ARROW_INSET);
        svg.replace_range(start..end, &tag);
    }
    svg
}

/// `points` with their first run cut short by [`style::INSET`] when
/// `head`, and their last when `tail`, each leaving some of its run.
fn inset(points: &[Point], head: bool, tail: bool) -> Vec<Point> {
    let mut points = points.to_vec();
    let cut = |end: Point, toward: Point| {
        let len = length(end, toward);
        if len <= 0. {
            return end;
        }
        let by = style::INSET.min(len / 2.);
        Point::new(
            end.x + (toward.x - end.x) * by / len,
            end.y + (toward.y - end.y) * by / len,
        )
    };
    if points.len() >= 2 {
        if head {
            points[0] = cut(points[0], points[1]);
        }
        if tail {
            let last = points.len() - 1;
            points[last] = cut(points[last], points[last - 1]);
        }
    }
    points
}

/// `text` as the renderer writes it in an attribute.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn laid_out(source: &str) -> (LayoutGraph, Vec<Route>, Vec<String>) {
        let Ok(db) = selkie::diagrams::flowchart::parse(source) else {
            panic!("{source:?} parses");
        };
        let Ok(graph) = db.to_layout_graph(&CharacterSizeEstimator::default()) else {
            panic!("{source:?} converts");
        };
        let Ok(mut graph) = layout(graph) else {
            panic!("{source:?} lays out");
        };
        let clusters: Vec<String> = db.subgraphs().iter().map(|s| s.id.clone()).collect();
        let names = clusters.iter().map(String::as_str).collect();
        let routes = route(&mut graph, &names, false);
        (graph, routes, clusters)
    }

    /// The four ports of the node `id`, in the diagram's frame.
    fn ports(graph: &LayoutGraph, id: &str) -> [Point; 4] {
        let frame = Frame(graph.options.direction);
        let Some(node) = graph.get_node(id).and_then(|node| frame.node(node)) else {
            panic!("{id} is laid out");
        };
        [node.east, node.west, node.north, node.south].map(|p| frame.from(p))
    }

    fn near(a: Point, b: Point) -> bool {
        (a.x - b.x).abs() < 0.01 && (a.y - b.y).abs() < 0.01
    }

    /// Whether `point`, in the diagram, lies on the outline of the node
    /// `id`.
    fn on_outline(graph: &LayoutGraph, id: &str, point: Point) -> bool {
        let frame = Frame(graph.options.direction);
        let Some(node) = graph.get_node(id) else {
            panic!("{id} is laid out");
        };
        let outline = spread::outline(frame, node).points;
        let p = frame.to(point);
        (0..outline.len())
            .any(|i| spread::distance(p, outline[i], outline[(i + 1) % outline.len()]) < 0.5)
    }

    /// Lays `source` out and checks that every route runs square, but for
    /// a first or last run out square to a slanted outline, from its
    /// source's outline to its target's, and through no other node.
    pub(super) fn assert_square(source: &str) -> (LayoutGraph, Vec<Route>) {
        let (graph, routes, clusters) = laid_out(source);
        assert!(!routes.is_empty(), "{source:?} has routes");
        let frame = Frame(graph.options.direction);
        for route in &routes {
            let Some(edge) = graph.edges.iter().find(|edge| edge.id == route.id) else {
                panic!("{} is an edge", route.id);
            };
            let (Some(from), Some(to)) = (edge.source(), edge.target()) else {
                panic!("{} has ends", route.id);
            };
            let points = &route.points;
            assert!(points.len() >= 2, "{}: {points:?}", route.id);
            let last = points.len() - 2;
            for (i, run) in points.windows(2).enumerate() {
                let square =
                    (run[0].x - run[1].x).abs() < 0.01 || (run[0].y - run[1].y).abs() < 0.01;
                assert!(
                    square || i == 0 || i == last,
                    "{} turns at an angle: {points:?}",
                    route.id
                );
            }
            let ends = [(from, points[0]), (to, points[last + 1])];
            for (id, end) in ends {
                assert!(
                    on_outline(&graph, id, end),
                    "{} meets {id} off its outline: {points:?}",
                    route.id
                );
            }
            if from == to {
                continue;
            }
            let others: Vec<Node> = graph
                .nodes
                .iter()
                .filter(|node| !node.is_dummy && node.id != from && node.id != to)
                .filter(|node| !clusters.contains(&node.id))
                .filter_map(|node| frame.node(node))
                .collect();
            let canonical: Vec<Point> = points.iter().map(|p| frame.to(*p)).collect();
            assert!(
                clear(&canonical, &others),
                "{} runs through a node: {points:?}",
                route.id
            );
        }
        (graph, routes)
    }

    #[test]
    fn edges_run_square_between_ports_in_every_direction() {
        for direction in ["LR", "TD", "RL", "BT"] {
            assert_square(&format!(
                "flowchart {direction}
                A[Branch] --> B{{CI passes?}}
                B -->|Yes| C[Merge queue]
                B -->|No| D[Fix and push]
                D --> B
                C --> E[(main)]
                E --> F([Release])"
            ));
        }
    }

    /// How many pairs of runs of different routes lie along each other,
    /// and how many cross.
    fn tangles(routes: &[Route]) -> (usize, usize) {
        let mut count = (0, 0);
        for (i, first) in routes.iter().enumerate() {
            for second in &routes[i + 1..] {
                let (along, across) = tangle(&first.points, &second.points);
                count = (count.0 + along, count.1 + across);
            }
        }
        count
    }

    #[test]
    fn edges_into_one_node_meet_it_at_different_sides() {
        let (graph, routes) = assert_square(
            "flowchart TD
            S([Start]) --> Q{Valid?}
            Q -->|yes| DB[(Store)]
            Q -->|no| R[/Reject/]
            DB --> H{{Hook}}
            H --> O((Done))
            R --> O",
        );
        assert_eq!(tangles(&routes), (0, 0), "{routes:?}");
        let ends = ends_on(&graph, &routes, "O");
        assert_eq!(ends.len(), 2);
        assert!(!near(ends[0].0, ends[1].0), "{ends:?}");
    }

    #[test]
    fn long_edges_and_loops_go_around_the_nodes_off_each_other() {
        let (_, routes) = assert_square(
            "graph TD
            A[Request] --> B{Cached?}
            B -->|hit| C[Return]
            B -->|miss| D[Fetch]
            D --> E[Parse]
            E --> F{Valid?}
            F -->|no| D
            F -->|yes| G[Store]
            G --> C
            A --> C
            A --> A",
        );
        assert_eq!(tangles(&routes), (0, 0), "{routes:?}");
    }

    #[test]
    fn a_route_takes_the_way_that_runs_along_no_other() {
        let taken = Candidate::new(
            vec![Point::new(0., 0.), Point::new(100., 0.)],
            (Port::East, Port::West),
        );
        let blocking = Node {
            left: 70.,
            top: 30.,
            right: 90.,
            bottom: 50.,
            east: Point::default(),
            west: Point::default(),
            north: Point::default(),
            south: Point::default(),
        };
        let edge = |candidates: Vec<Candidate>, blocked: bool| Edge {
            index: 0,
            source: "C",
            target: "B",
            plan: Plan {
                candidates,
                fallback: 0,
                order: (0, 0.),
            },
            from: blocking,
            to: blocking,
            others: [blocking].into_iter().filter(|_| blocked).collect(),
            label: None,
        };
        let mut placed = Placed::default();
        let from_a = Edge {
            source: "A",
            ..edge(Vec::new(), false)
        };
        placed.add(&from_a, &taken);
        let way =
            |from: Point, to: Point, ports: (Port, Port)| Candidate::new(vec![from, to], ports);
        // Along the route taken, into another side; across it; clear of it.
        let along = way(
            Point::new(0., 2.),
            Point::new(100., 2.),
            (Port::East, Port::South),
        );
        let across = way(
            Point::new(50., -50.),
            Point::new(50., 50.),
            (Port::South, Port::North),
        );
        let clear_of_it = way(
            Point::new(0., 40.),
            Point::new(100., 40.),
            (Port::East, Port::North),
        );
        let ways = vec![along, across.clone(), clear_of_it.clone()];
        assert_eq!(
            placed.choose(&edge(ways.clone(), false)),
            Some(&clear_of_it)
        );
        // Through a node, it is not taken however clear of the routes, and
        // crossing a route beats running along one.
        assert_eq!(placed.choose(&edge(ways, true)), Some(&across));
        // Into the side the route taken meets, it is spread apart from it,
        // so that beats crossing.
        let beside = way(
            Point::new(0., 2.),
            Point::new(100., 2.),
            (Port::East, Port::West),
        );
        let into = edge(vec![across, beside.clone()], false);
        assert_eq!(placed.choose(&into), Some(&beside));
    }

    /// The routes into or out of the node `id`, by their end on it and the
    /// point after it.
    fn ends_on(graph: &LayoutGraph, routes: &[Route], id: &str) -> Vec<(Point, Point)> {
        routes
            .iter()
            .filter_map(|route| {
                let edge = graph.edges.iter().find(|edge| edge.id == route.id)?;
                let points = &route.points;
                if edge.target() == Some(id) {
                    let n = points.len();
                    Some((points[n - 1], points[n - 2]))
                } else if edge.source() == Some(id) {
                    Some((points[0], points[1]))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Lays `source` out and checks that each side of the outline of the
    /// node `id`, from a point of it to the next, is cut into one more equal
    /// part than the edges meeting it off its ends, each square to it.
    /// Gives how many edges each side has.
    fn assert_even(source: &str, id: &str) -> (Vec<usize>, Vec<Route>) {
        let (graph, routes) = assert_square(source);
        let frame = Frame(graph.options.direction);
        let Some(node) = graph.get_node(id) else {
            panic!("{id} is laid out");
        };
        let outline = spread::outline(frame, node).points;
        let ends: Vec<(Point, Point)> = ends_on(&graph, &routes, id)
            .into_iter()
            .map(|(end, next)| (frame.to(end), frame.to(next)))
            .collect();
        let mut counts = Vec::new();
        for (i, a) in outline.iter().enumerate() {
            let b = outline[(i + 1) % outline.len()];
            let side = (b.x - a.x, b.y - a.y);
            let reach = side.0 * side.0 + side.1 * side.1;
            let mut at = Vec::new();
            for (end, next) in &ends {
                let off_ends = length(*end, *a) > 0.5 && length(*end, b) > 0.5;
                if off_ends && spread::distance(*end, *a, b) < 0.5 {
                    at.push(((end.x - a.x) * side.0 + (end.y - a.y) * side.1) / reach);
                    let run = (next.x - end.x) * side.0 + (next.y - end.y) * side.1;
                    assert!(run.abs() < 1e-6, "{source}: {end:?} to {next:?}");
                }
            }
            at.sort_by(f64::total_cmp);
            let parts = at.len() as f64 + 1.;
            for (k, t) in at.iter().enumerate() {
                let even = (k as f64 + 1.) / parts;
                assert!((t - even).abs() < 1e-6, "{source}: side {i} at {at:?}");
            }
            counts.push(at.len());
        }
        (counts, routes)
    }

    #[test]
    fn edges_on_one_side_cut_it_evenly_square_to_it() {
        for source in [
            "flowchart LR
            A[One] --> H[Hub]
            B[Two] --> H
            C[Three] --> H
            D[Four] --> H
            E[Five] --> H",
            "flowchart TD
            H[Hub] --> A[One]
            H --> B[Two]
            H --> C[Three]
            H --> D[Four]
            H --> E[Five]",
        ] {
            let (counts, routes) = assert_even(source, "H");
            assert_eq!(counts.iter().sum::<usize>(), 5, "{counts:?}");
            assert_eq!(tangles(&routes), (0, 0), "{routes:?}");
        }
        // On a diamond, each corner keeps one, and the two left over sit
        // alone in the middle of a side.
        let (counts, routes) = assert_even(
            "flowchart TD
            A[A] --> V{Valid?}
            B[B] --> V
            C[C] --> V
            V --> X[X]
            V --> Y[Y]
            V --> Z[Z]",
            "V",
        );
        assert_eq!(counts.iter().sum::<usize>(), 2, "{counts:?}");
        assert_eq!(tangles(&routes), (0, 0), "{routes:?}");
        // With nine, sides share edges from both their corners.
        let (counts, _) = assert_even(
            "flowchart TD
            A[A] --> V{Valid?}
            B[B] --> V
            C[C] --> V
            D[D] --> V
            E[E] --> V
            V --> X[X]
            V --> Y[Y]
            V --> Z[Z]
            V --> W[W]",
            "V",
        );
        assert!(counts.contains(&2), "{counts:?}");
    }

    // The renderer drew every edge between two nodes as the first of them: two
    // edges had the label "first", and none had "second".
    #[test]
    fn each_edge_between_the_same_nodes_is_drawn_as_itself() {
        let source = "flowchart LR
            A -->|first| B
            A -.->|second| B
            A ---|third| B
            B ==>|back| A";
        let Ok(db) = selkie::diagrams::flowchart::parse(source) else {
            panic!("it parses");
        };
        let Some(svg) = render(&db, &RenderConfig::default(), false) else {
            panic!("it draws");
        };
        for label in ["first", "second", "third", "back"] {
            let drawn = svg.matches(&format!(">{label}</text>")).count();
            assert_eq!(drawn, 1, "{label}: {svg}");
        }
        let path = |id: &str| {
            let (_, group) = svg.split_once(&format!("id=\"edge-{id}\""))?;
            Some(group.split_once("/>")?.0)
        };
        let dashed = |id| path(id).is_some_and(|path| path.contains("stroke-dasharray"));
        let pointed = |id| path(id).is_some_and(|path| path.contains(style::END_ARROW_INSET));
        assert!(!dashed("L-A-B-0") && dashed("L-A-B-1") && !dashed("L-A-B-2"));
        assert!(pointed("L-A-B-0") && pointed("L-A-B-1") && !pointed("L-A-B-2"));
    }

    // An edge between neighbouring ranks had a way 1.8e308 pixels out, which
    // it took when a node was in all the others: nothing could be seen of the
    // diagram.
    #[test]
    fn every_way_of_an_edge_stays_by_the_nodes() {
        let node = |left: f64, top: f64| Node {
            left,
            top,
            right: left + 80.,
            bottom: top + 40.,
            east: Point::new(left + 80., top + 20.),
            west: Point::new(left, top + 20.),
            north: Point::new(left + 40., top),
            south: Point::new(left + 40., top + 40.),
        };
        for (others, lanes) in [(vec![], vec![]), (vec![node(130., 80.)], vec![30.])] {
            for candidate in
                plan(&node(0., 0.), &node(130., 10.), false, &others, &lanes).candidates
            {
                let far = |p: &Point| p.x.abs() > 1000. || p.y.abs() > 1000.;
                assert!(!candidate.points.iter().any(far), "{candidate:?}");
            }
        }
    }

    #[test]
    fn edges_to_a_cluster_keep_their_path_and_the_rest_run_square() {
        let source = "flowchart LR
            subgraph S [Group]
              X[In] --> Y[Out]
            end
            A[Start] --> S
            Y --> A";
        assert_square(source);
        let Ok(db) = selkie::diagrams::flowchart::parse(source) else {
            panic!("it parses");
        };
        let config = RenderConfig::default();
        assert!(render(&db, &config, false).is_some_and(|svg| svg.contains("<svg")));
    }

    #[test]
    fn a_diamond_meets_its_edges_at_its_corners() {
        let node = LayoutNode::new("d", 100., 60.)
            .with_shape(NodeShape::Diamond)
            .with_position(10., 20.);
        let Some(ports) = Frame(LayoutDirection::LeftToRight).node(&node) else {
            panic!("a placed node has ports");
        };
        assert_eq!(ports.west, Point::new(10., 50.));
        assert_eq!(ports.east, Point::new(110., 50.));
        assert_eq!(ports.north, Point::new(60., 20.));
        assert_eq!(ports.south, Point::new(60., 80.));
    }

    #[test]
    fn a_slanted_side_is_met_at_its_middle() {
        let node = LayoutNode::new("r", 100., 40.)
            .with_shape(NodeShape::LeanRight)
            .with_position(0., 0.);
        let Some(ports) = Frame(LayoutDirection::LeftToRight).node(&node) else {
            panic!("a placed node has ports");
        };
        assert_eq!(ports.west, Point::new(7.5, 20.));
        assert_eq!(ports.east, Point::new(92.5, 20.));
    }

    #[test]
    fn an_edge_back_loops_under_into_the_bottom_of_its_target() {
        let (graph, routes, _) = laid_out(
            "flowchart LR
            A[Branch] --> B{CI passes?}
            B -->|No| D[Fix and push]
            D --> B",
        );
        let Some(back) = routes.iter().find(|route| {
            graph
                .edges
                .iter()
                .any(|edge| edge.id == route.id && edge.source() == Some("D"))
        }) else {
            panic!("the edge back is routed");
        };
        let [.., south] = ports(&graph, "B");
        let lowest = graph
            .nodes
            .iter()
            .map(|node| node.y.unwrap_or_default() + node.height)
            .fold(f64::MIN, f64::max);
        assert!(back.points.last().is_some_and(|p| near(*p, south)));
        assert!(back.points.iter().any(|p| p.y > lowest));
    }

    #[test]
    fn a_path_rounds_its_corners_and_ends_where_the_route_does() {
        let d = rounded_path(&[
            Point::new(0., 0.),
            Point::new(100., 0.),
            Point::new(100., 50.),
        ]);
        assert_eq!(
            d,
            "M 0.00 0.00 L 93.00 0.00 Q 100.00 0.00 100.00 7.00 L 100.00 50.00"
        );
        // A run too short for the full radius takes half of it.
        let d = rounded_path(&[Point::new(0., 0.), Point::new(6., 0.), Point::new(6., 40.)]);
        assert!(d.contains("L 3.00 0.00 Q 6.00 0.00 6.00 3.00"), "{d}");
    }

    #[test]
    fn a_label_sits_halfway_unless_that_run_is_too_short() {
        let straight = [Point::new(0., 0.), Point::new(100., 0.)];
        assert_eq!(label_point(&straight), Point::new(50., 0.));
        // Halfway is on the 20px rise, so the label takes the longest run.
        let step = [
            Point::new(0., 0.),
            Point::new(30., 0.),
            Point::new(30., 20.),
            Point::new(70., 20.),
        ];
        assert_eq!(label_point(&step), Point::new(50., 20.));
    }

    #[test]
    fn a_routed_edge_is_drawn_along_its_route() {
        let svg = "<g class=\"edge\" id=\"edge-L-A-B-0\"><path d=\"M 0 0 C 1 1, 2 2, 3 3\" \
                   class=\"edge-path\" stroke-width=\"1\"/></g>"
            .to_owned();
        let route = Route {
            id: "L-A-B-0".to_owned(),
            points: vec![Point::new(0., 0.), Point::new(10., 0.)],
        };
        assert_eq!(
            draw_routes(svg, &[route]),
            "<g class=\"edge\" id=\"edge-L-A-B-0\"><path d=\"M 0.00 0.00 L 10.00 0.00\" \
             class=\"edge-path\" stroke-width=\"1.5\"/></g>"
        );
    }

    #[test]
    fn an_arrowhead_end_stops_inside_the_head_whose_tip_meets_the_port() {
        let svg = "<g class=\"edge\" id=\"edge-L-A-B-0\"><path d=\"M 0 0\" class=\"edge-path\" \
                   marker-start=\"url(#arrow_point_start)\" marker-end=\"url(#arrow_point)\"/></g>"
            .to_owned();
        let route = Route {
            id: "L-A-B-0".to_owned(),
            points: vec![
                Point::new(0., 0.),
                Point::new(0., 40.),
                Point::new(30., 40.),
            ],
        };
        let svg = draw_routes(svg, &[route]);
        assert!(
            svg.contains("d=\"M 0.00 5.00 L 0.00 33.00 Q 0.00 40.00 7.00 40.00 L 25.00 40.00\""),
            "{svg}"
        );
        assert!(
            svg.contains("marker-start=\"url(#tern-arrow-start)\""),
            "{svg}"
        );
        assert!(svg.contains("marker-end=\"url(#tern-arrow)\""), "{svg}");
        // A run shorter than the cut keeps half of itself.
        let short = inset(&[Point::new(0., 0.), Point::new(4., 0.)], false, true);
        assert_eq!(short, vec![Point::new(0., 0.), Point::new(2., 0.)]);
    }
}
