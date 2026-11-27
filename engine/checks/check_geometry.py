"""Compare the geometry of bb_engine with the Python and C++ geometry of the server.

Part 1 compares the contact and distance functions on random inputs. Part 2 compares
the map index with the C++ index of the server. Part 3 compares the walk rules of each
map of the sample save with battle_map.BattleMap. Each float must be equal bit for
bit, and a Python integer must be a float with the same value and a positive zero.
"""
import math
import random
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
MAP_CASES = 100_000
INDEX_CASES = 20_000


def bits(value):
    """A form of a result in which only identical floats are equal."""
    if value is None or isinstance(value, bool):
        return value
    if isinstance(value, (tuple, list)):
        return tuple(bits(item) for item in value)
    return struct.pack('<d', float(value))


def coordinate(source, low=-200, high=3000):
    """Map coordinates: integers and halves (which have exact ties), and floats."""
    kind = source.randrange(6)
    if kind < 2:
        return source.randrange(low, high)
    if kind == 2:
        return source.randrange(low * 2, high * 2) / 2
    if kind == 3:
        return float(source.randrange(low // 24, high // 24) * 24 + source.choice((0, 12, 36)))
    return source.uniform(low, high)


def point(source, near=None):
    if near is not None and source.random() < .6:
        # A point near another point, so that segments are short as in a battle tick.
        step = source.choice((0, 0, 1, 6, 24, 36, 72, source.uniform(0, 300)))
        return tuple(v + source.choice((-1, 0, 0, 1)) * step for v in near)
    return coordinate(source), coordinate(source)


def rectangle(source):
    left, top = coordinate(source), coordinate(source)
    return (left, top, left + source.choice((0, 24, 48, 72, 96.5, source.uniform(0, 400))),
            top + source.choice((0, 24, 48, 72, 96.5, source.uniform(0, 400))))


def padding(source):
    return source.choice((0, 0, 35.999, 36, 36, 12, 24, 0.5, source.uniform(0, 80)))


def primitives(engine, source, failures):
    import combat_geometry as cg

    class MapObject:
        map_rect = None

    for case in range(CASES):
        kind = source.randrange(9)
        start = point(source)
        end = point(source, start)
        if kind < 3:
            rects = [rectangle(source) for _ in range(source.choice((0, 1, 1, 2, 5, 12)))]
            if rects and source.random() < .5:
                # A segment that starts or ends on an edge of a rectangle.
                left, top, right, bottom = source.choice(rects)
                pad = source.choice((0, 36, 35.999))
                start = (source.choice((left - pad, right + pad, start[0])), source.choice((top - pad, bottom + pad, start[1])))
            pad = padding(source)
            label = f'rect_contact({start}, {end}, {rects}, {pad})'
            expected, actual = cg.rect_contact(start, end, rects, pad), engine.geo_rect_contact(start, end, rects, pad)
        elif kind == 3:
            center_start = point(source, start)
            center_end = point(source, center_start)
            radius = source.choice((36, 36, 48, 72, 96, 0, source.uniform(0, 200)))
            label = f'circle_contact({start}, {end}, {center_start}, {center_end}, {radius})'
            expected = cg.circle_contact(start, end, center_start, center_end, radius)
            actual = engine.geo_circle_contact(start, end, center_start, center_end, radius)
        elif kind == 4:
            actor = MapObject()
            actor.map_rect = rectangle(source)
            radius = source.choice((36, 36, 20, 48, 60.5))
            label = f'actor_contact for a map object({start}, {end}, {actor.map_rect}, {radius})'
            expected = cg.actor_contact(start, end, actor, 0, 0, radius)
            actual = engine.geo_map_object_contact(start, end, actor.map_rect, radius)
        elif kind == 5:
            fraction = source.choice((0, 1, .5, source.random(), source.randrange(1, 40) / 40))
            label = f'point_at({start}, {end}, {fraction})'
            expected, actual = cg.point_at(start, end, fraction), engine.geo_point_at(start, end, fraction)
        elif kind < 8:
            if source.random() < .15:
                # Values that need the scaling of the CPython algorithm.
                scale = source.choice((1e-320, 1e-300, 1e-160, 1e150, 1e300))
                start, end = tuple(v * scale for v in start), tuple(v * scale for v in end)
            if kind == 6:
                label = f'dist({start}, {end})'
                expected, actual = math.dist(start, end), engine.geo_dist(start, end)
            else:
                x, y = start[0] - end[0], start[1] - end[1]
                label = f'hypot({x}, {y})'
                expected, actual = math.hypot(x, y), engine.geo_hypot(x, y)
        else:
            x = source.choice((source.randrange(-5000, 5000) / 2, source.uniform(-3000, 3000), -0.2, -0.5, 0.5, 1.5, 2.5, -1.5))
            label = f'round, floor and ceil({x})'
            expected, actual = (round(x), math.floor(x), math.ceil(x)), (engine.geo_round(x), engine.geo_floor(x), engine.geo_ceil(x))
        if bits(expected) != bits(actual):
            failures.append(f'{label}: Python {expected!r}, Rust {actual!r}')
    return CASES


def indexes(engine, source, failures, maps):
    """The Rust index against the C++ index of the server and the plain Python loop."""
    import cpp_backend
    from combat_geometry import rect_contact

    sets = [m.walls for m in maps] + [m.movement_walls for m in maps]
    sets += [tuple(rectangle(source) for _ in range(count)) for count in (0, 1, 3, 40, 400)]
    # Rectangles that are too large for bins, and rectangles far from the others.
    sets.append(tuple((x, y, x + 5e6, y + 5e6) for x in (0, 1e3) for y in (0, 1e3)) + tuple(rectangle(source) for _ in range(9)))
    sets.append(tuple(rectangle(source) for _ in range(6)) + ((90000.0, 90000.0, 90100.0, 90100.0),))
    cases = 0
    for rects in sets:
        native, ours = cpp_backend.create_index(rects), engine.RectIndex(list(rects))
        if native is None:
            sys.exit('The C++ geometry backend of the server is not active; this check needs it.')
        for _ in range(INDEX_CASES // len(sets)):
            cases += 1
            anchor = source.choice(rects)[:2] if rects and source.random() < .7 else None
            start = point(source, anchor)
            end = point(source, start) if source.random() < .9 else point(source)
            pad = padding(source)
            expected = native.contact(start, end, pad)
            actual = ours.contact(start, end, pad)
            plain = rect_contact(start, end, rects, pad)
            if not bits(expected) == bits(actual) == bits(plain):
                failures.append(f'index of {len(rects)} rectangles, contact({start}, {end}, {pad}): '
                                f'C++ {expected!r}, Python {plain!r}, Rust {actual!r}')
            if rects and source.random() < .2:
                exclude = source.sample(rects, min(len(rects), source.randrange(1, 4)))
                expected = rect_contact(start, end, [r for r in rects if r not in exclude], pad)
                actual = ours.contact(start, end, pad, exclude)
                if bits(expected) != bits(actual):
                    failures.append(f'index of {len(rects)} rectangles, contact({start}, {end}, {pad}) '
                                    f'without {exclude}: Python {expected!r}, Rust {actual!r}')
    return cases


def map_point(source, python_map, rects):
    """A position for a walk rule: mostly near a wall, where the rules differ."""
    kind = source.randrange(10)
    if kind < 5 and rects:
        left, top, right, bottom = source.choice(rects)
        offset = lambda: source.choice((-36, 36, -35.999, -37, 37, -24, 24, 0, 0.5, -12, source.uniform(-60, 60)))
        x = source.choice((left, right, source.uniform(left, right))) + offset()
        y = source.choice((top, bottom, source.uniform(top, bottom))) + offset()
        return (round(x), round(y)) if source.random() < .6 else (x, y)
    if kind == 5 and python_map.id == 7:
        # Near the closed area of map 7, above y=216 and left of x=216.
        return source.choice(((source.uniform(100, 1700), source.uniform(200, 300)), (source.uniform(200, 300), source.uniform(100, 560)),
                              (source.randrange(100, 1700), 252), (252, source.randrange(100, 560))))
    if kind < 8:
        # A position of the 24 px grid, as ordinary movement makes.
        return (source.randrange(0, int(python_map.width) // 24 + 1) * 24 + 36 - source.choice((0, 0, 0, 12)),
                source.randrange(0, int(python_map.height) // 24 + 1) * 24 + 36 - source.choice((0, 0, 0, 12)))
    return coordinate(source, -100, int(python_map.width) + 100), coordinate(source, -100, int(python_map.height) + 100)


def outcome_class(name, args, result):
    """The kind of a result, to show that the cases reach each branch of a rule."""
    if isinstance(result, bool):
        return str(result)
    if result is None:
        return 'none'
    if name == 'wall_contact':
        return 'contact at the start' if result == 0 else 'contact'
    if name in ('clamp_tank_position', 'recover_walk_position'):
        return 'the same position' if tuple(result) == tuple(args[0]) else 'a different position'
    rounded_start = tuple(round(v) for v in args[0])
    if tuple(result) in (tuple(args[0]), rounded_start):
        return 'stays at the start'
    return 'reaches the destination' if tuple(result) == tuple(round(v) for v in args[1]) else 'stops between'


def map_rules(engine, source, failures, maps):
    cases, counts = 0, {}
    # Map 7 has a closed area that no other map has, so it gets more cases.
    weights = {python_map.id: 6 if python_map.id == 7 else 1 for python_map in maps}
    for python_map in maps:
        per_map = MAP_CASES * weights[python_map.id] // (sum(weights.values()) * 2)
        objects = list(python_map._walk_objects.elements())
        ours = engine.BattleMap(python_map.id, python_map.width, python_map.height, python_map.bounds,
                                list(python_map.walls), list(python_map.movement_walls), objects)
        for removed in (False, True):
            if removed:
                # Destroyed map objects: the walls and the walk rules must change the same way.
                gone = source.sample(objects, min(len(objects), source.randrange(1, 6))) if objects else []
                gone += [rectangle(source)]
                python_map.remove_objects(gone)
                ours.remove_objects(gone)
                if bits(python_map.walls) != bits(ours.walls()) or bits(python_map.movement_walls) != bits(ours.movement_walls()):
                    failures.append(f'map {python_map.id}: the walls differ after remove_objects({gone})')
            rects = python_map.movement_walls
            for _ in range(per_map):
                cases += 1
                start = map_point(source, python_map, rects)
                if source.random() < .6:
                    # Most movement starts at a position where a tank can be.
                    for _ in range(20):
                        if python_map.can_walk_to(start):
                            break
                        start = map_point(source, python_map, rects)
                step = source.choice((24, 24, 24, 48, 12, 6, 96, 300, source.uniform(0, 600)))
                direction = source.choice(((1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1),
                                           (math.cos(a := source.uniform(0, math.tau)), math.sin(a))))
                dest = (start[0] + direction[0] * step, start[1] + direction[1] * step)
                if source.random() < .5:
                    dest = (round(dest[0]), round(dest[1]))
                water = [rectangle(source) for _ in range(source.choice((0, 0, 0, 1, 2)))]
                if water and source.random() < .5:
                    water[0] = (start[0] + 40, start[1] - 30, start[0] + 90, start[1] + 30)
                name = source.choice(('can_walk_to', 'can_walk_step', 'can_walk_step', 'walk_end', 'walk_end', 'wall_contact',
                                      'wall_contact', 'clear_tank_landing', 'clear_tank_landing', 'clip_tank_motion',
                                      'clamp_tank_position', 'in_playable_region', 'inside', 'recover_walk_position',
                                      'recover_walk_position'))
                kwargs = {}
                if name in ('can_walk_to', 'clamp_tank_position', 'in_playable_region', 'inside'):
                    args = (start,)
                elif name == 'clip_tank_motion':
                    args = (start, dest)
                elif name == 'wall_contact':
                    args = (start, dest, padding(source))
                    if source.random() < .4:
                        kwargs['bullets'] = source.random() < .7
                    if rects and source.random() < .25:
                        kwargs['exclude'] = tuple(source.sample(rects, min(len(rects), source.randrange(1, 4))))
                elif name == 'recover_walk_position':
                    if rects and source.random() < .5:
                        # A shallow overlap at a corner of a wall. The two nearest sides are
                        # at distances that are equal or differ by about the 0.001 tolerance.
                        left, top, right, bottom = source.choice(rects)
                        depth = source.choice((1, 2, 5, 11.5, 20, source.uniform(0, 24)))
                        near = source.choice((0, 0, .0004, .0009, .001, .0011, .002, -.0006, .5))
                        start = (source.choice((left - 36 + depth, right + 36 - depth)),
                                 source.choice((top - 36 + depth + near, bottom + 36 - depth - near)))
                    occupied = [point(source, start) for _ in range(source.choice((0, 0, 1, 3)))]
                    args = (start, tuple(water), occupied)
                else:
                    args = (start, dest, tuple(water))
                expected = getattr(python_map, name)(*args, **kwargs)
                actual = getattr(ours, name)(*[list(a) if isinstance(a, (tuple, list)) and a and isinstance(a[0], tuple) else a for a in args],
                                             **{k: list(v) if k == 'exclude' else v for k, v in kwargs.items()})
                key = (name, outcome_class(name, args, expected))
                counts[key] = counts.get(key, 0) + 1
                if bits(expected) != bits(actual):
                    failures.append(f'map {python_map.id}{" after remove_objects" if removed else ""}, '
                                    f'{name}{args} {kwargs}: Python {expected!r}, Rust {actual!r}')
    if '-v' in sys.argv:
        for key in sorted(counts, key=str):
            print('  ', key, counts[key])
    return cases


def main():
    engine = _engine.load_engine()
    _engine.use_server_code()
    import battle_map
    from pve_catalog import MAPS as PVE_MAPS

    source = random.Random(20261127)
    failures = []
    ids = (1, 4, 7, 9, 10, 12, 14, 17, 18, 19, 20, 21, 30, 40, 34, 35, 36, 37, 50, 70, 169, 170, 101) + tuple(PVE_MAPS)
    maps = [battle_map.BattleMap(map_id) for map_id in ids]
    cases = primitives(engine, source, failures)
    index_cases = indexes(engine, source, failures, maps)
    map_cases = map_rules(engine, source, failures, maps)
    _engine.report(f'geometry ({index_cases} map index cases, {map_cases} walk rule cases on {len(maps)} maps)', cases, failures)


if __name__ == '__main__':
    sys.exit(main())
