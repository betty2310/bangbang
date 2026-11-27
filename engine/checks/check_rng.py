"""Compare bb_engine.Rng with random.Random of CPython, call for call.

Each case makes the two generators from one seed, then does a random sequence of
calls on the two and compares each result and the final state.
"""
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
CALLS_PER_CASE = 12


def seeds(source):
    """Seeds of the kinds the server can make, and edge values."""
    yield from (0, 1, -1, 2**32 - 1, 2**32, 2**64 - 1, 2**64, -(2**70), 2**19937, 5489)
    while True:
        kind = source.randrange(4)
        if kind == 0:
            yield source.getrandbits(64)      # The match seed is 16 hexadecimal digits.
        elif kind == 1:
            yield source.getrandbits(source.randrange(1, 400))
        elif kind == 2:
            yield -source.getrandbits(source.randrange(1, 130))
        else:
            yield source.randrange(100_000)


def one_call(source):
    """A method name and its arguments, the same for the two generators."""
    kind = source.randrange(11)
    if kind == 0:
        return 'random', ()
    if kind == 1:
        return 'getrandbits', (source.randrange(0, 65),)
    if kind == 2:
        size = source.choice((1, 2, 3, 5, 10, 31, 32, 33, 1000, 2**31, 2**32, 2**32 + 1, 2**62))
        return 'choice', (range(size),)
    if kind == 3:
        a = source.uniform(-2000, 2000)
        return 'uniform', (a, a + source.uniform(-500, 500))
    if kind == 4:
        return 'gauss', (source.uniform(-50, 50), source.uniform(0, 40))
    if kind == 5:
        return 'gauss', ()
    if kind == 6:
        # Populations on the two sides of the pool and set limit of CPython.
        n = source.choice((1, 5, 10, 21, 22, 30, 84, 85, 86, 150, 277, 278, 2000))
        return 'sample', (range(n), source.randrange(0, min(n, 70) + 1))
    if kind == 7:
        return 'randrange', (source.randrange(1, 10_000_001),)
    if kind == 8:
        start = source.randrange(-10**6, 10**6)
        step = source.choice((1, 1, 2, 3, 7, -1, -2, -5))
        span = source.randrange(1, 10**6)
        return 'randrange', (start, start + span * (1 if step > 0 else -1), step)
    if kind == 9:
        a = source.randrange(-10**9, 10**9)
        return 'randint', (a, a + source.randrange(0, 10**6))
    return 'getstate', ()


def main():
    engine = _engine.load_engine()
    source = random.Random(20261127)
    failures, calls = [], 0
    seed_values = seeds(source)
    for case in range(CASES):
        seed = next(seed_values)
        ours, theirs = engine.Rng(seed), random.Random(seed)
        for step in range(CALLS_PER_CASE):
            name, args = one_call(source)
            calls += 1
            expected, actual = getattr(theirs, name)(*args), getattr(ours, name)(*args)
            # repr() also compares the sign of zero and each bit of a float.
            if repr(expected) != repr(actual):
                failures.append(f'seed {seed} call {step} {name}{args}: Python {expected!r}, Rust {actual!r}')
                break
            if name == 'getstate' and source.random() < .5:
                # A state must move in the two directions, as a saved battle does.
                ours, theirs = engine.Rng(0), random.Random(1)
                ours.setstate(expected)
                theirs.setstate(actual)
        if theirs.getstate() != ours.getstate():
            failures.append(f'seed {seed}: the final states differ')

    # The server makes the arena generator from the hexadecimal seed of the match.
    for _ in range(1000):
        text = '%016x' % source.getrandbits(64)
        if engine.Rng.from_seed_hex(text).getstate() != random.Random(int(text, 16)).getstate():
            failures.append(f'from_seed_hex({text!r}) differs')

    # Errors that gameplay code can catch must have the same type.
    for name, args in (('choice', ([],)), ('randrange', (0,)), ('randrange', (5, 5)),
                       ('randint', (3, 2)), ('sample', (range(3), 4)), ('randrange', (1, 9, 0))):
        results = []
        for generator in (random.Random(1), engine.Rng(1)):
            try:
                getattr(generator, name)(*args)
                results.append(None)
            except Exception as error:
                results.append(type(error))
        if results[0] is None or results[0] is not results[1]:
            failures.append(f'{name}{args}: Python raises {results[0]}, Rust raises {results[1]}')

    _engine.report(f'rng ({calls} calls)', CASES, failures)


if __name__ == '__main__':
    sys.exit(main())
