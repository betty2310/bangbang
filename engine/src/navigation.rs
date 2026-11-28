//! Bot navigation: 24 px walk steps between grid cells, and a bounded A* search.
//!
//! This module replaces the class `Navigation` of `server/bot_ai.py`. Each function
//! does the same floating point operations in the same order as that code, so the
//! results are equal bit for bit. Do not change the order of operations.
//!
//! The Python class holds its map. Here each call takes the map by reference, and the
//! `Navigation` owns only the caches. After each change of the map the caller must
//! call `remove_obstacles` (maps 14, 19 and 70) or `clear_caches` (all other maps), as
//! `map_objects.rebuild_geometry` does.
//!
//! Positions are `f64` pairs. Python has integer cells; here those are floats with
//! integer values. All coordinates must be finite (Python raises an error for others).
//!
//! Three of the Python caches are not only optimizations, so they are kept exactly:
//!
//! - `components`: the walk rules can give `clear(a, b) != clear(b, a)`. A flood from
//!   one cell then gives another set than a flood from its neighbor, and the first
//!   flood that holds a cell answers for that cell until the caches are cleared.
//!   The iteration order of a component is also visible (`path` takes the first
//!   nearest cell of it), so a component keeps the order of a CPython `frozenset`.
//! - `walk_cells` and `neighbor_edges` (maps 14, 19 and 70): `remove_obstacles` drops
//!   only the entries near a changed rectangle, and `clear_caches` drops none.
//!
//! The two `lru_cache` caches of Python (`clear` and `_nearest_cached`) have no visible
//! effect: between two cache clears each call gives one result, and a second call
//! writes no new `walk_cells` entry. So the caches here have no LRU order.

use crate::geometry::{dist, hypot, py_round, BattleMap, Point, Rect};
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// The side of a navigation cell and the length of a walk step on one axis.
const STEP: f64 = 24.0;
/// `battle_runtime.DIRECTIONS[:8]`.
const DIRECTIONS: [(f64, f64); 8] = [
    (-1.0, -1.0),
    (0.0, -1.0),
    (1.0, -1.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (0.0, 1.0),
    (-1.0, 1.0),
    (-1.0, 0.0),
];
/// The largest number of nodes that one search takes from its queue.
const SEARCH_LIMIT: usize = 4500;
/// The sizes of the two `lru_cache` caches of Python. A full cache is emptied here.
const CLEAR_CACHE_LIMIT: usize = 60_000;
const NEAREST_CACHE_LIMIT: usize = 2048;

/// The maps that keep `walk_cells` and `neighbor_edges`.
fn keeps_edges(map: &BattleMap) -> bool {
    matches!(map.id(), 14 | 19 | 70)
}

/// The key of a point in a Python dict: `-0.0` and `0.0` are equal.
type Key = (u64, u64);

fn key(point: Point) -> Key {
    ((point.0 + 0.0).to_bits(), (point.1 + 0.0).to_bits())
}

fn key_point(key: &Key) -> Point {
    (f64::from_bits(key.0), f64::from_bits(key.1))
}

fn rect_key(rect: &Rect) -> [u64; 4] {
    [rect.left, rect.top, rect.right, rect.bottom].map(|value| (value + 0.0).to_bits())
}

/// `tuple(round((v-12)/24)*24+12 for v in pos)`: the center of the cell of a position.
fn cell_center(pos: Point) -> Point {
    let axis = |v: f64| py_round((v - 12.0) / STEP) * STEP + 12.0;
    (axis(pos.0), axis(pos.1))
}

/// `[(c[0]+24*x, c[1]+24*y) for x in range(-n, n+1) for y in range(-n, n+1)]`.
fn square(center: Point, n: i32) -> impl Iterator<Item = Point> {
    (-n..=n).flat_map(move |x| (-n..=n).map(move |y| (center.0 + STEP * f64::from(x), center.1 + STEP * f64::from(y))))
}

/// `min(cells, key=lambda p: math.dist(goal, p))`: the first of the nearest cells.
fn closest(cells: impl Iterator<Item = Point>, goal: Point) -> Option<Point> {
    let mut best: Option<(f64, Point)> = None;
    for cell in cells {
        let distance = dist(goal, cell);
        if best.is_none_or(|(least, _)| distance < least) {
            best = Some((distance, cell));
        }
    }
    best.map(|(_, cell)| cell)
}

const HASH_BITS: u32 = 61;
const HASH_MODULUS: u64 = (1 << HASH_BITS) - 1;

/// `frexp(v)` for a finite value that is not zero.
fn frexp(v: f64) -> (f64, i32) {
    let bits = v.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    if biased == 0 {
        // Subnormal: make it normal first. The factor is 2^54.
        let (m, e) = frexp(v * 18_014_398_509_481_984.0);
        return (m, e - 54);
    }
    (f64::from_bits((bits & !(0x7ff << 52)) | (1022 << 52)), biased - 1022)
}

/// `hash(v)` of CPython for a float (`_Py_HashDouble`). An integer has the hash of
/// the float with the same value, so this is also the hash of an integer coordinate.
fn hash_number(v: f64) -> i64 {
    if v.is_infinite() {
        return if v > 0.0 { 314_159 } else { -314_159 };
    }
    if v == 0.0 || v.is_nan() {
        // Python gives a NaN the hash of its object. Coordinates are finite.
        return 0;
    }
    let (mut m, mut e) = frexp(v);
    let negative = m < 0.0;
    if negative {
        m = -m;
    }
    // 28 bits of the mantissa at a time, modulo 2^61 - 1.
    let mut x: u64 = 0;
    while m != 0.0 {
        x = ((x << 28) & HASH_MODULUS) | (x >> (HASH_BITS - 28));
        m *= 268_435_456.0;
        e -= 28;
        let y = m as u64;
        m -= y as f64;
        x += y;
        if x >= HASH_MODULUS {
            x -= HASH_MODULUS;
        }
    }
    let bits = HASH_BITS as i32;
    let e = if e >= 0 { e % bits } else { bits - 1 - ((-1 - e) % bits) } as u32;
    x = ((x << e) & HASH_MODULUS) | (x >> (HASH_BITS - e));
    let hash = if negative { -(x as i64) } else { x as i64 };
    if hash == -1 {
        -2
    } else {
        hash
    }
}

/// `hash((x, y))` of CPython 3.8 and later (`tuplehash` of `Objects/tupleobject.c`).
fn hash_point(point: Point) -> i64 {
    const PRIME_1: u64 = 11_400_714_785_074_694_791;
    const PRIME_2: u64 = 14_029_467_366_897_019_727;
    const PRIME_5: u64 = 2_870_177_450_012_600_261;
    let mut acc = PRIME_5;
    for v in [point.0, point.1] {
        acc = acc.wrapping_add((hash_number(v) as u64).wrapping_mul(PRIME_2));
        acc = acc.rotate_left(31);
        acc = acc.wrapping_mul(PRIME_1);
    }
    acc = acc.wrapping_add(2 ^ (PRIME_5 ^ 3_527_539));
    if acc == u64::MAX {
        return 1_546_275_796;
    }
    acc as i64
}

const LINEAR_PROBES: usize = 9;
const PERTURB_SHIFT: u32 = 5;

type Entry = Option<(i64, Point)>;

/// A CPython `set` of points (`Objects/setobject.c`), without removal. It has the
/// table and the probe order of CPython, so that the iteration order is the same.
#[derive(Clone, Debug)]
struct PySet {
    table: Vec<Entry>,
    used: usize,
}

/// The slot of `point` in the table, or the free slot in which CPython puts it.
/// The flag is true when the point is in the table.
fn find_slot(table: &[Entry], hash: i64, point: Point) -> (usize, bool) {
    let mask = table.len() - 1;
    let mut perturb = hash as u64;
    let mut i = hash as u64 as usize & mask;
    loop {
        let probes = if i + LINEAR_PROBES <= mask { LINEAR_PROBES } else { 0 };
        for (slot, entry) in table.iter().enumerate().skip(i).take(probes + 1) {
            match entry {
                None => return (slot, false),
                Some((other_hash, other)) if *other_hash == hash && *other == point => return (slot, true),
                Some(_) => {}
            }
        }
        perturb >>= PERTURB_SHIFT;
        i = i.wrapping_mul(5).wrapping_add(1).wrapping_add(perturb as usize) & mask;
    }
}

/// The table size of `set_table_resize(so, minused)`.
fn table_size(minused: usize) -> usize {
    let mut size = 8;
    while size <= minused {
        size <<= 1;
    }
    size
}

impl PySet {
    fn new() -> Self {
        PySet {
            table: vec![None; 8],
            used: 0,
        }
    }

    fn contains(&self, point: Point) -> bool {
        find_slot(&self.table, hash_point(point), point).1
    }

    /// `set.add(point)`. False when the point was in the set.
    fn add(&mut self, point: Point) -> bool {
        let hash = hash_point(point);
        let (slot, found) = find_slot(&self.table, hash, point);
        if found {
            return false;
        }
        self.table[slot] = Some((hash, point));
        self.used += 1;
        let mask = self.table.len() - 1;
        if self.used * 5 >= mask * 3 {
            let minused = if self.used > 50_000 {
                self.used * 2
            } else {
                self.used * 4
            };
            let mut table = vec![None; table_size(minused)];
            for (hash, point) in self.table.iter().flatten() {
                let (slot, _) = find_slot(&table, *hash, *point);
                table[slot] = Some((*hash, *point));
            }
            self.table = table;
        }
        true
    }

    /// `frozenset(self)`: `set_merge` into an empty set.
    fn frozen(&self) -> PySet {
        let mut table: Vec<Entry> = vec![None; 8];
        if self.used * 5 >= (table.len() - 1) * 3 {
            table = vec![None; table_size(self.used * 2)];
        }
        if table.len() == self.table.len() {
            // Tables of the same size: CPython copies the slots.
            table.clone_from(&self.table);
        } else {
            for (hash, point) in self.table.iter().flatten() {
                let (slot, _) = find_slot(&table, *hash, *point);
                table[slot] = Some((*hash, *point));
            }
        }
        PySet { table, used: self.used }
    }

    fn iter(&self) -> impl Iterator<Item = Point> + '_ {
        self.table.iter().flatten().map(|(_, point)| *point)
    }
}

/// The result of `Navigation.reachable`: the cells that a flood from one cell reached.
/// It is a `frozenset` in Python and has the same iteration order here.
#[derive(Clone, Debug)]
pub struct Component {
    cells: PySet,
}

impl Component {
    /// `point in component`.
    pub fn contains(&self, point: Point) -> bool {
        self.cells.contains(point)
    }

    pub fn len(&self) -> usize {
        self.cells.used
    }

    pub fn is_empty(&self) -> bool {
        self.cells.used == 0
    }

    /// The cells in the order of `for p in component` of Python.
    pub fn iter(&self) -> impl Iterator<Item = Point> + '_ {
        self.cells.iter()
    }
}

/// One open walk step: the cell at its end, and `math.hypot(dx, dy) * 24`.
pub type Edge = (Point, f64);

/// An entry `(f, g, point)` of the search queue.
type Node = (f64, f64, Point);

/// The comparison of the Python tuples `(f, g, point)`.
fn node_before(a: &Node, b: &Node) -> bool {
    if a.0 != b.0 {
        a.0 < b.0
    } else if a.1 != b.1 {
        a.1 < b.1
    } else if a.2 .0 != b.2 .0 {
        a.2 .0 < b.2 .0
    } else {
        a.2 .1 < b.2 .1
    }
}

/// `heapq._siftdown`: moves the item at `position` toward the root.
fn sift_down(heap: &mut [Node], start: usize, mut position: usize) {
    let item = heap[position];
    while position > start {
        let parent = (position - 1) >> 1;
        if !node_before(&item, &heap[parent]) {
            break;
        }
        heap[position] = heap[parent];
        position = parent;
    }
    heap[position] = item;
}

/// `heapq.heappush`.
fn heap_push(heap: &mut Vec<Node>, node: Node) {
    heap.push(node);
    let last = heap.len() - 1;
    sift_down(heap, 0, last);
}

/// `heapq.heappop`: `_siftup` moves the smaller child up until a leaf is free, puts
/// the last item there, then moves it toward the root.
fn heap_pop(heap: &mut Vec<Node>) -> Option<Node> {
    let last = heap.pop()?;
    if heap.is_empty() {
        return Some(last);
    }
    let first = heap[0];
    let end = heap.len();
    let mut position = 0;
    let mut child = 1;
    while child < end {
        let right = child + 1;
        if right < end && !node_before(&heap[child], &heap[right]) {
            child = right;
        }
        heap[position] = heap[child];
        position = child;
        child = 2 * position + 1;
    }
    heap[position] = last;
    sift_down(heap, 0, position);
    Some(first)
}

/// `sum(max(0, 1 - math.dist(q, t) / 360) for t in threats)`.
///
/// `max(0, x)` gives the integer 0 unless `x > 0`. `sum` of CPython 3.12 and later
/// adds floats with the compensated sum of Neumaier, after the first float item.
/// The result is 0 for no danger, which is the same in `danger * 48` as `0.0`.
fn danger(q: Point, threats: &[Point]) -> f64 {
    let mut total = 0.0f64;
    let mut compensation = 0.0f64;
    let mut floats = false;
    for threat in threats {
        let x = 1.0 - dist(q, *threat) / 360.0;
        #[allow(clippy::neg_cmp_op_on_partial_ord)]
        if !(x > 0.0) {
            // The integer 0: `i_result += 0`, or `f_result += 0.0`.
            continue;
        }
        if !floats {
            // `0 + x` leaves the integer part of `sum`.
            floats = true;
            total = 0.0 + x;
            continue;
        }
        let t = total + x;
        if total.abs() >= x.abs() {
            compensation += (total - t) + x;
        } else {
            compensation += (x - t) + total;
        }
        total = t;
    }
    if compensation != 0.0 && compensation.is_finite() {
        total += compensation;
    }
    total
}

/// `bot_ai.Navigation`: the caches of the walk steps of one map.
#[derive(Clone, Debug, Default)]
pub struct Navigation {
    /// `lru_cache` of `_clear`.
    clear_cache: HashMap<(Key, Key), bool>,
    /// `lru_cache` of `_nearest`.
    nearest_cache: HashMap<Key, Option<Point>>,
    /// `components`: each cell of a flood, to the result of that flood.
    components: HashMap<Key, Arc<Component>>,
    /// `walk_cells`: `can_walk_to` of a cell (maps 14, 19 and 70).
    walk_cells: HashMap<Key, bool>,
    /// `neighbor_edges`: the open steps from a cell (maps 14, 19 and 70).
    neighbor_edges: HashMap<Key, Arc<[Edge]>>,
    /// `removed_objects`: the count of each rectangle of the last `remove_obstacles`.
    removed_objects: HashMap<[u64; 4], usize>,
}

impl Navigation {
    pub fn new() -> Self {
        Self::default()
    }

    /// `remove_obstacles(rectangles)`: the map objects that are removed now, all of
    /// them and not only the new ones. Drops the cached cells and edges near each
    /// rectangle whose count changed, and clears the other caches.
    pub fn remove_obstacles(&mut self, rectangles: &[Rect]) {
        let mut removed: HashMap<[u64; 4], usize> = HashMap::new();
        for rect in rectangles {
            *removed.entry(rect_key(rect)).or_default() += 1;
        }
        // `(removed - old) + (old - removed)`: the rectangles with another count.
        let changed: Vec<[f64; 4]> = removed
            .iter()
            .filter(|(rect, count)| self.removed_objects.get(*rect) != Some(*count))
            .map(|(rect, _)| rect)
            .chain(self.removed_objects.keys().filter(|rect| !removed.contains_key(*rect)))
            .map(|rect| rect.map(f64::from_bits))
            .collect();
        self.removed_objects = removed;
        let near = |key: &Key, padding: f64| {
            let p = key_point(key);
            changed.iter().any(|[left, top, right, bottom]| {
                left - padding <= p.0 && p.0 <= right + padding && top - padding <= p.1 && p.1 <= bottom + padding
            })
        };
        // A removed or new object changes `can_walk_to` in its rectangle plus the
        // tank radius. An edge reaches one 24 px step more.
        self.walk_cells.retain(|key, _| !near(key, 36.0));
        self.neighbor_edges.retain(|key, _| !near(key, 60.0));
        self.clear_caches();
    }

    /// `clear.cache_clear(); components.clear(); _nearest_cached.cache_clear()`.
    /// As in Python, this keeps `walk_cells` and `neighbor_edges`.
    pub fn clear_caches(&mut self) {
        self.clear_cache.clear();
        self.components.clear();
        self.nearest_cache.clear();
    }

    /// `neighbors(p)`: the open steps from `p`, kept until an object near `p` changes.
    pub fn neighbors(&mut self, map: &BattleMap, p: Point) -> Arc<[Edge]> {
        if let Some(edges) = self.neighbor_edges.get(&key(p)) {
            return Arc::clone(edges);
        }
        let edges: Arc<[Edge]> = self.open_steps(map, p).into();
        self.neighbor_edges.insert(key(p), Arc::clone(&edges));
        edges
    }

    /// `_neighbors(p)`: the open steps from `p` in the order of the 8 directions.
    fn open_steps(&mut self, map: &BattleMap, p: Point) -> Vec<Edge> {
        let mut edges = Vec::with_capacity(8);
        for (dx, dy) in DIRECTIONS {
            let q = (p.0 + dx * STEP, p.1 + dy * STEP);
            if self.clear(map, p, q) {
                edges.push((q, hypot(dx, dy) * STEP));
            }
        }
        edges
    }

    /// `reachable(source)`: the cells that a flood from `source` reaches, or the
    /// result of an earlier flood that holds `source`.
    pub fn reachable(&mut self, map: &BattleMap, source: Point) -> Arc<Component> {
        if let Some(component) = self.components.get(&key(source)) {
            return Arc::clone(component);
        }
        let mut queue = VecDeque::from([source]);
        let mut seen = PySet::new();
        seen.add(source);
        while let Some(p) = queue.pop_front() {
            if keeps_edges(map) {
                for (q, _) in self.neighbors(map, p).iter() {
                    if seen.add(*q) {
                        queue.push_back(*q);
                    }
                }
            } else {
                for (dx, dy) in DIRECTIONS {
                    let q = (p.0 + dx * STEP, p.1 + dy * STEP);
                    if !seen.contains(q) && self.clear(map, p, q) {
                        seen.add(q);
                        queue.push_back(q);
                    }
                }
            }
        }
        let component = Arc::new(Component { cells: seen.frozen() });
        for p in component.iter() {
            self.components.insert(key(p), Arc::clone(&component));
        }
        component
    }

    /// `point in reachable(source)`.
    pub fn is_reachable(&mut self, map: &BattleMap, source: Point, point: Point) -> bool {
        self.reachable(map, source).contains(point)
    }

    /// `components.get(point)`: the flood result that holds `point` now, if one does.
    /// It does not start a flood.
    pub fn component_of(&self, point: Point) -> Option<&Arc<Component>> {
        self.components.get(&key(point))
    }

    /// `clear(a, b)`: true when a tank can be at `a` and can walk from `a` to `b`.
    pub fn clear(&mut self, map: &BattleMap, a: Point, b: Point) -> bool {
        let cache_key = (key(a), key(b));
        if let Some(result) = self.clear_cache.get(&cache_key) {
            return *result;
        }
        let result = self.clear_now(map, a, b);
        if self.clear_cache.len() >= CLEAR_CACHE_LIMIT {
            self.clear_cache.clear();
        }
        self.clear_cache.insert(cache_key, result);
        result
    }

    /// `_clear(a, b)`.
    fn clear_now(&mut self, map: &BattleMap, a: Point, b: Point) -> bool {
        let span = {
            let (x, y) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
            if y > x {
                y
            } else {
                x
            }
        };
        if keeps_edges(map) && span <= STEP && [a.0, a.1, b.0, b.1].iter().all(|v| *v == py_round(*v)) {
            // One step between integer positions: only the two ends are tested, and
            // each test is kept in `walk_cells`.
            for p in [a, b] {
                let walkable = *self.walk_cells.entry(key(p)).or_insert_with(|| map.can_walk_to(p));
                if !walkable {
                    return false;
                }
            }
            return true;
        }
        map.can_walk_to(a) && map.walk_end(a, b, &[]) == b
    }

    /// `nearest(pos)`: the nearest of the 49 cells around `pos` that a tank can be in
    /// and can walk to from `pos`.
    pub fn nearest(&mut self, map: &BattleMap, pos: Point) -> Option<Point> {
        if let Some(result) = self.nearest_cache.get(&key(pos)) {
            return *result;
        }
        let result = self.nearest_now(map, pos);
        if self.nearest_cache.len() >= NEAREST_CACHE_LIMIT {
            self.nearest_cache.clear();
        }
        self.nearest_cache.insert(key(pos), result);
        result
    }

    /// `_nearest(pos)`.
    fn nearest_now(&mut self, map: &BattleMap, pos: Point) -> Option<Point> {
        let mut choices: Vec<(f64, Point)> = square(cell_center(pos), 3).map(|p| (dist(pos, p), p)).collect();
        // A stable sort, as `list.sort` of Python: cells at the same distance keep
        // the order in which `square` makes them.
        choices.sort_by(|a, b| a.0.total_cmp(&b.0));
        choices
            .into_iter()
            .map(|(_, p)| p)
            .find(|p| self.clear(map, *p, *p) && self.clear(map, pos, *p))
    }

    /// `path(start, goal, threats, blockers)`: the cells of a route from the cell of
    /// `start` toward `goal`, with the first cell included. Empty when there is none.
    /// When the search stops at its limit, the route ends at the cell nearest to the
    /// goal cell that it reached.
    pub fn path(
        &mut self,
        map: &BattleMap,
        start: Point,
        goal: Point,
        threats: &[Point],
        blockers: &[Point],
    ) -> Vec<Point> {
        let source = self.nearest(map, start);
        let end = self.nearest(map, goal);
        let Some(source) = source else {
            return Vec::new();
        };
        let mut end = match end {
            Some(end) => end,
            None => {
                // The goal can be in a wall: take a cell near it that the flood from
                // the source holds.
                let reachable = self.reachable(map, source);
                let cells: Vec<Point> = square(cell_center(goal), 6)
                    .filter(|p| reachable.contains(*p))
                    .collect();
                let cell = if !cells.is_empty() {
                    closest(cells.into_iter(), goal)
                } else if matches!(map.id(), 12 | 14 | 50 | 169) {
                    // A base can be behind wide cover: go to the nearest cell of the
                    // whole flood, in the iteration order of the Python frozenset.
                    closest(reachable.iter(), goal)
                } else {
                    None
                };
                let Some(cell) = cell else {
                    return Vec::new();
                };
                cell
            }
        };
        if !blockers.is_empty() && blockers.iter().any(|b| dist(end, *b) < 64.0) {
            // An ally is at the destination: take a free cell near it.
            let reachable = self.reachable(map, source);
            let cells =
                square(end, 6).filter(|p| reachable.contains(*p) && blockers.iter().all(|b| dist(*p, *b) >= 64.0));
            let Some(cell) = closest(cells, goal) else {
                return Vec::new();
            };
            end = cell;
        }
        // The exact distance on a grid with 8 neighbors and no walls.
        let diagonal = 2.0f64.sqrt() - 1.0;
        let estimate = |p: Point| {
            let (dx, dy) = ((p.0 - end.0).abs(), (p.1 - end.1).abs());
            let (longer, shorter) = if dy > dx { (dy, dx) } else { (dx, dy) };
            longer + diagonal * shorter
        };
        let mut queue: Vec<Node> = vec![(estimate(source), 0.0, source)];
        let mut cost: HashMap<Key, f64> = HashMap::from([(key(source), 0.0)]);
        let mut parent: HashMap<Key, Point> = HashMap::new();
        let mut best = source;
        // On the maps 14, 19 and 70 the blockers are tested only for the cells in the
        // box of all blockers plus 64 px.
        let bounds = if !blockers.is_empty() && keeps_edges(map) {
            let fold = |pick: fn(&Point) -> f64, less: bool| {
                blockers[1..].iter().map(pick).fold(pick(&blockers[0]), |best, v| {
                    if (less && v < best) || (!less && v > best) {
                        v
                    } else {
                        best
                    }
                })
            };
            Some((
                fold(|p| p.0, true) - 64.0,
                fold(|p| p.1, true) - 64.0,
                fold(|p| p.0, false) + 64.0,
                fold(|p| p.1, false) + 64.0,
            ))
        } else {
            None
        };
        for _ in 0..SEARCH_LIMIT {
            let Some((_, g, p)) = heap_pop(&mut queue) else {
                break;
            };
            if g != cost[&key(p)] {
                continue;
            }
            if dist(p, end) < dist(best, end) {
                best = p;
            }
            if p == end {
                break;
            }
            let edges: Arc<[Edge]> = if keeps_edges(map) {
                self.neighbors(map, p)
            } else {
                self.open_steps(map, p).into()
            };
            for (q, step_cost) in edges.iter().copied() {
                // A tank near an ally may move away, but no step goes nearer to an
                // ally than 64 px or than the tank is now.
                if !blockers.is_empty()
                    && bounds
                        .is_none_or(|(left, top, right, bottom)| left < q.0 && q.0 < right && top < q.1 && q.1 < bottom)
                    && blockers.iter().any(|b| {
                        let from = dist(p, *b);
                        dist(q, *b) < if from < 64.0 { from } else { 64.0 }
                    })
                {
                    continue;
                }
                let ng = g + step_cost + danger(q, threats) * 48.0;
                if ng < cost.get(&key(q)).copied().unwrap_or(f64::INFINITY) {
                    cost.insert(key(q), ng);
                    parent.insert(key(q), p);
                    heap_push(&mut queue, (ng + estimate(q), ng, q));
                }
            }
        }
        let mut route = Vec::new();
        let mut p = best;
        while p != source {
            route.push(p);
            p = parent[&key(p)];
        }
        // On map 19 Python copies each tuple of the route here, so that no bot holds
        // a tuple of `neighbor_edges`. The values are the same; a copy does it here.
        route.push(source);
        route.reverse();
        route
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::{Edge, Point, Rect};
    use crate::geometry::py::PyBattleMap;
    use pyo3::exceptions::PyValueError;
    use pyo3::prelude::*;

    type RectTuple = (f64, f64, f64, f64);

    /// Python raises an error for a NaN or an infinite coordinate (`round`).
    fn finite(points: &[Point]) -> PyResult<()> {
        if points.iter().all(|p| p.0.is_finite() && p.1.is_finite()) {
            Ok(())
        } else {
            Err(PyValueError::new_err("a coordinate is not finite"))
        }
    }

    /// `hash(point)` of Python, for the check of the component order.
    #[pyfunction]
    fn nav_point_hash(point: Point) -> i64 {
        super::hash_point(point)
    }

    /// The danger of the cell `q` in `path`, for the check of the compensated sum.
    #[pyfunction]
    fn nav_danger(q: Point, threats: Vec<Point>) -> f64 {
        super::danger(q, &threats)
    }

    /// `bot_ai.Navigation`. Each call takes the `BattleMap` of the engine.
    #[pyclass(name = "Navigation", module = "bb_engine")]
    struct PyNavigation {
        inner: super::Navigation,
    }

    #[pymethods]
    impl PyNavigation {
        #[new]
        fn new() -> Self {
            PyNavigation {
                inner: super::Navigation::new(),
            }
        }

        fn remove_obstacles(&mut self, rectangles: Vec<RectTuple>) {
            let rectangles: Vec<Rect> = rectangles
                .into_iter()
                .map(|(left, top, right, bottom)| Rect::new(left, top, right, bottom))
                .collect();
            self.inner.remove_obstacles(&rectangles);
        }

        fn clear_caches(&mut self) {
            self.inner.clear_caches();
        }

        fn clear(&mut self, map: PyRef<'_, PyBattleMap>, a: Point, b: Point) -> PyResult<bool> {
            finite(&[a, b])?;
            Ok(self.inner.clear(&map.inner, a, b))
        }

        fn neighbors(&mut self, map: PyRef<'_, PyBattleMap>, p: Point) -> PyResult<Vec<Edge>> {
            finite(&[p])?;
            Ok(self.inner.neighbors(&map.inner, p).to_vec())
        }

        fn nearest(&mut self, map: PyRef<'_, PyBattleMap>, pos: Point) -> PyResult<Option<Point>> {
            finite(&[pos])?;
            Ok(self.inner.nearest(&map.inner, pos))
        }

        /// The cells of `reachable(source)` in the iteration order of Python.
        fn reachable(&mut self, map: PyRef<'_, PyBattleMap>, source: Point) -> PyResult<Vec<Point>> {
            finite(&[source])?;
            Ok(self.inner.reachable(&map.inner, source).iter().collect())
        }

        /// `point in reachable(source)`.
        fn is_reachable(&mut self, map: PyRef<'_, PyBattleMap>, source: Point, point: Point) -> PyResult<bool> {
            finite(&[source, point])?;
            Ok(self.inner.is_reachable(&map.inner, source, point))
        }

        /// `point in components`.
        fn has_component(&self, point: Point) -> bool {
            self.inner.component_of(point).is_some()
        }

        #[pyo3(signature = (map, start, goal, threats=Vec::new(), blockers=Vec::new()))]
        fn path(
            &mut self,
            map: PyRef<'_, PyBattleMap>,
            start: Point,
            goal: Point,
            threats: Vec<Point>,
            blockers: Vec<Point>,
        ) -> PyResult<Vec<Point>> {
            finite(&[start, goal])?;
            finite(&threats)?;
            finite(&blockers)?;
            Ok(self.inner.path(&map.inner, start, goal, &threats, &blockers))
        }

        /// `sorted(walk_cells.items())`.
        fn walk_cells(&self) -> Vec<(Point, bool)> {
            let mut cells: Vec<(Point, bool)> = self
                .inner
                .walk_cells
                .iter()
                .map(|(key, walkable)| (super::key_point(key), *walkable))
                .collect();
            cells.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)));
            cells
        }

        /// `sorted(neighbor_edges.items())`.
        fn neighbor_edges(&self) -> Vec<(Point, Vec<Edge>)> {
            let mut edges: Vec<(Point, Vec<Edge>)> = self
                .inner
                .neighbor_edges
                .iter()
                .map(|(key, edges)| (super::key_point(key), edges.to_vec()))
                .collect();
            edges.sort_by(|a, b| a.0 .0.total_cmp(&b.0 .0).then(a.0 .1.total_cmp(&b.0 .1)));
            edges
        }
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_function(wrap_pyfunction!(nav_point_hash, m)?)?;
        m.add_function(wrap_pyfunction!(nav_danger, m)?)?;
        m.add_class::<PyNavigation>()
    }
}
