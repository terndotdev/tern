//! Edges that meet a node on the same side, spread along it, as draw.io
//! spreads them: each gets its own point on the side, in the order that
//! crosses the fewest of them. Where the outline there is flat, an edge
//! meets it square; where it slants or curves, as beside a diamond's
//! corner or on a circle, the edge leaves square to the outline for a short
//! run and then turns square.

use std::collections::{BTreeMap, HashMap};

use selkie::layout::{LayoutNode, NodeShape, Point};

use super::{Frame, Node, Port, RADIUS, clear, simplify, tangle};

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
    /// Whether it took a way of [`super::detour`].
    pub detour: bool,
}

/// A node's outline as the renderer draws it, in the frame, and whether
/// some of it curves, drawn as many short sides.
pub(super) struct Shape {
    pub points: Vec<Point>,
    pub curved: bool,
}

/// A side of a node: its port, the way out of it, and the way along it.
#[derive(Debug, Clone, Copy)]
struct Side {
    anchor: Point,
    out: Point,
    across: Point,
}

/// How an order of a side's routes does: the runs they lie along, the
/// runs they cross, and the turns they take, fewer first.
type Score = (usize, usize, usize);

/// Where an edge meets an outline, and where a run out square to a
/// slanted outline ends.
type Attachment = (Point, Option<Point>);

/// Routes moved, by their index.
type Moved = Vec<(usize, Vec<Point>)>;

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
pub(super) fn spread(routes: &mut [Route], nodes: &HashMap<&str, (Node, Shape)>) {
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
    // Ports on a corner of a straight-sided outline, as a diamond's, are
    // spread over the sides beside them together, node by node.
    let mut corners: BTreeMap<&str, Vec<Corner>> = BTreeMap::new();
    for ((id, port), members) in sides {
        let Some((node, shape)) = nodes.get(id) else {
            continue;
        };
        let side = side(node, port);
        if !shape.curved
            && let Some(vertex) = vertex_at(&shape.points, side.anchor)
        {
            corners.entry(id).or_default().push(Corner {
                side,
                vertex,
                members,
            });
            continue;
        }
        if members.len() < 2 {
            continue;
        }
        let (low, high) = extent(shape, node, port, side);
        if let Some(moved) = best(routes, &members, &shape.points, side, low, high) {
            apply(routes, moved);
        }
    }
    for (id, corners) in corners {
        if corners.iter().all(|corner| corner.members.len() < 2) {
            continue;
        }
        let Some((node, shape)) = nodes.get(id) else {
            continue;
        };
        spread_corners(routes, node, &shape.points, corners);
    }
}

fn apply(routes: &mut [Route], moved: Moved) {
    for (index, points) in moved {
        if let Some(route) = routes.get_mut(index) {
            route.points = points;
        }
    }
}

/// How `moved` does: the runs of other routes its routes lie along, the
/// runs they cross, and the turns they take.
fn score(routes: &[Route], moved: &Moved) -> Score {
    let mut count = (0, 0);
    for (i, (_, points)) in moved.iter().enumerate() {
        // Each route not moved once, and each pair of moved routes once.
        let others = routes
            .iter()
            .enumerate()
            .filter(|(other, _)| !moved.iter().any(|(known, _)| known == other))
            .map(|(_, route)| route.points.as_slice())
            .chain(moved[i + 1..].iter().map(|(_, points)| points.as_slice()));
        for other in others {
            let (along, across) = tangle(points, other);
            count = (count.0 + along, count.1 + across);
        }
    }
    let bends = moved
        .iter()
        .map(|(_, points)| points.len().saturating_sub(2))
        .sum();
    (count.0, count.1, bends)
}

/// The side `port` meets: its port, the way out, and the way along it.
fn side(node: &Node, port: Port) -> Side {
    let (anchor, out, across) = match port {
        Port::East => (node.east, Point::new(1., 0.), Point::new(0., 1.)),
        Port::West => (node.west, Point::new(-1., 0.), Point::new(0., 1.)),
        Port::North => (node.north, Point::new(0., -1.), Point::new(1., 0.)),
        Port::South => (node.south, Point::new(0., 1.), Point::new(1., 0.)),
    };
    Side {
        anchor,
        out,
        across,
    }
}

/// Where along `side`, from its port, the side of the outline it is on
/// starts and ends: the straight side the port is on, else, on a curve or
/// a point, the node's whole box.
fn extent(shape: &Shape, node: &Node, port: Port, side: Side) -> (f64, f64) {
    let half = match port {
        Port::East | Port::West => (node.bottom - node.top) / 2.,
        Port::North | Port::South => (node.right - node.left) / 2.,
    };
    let points = &shape.points;
    let on = (0..points.len()).find_map(|i| {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        let inside = !near(a, side.anchor) && !near(b, side.anchor);
        (inside && distance(side.anchor, a, b) < 0.5).then_some((a, b))
    });
    match on {
        Some((a, b)) => {
            let (p, q) = (
                dot(sub(a, side.anchor), side.across),
                dot(sub(b, side.anchor), side.across),
            );
            if (q - p).abs() > 1. {
                (p.min(q), p.max(q))
            } else {
                (-half, half)
            }
        }
        None => (-half, half),
    }
}

/// Which point of `points` is `at`, if any.
fn vertex_at(points: &[Point], at: Point) -> Option<usize> {
    points.iter().position(|point| near(*point, at))
}

fn near(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() < 0.5
}

/// How far `p` is from the run `a` to `b`.
pub(super) fn distance(p: Point, a: Point, b: Point) -> f64 {
    let run = sub(b, a);
    let len = dot(run, run);
    let t = if len == 0. {
        0.
    } else {
        (dot(sub(p, a), run) / len).clamp(0., 1.)
    };
    let foot = add(a, scale(run, t));
    sub(p, foot).x.hypot(sub(p, foot).y)
}

/// The edges meeting a node at a corner of its outline, as a diamond's.
struct Corner {
    side: Side,
    /// The corner, as a point of the outline.
    vertex: usize,
    members: Vec<(usize, End)>,
}

/// The most ways of sharing a node's corners that are tried; beyond it,
/// only the even one.
const SHARINGS: usize = 256;

/// Spreads the edges meeting `node` at the corners of its `outline`: each
/// corner keeps one, unless none of them can leave it, and the rest go to
/// the side beside it they head toward, each side cut into one more equal
/// part than the edges it gets from both its corners. Of the ways tried,
/// the one whose routes run along and cross the fewest others, then turn
/// the fewest times, is kept.
fn spread_corners(routes: &mut [Route], node: &Node, outline: &[Point], mut corners: Vec<Corner>) {
    let count = outline.len();
    if count < 3 {
        return;
    }
    let centre = node.center();
    for corner in &mut corners {
        let across = corner.side.across;
        corner.members.sort_by(|a, b| {
            let heading = |member: &(usize, End)| {
                routes
                    .get(member.0)
                    .map_or(0., |route| dot(toward(&route.points, member.1), across))
            };
            heading(a).total_cmp(&heading(b))
        });
    }
    // For each corner, the outline's points beside it back along its side
    // and on along it.
    let mut sides = Vec::with_capacity(corners.len());
    for corner in &corners {
        let at = outline[corner.vertex];
        let before = (corner.vertex + count - 1) % count;
        let after = (corner.vertex + 1) % count;
        let back = dot(sub(outline[before], at), corner.side.across);
        let on = dot(sub(outline[after], at), corner.side.across);
        if back * on >= 0. {
            return;
        }
        if back < 0. {
            sides.push((before, after));
        } else {
            sides.push((after, before));
        }
    }
    // A sharing: for each corner, which of its edges, in the order they
    // head, keeps the corner, or, past the last, that they all do, for a
    // corner whose edges cannot leave it.
    let choices: Vec<usize> = corners
        .iter()
        .map(|corner| match corner.members.len() {
            0 | 1 => 1,
            n => n + 1,
        })
        .collect();
    let total = choices
        .iter()
        .try_fold(1usize, |all, n| all.checked_mul(*n));
    let sharings: Vec<Vec<usize>> = match total {
        Some(total) if total <= SHARINGS => (0..total)
            .map(|mut n| {
                choices
                    .iter()
                    .map(|choice| {
                        let pick = n % choice;
                        n /= choice;
                        pick
                    })
                    .collect()
            })
            .collect(),
        _ => vec![
            corners
                .iter()
                .map(|corner| corner.members.len() / 2)
                .collect(),
        ],
    };
    let mut best: Option<(Score, Moved)> = None;
    for sharing in sharings {
        let Some(mut moved) = share(routes, outline, centre, &corners, &sides, &sharing) else {
            continue;
        };
        // The edges left on their corner count too.
        for corner in &corners {
            for (index, _) in &corner.members {
                if !moved.iter().any(|(known, _)| known == index)
                    && let Some(route) = routes.get(*index)
                {
                    moved.push((*index, route.points.clone()));
                }
            }
        }
        let score = score(routes, &moved);
        if best.as_ref().is_none_or(|(least, _)| score < *least) {
            best = Some((score, moved));
        }
    }
    if let Some((_, moved)) = best {
        apply(routes, moved);
    }
}

/// The routes at `corners` moved as `sharing` shares them out, or `None`
/// when one would turn back on itself or run through a node. `sides` are,
/// for each corner, the outline's points the sides back and on along it
/// run to, as `(back, on)`.
fn share(
    routes: &[Route],
    outline: &[Point],
    centre: Point,
    corners: &[Corner],
    sides: &[(usize, usize)],
    sharing: &[usize],
) -> Option<Moved> {
    let count = outline.len();
    // Each side of the outline, from point i to point i + 1: the edges it
    // gets, from the corner at its start outward, then from its end.
    let mut from_start: Vec<Vec<(usize, usize)>> = vec![Vec::new(); count];
    let mut from_end: Vec<Vec<(usize, usize)>> = vec![Vec::new(); count];
    for (c, corner) in corners.iter().enumerate() {
        let keep = *sharing.get(c)?;
        if keep >= corner.members.len() {
            continue;
        }
        let (back, on) = *sides.get(c)?;
        // Back along the side: the edges before the one kept, nearest the
        // corner first.
        let behind: Vec<(usize, usize)> = (0..keep).rev().map(|m| (c, m)).collect();
        let ahead: Vec<(usize, usize)> = (keep + 1..corner.members.len()).map(|m| (c, m)).collect();
        for (to, list) in [(back, behind), (on, ahead)] {
            if list.is_empty() {
                continue;
            }
            // The side between the corner and `to`, as outline side i.
            if (corner.vertex + 1) % count == to {
                from_start[corner.vertex].extend(list);
            } else if (to + 1) % count == corner.vertex {
                from_end[to].extend(list);
            } else {
                return None;
            }
        }
    }
    let mut attached: Vec<((usize, usize), Attachment)> = Vec::new();
    for (c, corner) in corners.iter().enumerate() {
        let keep = *sharing.get(c)?;
        if keep < corner.members.len() {
            attached.push(((c, keep), (outline[corner.vertex], None)));
        }
    }
    for i in 0..count {
        let (a, b) = (outline[i], outline[(i + 1) % count]);
        let along: Vec<(usize, usize)> = from_start[i]
            .iter()
            .copied()
            .chain(from_end[i].iter().rev().copied())
            .collect();
        if along.is_empty() {
            continue;
        }
        let run = sub(b, a);
        let normal = Point::new(-run.y, run.x);
        let middle = scale(add(a, b), 0.5);
        let normal = unit(if dot(normal, sub(middle, centre)) < 0. {
            scale(normal, -1.)
        } else {
            normal
        })?;
        let parts = along.len() as f64 + 1.;
        for (n, member) in along.into_iter().enumerate() {
            let on = add(a, scale(run, (n as f64 + 1.) / parts));
            attached.push((member, (on, Some(add(on, scale(normal, SLANT))))));
        }
    }
    // Moved one end at a time, so a route with both ends here takes both.
    let mut moved: Moved = Vec::new();
    for ((c, m), attachment) in attached {
        let corner = corners.get(c)?;
        let (index, end) = *corner.members.get(m)?;
        let route = routes.get(index)?;
        let current = moved
            .iter()
            .find(|(known, _)| *known == index)
            .map_or(route.points.as_slice(), |(_, points)| points.as_slice());
        let flips = may_flip(routes, &corner.members);
        let points = shifted(current, end, corner.side, attachment, flips)?;
        if !clear(&points, route.others) {
            return None;
        }
        match moved.iter_mut().find(|(known, _)| *known == index) {
            Some((_, known)) => *known = points,
            None => moved.push((index, points)),
        }
    }
    Some(moved)
}

/// The routes of `members` moved to their own points on `side`, the part
/// of it from `low` to `high` cut evenly: of the orders tried, the one
/// whose routes run along the fewest other runs, then cross the fewest,
/// then turn the fewest times. `None` when none keeps every route clear of
/// the nodes.
fn best(
    routes: &[Route],
    members: &[(usize, End)],
    outline: &[Point],
    side: Side,
    low: f64,
    high: f64,
) -> Option<Moved> {
    let across = side.across;
    // The side cut into one more part than it has edges, as draw.io
    // spreads them.
    let count = members.len();
    let attachments: Vec<Attachment> = (1..=count)
        .map(|i| low + (high - low) * i as f64 / (count as f64 + 1.))
        .map(|offset| attach(outline, side, offset))
        .collect::<Option<_>>()?;

    // First the order of where the routes head along the side.
    let mut order: Vec<usize> = (0..count).collect();
    let heading = |member: &(usize, End)| {
        routes
            .get(member.0)
            .map_or(0., |route| dot(toward(&route.points, member.1), across))
    };
    order.sort_by(|a, b| heading(&members[*a]).total_cmp(&heading(&members[*b])));

    let mut best: Option<(Score, Moved)> = None;
    for permutation in orders(count) {
        let Some(moved) = arrange(routes, members, &order, &permutation, &attachments, side) else {
            continue;
        };
        let score = score(routes, &moved);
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
    attachments: &[Attachment],
    side: Side,
) -> Option<Moved> {
    let mut moved = Vec::with_capacity(members.len());
    let flips = may_flip(routes, members);
    for (attachment, which) in attachments.iter().zip(permutation) {
        let member = *order.get(*which)?;
        let (index, end) = *members.get(member)?;
        let route = routes.get(index)?;
        let points = shifted(&route.points, end, side, *attachment, flips)?;
        if !clear(&points, route.others) {
            return None;
        }
        moved.push((index, points));
    }
    Some(moved)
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

/// Where the route heads along the side after leaving it: the point
/// after its first turn, else its other end.
fn toward(points: &[Point], end: End) -> Point {
    let at = |i: usize| match end {
        End::Start => points.get(i),
        End::Finish => points.len().checked_sub(i + 1).and_then(|i| points.get(i)),
    };
    at(2).or_else(|| at(1)).copied().unwrap_or_default()
}

/// Whether the routes of `members`, on one side, may turn the other way
/// after leaving it. An edge around a node can come in where the only order
/// that keeps it off the others there needs that. Without one, a side is
/// spread as before.
fn may_flip(routes: &[Route], members: &[(usize, End)]) -> bool {
    members
        .iter()
        .any(|(index, _)| routes.get(*index).is_some_and(|route| route.detour))
}

/// `points` with its `end` moved from `side`'s port to `attachment`: the
/// point on the outline, and where a run square to a slanted outline ends.
/// `None` when the route would turn back on itself, or, unless it `flips`,
/// the other way.
fn shifted(
    points: &[Point],
    end: End,
    side: Side,
    attachment: Attachment,
    flips: bool,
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
    if !flips && let Some(after) = points.get(2) {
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
fn attach(outline: &[Point], side: Side, offset: f64) -> Option<Attachment> {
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

/// `node`'s outline as the renderer draws it, curves as many short sides,
/// in the frame.
pub(super) fn outline(frame: Frame, node: &LayoutNode) -> Shape {
    let (Some(x), Some(y)) = (node.x, node.y) else {
        return Shape {
            points: Vec::new(),
            curved: false,
        };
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
    Shape {
        points: points.into_iter().map(|point| frame.to(point)).collect(),
        curved: matches!(
            node.shape,
            NodeShape::Circle
                | NodeShape::DoubleCircle
                | NodeShape::Ellipse
                | NodeShape::Stadium
                | NodeShape::Cylinder
        ),
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn node(left: f64, top: f64, right: f64, bottom: f64) -> Node {
        let (cx, cy) = ((left + right) / 2., (top + bottom) / 2.);
        Node {
            left,
            top,
            right,
            bottom,
            east: Point::new(right, cy),
            west: Point::new(left, cy),
            north: Point::new(cx, top),
            south: Point::new(cx, bottom),
        }
    }

    #[test]
    fn a_side_is_cut_along_its_own_length() {
        // A trapezoid's top is shorter than its box; its slanted sides are
        // cut over the box.
        let box_ = node(0., 0., 100., 40.);
        let trapezoid = Shape {
            points: vec![
                Point::new(15., 0.),
                Point::new(85., 0.),
                Point::new(100., 40.),
                Point::new(0., 40.),
            ],
            curved: false,
        };
        let top = side(&box_, Port::North);
        assert_eq!(extent(&trapezoid, &box_, Port::North, top), (-35., 35.));
        let bottom = side(&box_, Port::South);
        assert_eq!(extent(&trapezoid, &box_, Port::South, bottom), (-50., 50.));
        // A circle has no straight side: its whole box.
        let circle = Shape {
            points: vec![
                Point::new(50., 0.),
                Point::new(100., 20.),
                Point::new(50., 40.),
                Point::new(0., 20.),
            ],
            curved: true,
        };
        assert_eq!(extent(&circle, &box_, Port::North, top), (-50., 50.));
    }
}
