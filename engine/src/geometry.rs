//! Battle geometry: contact tests, distances, and the walls and walk rules of a map.
//!
//! This module replaces `server/combat_geometry.py`, `server/battle_map.py`, the map
//! index of `server/native/geometry.cpp`, and the calls of `math.dist` and
//! `math.hypot`. Each function does the same floating point operations in the same
//! order as that code, so the results are equal bit for bit. Do not change the order
//! of operations, and do not use `mul_add` to join a multiplication and an addition.
//!
//! Positions are `f64` pairs. Python has integer positions after `round`, `floor` and
//! `ceil`; here those positions are floats with integer values. The arithmetic is the
//! same while the values stay below 2^53, which is true for map coordinates.

use std::collections::HashMap;

pub type Point = (f64, f64);

/// An axis-aligned rectangle with inclusive edges.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    pub const fn new(left: f64, top: f64, right: f64, bottom: f64) -> Self {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// `combat_geometry.TANK_CONTACT_RADIUS` and `TANK_MOVE_HALF`.
pub const TANK_CONTACT_RADIUS: f64 = 36.0;
/// Half of the 72 px body, a little smaller, so that a body can touch a wall.
const BODY_INSET: f64 = 35.999;
/// The side of a cell of the map index.
const BIN_SIZE: f64 = 192.0;
/// The side of a cell of the terrain grid.
const GRID: f64 = 24.0;
const MAXIMUM_BIN_ENTRIES: u64 = 2_000_000;

/// Python gives an integer for `round`, `math.floor` and `math.ceil`, and an integer
/// has no negative zero. A float with an integer value replaces it here, so `-0.0`
/// must become `0.0`: the two have different bytes in a packet.
fn integer(x: f64) -> f64 {
    x + 0.0
}

/// The builtin `round(x)` of Python for a float: half to even.
pub fn py_round(x: f64) -> f64 {
    integer(x.round_ties_even())
}

/// `math.floor(x)`.
pub fn py_floor(x: f64) -> f64 {
    integer(x.floor())
}

/// `math.ceil(x)`.
pub fn py_ceil(x: f64) -> f64 {
    integer(x.ceil())
}

fn round_point(point: Point) -> Point {
    (py_round(point.0), py_round(point.1))
}

/// `point_at(start, end, fraction)`.
pub fn point_at(start: Point, end: Point, fraction: f64) -> Point {
    (
        start.0 + (end.0 - start.0) * fraction,
        start.1 + (end.1 - start.1) * fraction,
    )
}

/// One axis of the slab test. False when the segment misses the padded rectangle.
fn clip_axis(low: &mut f64, high: &mut f64, origin: f64, delta: f64, near: f64, far: f64, padding: f64) -> bool {
    if delta == 0.0 {
        return near - padding <= origin && origin <= far + padding;
    }
    let mut t1 = (near - padding - origin) / delta;
    let mut t2 = (far + padding - origin) / delta;
    if t1 > t2 {
        std::mem::swap(&mut t1, &mut t2);
    }
    if t1 > *low {
        *low = t1;
    }
    if t2 < *high {
        *high = t2;
    }
    // Python has `if low > high: continue`, which does not skip a NaN. `low <= high` does.
    #[allow(clippy::neg_cmp_op_on_partial_ord)]
    let touches = !(*low > *high);
    touches
}

/// The fraction of the segment at which it first touches one padded rectangle.
fn rect_fraction(x: f64, y: f64, dx: f64, dy: f64, rect: &Rect, padding: f64) -> Option<f64> {
    let (mut low, mut high) = (0.0, 1.0);
    if !clip_axis(&mut low, &mut high, x, dx, rect.left, rect.right, padding) {
        return None;
    }
    if !clip_axis(&mut low, &mut high, y, dy, rect.top, rect.bottom, padding) {
        return None;
    }
    Some(low)
}

/// Keeps the earliest contact. True when the search can stop, because no contact is
/// earlier than the start of the segment.
fn keep_first(first: &mut Option<f64>, contact: Option<f64>) -> bool {
    if let Some(contact) = contact {
        if first.is_none_or(|earliest| contact < earliest) {
            *first = Some(contact);
        }
    }
    *first == Some(0.0)
}

/// `rect_contact(start, end, rectangles, padding)`: the first fraction of the segment
/// at which it touches a padded rectangle.
pub fn rect_contact(start: Point, end: Point, rectangles: &[Rect], padding: f64) -> Option<f64> {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let mut first = None;
    for rect in rectangles {
        if keep_first(&mut first, rect_fraction(start.0, start.1, dx, dy, rect, padding)) {
            break;
        }
    }
    first
}

/// `circle_contact(start, end, center_start, center_end, radius)`: the first fraction
/// at which a moving point is in a moving circle.
pub fn circle_contact(start: Point, end: Point, center_start: Point, center_end: Point, radius: f64) -> Option<f64> {
    let (x, y) = (start.0 - center_start.0, start.1 - center_start.1);
    let dx = (end.0 - start.0) - (center_end.0 - center_start.0);
    let dy = (end.1 - start.1) - (center_end.1 - center_start.1);
    let c = x * x + y * y - radius * radius;
    if c <= 0.0 {
        return Some(0.0);
    }
    let a = dx * dx + dy * dy;
    let b = 2.0 * (x * dx + y * dy);
    let discriminant = b * b - 4.0 * a * c;
    if a == 0.0 || discriminant < 0.0 {
        return None;
    }
    let t = (-b - discriminant.sqrt()) / (2.0 * a);
    (0.0..=1.0).contains(&t).then_some(t)
}

/// `actor_contact` for a map object, which has a rectangle and not the circle of a
/// tank. The small bias lets the damage occur before the same object stops the bullet.
pub fn map_object_contact(start: Point, end: Point, rect: &Rect, radius: f64) -> Option<f64> {
    let padding = (radius - TANK_CONTACT_RADIUS).max(0.0);
    rect_contact(start, end, std::slice::from_ref(rect), padding).map(|hit| (hit - 1e-7).max(0.0))
}

/// `frexp(x)`: the exponent `e` for which `x = m * 2^e` and `0.5 <= m < 1`.
fn frexp_exponent(x: f64) -> i32 {
    let bits = x.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    if biased == 0 {
        let mantissa = bits & ((1 << 52) - 1);
        (64 - mantissa.leading_zeros() as i32) - 1074
    } else {
        biased - 1022
    }
}

/// `ldexp(1.0, exponent)` for an exponent from -1074 to 1023.
fn power_of_two(exponent: i32) -> f64 {
    if exponent >= -1022 {
        f64::from_bits(((exponent + 1023) as u64) << 52)
    } else {
        f64::from_bits(1u64 << (exponent + 1074))
    }
}

/// `vector_norm` of `Modules/mathmodule.c` for two values that are not negative.
/// CPython does not use `sqrt(a*a + b*b)`: it scales, squares without error, adds
/// with compensation and corrects the root. The result can differ in the last bit.
fn vector_norm(a: f64, b: f64) -> f64 {
    let mut max = 0.0;
    for x in [a, b] {
        if x > max {
            max = x;
        }
    }
    if max.is_infinite() {
        return max;
    }
    if a.is_nan() || b.is_nan() {
        return f64::NAN;
    }
    if max == 0.0 {
        return max;
    }
    let max_e = frexp_exponent(max);
    if max_e < -1023 {
        // Subnormal values: make them normal first.
        return f64::MIN_POSITIVE * vector_norm(a / f64::MIN_POSITIVE, b / f64::MIN_POSITIVE);
    }
    let scale = power_of_two(-max_e);
    let (mut csum, mut frac1, mut frac2) = (1.0f64, 0.0f64, 0.0f64);
    // `x.mul_add(y, -z)` is the `fma` of C: the exact error of the product `z`.
    let mut accumulate = |x: f64, y: f64| {
        let product = x * y;
        let product_error = x.mul_add(y, -product);
        let sum = csum + product;
        let sum_error = (csum - sum) + product;
        csum = sum;
        frac1 += product_error;
        frac2 += sum_error;
        csum - 1.0 + (frac1 + frac2)
    };
    for x in [a, b] {
        let x = x * scale;
        accumulate(x, x);
    }
    let mut h = accumulate(0.0, 0.0).sqrt();
    let difference = accumulate(-h, h);
    h += difference / (2.0 * h);
    h / scale
}

/// `math.dist(p, q)` for two points.
pub fn dist(p: Point, q: Point) -> f64 {
    vector_norm((p.0 - q.0).abs(), (p.1 - q.1).abs())
}

/// `math.hypot(x, y)`.
pub fn hypot(x: f64, y: f64) -> f64 {
    vector_norm(x.abs(), y.abs())
}

fn bin_coordinate(value: f64) -> i32 {
    (value / BIN_SIZE).floor() as i32
}

/// The map index of `geometry.cpp`: rectangles in 192 px bins.
#[derive(Clone, Debug, Default)]
pub struct RectIndex {
    rectangles: Vec<Rect>,
    bins: HashMap<(i32, i32), Vec<u32>>,
    /// True when the rectangles are too large for bins. All are then tested.
    linear: bool,
    min: (i32, i32),
    max: (i32, i32),
}

impl RectIndex {
    pub fn new(rectangles: &[Rect]) -> Self {
        let mut index = RectIndex {
            rectangles: rectangles.to_vec(),
            bins: HashMap::new(),
            linear: false,
            min: (i32::MAX, i32::MAX),
            max: (i32::MIN, i32::MIN),
        };
        let cells = |rect: &Rect| {
            let (left, top) = (bin_coordinate(rect.left), bin_coordinate(rect.top));
            (left, top, bin_coordinate(rect.right), bin_coordinate(rect.bottom))
        };
        let mut entries = 0u64;
        for rect in rectangles {
            let (left, top, right, bottom) = cells(rect);
            index.min = (index.min.0.min(left), index.min.1.min(top));
            index.max = (index.max.0.max(right), index.max.1.max(bottom));
            if !index.linear {
                let width = (i64::from(right) - i64::from(left) + 1).max(0) as u64;
                let height = (i64::from(bottom) - i64::from(top) + 1).max(0) as u64;
                entries = entries.saturating_add(width.saturating_mul(height));
                index.linear = entries > MAXIMUM_BIN_ENTRIES;
            }
        }
        if !index.linear {
            for (id, rect) in rectangles.iter().enumerate() {
                let (left, top, right, bottom) = cells(rect);
                for x in left..=right {
                    for y in top..=bottom {
                        index.bins.entry((x, y)).or_default().push(id as u32);
                    }
                }
            }
        }
        index
    }

    pub fn rectangles(&self) -> &[Rect] {
        &self.rectangles
    }

    /// The first contact of the segment with a rectangle of the index.
    pub fn contact(&self, start: Point, end: Point, padding: f64) -> Option<f64> {
        self.query(start, end, padding, &[])
    }

    /// As `contact`, but without the rectangles that are equal to one in `exclude`.
    pub fn contact_excluding(&self, start: Point, end: Point, padding: f64, exclude: &[Rect]) -> Option<f64> {
        self.query(start, end, padding, exclude)
    }

    fn query(&self, start: Point, end: Point, padding: f64, exclude: &[Rect]) -> Option<f64> {
        if self.rectangles.is_empty() {
            return None;
        }
        let (dx, dy) = (end.0 - start.0, end.1 - start.1);
        let mut first = None;
        let mut test = |rect: &Rect| {
            let contact = if exclude.contains(rect) {
                None
            } else {
                rect_fraction(start.0, start.1, dx, dy, rect, padding)
            };
            keep_first(&mut first, contact)
        };
        // The Python code tests all rectangles only in the C++ library, and the
        // library refuses a negative padding and does not know exclusions.
        let may_test_all = exclude.is_empty() && padding >= 0.0;
        let left = self.min.0.max(bin_coordinate(start.0.min(end.0) - padding));
        let top = self.min.1.max(bin_coordinate(start.1.min(end.1) - padding));
        let right = self.max.0.min(bin_coordinate(start.0.max(end.0) + padding));
        let bottom = self.max.1.min(bin_coordinate(start.1.max(end.1) + padding));
        let mut test_all = self.linear;
        if !test_all {
            if left > right || top > bottom {
                return None;
            }
            let cells =
                (i64::from(right) - i64::from(left) + 1) as u64 * (i64::from(bottom) - i64::from(top) + 1) as u64;
            test_all = may_test_all && cells > self.bins.len() as u64 * 4 + 64;
        }
        if test_all {
            for rect in &self.rectangles {
                if test(rect) {
                    break;
                }
            }
            return first;
        }
        for x in left..=right {
            for y in top..=bottom {
                // A rectangle can be in two bins. The second test gives the same
                // fraction, so it does not change the result.
                for id in self.bins.get(&(x, y)).map_or(&[][..], Vec::as_slice) {
                    if test(&self.rectangles[*id as usize]) {
                        return first;
                    }
                }
            }
        }
        first
    }
}

/// The key of a rectangle in a Python `Counter`: `-0.0` and `0.0` are equal.
fn rect_key(rect: &Rect) -> [u64; 4] {
    [rect.left, rect.top, rect.right, rect.bottom].map(|value| (value + 0.0).to_bits())
}

/// `Counter(rectangles)`: the different rectangles in the order of their first
/// occurrence, each with its count.
fn count_rects(rectangles: &[Rect]) -> Vec<(Rect, usize)> {
    let mut positions: HashMap<[u64; 4], usize> = HashMap::new();
    let mut counted: Vec<(Rect, usize)> = Vec::new();
    for rect in rectangles {
        match positions.get(&rect_key(rect)) {
            Some(position) => counted[*position].1 += 1,
            None => {
                positions.insert(rect_key(rect), counted.len());
                counted.push((*rect, 1));
            }
        }
    }
    counted
}

/// `Counter(rectangles) - Counter(removed)`.
fn subtract_rects(rectangles: &[Rect], removed: &[Rect]) -> Vec<(Rect, usize)> {
    let removed: HashMap<[u64; 4], usize> = count_rects(removed)
        .into_iter()
        .map(|(rect, count)| (rect_key(&rect), count))
        .collect();
    count_rects(rectangles)
        .into_iter()
        .filter_map(|(rect, count)| {
            let left = count.saturating_sub(removed.get(&rect_key(&rect)).copied().unwrap_or(0));
            (left > 0).then_some((rect, left))
        })
        .collect()
}

/// `Counter.elements()`.
fn elements(counted: &[(Rect, usize)]) -> Vec<Rect> {
    counted
        .iter()
        .flat_map(|(rect, count)| std::iter::repeat_n(*rect, *count))
        .collect()
}

fn keys(counted: &[(Rect, usize)]) -> Vec<Rect> {
    counted.iter().map(|(rect, _)| *rect).collect()
}

/// The data of a map that the walk rules use. `objects` has the rectangles of the map
/// NPCs that have a hitbox and of the PvE barriers; the caller makes them from the
/// NPC templates, as `BattleMap.__init__` does.
#[derive(Clone, Debug)]
pub struct MapDefinition {
    pub id: u32,
    pub width: f64,
    pub height: f64,
    /// The limits of a tank position: left, top, right, bottom.
    pub bounds: (f64, f64, f64, f64),
    /// Rectangles that stop bullets and the line of sight.
    pub walls: Vec<Rect>,
    /// Rectangles that stop vehicles.
    pub movement_walls: Vec<Rect>,
    pub objects: Vec<Rect>,
}

/// `battle_map.BattleMap`: the walls of an arena and the rules for a 72 px tank.
#[derive(Clone, Debug)]
pub struct BattleMap {
    definition: MapDefinition,
    walls: Vec<Rect>,
    movement_walls: Vec<Rect>,
    /// The area of map 7 between the fence and the map edge, closed for vehicles only.
    playable_exterior: Vec<Rect>,
    bullet_index: RectIndex,
    move_index: RectIndex,
    terrain_index: RectIndex,
    object_index: RectIndex,
}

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

/// The largest of the two axis distances.
fn axis_distance(a: Point, b: Point) -> f64 {
    let (x, y) = ((b.0 - a.0).abs(), (b.1 - a.1).abs());
    if y > x {
        y
    } else {
        x
    }
}

/// Rounds a point on the segment `start`..`dest` toward `start`. Ordinary rounding can
/// put a diagonal landing half a pixel into the wall.
fn round_toward_start(edge: Point, start: Point, dest: Point) -> Point {
    let axis = |v: f64, a: f64, z: f64| {
        if z > a {
            py_floor(v)
        } else if z < a {
            py_ceil(v)
        } else {
            py_round(v)
        }
    };
    (axis(edge.0, start.0, dest.0), axis(edge.1, start.1, dest.1))
}

impl BattleMap {
    pub fn new(definition: MapDefinition) -> Self {
        let playable_exterior = if definition.id == 7 {
            vec![
                Rect::new(0.0, 0.0, definition.width, 216.0),
                Rect::new(0.0, 0.0, 216.0, 504.0),
            ]
        } else {
            Vec::new()
        };
        let terrain = keys(&subtract_rects(&definition.movement_walls, &definition.objects));
        let objects = keys(&count_rects(&definition.objects));
        BattleMap {
            walls: definition.walls.clone(),
            movement_walls: definition.movement_walls.clone(),
            playable_exterior,
            bullet_index: RectIndex::new(&definition.walls),
            move_index: RectIndex::new(&definition.movement_walls),
            terrain_index: RectIndex::new(&terrain),
            object_index: RectIndex::new(&objects),
            definition,
        }
    }

    pub fn id(&self) -> u32 {
        self.definition.id
    }

    pub fn walls(&self) -> &[Rect] {
        &self.walls
    }

    pub fn movement_walls(&self) -> &[Rect] {
        &self.movement_walls
    }

    /// `remove_objects(rectangles)`: removes destroyed map objects. As in Python, each
    /// call starts from the map definition, so the caller passes all removed objects.
    pub fn remove_objects(&mut self, rectangles: &[Rect]) {
        self.walls = elements(&subtract_rects(&self.definition.walls, rectangles));
        self.movement_walls = elements(&subtract_rects(&self.definition.movement_walls, rectangles));
        self.bullet_index = RectIndex::new(&self.walls);
        self.move_index = RectIndex::new(&self.movement_walls);
        self.object_index = RectIndex::new(&keys(&subtract_rects(&self.definition.objects, rectangles)));
    }

    /// A new map from the definition of this map, without the objects that this map
    /// does not have now and without `rectangles`
    /// (`bot_obstacles._without(arena, rectangles)`).
    pub fn without(&self, rectangles: &[Rect]) -> BattleMap {
        let mut removed = elements(&subtract_rects(&self.definition.movement_walls, &self.movement_walls));
        removed.extend_from_slice(rectangles);
        let mut map = BattleMap::new(self.definition.clone());
        map.remove_objects(&removed);
        map
    }

    pub fn inside(&self, pos: Point) -> bool {
        0.0 <= pos.0 && pos.0 <= self.definition.width && 0.0 <= pos.1 && pos.1 <= self.definition.height
    }

    pub fn clamp_tank_position(&self, pos: Point) -> Point {
        let (left, top, right, bottom) = self.definition.bounds;
        // `min(r, max(l, x))` of Python, which keeps the first argument on a tie.
        let clamp = |low: f64, high: f64, value: f64| {
            let value = if value > low { value } else { low };
            if value < high {
                value
            } else {
                high
            }
        };
        (py_round(clamp(left, right, pos.0)), py_round(clamp(top, bottom, pos.1)))
    }

    pub fn in_playable_region(&self, pos: Point) -> bool {
        self.playable_exterior.is_empty() || rect_contact(pos, pos, &self.playable_exterior, BODY_INSET).is_none()
    }

    fn clip_playable_motion(&self, start: Point, dest: Point) -> Point {
        match rect_contact(start, dest, &self.playable_exterior, BODY_INSET) {
            Some(hit) => round_toward_start(point_at(start, dest, hit), start, dest),
            None => dest,
        }
    }

    /// Stops a motion at the limits of the map.
    pub fn clip_tank_motion(&self, start: Point, dest: Point) -> Point {
        let start = self.clamp_tank_position(start);
        let (left, top, right, bottom) = self.definition.bounds;
        let mut fraction = 1.0f64;
        for (a, z, low, high) in [(start.0, dest.0, left, right), (start.1, dest.1, top, bottom)] {
            let limit = if z > high {
                (high - a) / (z - a)
            } else if z < low {
                (low - a) / (z - a)
            } else {
                continue;
            };
            if limit < fraction {
                fraction = limit;
            }
        }
        let dest = self.clamp_tank_position(point_at(start, dest, fraction));
        self.clip_playable_motion(start, dest)
    }

    /// The landing position of a dash or a jump: the destination when the 72 px body
    /// is clear there, or else a position back along the segment.
    pub fn clear_tank_landing(&self, start: Point, dest: Point, water: &[Rect]) -> Point {
        let mut dest = self.clip_playable_motion(start, round_point(dest));
        let landing_walls: Vec<Rect> = self
            .movement_walls
            .iter()
            .chain(&self.playable_exterior)
            .copied()
            .collect();
        for _ in &landing_walls {
            let mut fraction: Option<f64> = None;
            for rect in &landing_walls {
                let rect = std::slice::from_ref(rect);
                if rect_contact(dest, dest, rect, BODY_INSET).is_none() {
                    continue;
                }
                // A rectangle that the body is in always has a contact on the segment.
                let contact = rect_contact(start, dest, rect, TANK_CONTACT_RADIUS).unwrap_or(0.0);
                if fraction.is_none_or(|earliest| contact < earliest) {
                    fraction = Some(contact);
                }
            }
            let Some(fraction) = fraction else {
                return self.mobile_tank_landing(start, dest, water);
            };
            if fraction <= 0.0 {
                return round_point(start);
            }
            dest = round_toward_start(point_at(start, dest, fraction), start, dest);
        }
        round_point(start)
    }

    /// A clear landing must have one ordinary 24 px step out of it. If it has none,
    /// search back along the segment for a position that has one.
    fn mobile_tank_landing(&self, start: Point, dest: Point, water: &[Rect]) -> Point {
        let mobile = |pos: Point| {
            DIRECTIONS
                .iter()
                .any(|(x, y)| self.can_walk_step(pos, (pos.0 + GRID * x, pos.1 + GRID * y), water))
        };
        if mobile(dest) {
            return dest;
        }
        let start = self.clamp_tank_position(start);
        let steps = axis_distance(start, dest).ceil().max(1.0) as i64;
        let mut previous = dest;
        for i in (0..steps).rev() {
            let point = round_point(point_at(start, dest, i as f64 / steps as f64));
            if point == previous {
                continue;
            }
            previous = point;
            if !self.can_walk_to(point) || self.wall_contact(point, point, BODY_INSET, &[], false).is_some() {
                continue;
            }
            if rect_contact(start, point, water, BODY_INSET).is_some() {
                continue;
            }
            if mobile(point) {
                return point;
            }
        }
        dest
    }

    /// `wall_contact(start, dest, padding, exclude=..., bullets=...)`: map rectangles
    /// only. Some terrain stops vehicles but not bullets; a line with no padding and a
    /// bullet use the bullet walls.
    pub fn wall_contact(
        &self,
        start: Point,
        dest: Point,
        padding: f64,
        exclude: &[Rect],
        bullets: bool,
    ) -> Option<f64> {
        let index = if bullets || padding == 0.0 {
            &self.bullet_index
        } else {
            &self.move_index
        };
        index.contact_excluding(start, dest, padding, exclude)
    }

    fn walk_contact(&self, start: Point, end: Point, objects: bool) -> Option<f64> {
        let index = if objects {
            &self.object_index
        } else {
            &self.terrain_index
        };
        index.contact(start, end, BODY_INSET)
    }

    fn walk_bounds(&self, pos: Point) -> bool {
        let (left, top, right, bottom) = self.definition.bounds;
        left <= pos.0 && pos.0 <= right && top <= pos.1 && pos.1 <= bottom && self.in_playable_region(pos)
    }

    fn walk_grid_clear(&self, pos: Point) -> bool {
        let cell = |v: f64| py_floor((v - 36.0) / GRID) * GRID + 36.0;
        let grid = (cell(pos.0), cell(pos.1));
        self.walk_bounds(grid) && self.walk_contact(grid, grid, false).is_none()
    }

    /// True when a tank can be at `pos`: no map object there, and the terrain is clear
    /// for the grid cell of the position or for the full body.
    pub fn can_walk_to(&self, pos: Point) -> bool {
        self.walk_bounds(pos)
            && self.walk_contact(pos, pos, true).is_none()
            && (self.walk_grid_clear(pos) || self.walk_contact(pos, pos, false).is_none())
    }

    /// True when a tank can move in a straight line from `start` to `dest`.
    pub fn can_walk_step(&self, start: Point, dest: Point, water: &[Rect]) -> bool {
        if !self.can_walk_to(start) || !self.can_walk_to(dest) {
            return false;
        }
        if self.walk_contact(start, dest, true).is_some()
            || rect_contact(start, dest, water, BODY_INSET).is_some()
            || rect_contact(start, dest, &self.playable_exterior, BODY_INSET).is_some()
        {
            return false;
        }
        if self.walk_contact(start, dest, false).is_none() {
            return true;
        }
        // The grid cell of the body changes at 36 + 24k on each axis. Each interval
        // between two changes must be clear for its grid cell or for the full body.
        let mut cuts = vec![0.0f64, 1.0];
        for (a, b) in [(start.0, dest.0), (start.1, dest.1)] {
            if a == b {
                continue;
            }
            let (low, high) = if b < a { (b, a) } else { (a, b) };
            let first = ((low - 36.0) / GRID).floor() as i64 + 1;
            let last = ((high - 36.0) / GRID).ceil() as i64;
            for cell in first..last {
                let fraction = (36.0 + GRID * cell as f64 - a) / (b - a);
                if 0.0 < fraction && fraction < 1.0 {
                    cuts.push(fraction);
                }
            }
        }
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        if cuts[1..cuts.len() - 1]
            .iter()
            .any(|t| !self.can_walk_to(point_at(start, dest, *t)))
        {
            return false;
        }
        cuts.windows(2).all(|pair| {
            self.walk_grid_clear(point_at(start, dest, (pair[0] + pair[1]) / 2.0))
                || self
                    .walk_contact(point_at(start, dest, pair[0]), point_at(start, dest, pair[1]), false)
                    .is_none()
        })
    }

    /// The last position that a tank reaches when it goes from `start` to `dest` in
    /// 24 px steps.
    pub fn walk_end(&self, start: Point, dest: Point, water: &[Rect]) -> Point {
        let steps = (axis_distance(start, dest) / GRID).ceil().max(1.0) as i64;
        let mut end = start;
        for i in 1..=steps {
            let point = round_point(point_at(start, dest, i as f64 / steps as f64));
            if !self.can_walk_step(end, point, water) {
                break;
            }
            end = point;
        }
        end
    }

    /// Moves a tank out of a shallow overlap with a wall, through the nearest side of
    /// the wall and by one grid step at most. `None` when there is no such position.
    pub fn recover_walk_position(&self, pos: Point, water: &[Rect], occupied: &[Point]) -> Option<Point> {
        if self.can_walk_to(pos) && rect_contact(pos, pos, water, BODY_INSET).is_none() {
            return Some(pos);
        }
        if !self.walk_bounds(pos) {
            return None;
        }
        let all: Vec<Rect> = self
            .movement_walls
            .iter()
            .chain(&self.playable_exterior)
            .chain(water)
            .copied()
            .collect();
        let rectangles = keys(&count_rects(&all));
        let (overlaps, others): (Vec<Rect>, Vec<Rect>) = rectangles
            .iter()
            .partition(|rect| rect_contact(pos, pos, std::slice::from_ref(*rect), BODY_INSET).is_some());
        if overlaps.is_empty() {
            return None;
        }
        let (mut xs, mut ys) = (vec![pos.0], vec![pos.1]);
        let mut exits: Vec<(Rect, [bool; 4])> = Vec::new();
        for rect in &overlaps {
            let distances = [
                pos.0 - (rect.left - 36.0),
                rect.right + 36.0 - pos.0,
                pos.1 - (rect.top - 36.0),
                rect.bottom + 36.0 - pos.1,
            ];
            let nearest = distances
                .iter()
                .fold(distances[0], |nearest, d| if *d < nearest { *d } else { nearest });
            let sides = distances.map(|d| d <= nearest + 0.001);
            if sides[0] {
                xs.push(py_floor(rect.left - 36.0));
            }
            if sides[1] {
                xs.push(py_ceil(rect.right + 36.0));
            }
            if sides[2] {
                ys.push(py_floor(rect.top - 36.0));
            }
            if sides[3] {
                ys.push(py_ceil(rect.bottom + 36.0));
            }
            exits.push((*rect, sides));
        }
        let mut best: Option<(f64, Point)> = None;
        for x in &xs {
            for y in &ys {
                let dest = (*x, *y);
                if dest == pos || axis_distance(pos, dest) > GRID {
                    continue;
                }
                if !self.can_walk_to(dest) || rect_contact(dest, dest, &rectangles, BODY_INSET).is_some() {
                    continue;
                }
                if occupied.iter().any(|other| dist(dest, *other) < 72.0) {
                    continue;
                }
                if rect_contact(pos, dest, &others, BODY_INSET).is_some() {
                    continue;
                }
                let leaves_all = exits.iter().all(|(rect, sides)| {
                    (sides[0] && dest.0 <= rect.left - 36.0)
                        || (sides[1] && dest.0 >= rect.right + 36.0)
                        || (sides[2] && dest.1 <= rect.top - 36.0)
                        || (sides[3] && dest.1 >= rect.bottom + 36.0)
                });
                if !leaves_all {
                    continue;
                }
                // The nearest position, then the lower x, then the lower y.
                let candidate = (dist(pos, dest), dest);
                if best.is_none_or(|current| candidate < current) {
                    best = Some(candidate);
                }
            }
        }
        best.map(|(_, dest)| dest)
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::{MapDefinition, Point, Rect};
    use pyo3::prelude::*;

    type RectTuple = (f64, f64, f64, f64);

    fn rects(rectangles: Vec<RectTuple>) -> Vec<Rect> {
        rectangles
            .into_iter()
            .map(|(left, top, right, bottom)| Rect::new(left, top, right, bottom))
            .collect()
    }

    #[pyfunction]
    fn geo_point_at(start: Point, end: Point, fraction: f64) -> Point {
        super::point_at(start, end, fraction)
    }

    #[pyfunction]
    #[pyo3(signature = (start, end, rectangles, padding=0.0))]
    fn geo_rect_contact(start: Point, end: Point, rectangles: Vec<RectTuple>, padding: f64) -> Option<f64> {
        super::rect_contact(start, end, &rects(rectangles), padding)
    }

    #[pyfunction]
    #[pyo3(signature = (start, end, center_start, center_end, radius=super::TANK_CONTACT_RADIUS))]
    fn geo_circle_contact(
        start: Point,
        end: Point,
        center_start: Point,
        center_end: Point,
        radius: f64,
    ) -> Option<f64> {
        super::circle_contact(start, end, center_start, center_end, radius)
    }

    #[pyfunction]
    fn geo_map_object_contact(start: Point, end: Point, rect: RectTuple, radius: f64) -> Option<f64> {
        super::map_object_contact(start, end, &Rect::new(rect.0, rect.1, rect.2, rect.3), radius)
    }

    #[pyfunction]
    fn geo_dist(p: Point, q: Point) -> f64 {
        super::dist(p, q)
    }

    #[pyfunction]
    fn geo_hypot(x: f64, y: f64) -> f64 {
        super::hypot(x, y)
    }

    #[pyfunction]
    fn geo_round(x: f64) -> f64 {
        super::py_round(x)
    }

    #[pyfunction]
    fn geo_floor(x: f64) -> f64 {
        super::py_floor(x)
    }

    #[pyfunction]
    fn geo_ceil(x: f64) -> f64 {
        super::py_ceil(x)
    }

    #[pyclass(name = "RectIndex", module = "bb_engine")]
    struct PyRectIndex {
        inner: super::RectIndex,
    }

    #[pymethods]
    impl PyRectIndex {
        #[new]
        fn new(rectangles: Vec<RectTuple>) -> Self {
            PyRectIndex {
                inner: super::RectIndex::new(&rects(rectangles)),
            }
        }

        #[pyo3(signature = (start, end, padding=0.0, exclude=Vec::new()))]
        fn contact(&self, start: Point, end: Point, padding: f64, exclude: Vec<RectTuple>) -> Option<f64> {
            self.inner.contact_excluding(start, end, padding, &rects(exclude))
        }
    }

    #[pyclass(name = "BattleMap", module = "bb_engine")]
    pub(crate) struct PyBattleMap {
        pub(crate) inner: super::BattleMap,
    }

    #[pymethods]
    impl PyBattleMap {
        #[new]
        fn new(
            id: u32,
            width: f64,
            height: f64,
            bounds: RectTuple,
            walls: Vec<RectTuple>,
            movement_walls: Vec<RectTuple>,
            objects: Vec<RectTuple>,
        ) -> Self {
            let definition = MapDefinition {
                id,
                width,
                height,
                bounds,
                walls: rects(walls),
                movement_walls: rects(movement_walls),
                objects: rects(objects),
            };
            PyBattleMap {
                inner: super::BattleMap::new(definition),
            }
        }

        fn remove_objects(&mut self, rectangles: Vec<RectTuple>) {
            self.inner.remove_objects(&rects(rectangles));
        }

        fn walls(&self) -> Vec<RectTuple> {
            self.inner
                .walls()
                .iter()
                .map(|r| (r.left, r.top, r.right, r.bottom))
                .collect()
        }

        fn movement_walls(&self) -> Vec<RectTuple> {
            self.inner
                .movement_walls()
                .iter()
                .map(|r| (r.left, r.top, r.right, r.bottom))
                .collect()
        }

        fn inside(&self, pos: Point) -> bool {
            self.inner.inside(pos)
        }

        fn clamp_tank_position(&self, pos: Point) -> Point {
            self.inner.clamp_tank_position(pos)
        }

        fn in_playable_region(&self, pos: Point) -> bool {
            self.inner.in_playable_region(pos)
        }

        fn clip_tank_motion(&self, start: Point, dest: Point) -> Point {
            self.inner.clip_tank_motion(start, dest)
        }

        #[pyo3(signature = (start, dest, water=Vec::new()))]
        fn clear_tank_landing(&self, start: Point, dest: Point, water: Vec<RectTuple>) -> Point {
            self.inner.clear_tank_landing(start, dest, &rects(water))
        }

        #[pyo3(signature = (start, dest, padding=0.0, *, exclude=Vec::new(), bullets=false))]
        fn wall_contact(
            &self,
            start: Point,
            dest: Point,
            padding: f64,
            exclude: Vec<RectTuple>,
            bullets: bool,
        ) -> Option<f64> {
            self.inner.wall_contact(start, dest, padding, &rects(exclude), bullets)
        }

        fn can_walk_to(&self, pos: Point) -> bool {
            self.inner.can_walk_to(pos)
        }

        #[pyo3(signature = (start, dest, water=Vec::new()))]
        fn can_walk_step(&self, start: Point, dest: Point, water: Vec<RectTuple>) -> bool {
            self.inner.can_walk_step(start, dest, &rects(water))
        }

        #[pyo3(signature = (start, dest, water=Vec::new()))]
        fn walk_end(&self, start: Point, dest: Point, water: Vec<RectTuple>) -> Point {
            self.inner.walk_end(start, dest, &rects(water))
        }

        #[pyo3(signature = (pos, water=Vec::new(), occupied=Vec::new()))]
        fn recover_walk_position(&self, pos: Point, water: Vec<RectTuple>, occupied: Vec<Point>) -> Option<Point> {
            self.inner.recover_walk_position(pos, &rects(water), &occupied)
        }
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_function(wrap_pyfunction!(geo_point_at, m)?)?;
        m.add_function(wrap_pyfunction!(geo_rect_contact, m)?)?;
        m.add_function(wrap_pyfunction!(geo_circle_contact, m)?)?;
        m.add_function(wrap_pyfunction!(geo_map_object_contact, m)?)?;
        m.add_function(wrap_pyfunction!(geo_dist, m)?)?;
        m.add_function(wrap_pyfunction!(geo_hypot, m)?)?;
        m.add_function(wrap_pyfunction!(geo_round, m)?)?;
        m.add_function(wrap_pyfunction!(geo_floor, m)?)?;
        m.add_function(wrap_pyfunction!(geo_ceil, m)?)?;
        m.add_class::<PyRectIndex>()?;
        m.add_class::<PyBattleMap>()
    }
}
