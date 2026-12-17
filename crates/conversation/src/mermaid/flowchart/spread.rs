//! Edges that meet a node on the same side, spread along it, as draw.io
//! spreads them: each gets its own point on the side, in the order that
//! crosses the fewest of them. Where the outline there is flat, an edge
//! meets it square; where it slants or curves, as beside a diamond's
//! corner or on a circle, the edge leaves square to the outline for a short
//! run and then turns square.

use std::collections::{BTreeMap, HashMap};

use selkie::layout::{LayoutNode, NodeShape, Point};

use super::{Frame, Node, Port, RADIUS, along, clear, crosses, simplify};

/// The run out of a slanted or curved outline, square to it.
const SLANT: f64 = 20.;

/// How many points a curved outline is drawn with, around a whole turn.
const ROUND: usize = 48;

/// The most edges on one side whose every order is tried; beyond it, only
/// the order of where they head and its reverse.
const ORDERS: usize = 4;

/// A route to spread: its ends, the ports it meets them by, and what it
/// keeps clear of.
pub(super) struct Route<'a> {
    pub source: &'a str,
    pub target: &'a str,
    pub ports: (Port, Port),
    pub points: Vec<Point>,
    pub others: &'a [Node],
}

/// A side of a node: its port, the way out of it, and the way along it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Side {
    pub anchor: Point,
    pub out: Point,
    pub across: Point,
}

/// How an order of a side's routes does: the runs they lie along, the
/// runs they cross, and the turns they take, fewer first.
type Score = (usize, usize, usize);

/// Which end of a route meets a side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Start,
    Finish,
}

/// Spreads the ends of `routes` that meet a node on the same side along
/// it. `nodes` are each node's box and ports, with its outline, in the
/// frame. A side whose edges cannot be spread clear of the nodes keeps
/// them on its port.
pub(super) fn spread(routes: &mut [Route], nodes: &HashMap<&str, (Node, Vec<Point>)>) {
    let mut sides: BTreeMap<(&str, Port), Vec<(usize, End)>> = BTreeMap::new();
    for (index, route) in routes.iter().enumerate() {
        sides
            .entry((route.source, route.ports.0))
            .or_default()
            .push((index, End::Start));
        sides
            .entry((route.target, route.ports.1))
            .or_default()
            .push((index, End::Finish));
    }
    for ((id, port), members) in sides {
        if members.len() < 2 {
            continue;
        }
        let Some((node, outline)) = nodes.get(id) else {
            continue;
        };
        if let Some(moved) = best(routes, &members, node, outline, port) {
            for ((index, _), points) in members.iter().zip(moved) {
                if let Some(route) = routes.get_mut(*index) {
                    route.points = points;
                }
            }
        }
    }
}

/// The routes of `members` moved to their own points on `port`'s side of
/// `node`, the side cut evenly: of the orders tried, the one whose routes
/// run along the fewest other runs, then cross the fewest, then turn the
/// fewest times. `None` when none keeps every route clear of the nodes.
fn best(
    routes: &[Route],
    members: &[(usize, End)],
    node: &Node,
    outline: &[Point],
    port: Port,
) -> Option<Vec<Vec<Point>>> {
    let (out, across) = directions(port);
    let side = Side {
        anchor: anchor(node, port),
        out,
        across,
    };
    let half = match port {
        Port::East | Port::West => (node.bottom - node.top) / 2.,
        Port::North | Port::South => (node.right - node.left) / 2.,
    };
    // The side cut into one more part than it has edges, as draw.io
    // spreads them.
    let count = members.len();
    let offsets: Vec<f64> = (1..=count)
        .map(|i| 2. * half * i as f64 / (count as f64 + 1.) - half)
        .collect();
    let attachments: Vec<(Point, Option<Point>)> = offsets
        .iter()
        .map(|offset| attach(outline, side, *offset))
        .collect::<Option<_>>()?;

    // First the order of where the routes head along the side.
    let mut order: Vec<usize> = (0..count).collect();
    let heading = |member: &(usize, End)| {
        routes
            .get(member.0)
            .map_or(0., |route| dot(toward(&route.points, member.1), across))
    };
    order.sort_by(|a, b| heading(&members[*a]).total_cmp(&heading(&members[*b])));

    let mut best: Option<(Score, Vec<Vec<Point>>)> = None;
    for permutation in orders(count) {
        let Some(moved) = arrange(routes, members, &order, &permutation, &attachments, side) else {
            continue;
        };
        let (overlaps, crossings) = tangles(routes, members, &moved);
        let bends = moved
            .iter()
            .map(|points| points.len().saturating_sub(2))
            .sum();
        let score = (overlaps, crossings, bends);
        if best.as_ref().is_none_or(|(least, _)| score < *least) {
            best = Some((score, moved));
        }
    }
    best.map(|(_, moved)| moved)
}

/// The routes of `members` moved to `attachments`, the one `order` puts
/// at `permutation`'s first place to the first, and so on, or `None` when
/// one would turn back on itself or run through a node.
fn arrange(
    routes: &[Route],
    members: &[(usize, End)],
    order: &[usize],
    permutation: &[usize],
    attachments: &[(Point, Option<Point>)],
    side: Side,
) -> Option<Vec<Vec<Point>>> {
    let mut moved = Vec::with_capacity(members.len());
    for (attachment, which) in attachments.iter().zip(permutation) {
        let member = *order.get(*which)?;
        let (index, end) = *members.get(member)?;
        let route = routes.get(index)?;
        let points = shifted(&route.points, end, side, *attachment)?;
        if !clear(&points, route.others) {
            return None;
        }
        moved.push((member, points));
    }
    moved.sort_by_key(|(member, _)| *member);
    Some(moved.into_iter().map(|(_, points)| points).collect())
}

/// The orders `count` routes are tried in: every one for a few, the first
/// the one given; for more, that one and its reverse.
fn orders(count: usize) -> Vec<Vec<usize>> {
    let first: Vec<usize> = (0..count).collect();
    if count > ORDERS {
        let reverse = first.iter().rev().copied().collect();
        return vec![first, reverse];
    }
    let mut all = Vec::new();
    permute(&mut Vec::with_capacity(count), count, &mut all);
    all
}

fn permute(prefix: &mut Vec<usize>, count: usize, all: &mut Vec<Vec<usize>>) {
    if prefix.len() == count {
        all.push(prefix.clone());
        return;
    }
    for next in 0..count {
        if !prefix.contains(&next) {
            prefix.push(next);
            permute(prefix, count, all);
            prefix.pop();
        }
    }
}

/// How many runs of the routes `members` would take, `moved`, lie along
/// another route's, and how many cross one.
fn tangles(routes: &[Route], members: &[(usize, End)], moved: &[Vec<Point>]) -> (usize, usize) {
    let mut count = (0, 0);
    let mut tally = |first: &[Point], second: &[Point]| {
        for a in first.windows(2) {
            for b in second.windows(2) {
                count.0 += usize::from(along(a[0], a[1], b[0], b[1]));
                count.1 += usize::from(crosses(a[0], a[1], b[0], b[1]));
            }
        }
    };
    for (i, points) in moved.iter().enumerate() {
        // Each other route once, and each pair of moved routes once.
        for (other, route) in routes.iter().enumerate() {
            if !members.iter().any(|(member, _)| *member == other) {
                tally(points, &route.points);
            }
        }
        for later in &moved[i + 1..] {
            tally(points, later);
        }
    }
    count
}

/// Where the route heads along the side after leaving it: the point
/// after its first turn, else its other end.
fn toward(points: &[Point], end: End) -> Point {
    let at = |i: usize| match end {
        End::Start => points.get(i),
        End::Finish => points.len().checked_sub(i + 1).and_then(|i| points.get(i)),
    };
    at(2).or_else(|| at(1)).copied().unwrap_or_default()
}

/// `points` with its `end` moved from `side`'s port to `attachment`: the point
/// on the outline, and where a run square to a slanted outline ends.
/// `None` when the route would turn back on itself.
fn shifted(
    points: &[Point],
    end: End,
    side: Side,
    attachment: (Point, Option<Point>),
) -> Option<Vec<Point>> {
    let Side {
        anchor,
        out,
        across,
    } = side;
    let mut points = points.to_vec();
    if end == End::Finish {
        points.reverse();
    }
    // A straight route gets a step in its middle, so each end can move.
    if let [a, b] = points.as_slice() {
        let middle = Point::new((a.x + b.x) / 2., (a.y + b.y) / 2.);
        points = vec![*a, middle, middle, *b];
    }
    let (on, slant) = attachment;
    let from = slant.unwrap_or(on);
    let by = dot(sub(from, anchor), across);
    let next = add(*points.get(1)?, scale(across, by));
    // Out of the side far enough to turn.
    if dot(sub(next, from), out) < RADIUS {
        return None;
    }
    if let Some(after) = points.get(2) {
        let before = dot(sub(*after, points[1]), across);
        let now = dot(sub(*after, next), across);
        if before.abs() > 0.5 && before * now < 0. {
            return None;
        }
    }
    let mut moved = vec![on];
    moved.extend(slant);
    moved.push(next);
    moved.extend_from_slice(&points[2..]);
    let mut moved = simplify(moved);
    if end == End::Finish {
        moved.reverse();
    }
    Some(moved)
}

/// Where an edge `offset` along `side` from its port meets `outline`,
/// coming in square to the side, and, when the outline there is not square
/// to that, where a run square to the outline ends.
pub(super) fn attach(outline: &[Point], side: Side, offset: f64) -> Option<(Point, Option<Point>)> {
    let Side {
        anchor,
        out,
        across,
    } = side;
    let far = 1e4;
    let origin = add(add(anchor, scale(across, offset)), scale(out, far));
    let ray = scale(out, -1.);
    let mut hits: Vec<(f64, Point)> = Vec::new();
    for (i, a) in outline.iter().enumerate() {
        let b = outline[(i + 1) % outline.len()];
        let side = sub(b, *a);
        let denominator = cross(ray, side);
        if denominator.abs() < 1e-9 {
            continue;
        }
        let rel = sub(*a, origin);
        let t = cross(rel, side) / denominator;
        let u = cross(rel, ray) / denominator;
        if t >= 0. && (-1e-9..=1. + 1e-9).contains(&u) {
            // The side's normal, turned toward where the edge comes from.
            let normal = Point::new(-side.y, side.x);
            let normal = if dot(normal, out) < 0. {
                scale(normal, -1.)
            } else {
                normal
            };
            hits.push((t, unit(normal)?));
        }
    }
    let nearest = hits.iter().map(|(t, _)| *t).fold(f64::MAX, f64::min);
    if nearest == f64::MAX {
        return None;
    }
    // At a corner both sides are met: the edge comes in between them.
    let normal = hits
        .iter()
        .filter(|(t, _)| *t - nearest < 1e-6)
        .fold(Point::new(0., 0.), |sum, (_, normal)| add(sum, *normal));
    let normal = unit(normal)?;
    let on = add(origin, scale(ray, nearest));
    if dot(normal, out) > 0.99 {
        Some((on, None))
    } else {
        Some((on, Some(add(on, scale(normal, SLANT)))))
    }
}

/// The way out of `port`'s side, and the way along it.
fn directions(port: Port) -> (Point, Point) {
    match port {
        Port::East => (Point::new(1., 0.), Point::new(0., 1.)),
        Port::West => (Point::new(-1., 0.), Point::new(0., 1.)),
        Port::North => (Point::new(0., -1.), Point::new(1., 0.)),
        Port::South => (Point::new(0., 1.), Point::new(1., 0.)),
    }
}

fn anchor(node: &Node, port: Port) -> Point {
    match port {
        Port::East => node.east,
        Port::West => node.west,
        Port::North => node.north,
        Port::South => node.south,
    }
}

/// `node`'s outline as the renderer draws it, curves as many short sides,
/// in the frame.
pub(super) fn outline(frame: Frame, node: &LayoutNode) -> Vec<Point> {
    let (Some(x), Some(y)) = (node.x, node.y) else {
        return Vec::new();
    };
    let (w, h) = (node.width, node.height);
    let (cx, cy) = (x + w / 2., y + h / 2.);
    let p = Point::new;
    let arc = |center: Point, rx: f64, ry: f64, from: f64, to: f64| {
        let steps = ((to - from).abs() / std::f64::consts::TAU * ROUND as f64).ceil() as usize;
        (0..=steps.max(1))
            .map(|i| {
                let angle = from + (to - from) * i as f64 / steps.max(1) as f64;
                p(center.x + rx * angle.cos(), center.y + ry * angle.sin())
            })
            .collect::<Vec<_>>()
    };
    let pi = std::f64::consts::PI;
    let inset = w * 0.15;
    let points = match node.shape {
        NodeShape::Circle | NodeShape::DoubleCircle => {
            let r = w.max(h) / 2.;
            arc(p(cx, cy), r, r, 0., 2. * pi)
        }
        NodeShape::Ellipse => arc(p(cx, cy), w / 2., h / 2., 0., 2. * pi),
        NodeShape::Stadium => {
            let r = (h / 2.).min(w / 2.);
            let mut points = arc(p(x + w - r, cy), r, r, -pi / 2., pi / 2.);
            points.extend(arc(p(x + r, cy), r, r, pi / 2., 1.5 * pi));
            points
        }
        NodeShape::Cylinder => {
            let ry = h * 0.15;
            let mut points = arc(p(cx, y + ry), w / 2., ry, pi, 2. * pi);
            points.extend(arc(p(cx, y + h - ry), w / 2., ry, 0., pi));
            points
        }
        NodeShape::Diamond => vec![p(cx, y), p(x + w, cy), p(cx, y + h), p(x, cy)],
        NodeShape::Hexagon => vec![
            p(x + inset, y),
            p(x + w - inset, y),
            p(x + w, cy),
            p(x + w - inset, y + h),
            p(x + inset, y + h),
            p(x, cy),
        ],
        NodeShape::Trapezoid => vec![
            p(x + inset, y),
            p(x + w - inset, y),
            p(x + w, y + h),
            p(x, y + h),
        ],
        NodeShape::InvTrapezoid => vec![
            p(x, y),
            p(x + w, y),
            p(x + w - inset, y + h),
            p(x + inset, y + h),
        ],
        NodeShape::LeanRight => vec![
            p(x + inset, y),
            p(x + w, y),
            p(x + w - inset, y + h),
            p(x, y + h),
        ],
        NodeShape::LeanLeft => vec![
            p(x, y),
            p(x + w - inset, y),
            p(x + w, y + h),
            p(x + inset, y + h),
        ],
        NodeShape::Odd => vec![
            p(x, y),
            p(x + w, y),
            p(x + w - inset, cy),
            p(x + w, y + h),
            p(x, y + h),
        ],
        NodeShape::Rectangle
        | NodeShape::RoundedRect
        | NodeShape::Subroutine
        | NodeShape::HorizontalBar => vec![p(x, y), p(x + w, y), p(x + w, y + h), p(x, y + h)],
    };
    points.into_iter().map(|point| frame.to(point)).collect()
}

fn add(a: Point, b: Point) -> Point {
    Point::new(a.x + b.x, a.y + b.y)
}

fn sub(a: Point, b: Point) -> Point {
    Point::new(a.x - b.x, a.y - b.y)
}

fn scale(a: Point, by: f64) -> Point {
    Point::new(a.x * by, a.y * by)
}

fn dot(a: Point, b: Point) -> f64 {
    a.x * b.x + a.y * b.y
}

fn cross(a: Point, b: Point) -> f64 {
    a.x * b.y - a.y * b.x
}

fn unit(a: Point) -> Option<Point> {
    let len = a.x.hypot(a.y);
    (len > 1e-9).then(|| scale(a, 1. / len))
}
