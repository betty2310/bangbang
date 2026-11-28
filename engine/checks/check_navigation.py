"""Compare the navigation of bb_engine with bot_ai.Navigation of the server.

Each map of the sample save gets a Python `Navigation` and a Rust `Navigation`, and
both get the same calls in the same order: `nearest`, `clear`, `neighbors`,
`reachable` and `path`, from positions on the grid, off the grid, in walls and outside
the map. Then map objects are removed on both sides, as `map_objects.rebuild_geometry`
does, and the calls go on. Each number must be equal bit for bit; a Python integer
must be a float with the same value and a positive zero.

The order of the calls is part of the check: the result of `reachable` for a cell
can come from an earlier flood, and the maps 14, 19 and 70 keep walk cells and edges
after a change of the map.
"""
import math
import random
import struct
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

# The cases of one map state of an ordinary map. A featured map gets FEATURED_FACTOR
# times as many. A full A* search is slow in Python, so there are few `path` cases.
NEAREST = 80
CLEAR = 200
MEMBER = 90
NEIGHBORS = 100
PATHS = 3
MIRRORED = 3
FEATURED_FACTOR = 3
HASHES = 3_000
DANGERS = 3_000
# Maps with their own rules in `Navigation`, and the two maps of the Rust arena.
EDGE_MAPS = (14, 19, 70)
FALLBACK_MAPS = (12, 14, 50, 169)
FEATURED = (4, 34) + EDGE_MAPS + FALLBACK_MAPS[:1] + FALLBACK_MAPS[2:]
STEPS = ((-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0))
# Searches that stop at the limit of 4500 nodes while each new node is nearer to the
# goal: (start, goal, threats). A search found them; the route is one cell shorter
# with a limit of 4499, and it is another route with a limit of 4501.
LIMIT_CASES = {
    31503: (((876, 1356), (1788, 2508), ()), ((612, 1020), (2364, 2724), ((2622, 839),)), ((780, 1956), (996, 2460), ())),
    170: (((612, 420), (2580, 1236), ((1848, 1214), (572, 733), (2055, 1060))),),
}


def bits(value):
    """A form of a result in which only identical floats are equal."""
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, (tuple, list, frozenset)):
        return tuple(bits(item) for item in value)
    return struct.pack('<d', float(value))


def cell(source, python_map, margin=3):
    """The center of a grid cell in the map or a little outside it."""
    return (12 + 24 * source.randrange(-margin, int(python_map.width) // 24 + margin),
            12 + 24 * source.randrange(-margin, int(python_map.height) // 24 + margin))


def near_rectangle(source, rect):
    left, top, right, bottom = rect
    offset = lambda: source.choice((-36, 36, -37, 37, -60, 60, -61, 61, -24, 24, 0, -12, 12, source.uniform(-90, 90)))
    x = source.choice((left, right, source.uniform(left, right))) + offset()
    y = source.choice((top, bottom, source.uniform(top, bottom))) + offset()
    kind = source.randrange(5)
    if kind < 2:
        return round(x), round(y)
    if kind < 4:
        return round((x - 12) / 24) * 24 + 12, round((y - 12) / 24) * 24 + 12
    return x, y


def position(source, python_map, focus=()):
    """A position for a call: on the grid, near a wall, in a wall, outside the map."""
    kind = source.randrange(14)
    rects = python_map.movement_walls
    if kind < 3 and focus:
        # Near a rectangle that was removed or put back.
        return near_rectangle(source, source.choice(focus))
    if kind < 5 and rects:
        return near_rectangle(source, source.choice(rects))
    if kind < 8:
        x, y = cell(source, python_map)
        return x + source.choice((0, 0, 0, 0, 1, -1, 6, -11.5, 12, 0.25)), y + source.choice((0, 0, 0, 0, 1, -1, 6, -11.5, 12, 0.25))
    if kind == 8:
        # Outside the map, also far outside it. A multiple of 12 has two nearest cells.
        distance = source.choice((1, 12, 30, 60, 100, 240, source.uniform(0, 500)))
        x = source.choice((-distance, python_map.width + distance, source.uniform(0, python_map.width),
                           24 * source.randrange(0, int(python_map.width) // 24)))
        y = source.choice((-distance, python_map.height + distance, source.uniform(0, python_map.height),
                           24 * source.randrange(0, int(python_map.height) // 24)))
        return x, y
    if kind == 9 and rects:
        # In a wall, also in the middle of a large wall.
        left, top, right, bottom = source.choice(rects)
        return source.choice(((source.uniform(left, right), source.uniform(top, bottom)),
                              (round((left + right) / 2), round((top + bottom) / 2))))
    if kind < 12:
        return source.randrange(-50, int(python_map.width) + 50), source.randrange(-50, int(python_map.height) + 50)
    return source.uniform(0, python_map.width), source.uniform(0, python_map.height)


def far_outside(source, python_map):
    """A goal with no cell near it. A multiple of 24 on the other axis is at the same
    distance from two cells, so the first of them in the search order is the result."""
    distance = source.choice((160, 200, 300.5, source.uniform(150, 400)))
    x = source.choice((24 * source.randrange(2, int(python_map.width) // 24 - 1), 12 + 24 * source.randrange(2, int(python_map.width) // 24 - 1),
                       source.uniform(0, python_map.width)))
    y = source.choice((24 * source.randrange(2, int(python_map.height) // 24 - 1), 12 + 24 * source.randrange(2, int(python_map.height) // 24 - 1),
                       source.uniform(0, python_map.height)))
    return source.choice(((x, -distance), (x, python_map.height + distance), (-distance, y), (python_map.width + distance, y)))


def open_place(source, python_map, reach=6):
    """A cell with no wall and no object for `reach` cells on each side, or None."""
    columns, rows = int(python_map.width) // 24 - reach, int(python_map.height) // 24 - reach
    for _ in range(200 if columns > reach and rows > reach else 0):
        x, y = 12 + 24 * source.randrange(reach, columns), 12 + 24 * source.randrange(reach, rows)
        if all(python_map.can_walk_to((x + 24 * i, y + 24 * j)) for i in range(-reach, reach + 1, 2) for j in range(-reach, reach + 1, 2)):
            return x, y
    return None


def walkable(source, python_map, focus=()):
    """A position where a tank can be, when 30 tries find one."""
    for _ in range(30):
        pos = position(source, python_map, focus)
        if python_map.can_walk_to(pos):
            break
    return pos


class Side:
    """The Python navigation and the Rust navigation of one map, and the counts."""

    def __init__(self, engine, python_map, bot_ai, counts, failures):
        self.python_map = python_map
        self.python = bot_ai.Navigation(python_map)
        self.objects = list(python_map._walk_objects.elements())
        self.rust_map = engine.BattleMap(python_map.id, python_map.width, python_map.height, python_map.bounds,
                                         list(python_map.walls), list(python_map.movement_walls), self.objects)
        self.rust = engine.Navigation()
        self.counts, self.failures = counts, failures
        self.state = 'new map'
        self.floods = {}
        self.focus = ()

    def compare(self, kind, label, expected, actual, outcome=None):
        self.counts[kind] = self.counts.get(kind, 0) + 1
        if outcome is not None:
            self.counts[(kind, outcome)] = self.counts.get((kind, outcome), 0) + 1
        if bits(expected) != bits(actual):
            text = lambda value: repr(value) if len(repr(value)) < 400 else repr(value)[:400] + '...'
            self.failures.append(f'map {self.python_map.id} ({self.state}), {label}: Python {text(expected)}, Rust {text(actual)}')

    def change(self, source, state, drop_edges, tell=True):
        """Remove map objects on both sides. Each call names all removed objects."""
        self.state = state
        gone = source.sample(self.objects, min(len(self.objects), source.randrange(1, max(3, len(self.objects) // 3)))) if self.objects else []
        if gone and source.random() < .5:
            gone.append(source.choice(gone))  # One object two times.
        left, top = source.uniform(0, self.python_map.width), source.uniform(0, self.python_map.height)
        gone.append((left, top, left + 72, top + 48))  # A rectangle that is no object.
        # Later positions are often near a rectangle that was removed or put back.
        self.focus = tuple(set(gone) | set(self.focus))
        self.python_map.remove_objects(gone)
        self.rust_map.remove_objects(gone)
        if not tell:
            # As a navigation that the server makes after the removal: it has no
            # caches yet and does not know the removed objects.
            assert not self.python.walk_cells and not self.python.components
        elif drop_edges:
            self.python.remove_obstacles(gone)
            self.rust.remove_obstacles(gone)
        else:
            self.python.clear.cache_clear()
            self.python.components.clear()
            self.python._nearest_cached.cache_clear()
            self.rust.clear_caches()
        self.floods = {}

    def nearest_of(self, pos):
        """`nearest(pos)` on both sides: a call writes walk cells, so no side may skip it."""
        expected = self.python.nearest(pos)
        actual = self.rust.nearest(self.rust_map, pos)
        center = tuple(round((v - 12) / 24) * 24 + 12 for v in pos)
        outcome = 'none' if expected is None else 'the cell of the position' if expected == center else 'another cell'
        self.compare('nearest', f'nearest({pos})', expected, actual, outcome)
        return expected

    def nearest(self, source):
        self.nearest_of(position(source, self.python_map, self.focus))

    def clear(self, source):
        a = position(source, self.python_map, self.focus)
        kind = source.randrange(8)
        if kind == 0:
            b = a
        elif kind < 4:
            dx, dy = source.choice(STEPS)
            step = source.choice((24, 24, 24, 12, 1, 25, 48))
            b = (a[0] + dx * step, a[1] + dy * step)
        elif kind < 6:
            b = tuple(round((v - 12) / 24) * 24 + 12 + 24 * source.randrange(-3, 4) for v in a)
        else:
            b = position(source, self.python_map, self.focus)
        if source.random() < .5:
            a, b = b, a
        expected = self.python.clear(a, b)
        self.compare('clear', f'clear({a}, {b})', expected, self.rust.clear(self.rust_map, a, b), str(expected))

    def neighbors(self, source):
        p = position(source, self.python_map, self.focus)
        if source.random() < .8:
            p = tuple(round((v - 12) / 24) * 24 + 12 for v in p)
        expected = self.python.neighbors(p)
        self.compare('neighbors', f'neighbors({p})', expected, self.rust.neighbors(self.rust_map, p), f'{len(expected)} edges')

    def member(self, source, off_grid=False):
        start = self.nearest_of(position(source, self.python_map, self.focus))
        if off_grid:
            # Not a cell: the flood then goes over positions that are 24 px apart.
            start = walkable(source, self.python_map, self.focus)
        elif start is None or source.random() < .15:
            start = cell(source, self.python_map)
        component = self.python.reachable(start)
        if id(component) not in self.floods or source.random() < .02:
            # A new flood, and some old ones: compare all cells in the iteration order
            # of the frozenset. An old flood has the order of the flood from its first cell.
            self.floods[id(component)] = component
            self.compare('reachable, all cells in order', f'list(reachable({start}))', list(component),
                         self.rust.reachable(self.rust_map, start), 'one cell' if len(component) == 1 else 'many cells')
        for _ in range(1 if off_grid else 3):
            point = source.choice((cell(source, self.python_map), cell(source, self.python_map),
                                   (start[0] + 24 * source.randrange(-4, 5), start[1] + 24 * source.randrange(-4, 5)),
                                   position(source, self.python_map, self.focus)))
            expected = point in component
            self.compare('reachable, one cell', f'{point} in reachable({start})', expected,
                         self.rust.is_reachable(self.rust_map, start, point), str(expected))
            if (point in self.python.components) != self.rust.has_component(point):
                self.failures.append(f'map {self.python_map.id} ({self.state}): {point} in components differs')

    def path(self, source, pops):
        python_map = self.python_map
        start = walkable(source, python_map, self.focus) if source.random() < .8 else position(source, python_map, self.focus)
        kind = source.randrange(12)
        other_flood = None
        if kind == 11 or python_map.id in FALLBACK_MAPS and kind > 7:
            goal = far_outside(source, python_map)
        elif kind < 4:
            goal = (start[0] + source.uniform(-420, 420), start[1] + source.uniform(-420, 420))
            if source.random() < .5:
                goal = (round(goal[0]), round(goal[1]))
        elif kind < 7:
            goal = walkable(source, python_map, self.focus)
        elif kind < 10:
            goal = position(source, python_map, self.focus)
        else:
            # A cell that the flood from the start does not hold, when 4 tries find
            # one: the search then goes on to its limit or to the end of the flood.
            for _ in range(4):
                goal = walkable(source, python_map, self.focus)
                first, last = self.nearest_of(start), self.nearest_of(goal)
                if first is None or last is None:
                    continue
                expected = last in self.python.reachable(first)
                self.compare('reachable, one cell', f'{last} in reachable({first})', expected,
                             self.rust.is_reachable(self.rust_map, first, last), str(expected))
                if not expected:
                    other_flood = last
                    break
        along = lambda: tuple(a + (z - a) * source.random() for a, z in zip(start, goal))
        threats = []
        for _ in range(source.choice((0, 0, 0, 0, 1, 2, 3, 3, 5, 8))):
            # Near the route, so that most cells of the search have a danger from
            # two or more threats. Some threats are exactly on a cell.
            x, y = along()
            spread = source.choice((40, 120, 250, 500))
            x, y = x + source.uniform(-spread, spread), y + source.uniform(-spread, spread)
            threats.append(source.choice(((x, y), (x, y), (round(x), round(y)), (round((x - 12) / 24) * 24 + 12, round((y - 12) / 24) * 24 + 12))))
        blockers = []
        for _ in range(source.choice((0, 0, 0, 0, 0, 1, 1, 2, 4))):
            base = source.choice((goal, goal, along(), along(), start))
            spread = source.choice((0, 20, 60, 110))
            x, y = base[0] + source.uniform(-spread, spread), base[1] + source.uniform(-spread, spread)
            # Also at 64 px and at 40 px on one axis from a cell: the cell, or the cell
            # one step away, is then exactly at the 64 px limit of the blocker rules.
            cx, cy, side = round((base[0] - 12) / 24) * 24 + 12, round((base[1] - 12) / 24) * 24 + 12, source.choice((-1, 1))
            blockers.append(source.choice(((x, y), (round(x), round(y)), (round((x - 12) / 24) * 24 + 12, round((y - 12) / 24) * 24 + 12),
                                           (cx + 64 * side, cy), (cx, cy + 64 * side), (cx + 40 * side, cy), (cx, cy + 40 * side))))
        if other_flood is not None and source.random() < .6:
            # Exactly 64 px from a goal cell that no route reaches: not near enough to move the goal.
            blockers.append(source.choice(((other_flood[0] + 64, other_flood[1]), (other_flood[0], other_flood[1] - 64))))
        self.path_case(start, goal, threats, blockers, pops)

    def path_case(self, start, goal, threats, blockers, pops, group='path'):
        pops[0] = 0
        expected = self.python.path(start, goal, tuple(threats), tuple(blockers))
        actual = self.rust.path(self.rust_map, start, goal, list(threats), list(blockers))
        end = self.python._nearest_cached(tuple(goal))  # In the cache: `path` asked for it.
        kind = 'path' + (' with threats and blockers' if threats and blockers else ' with threats' if threats else ' with blockers' if blockers else '')
        self.counts[(group, 'cases')] = self.counts.get((group, 'cases'), 0) + 1
        outcome = ('empty' if not expected else 'stops at the limit of 4500' if pops[0] >= 4500 else
                   'goal cell from the flood' if end is None else 'reaches the goal cell' if expected[-1] == end else
                   'another goal cell (blockers)' if blockers and any(math.dist(end, b) < 64 for b in blockers) else 'stops before the goal cell')
        self.compare(kind, f'path({start}, {goal}, {threats}, {blockers})', expected, actual, outcome)
        if len(threats) > 1 and expected:
            in_range = sum(1 for p in expected if sum(1 for t in threats if math.dist(p, t) < 360) > 1)
            self.counts[('path', 'route cells with two or more threats in range')] = self.counts.get(
                ('path', 'route cells with two or more threats in range'), 0) + in_range

    def mirrored(self, source, pops):
        """A short route in an open place, with threats and blockers on its line and
        in mirror pairs beside it. The route on one side of the line and its mirror
        route then have the same cost, and the order of the search queue chooses.
        A sum of the danger that is wrong in the last bit chooses the other route."""
        center = open_place(source, self.python_map)
        if center is None:
            return
        dx, dy = source.choice(STEPS)
        point = lambda along, beside: (center[0] + dx * along - dy * beside, center[1] + dy * along + dx * beside)
        half = 24 * source.choice((2, 3, 3, 4))
        kind = source.randrange(5)
        threats, blockers = [], []
        if kind < 4:
            threats = [point(12 * source.randrange(-2, 3), 0) for _ in range(source.choice((2, 3, 4)))]
            for _ in range(source.choice((1, 2, 3))):
                along, beside = 12 * source.randrange(-6, 7), 12 * source.randrange(1, 10)
                threats += [point(along, beside), point(along, -beside)]
        if kind > 2:
            blockers = [point(12 * source.randrange(-1, 2), 0)]
            if source.random() < .3:
                beside = 24 * source.randrange(2, 5)
                blockers += [point(0, beside), point(0, -beside)]
        self.path_case(point(-half, 0), point(half, 0), threats, blockers, pops, 'path in an open place, mirrored')

    def ring(self, source, pops):
        """A goal cell in a ring of blockers. No route enters the ring, and several
        cells outside it are at the same distance from the goal cell: the first of
        them that the search takes is the end of the route."""
        center = open_place(source, self.python_map)
        if center is None:
            return
        blockers = [(center[0] + 72 * x, center[1] + 72 * y) for x, y in STEPS[1::2]]
        if source.random() < .4:
            blockers += [(center[0] + 72 * x, center[1] + 72 * y) for x, y in STEPS[::2]]
        start = (center[0] + 24 * source.randrange(-6, 7), center[1] + 24 * source.randrange(-6, 7))
        self.path_case(start, center, (), blockers, pops, 'path to a cell in a ring of blockers')

    def caches(self):
        """The cells and edges that the maps 14, 19 and 70 keep."""
        self.compare('kept walk cells', 'sorted(walk_cells.items())', sorted(self.python.walk_cells.items()),
                     self.rust.walk_cells(), f'{len(self.python.walk_cells) > 0}')
        self.compare('kept edges', 'sorted(neighbor_edges.items())', sorted(self.python.neighbor_edges.items()),
                     self.rust.neighbor_edges(), f'{len(self.python.neighbor_edges) > 0}')

    def cases(self, source, factor, pops):
        edge_map = self.python_map.id in EDGE_MAPS
        kinds = ([self.nearest] * (NEAREST * factor) + [self.clear] * (CLEAR * factor) + [self.member] * (MEMBER * factor)
                 + [self.neighbors] * (NEIGHBORS * factor * edge_map))
        paths = PATHS * factor
        # The calls in a random order, so that each kind meets caches that other kinds filled.
        source.shuffle(kinds)
        every = max(1, len(kinds) // paths)
        for index, case in enumerate(kinds):
            case(source)
            if index % every == 0 and paths:
                paths -= 1
                self.path(source, pops)
        for _ in range(MIRRORED):
            self.mirrored(source, pops)
        if factor > 1:
            self.member(source, off_grid=True)
        if edge_map:
            self.caches()


def hashes(engine, source, counts, failures):
    """The hash of a point gives the order of a frozenset of points."""
    for _ in range(HASHES):
        point = tuple(source.choice((source.randrange(-3000, 6000), 12 + 24 * source.randrange(-10, 200), source.uniform(-3000, 6000),
                                     source.randrange(-6000, 12000) / 2, -1, 0, -0.0, 1e-300, 2.0 ** 61 - 1, 2.0 ** 61, -2.0 ** 70, 1e300,
                                     5e-324, source.uniform(-1, 1) * 10.0 ** source.randrange(-30, 30))) for _ in range(2))
        counts['hash of a point'] = counts.get('hash of a point', 0) + 1
        if hash(point) != engine.nav_point_hash(point):
            failures.append(f'hash({point}): Python {hash(point)}, Rust {engine.nav_point_hash(point)}')


def dangers(engine, source, counts, failures):
    """The danger of one cell: Python adds the floats with a compensated sum."""
    for _ in range(DANGERS):
        q = (12 + 24 * source.randrange(0, 100), 12 + 24 * source.randrange(0, 100))
        spread = source.choice((60, 150, 300, 500))
        threats = [(q[0] + source.uniform(-spread, spread), q[1] + source.uniform(-spread, spread)) for _ in range(source.choice((0, 1, 2, 3, 3, 4, 6, 9)))]
        threats = [source.choice((p, p, (round(p[0]), round(p[1])), q)) for p in threats]
        expected = sum(max(0, 1 - math.dist(q, p) / 360) for p in threats) if threats else 0
        counts['danger of a cell'] = counts.get('danger of a cell', 0) + 1
        if bits(expected) != bits(engine.nav_danger(q, threats)):
            failures.append(f'danger({q}, {threats}): Python {expected!r}, Rust {engine.nav_danger(q, threats)!r}')


def main():
    started = time.monotonic()
    engine = _engine.load_engine()
    _engine.use_server_code()
    import battle_map
    import bot_ai
    from pve_catalog import MAPS as PVE_MAPS

    # Count the nodes that one search takes from its queue, to show which searches stop at the limit.
    pops = [0]

    class CountingHeap:
        heappush = staticmethod(bot_ai.heapq.heappush)

        @staticmethod
        def heappop(heap, pop=bot_ai.heapq.heappop):
            pops[0] += 1
            return pop(heap)

    bot_ai.heapq = CountingHeap

    source = random.Random(20261128)
    counts, failures = {}, []
    hashes(engine, source, counts, failures)
    dangers(engine, source, counts, failures)
    ids = (1, 4, 7, 9, 10, 12, 14, 17, 18, 19, 20, 21, 30, 40, 34, 35, 36, 37, 50, 70, 169, 170, 101) + tuple(PVE_MAPS)
    for map_id in ids:
        side = Side(engine, battle_map.BattleMap(map_id), bot_ai, counts, failures)
        factor = FEATURED_FACTOR if map_id in FEATURED else 1
        edge_map = map_id in EDGE_MAPS
        side.cases(source, factor, pops)
        if factor > 1 or map_id % 4 == 1:
            side.ring(source, pops)  # A slow case: the search takes all cells of the flood.
        for start, goal, threats in LIMIT_CASES.get(map_id, ()):
            side.path_case(start, goal, threats, (), pops, 'path of LIMIT_CASES')
        # As rebuild_geometry: remove_obstacles on the maps 14, 19 and 70, and only
        # the three cache clears on the other maps.
        side.change(source, 'objects removed', edge_map)
        side.cases(source, factor, pops)
        if factor > 1:
            side.change(source, 'other objects removed', edge_map)
            side.cases(source, factor, pops)
        if edge_map:
            # Not what the server does on these maps: the three cache clears keep
            # walk cells and edges that are out of date. Rust must keep the same ones.
            side.change(source, 'objects removed, cells and edges kept', False)
            side.cases(source, factor, pops)
            side.change(source, 'objects removed after kept cells', True)
            side.cases(source, factor, pops)
            # The server can make the navigation after objects were removed. Then
            # remove_obstacles does not know them, and when they come back, it keeps
            # the cells and edges near them. Rust must keep the same ones.
            side = Side(engine, battle_map.BattleMap(map_id), bot_ai, counts, failures)
            side.change(source, 'navigation made after a removal', True, tell=False)
            side.cases(source, factor, pops)
            side.change(source, 'objects put back that the navigation did not know', True)
            side.cases(source, factor, pops)
    kinds = sorted(key for key in counts if isinstance(key, str))
    cases = sum(counts[key] for key in kinds)
    print('  cases by kind: ' + ', '.join(f'{key} {counts[key]}' for key in kinds))
    if '-v' in sys.argv:
        for key in sorted((key for key in counts if isinstance(key, tuple)), key=str):
            print('  ', key, counts[key])
        print(f'   {time.monotonic() - started:.1f} seconds')
    _engine.report(f'navigation ({len(ids)} maps)', cases, failures)


if __name__ == '__main__':
    sys.exit(main())
