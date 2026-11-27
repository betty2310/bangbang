"""Compare the combat_math functions of bb_engine with server/combat_math.py.

Each case calls one function with random arguments on the two sides. The results must
have the same text, and a bad input must give the same class of error.
"""
import random
import sys
from dataclasses import astuple
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
SCHOOLS = ('physical', 'energy', 'true')
FOREVER = 2**63 - 1
# Most cases have only valid inputs, so that most cases compare arithmetic results.
# One case in eight can also have inputs that combat_math.py refuses.
BAD_INPUT_RATE = .125
bad_inputs = False


def outcome(function):
    """The result of a call, or the class of error that the two sides share."""
    try:
        return function()
    except NotImplementedError:
        return 'unsupported'
    except ZeroDivisionError:
        return 'ZeroDivisionError'
    except ArithmeticError:
        return 'ArithmeticError'
    except ValueError:
        return 'ValueError'


def amount(source, top=200_000):
    """HP, damage, power or armor: mostly values that a battle makes."""
    kind = source.randrange(12)
    if kind == 0:
        return source.choice(('0', '0.000', '1', '0.001', '0.0005', '0.0004', '-0', '300', '1E+3'))
    if kind == 1 and bad_inputs:
        return str(-source.randrange(1, 500))                      # Refused by most arguments.
    if kind < 5:
        return str(source.randrange(top))
    if kind < 8:
        return '%d.%03d' % (source.randrange(top), source.randrange(1000))
    if kind == 8:
        return repr(source.uniform(0, top))                        # D(str(float)).
    if kind == 9:
        return '%d.%s' % (source.randrange(top), str(source.getrandbits(160)))   # A long product.
    if kind == 10:
        return '%d.%03d5' % (source.randrange(top), source.randrange(1000))      # An exact half.
    return str(source.getrandbits(source.choice((40, 190, 210))))              # At the precision limit.


def ratio(source):
    """A fraction argument: mostly in [0, 1], sometimes out of range."""
    kind = source.randrange(10)
    if kind == 0:
        return source.choice(('0', '1', '1.0', '0.0', '.5', '0.50', '.25', '.99'))
    if kind == 1 and bad_inputs:
        return source.choice(('1.001', '-0.01', '2', '-1'))
    if kind == 2:
        return repr(source.random())
    return '%d.%02d' % (0, source.randrange(100))


def bonus(source):
    """An additive bonus: it can be below -1, which gives a factor of 0."""
    return source.choice(('0', '0', '.1', '.25', '-.3', '-1', '-1.5', '2', repr(source.uniform(-1.2, 3))))


def some(source, make, most=4):
    return [make(source) for _ in range(source.randrange(most) if source.random() < .7 else 0)]


def shields(source):
    result = []
    for index in range(source.randrange(5) if source.random() < .6 else 0):
        # Equal IDs and an empty ID are errors. Equal expiry times use the ID order.
        ident = source.choice(('', 'a', 'a', 'b') if bad_inputs else (f'{index}', f'33010{9 - index}', f's{index}'))
        expires = source.choice((FOREVER, FOREVER, 0, 1000, 1000, 5000, source.randrange(0, 9000), -1 if bad_inputs else 1000))
        result.append((ident, amount(source, 3000), source.choice(('all', 'all') + SCHOOLS), expires))
    return result


def main():
    engine = _engine.load_engine()
    _engine.use_server_code()
    import combat_math as cm

    global bad_inputs
    source = random.Random(20261127)
    failures, errors, results = [], 0, {}
    for case in range(CASES):
        bad_inputs = source.random() < BAD_INPUT_RATE
        bad = (lambda *values: values) if bad_inputs else (lambda *values: ())
        kind = source.randrange(20)
        if kind < 6:
            name, args = 'damage_amount', (amount(source),)
            kwargs = dict(school=source.choice(SCHOOLS + bad('magic')))
            options = dict(
                armor=lambda: amount(source, 2000), reduction_pct=lambda: ratio(source),
                reduction_flat=lambda: amount(source, 300), penetration_pct=lambda: ratio(source),
                penetration_flat=lambda: amount(source, 300),
                source_condition_multiplier=lambda: amount(source, 4), target_class_multiplier=lambda: amount(source, 4),
                outgoing_bonus=lambda: bonus(source), incoming_bonus=lambda: bonus(source),
                reductions=lambda: some(source, ratio, 6),
                critical_multiplier=lambda: source.choice(('2', '2', '1.5', '1', '2.25') + bad('0.99', '-1')),
                immune=lambda: source.random() < .1, inverse_armor=lambda: source.random() < .3,
                armor_constant=lambda: source.choice(('300', '300', '150', '1200.5') + bad('0', '-300')))
            for option, make in options.items():
                if source.random() < .45:
                    kwargs[option] = make()
            # A critical hit is valid only for a basic hit that is not true damage.
            if source.random() < .5:
                kwargs['can_critical'] = kwargs['school'] != 'true' or bad_inputs
                kwargs['critical'] = source.random() < .5 and kwargs['can_critical']
            elif bad_inputs:
                kwargs['critical'] = source.random() < .5
            expected = outcome(lambda: str(cm.damage_amount(*args, **kwargs)))
        elif kind < 11:
            name, args = 'apply_damage', (amount(source, 5000), amount(source, 20_000), shields(source))
            kwargs = dict(school=source.choice(SCHOOLS))
            if source.random() < .6:
                kwargs['now_ms'] = source.choice((0, 999, 1000, 1001, 4000, source.randrange(0, 9000)) + bad(-5))
            if source.random() < .4:
                # The server passes min(hp, floor), so the floor is not above the HP.
                kwargs['hp_floor'] = source.choice(('0', '0.001', args[1]) + bad('1', amount(source, 50)))

            def python_hit():
                hit = cm.apply_damage(args[0], args[1], [cm.Shield(*shield) for shield in args[2]], **kwargs)
                texts = tuple(map(str, astuple(hit)[:5]))
                kept = [(s.shield_id, str(s.remaining), s.school, s.expires_ms) for s in hit.shields]
                return texts + (hit.killed, kept, list(hit.broken_shield_ids))
            expected = outcome(python_hit)
        elif kind < 14:
            hp, more = amount(source, 20_000), '%d.%03d' % (source.randrange(5000), source.randrange(1000))
            maximum = source.choice((hp, hp, engine.dec_binary('add', hp, more, 60, 'ROUND_HALF_UP')) + bad(amount(source, 20_000)))
            name, args = 'heal', (amount(source, 5000), hp, maximum)
            kwargs = {}
            if source.random() < .5:
                kwargs['outgoing_bonus'] = bonus(source)
            if source.random() < .5:
                kwargs['incoming_bonus'] = bonus(source)
            if source.random() < .5:
                kwargs['wound_reductions'] = some(source, ratio)
            expected = outcome(lambda: tuple(map(str, astuple(cm.heal(*args, **kwargs)))))
        elif kind == 14:
            name, args, kwargs = 'quantize', (source.choice((amount(source), bonus(source), '-' + amount(source).lstrip('-'))),), {}
            expected = outcome(lambda: str(cm.quantize(*args)))
        elif kind == 15:
            name, args = 'stat', (amount(source, 5000),)
            kwargs = dict(flat_pre=some(source, lambda s: amount(s, 500)), percent_add=some(source, bonus),
                          independent_multipliers=some(source, lambda s: amount(s, 3)),
                          flat_post=some(source, lambda s: amount(s, 500)))
            if source.random() < .5:
                kwargs['lower_bound'] = source.choice((None, '0', '1', '-50'))
            expected = outcome(lambda: str(cm.stat(*args, **kwargs)))
        elif kind == 16:
            name, args = 'effective_armor', (source.choice((amount(source, 2000), '-' + amount(source, 300).lstrip('-'))),)
            kwargs = dict(reduction_pct=ratio(source), reduction_flat=amount(source, 300),
                          penetration_pct=ratio(source), penetration_flat=amount(source, 300))
            expected = outcome(lambda: str(cm.effective_armor(*args, **kwargs)))
        elif kind == 17:
            name, args = 'armor_multiplier', (source.choice((amount(source, 2000), '-' + amount(source, 2000).lstrip('-'))),)
            kwargs = dict(armor_constant=source.choice(('300', '150', '1200.5') + bad('0'))) if source.random() < .5 else {}
            expected = outcome(lambda: str(cm.armor_multiplier(*args, **kwargs)))
        elif kind == 18:
            base = source.choice((0, 1, 300, 1000, 8000, 12_500, source.randrange(1, 120_000)) + bad(-1))
            parts = some(source, lambda s: s.choice(('.1', '.25', '0.05', '.4', '-.2', '0.333', repr(s.uniform(-.2, .6)))))
            if source.random() < .5:
                name, args, kwargs = 'cooldown_ms', (base, parts), {}
            else:
                name, args, kwargs = 'fire_interval_ms', (base, parts + some(source, lambda s: s.choice(('3', '-2', '-.8')), 2)), {}
            expected = outcome(lambda: getattr(cm, name)(*args))
        else:
            remaining = source.choice((0, 1, 999, 5000, source.randrange(0, 120_000)) + bad(-1))
            if source.random() < .3:
                name, args, kwargs = 'reduce_cooldown_flat', (remaining, source.choice((0, 500, 6000, source.randrange(0, 9000)) + bad(-1))), {}
            else:
                name, args = 'reduce_cooldown_percent', (remaining, ratio(source))
                kwargs = dict(basis=source.choice(('remaining', 'base') + bad('other')))
                if kwargs['basis'] == 'base' and not (bad_inputs and source.random() < .3):
                    kwargs['base_ms'] = source.choice((0, 8000, source.randrange(0, 120_000)) + bad(-1))
            expected = outcome(lambda: getattr(cm, name)(*args, **kwargs))

        actual = outcome(lambda: getattr(engine, 'cm_' + name)(*args, **kwargs))
        refused = isinstance(expected, str) and expected.endswith('Error')
        errors += refused
        if not refused:
            results[name] = results.get(name, 0) + 1
        if expected != actual:
            failures.append(f'{name}{args} {kwargs}: Python {expected!r}, Rust {actual!r}')
    if '-v' in sys.argv:
        print('cases with a result, for each function:', dict(sorted(results.items())))
    _engine.report(f'combat_math ({errors} cases are refused inputs)', CASES, failures)


if __name__ == '__main__':
    sys.exit(main())
