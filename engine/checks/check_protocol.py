"""Compare the packet encoders of bb_engine with the Python server, byte for byte.

The Python side is combat_protocol.py, sixcube_server._frame and _pstr, and the
struct module for each format that the server code uses.
"""
import random
import re
import struct
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
LIMITS = dict(B=(0, 2**8 - 1), b=(-2**7, 2**7 - 1), H=(0, 2**16 - 1), h=(-2**15, 2**15 - 1),
              I=(0, 2**32 - 1), i=(-2**31, 2**31 - 1), Q=(0, 2**64 - 1), q=(-2**63, 2**63 - 1))


def outcome(function):
    """The result, or 'error' when a value does not fit or a buffer is too short."""
    try:
        return function()
    except (struct.error, ValueError, OverflowError):
        return 'error'


def integer(source, code, bad=False):
    """A value for a field: mostly small, sometimes at a limit of the field."""
    low, high = LIMITS[code]
    kind = source.randrange(10)
    if bad and kind == 0:
        return source.choice((low - 1, high + 1, high * 3 + 7, -high - 2))
    if kind < 2:
        return source.choice((low, high, 0, high // 2, high // 2 + 1))
    if kind < 6:
        return source.randrange(max(low, -400), min(high, 4000) + 1)
    return source.randrange(low, high + 1)


def coordinate(source, bad=False):
    """A map position before round(): integers, exact halves and floats."""
    kind = source.randrange(8)
    if bad and kind == 0:
        return source.choice((32767.5, 32768, -32768.5, -32769.2, 1e9, 40000.3))
    if kind == 1:
        return source.choice((32767, -32768, 32767.49, -32768.5, 0.5, 1.5, 2.5, -0.5, -1.5, -0.2, 0.0, -0.0))
    if kind == 2:
        return source.randrange(-200, 8000) / 2
    if kind == 3:
        return source.randrange(0, 4000)
    return source.uniform(-100, 4000)


def point(source, bad=False):
    return coordinate(source, bad), coordinate(source, bad)


def server_formats():
    """Each '<' struct format that the server code uses, from the source text."""
    pattern = re.compile(r"""struct\.(?:pack|unpack|unpack_from|pack_into|calcsize)\(\s*f?['"](<[0-9BbHhIiQqfd]+)['"]""")
    formats = set()
    for path in sorted(_engine.SERVER.glob('*.py')):
        formats.update(pattern.findall(path.read_text(encoding='utf-8', errors='replace')))
    return sorted(formats)


def expand(fmt):
    """The field codes of a format, with repeat counts expanded."""
    return ''.join(code * int(count or 1) for count, code in re.findall(r'(\d*)([A-Za-z])', fmt[1:]))


def move_record(source, combat_protocol):
    """A move of a scene update. Kind 5 with speed 0 is a teleport or a stop."""
    kind = source.choice((5, 5, 5, 0, 1, 3))
    speed = source.choice((0, 0, 0, 180, 420)) if kind == 5 else source.randrange(0, 600)
    record = combat_protocol.move_event(point(source), speed, kind, source.choice((1, 2, 7, 2**26 | 5)))
    if source.random() < .15:
        record = record[:10] + bytes((source.choice((0, 3, 8)),)) + record[11:]   # Another direction.
    return record


def main():
    engine = _engine.load_engine()
    _engine.use_server_code()
    import combat_protocol
    import sixcube_server

    source = random.Random(20261127)
    formats = server_formats()
    failures, errors, used = [], 0, {}
    vectors = ('moves', 'fires', 'skills', 'hp', 'mp', 'blown_bullets', 'expired_bullets', 'shields', 'removed')
    for case in range(CASES):
        bad = source.random() < .1
        kind = source.randrange(14)
        if kind < 4:
            fmt = source.choice(formats)
            codes = expand(fmt)
            values = [source.choice((0.0, -0.0, 1.5, source.uniform(-1e6, 1e6), 1e39 if bad else 3.4e38, 1e-46))
                      if code in 'fd' else integer(source, code, bad) for code in codes]
            name = f'pack {fmt}'
            label = f'pack({fmt!r}, {values})'
            expected = outcome(lambda: struct.pack(fmt, *values))
            actual = outcome(lambda: engine.pack(fmt, values))
            if expected != 'error' and expected == actual:
                # The same bytes must read back to the same values, also at an offset.
                offset = source.choice((0, 0, 3, 17))
                data = bytes(source.getrandbits(8) for _ in range(offset)) + expected
                if bad:
                    data = data[:len(data) - source.randrange(1, 4)]
                label = f'unpack_from({fmt!r}, {data!r}, {offset})'
                expected = outcome(lambda: repr(list(struct.unpack_from(fmt, data, offset))))
                actual = outcome(lambda: repr(engine.unpack_from(fmt, data, offset)))
        elif kind == 4:
            name = 'frame'
            size = source.choice((0, 1, 12, 300, 65527, 65528 if bad else 65527, 70000 if bad else 4000, source.randrange(0, 2000)))
            args = (integer(source, 'H', bad), source.randbytes(size))
            label = f'frame({args[0]}, {size} bytes)'
            expected, actual = outcome(lambda: sixcube_server._frame(*args)), outcome(lambda: engine.frame(*args))
        elif kind == 5:
            name = 'props'
            args = [integer(source, 'I', bad), integer(source, 'B', bad)]
            args += [(integer(source, 'b', bad), integer(source, 'Q', bad), integer(source, 'Q', bad))[i] for i in range(source.randrange(4))]
            label = f'props{tuple(args)}'
            expected, actual = outcome(lambda: combat_protocol.props(*args)), outcome(lambda: engine.props(*args))
        elif kind < 8:
            name = 'scene'
            kwargs = {}
            for vector in vectors:
                if source.random() < .35:
                    count = source.choice((0, 1, 1, 2, 5, 40))
                    kwargs[vector] = tuple(source.randbytes(source.choice((4, 8, 12, 18))) for _ in range(count))
            if bad and source.random() < .2:
                kwargs['removed'] = (b'\x01\x00\x00\x00',) * 65536
            label = f'scene({ {k: len(v) for k, v in kwargs.items()} })'
            expected = outcome(lambda: combat_protocol.scene(**kwargs))
            actual = outcome(lambda: engine.scene(**{k: list(v) for k, v in kwargs.items()}))
        elif kind == 8:
            name = 'skill_event'
            args = [integer(source, 'I', bad), point(source, bad), point(source, bad)]
            if source.random() < .6:
                args.append(integer(source, 'I', bad))
            kwargs = {k: integer(source, code, bad) for k, code in (('owner', 'I'), ('ready', 'B')) if source.random() < .5}
            label = f'skill_event{tuple(args)} {kwargs}'
            expected = outcome(lambda: combat_protocol.skill_event(*args, **kwargs))
            actual = outcome(lambda: engine.skill_event(*args, **kwargs))
        elif kind == 9:
            name = 'move_event'
            args = [point(source, bad), integer(source, 'h', bad), integer(source, 'B', bad)]
            if source.random() < .6:
                args.append(integer(source, 'I', bad))
            label = f'move_event{tuple(args)}'
            expected, actual = outcome(lambda: combat_protocol.move_event(*args)), outcome(lambda: engine.move_event(*args))
        elif kind == 10:
            name = 'stop_move'
            args = (integer(source, 'I', bad), integer(source, 'I', bad), point(source, bad))
            label = f'stop_move{args}'
            expected, actual = outcome(lambda: combat_protocol.stop_move(*args)), outcome(lambda: engine.stop_move(*args))
        elif kind == 11:
            name = 'pstr'
            alphabet = source.choice(('abc XYZ 019', 'Về sảnh Thường Khó Ác mộng', '坦克大战', 'a\x00\U0001F600é'))
            text = ''.join(source.choice(alphabet) for _ in range(source.choice((0, 1, 8, 40, 70000 if bad else 300))))
            label = f'pstr({text[:40]!r}, {len(text)} characters)'
            expected, actual = outcome(lambda: sixcube_server._pstr(text)), outcome(lambda: engine.pstr(text))
        elif kind == 12:
            # The portrait of a teammate: no charges left and a recharge after the gap.
            name = 'portrait'
            end = source.randrange(0, 2**40)
            charge = source.choice((0, end, end + 1, end - 1 if end else 0, source.randrange(0, 2**40)))
            body = combat_protocol.props(integer(source, 'I'), source.choice((0, 1, 2, 3)), source.choice((0, 0, 1, -1, 3)), end, charge)
            body += struct.pack('<I', integer(source, 'I'))
            if bad:
                body = body[:source.randrange(0, 22)]
            label = f'portrait({body!r})'

            def python_portrait():
                # The nested function of combat_protocol.team_space_cooldowns.
                count, end_time, next_charge = struct.unpack_from('<bQQ', body, 5)
                if count == 0 and next_charge > end_time:
                    return body[:6] + struct.pack('<Q', next_charge) + body[14:]
                return body
            expected, actual = outcome(python_portrait), outcome(lambda: engine.portrait(body))
        else:
            name = 'immediate_positions'
            packets = []
            for _ in range(source.choice((1, 1, 2, 4))):
                roll = source.random()
                if roll < .2:
                    packets.append((source.choice((1572, 1550, 1554, 1559)), source.randbytes(source.randrange(0, 30))))
                    continue
                moves = tuple(move_record(source, combat_protocol) for _ in range(source.choice((0, 1, 1, 2, 3, 6))))
                if roll < .3 and moves:
                    moves = (moves[0],) * 2 + moves[1:]            # The same stop two times.
                others = {v: (source.randbytes(8),) for v in vectors[1:] if source.random() < .15}
                packets.append(combat_protocol.scene(moves=moves, **others))
            if bad:
                mid, body = packets[-1]
                packets[-1] = (mid, body[:source.randrange(0, max(1, len(body)))])
            scene_id = integer(source, 'I')
            label = f'immediate_positions({packets}, {scene_id})'
            expected = outcome(lambda: combat_protocol.immediate_positions(packets, scene_id))
            actual = outcome(lambda: engine.immediate_positions(packets, scene_id))
        if expected == 'error':
            errors += 1
        else:
            used[name] = used.get(name, 0) + 1
        if expected != actual:
            failures.append(f'{label}: Python {expected!r}, Rust {actual!r}')

    missing = [fmt for fmt in formats if f'pack {fmt}' not in used]
    if missing:
        failures.append(f'no case with a result for the formats {missing}')
    if '-v' in sys.argv:
        print('cases with a result:', {k: v for k, v in sorted(used.items()) if not k.startswith('pack ')},
              'pack and unpack:', sum(v for k, v in used.items() if k.startswith('pack ')))
    _engine.report(f'protocol ({len(formats)} struct formats of the server, {errors} cases are refused inputs)', CASES, failures)


if __name__ == '__main__':
    sys.exit(main())
