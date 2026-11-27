"""Compare bb_engine.EventQueue with the heapq list of BattleArena.pending.

Gameplay code reads the list itself, so each case compares the full list after each
operation, not only the order of the popped events.
"""
import heapq
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

CASES = 100_000
OPERATIONS_PER_CASE = 14


def main():
    engine = _engine.load_engine()
    source = random.Random(20261127)
    failures, operations = [], 0
    for case in range(CASES):
        # The server gives each event the next serial number of the arena.
        serial = 0
        start = []
        for _ in range(source.randrange(0, 40)):
            serial += 1
            start.append((due(source), serial, f'e{serial}'))
        source.shuffle(start)
        theirs = list(start)
        heapq.heapify(theirs)
        ours = engine.EventQueue(start)
        log = ['heapify']
        for _ in range(OPERATIONS_PER_CASE):
            operations += 1
            kind = source.randrange(10)
            if kind < 4:
                serial += 1
                event = (due(source), serial, f'e{serial}')
                heapq.heappush(theirs, event)
                ours.push(*event)
                log.append('push')
                same = True
            elif kind < 8:
                expected = heapq.heappop(theirs) if theirs else None
                same = ours.pop() == expected
                log.append('pop')
            elif kind == 8:
                # A skill removes events and heapifies the list that remains.
                theirs = [event for event in theirs if source.random() < .7]
                heapq.heapify(theirs)
                ours.retain_orders({event[1] for event in theirs})
                log.append('retain')
                same = True
            else:
                same = ours.sorted() == sorted(theirs) and ours.peek() == (theirs[0] if theirs else None)
                log.append('sorted')
            if not same or ours.events() != theirs or len(ours) != len(theirs):
                failures.append(f'case {case} after {" ".join(log)}: Python {theirs[:6]}, Rust {ours.events()[:6]}')
                break
    # CPython uses a different heapify loop above 2500 items. The list must be the same.
    for size in (2500, 2501, 4097, 9000):
        start = [(due(source), serial, None) for serial in range(1, size + 1)]
        source.shuffle(start)
        theirs = list(start)
        heapq.heapify(theirs)
        ours = engine.EventQueue(start)
        if ours.events() != theirs:
            failures.append(f'heapify of {size} events differs')
        if [ours.pop() for _ in range(size)] != [heapq.heappop(theirs) for _ in range(size)]:
            failures.append(f'pop order of {size} events differs')
    _engine.report(f'events ({operations} operations)', CASES, failures)


def due(source):
    """Due times in milliseconds, with many equal times as in a battle tick."""
    kind = source.randrange(4)
    if kind == 0:
        return float(source.randrange(0, 8) * 20)
    if kind == 1:
        return source.choice((0.0, -0.0, 1000.0, 1e300, 5e-324))
    return source.uniform(0, 300_000)


if __name__ == '__main__':
    sys.exit(main())
