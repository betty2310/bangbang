//! The routes of Bot V3 bots (`server/bot_pro_navigation.py`): the route of
//! `Navigation.path` on the 24 px grid, and a search on the real 24 px steps from the
//! position of the bot when the bot is off the grid and cannot take the first step of
//! that route.
//!
//! The search of Python tests 8 walk steps for each of up to 4,500 nodes, and a bot that
//! cannot get out of a corner searches again from the same point each second. Here the
//! open steps of each node are kept (`StepMemo`) until the map objects change, because
//! they depend on the map only. The search finds the same route as Python.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

use crate::geometry::{dist, hypot, py_round, BattleMap, Point};
use crate::navigation::Navigation;

use super::actor::DIRECTIONS;
use super::sum_floats;

/// The node limit of one search.
const SEARCH_NODES: usize = 4500;
/// More kept nodes than this clear the memo, as a bound on the memory.
const MEMO_NODES: usize = 200_000;

/// The key of a point in a hash map: `-0.0` and `0.0` are one key, as in Python.
fn key(point: Point) -> (u64, u64) {
    ((point.0 + 0.0).to_bits(), (point.1 + 0.0).to_bits())
}

/// The open 24 px steps from each node of a search: bit `k` is set when
/// `walk_end(p, p + 24 * DIRECTIONS[k]) == p + 24 * DIRECTIONS[k]`. The arena clears it
/// when the map objects change (`rebuild_geometry`).
#[derive(Clone, Debug, Default)]
pub struct StepMemo {
    nodes: HashMap<(u64, u64), u8>,
}

impl StepMemo {
    pub fn clear(&mut self) {
        self.nodes.clear();
    }

    fn open_steps(&mut self, map: &BattleMap, p: Point) -> u8 {
        if let Some(steps) = self.nodes.get(&key(p)) {
            return *steps;
        }
        if self.nodes.len() >= MEMO_NODES {
            self.nodes.clear();
        }
        let mut steps = 0;
        for (k, (dx, dy)) in DIRECTIONS[..8].iter().enumerate() {
            let q = (p.0 + 24.0 * dx, p.1 + 24.0 * dy);
            if map.walk_end(p, q, &[]) == q {
                steps |= 1 << k;
            }
        }
        self.nodes.insert(key(p), steps);
        steps
    }
}

/// `sum(max(0, 1 - math.dist(point, p) / 360) for p in threats)`: only the floats change
/// the sum.
fn danger(point: Point, threats: &[Point]) -> f64 {
    let values: Vec<f64> = threats
        .iter()
        .map(|&p| 1.0 - dist(point, p) / 360.0)
        .filter(|value| *value > 0.0)
        .collect();
    sum_floats(&values)
}

/// `_native_escape(nav, start, goal, threats, blockers)`: one legal step from a start
/// that is not a node of the grid, then the route from there.
fn native_escape(
    nav: &mut Navigation,
    map: &BattleMap,
    memo: &mut StepMemo,
    start: Point,
    goal: Point,
    threats: &[Point],
    blockers: &[Point],
) -> Vec<Point> {
    // `min(options)` of `(score, index, point)`: the index decides a tie.
    let mut best: Option<(f64, Point)> = None;
    for (dx, dy) in &DIRECTIONS[..8] {
        let point = (start.0 + dx * 24.0, start.1 + dy * 24.0);
        if map.walk_end(start, point, &[]) != point || nav.nearest(map, point).is_none() {
            continue;
        }
        let limit = |b: Point| {
            let d = dist(start, b);
            if d < 64.0 {
                d
            } else {
                64.0
            }
        };
        if blockers.iter().any(|&b| dist(point, b) < limit(b)) {
            continue;
        }
        let score = dist(point, goal) + danger(point, threats) * 48.0;
        if best.is_none_or(|(least, _)| score < least) {
            best = Some((score, point));
        }
    }
    let Some((_, point)) = best else {
        return Vec::new();
    };
    let onward = path(nav, map, memo, point, goal, threats, blockers);
    let mut route = vec![start, point];
    route.extend(onward);
    route
}

/// `_walk_step(nav, start, route)`: the step that `bot_ai.walk` takes on this route, or
/// `None` when it has no legal step.
fn walk_step(map: &BattleMap, start: Point, route: &[Point]) -> Option<Point> {
    let arrived = route.iter().take_while(|&&p| dist(start, p) < 18.0).count();
    let remaining = &route[arrived..];
    for (index, &waypoint) in remaining.iter().take(2).enumerate() {
        if index > 0 && dist(start, remaining[0]) >= 24.0 {
            break;
        }
        let distance = dist(start, waypoint);
        let step = super::bots::steps_toward(start, waypoint)
            .into_iter()
            .find(|step| step.0 < distance && map.walk_end(start, step.2, &[]) == step.2);
        if let Some((_, _, point)) = step {
            return Some(point);
        }
    }
    None
}

/// `not any(math.dist(point, b) < 64 and math.dist(point, b) < math.dist(start, b) - 1)`.
fn ally_blocked(start: Point, point: Point, blockers: &[Point]) -> bool {
    blockers.iter().any(|&b| {
        let d = dist(point, b);
        d < 64.0 && d < dist(start, b) - 1.0
    })
}

/// An entry `(f, g, point)` of the queue of `heapq`, with the smallest entry first.
struct Entry {
    f: f64,
    g: f64,
    point: Point,
}

impl Entry {
    fn order(&self, other: &Self) -> Ordering {
        // The values are not NaN and not -0.0, so `total_cmp` is the `<` of Python.
        self.f
            .total_cmp(&other.f)
            .then(self.g.total_cmp(&other.g))
            .then(self.point.0.total_cmp(&other.point.0))
            .then(self.point.1.total_cmp(&other.point.1))
    }
}

impl PartialEq for Entry {
    fn eq(&self, other: &Self) -> bool {
        self.order(other) == Ordering::Equal
    }
}

impl Eq for Entry {}

impl PartialOrd for Entry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Entry {
    fn cmp(&self, other: &Self) -> Ordering {
        // `BinaryHeap` gives the largest entry first.
        other.order(self)
    }
}

/// `_native_route(nav, start, goal, threats, blockers)`: an A* search on the real 24 px
/// steps from `start`, which keeps the offset of the start from the grid.
fn native_route(
    map: &BattleMap,
    memo: &mut StepMemo,
    start: Point,
    goal: Point,
    threats: &[Point],
    blockers: &[Point],
) -> Vec<Point> {
    let end = (
        start.0 + 24.0 * py_round((goal.0 - start.0) / 24.0),
        start.1 + 24.0 * py_round((goal.1 - start.1) / 24.0),
    );
    let diagonal = 2f64.sqrt() - 1.0;
    let estimate = |p: Point| {
        let (dx, dy) = ((p.0 - end.0).abs(), (p.1 - end.1).abs());
        // `max(dx, dy) + (math.sqrt(2) - 1) * min(dx, dy)`.
        let high = if dy > dx { dy } else { dx };
        let low = if dy < dx { dy } else { dx };
        high + diagonal * low
    };
    let mut queue = BinaryHeap::new();
    queue.push(Entry {
        f: estimate(start),
        g: 0.0,
        point: start,
    });
    let mut cost: HashMap<(u64, u64), f64> = HashMap::from([(key(start), 0.0)]);
    let mut parent: HashMap<(u64, u64), Point> = HashMap::new();
    let mut best = start;
    for _ in 0..SEARCH_NODES {
        let Some(Entry { g, point: p, .. }) = queue.pop() else {
            break;
        };
        if cost.get(&key(p)) != Some(&g) {
            continue;
        }
        if dist(p, goal) < dist(best, goal) {
            best = p;
        }
        if dist(p, goal) < 18.0 {
            best = p;
            break;
        }
        let steps = memo.open_steps(map, p);
        for (k, (dx, dy)) in DIRECTIONS[..8].iter().enumerate() {
            if steps & (1 << k) == 0 {
                continue;
            }
            let q = (p.0 + 24.0 * dx, p.1 + 24.0 * dy);
            if ally_blocked(p, q, blockers) {
                continue;
            }
            let ng = g + hypot(*dx, *dy) * 24.0 + danger(q, threats) * 48.0;
            if cost.get(&key(q)).is_none_or(|&old| ng < old) {
                cost.insert(key(q), ng);
                parent.insert(key(q), p);
                queue.push(Entry {
                    f: ng + estimate(q),
                    g: ng,
                    point: q,
                });
            }
        }
    }
    if best == start {
        return Vec::new();
    }
    let mut result = vec![best];
    while let Some(&last) = result.last() {
        if last == start {
            break;
        }
        match parent.get(&key(last)) {
            Some(&previous) => result.push(previous),
            None => break,
        }
    }
    result.reverse();
    result
}

/// `_grid_path(nav, start, goal, threats, blockers)`: `Navigation.path`, or an escape
/// step when the start is not near a free cell of the grid. (The bounds of the blockers
/// in Python only skip distance tests that cannot block an edge.)
fn grid_path(
    nav: &mut Navigation,
    map: &BattleMap,
    memo: &mut StepMemo,
    start: Point,
    goal: Point,
    threats: &[Point],
    blockers: &[Point],
) -> Vec<Point> {
    if nav.nearest(map, start).is_none() {
        return native_escape(nav, map, memo, start, goal, threats, blockers);
    }
    nav.path(map, start, goal, threats, blockers)
}

/// `path(nav, start, goal, threats, blockers)`: the route of a Bot V3 bot.
pub(super) fn path(
    nav: &mut Navigation,
    map: &BattleMap,
    memo: &mut StepMemo,
    start: Point,
    goal: Point,
    threats: &[Point],
    blockers: &[Point],
) -> Vec<Point> {
    let route = grid_path(nav, map, memo, start, goal, threats, blockers);
    if dist(start, goal) < 20.0 {
        return route;
    }
    // A step that an ally stops stays with the spacing code of `walk`.
    if walk_step(map, start, &route).is_some() || !route.iter().any(|&p| dist(start, p) >= 18.0) {
        return route;
    }
    let destination = match route.last() {
        Some(&last) if dist(start, last) >= 18.0 => last,
        _ => goal,
    };
    let found = native_route(map, memo, start, destination, threats, blockers);
    if found.is_empty() {
        route
    } else {
        found
    }
}
