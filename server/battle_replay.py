"""Replay a shared battle journal through the same battle code, without sockets.

Usage:
    python3 -I -B server/battle_replay.py JOURNAL.jsonl [--database PATH]
                                          [--save-database PATH] [--require-rust]

battle_journal.py describes the journal. The replay runs on a temporary copy
of the database, so its settlement never reaches the original file.
--save-database keeps that copy, with the results that the replay wrote. Use a
database from the time of the match when the match was ranked: ratings in the
database are an input of a ranked start.

BB_ENGINE=rust replays with the Rust engine (rust_arena.py) the rooms that it has the
rules of. The packets must be the same as in the journal. The digests of the "save"
outputs are then not compared, because the checkpoint text of a Rust arena is different
from the checkpoint text of a Python arena. --require-rust makes the replay fail when
a room used the Python engine.

Exit status 0: every line of the journal was produced again, unchanged.
Exit status 1: the first different line is printed.
"""
import argparse
import collections
import hashlib
import json
import os
from pathlib import Path
import struct
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))


def replay(lines, delivered=None):
    """Run the journal; return (failure or None, Replay).

    delivered(profile, packets) gets the packets of each player after the presentation
    step, which are the bytes that the GATE writes to the socket of that player.
    """
    import battle_journal
    import rust_arena
    import storage
    from multiplayer_battle import BattleService, prepare_navigation

    journal = battle_journal.Replay(lines, unchecked=('save',) if rust_arena.requested() else ())
    service = BattleService(journal=journal)  # The worker thread is never started.
    with storage.connection() as db:
        service._db = db
        service._recover()
        while journal.failure is None and journal.cursor < len(journal.lines):
            line, before = journal.lines[journal.cursor], journal.cursor
            if line['k'] not in battle_journal.DRIVERS:
                journal.failure = dict(line=before, expected=line, actual=None,
                                       message='the replay did not produce this output')
                break
            try:
                if line['k'] == 'tick':
                    service._step(line['now'])
                else:
                    args = battle_journal.unpack(line['args'])
                    if line['k'] == 'start':
                        args.append(prepare_navigation(*args[1:4]))
                    result = []
                    service._execute((line['k'], tuple(args), None, result))
                    if line['k'] == 'entry' and delivered is not None and result and result[0][0]:
                        # The GATE presents the snapshot that an entry returns.
                        delivered(args[0], service._present(args[0], result[0][1]))
            except battle_journal.Divergence:
                break
            if journal.failure is None and journal.cursor == before:
                journal.failure = dict(line=before, expected=line, actual=None,
                                       message='the replay has no room for this event')
            # A healthy client reads its packets; a full mailbox would ask for a resnapshot.
            for profile in list(service._mailboxes):
                packets = service.drain_presented(profile)
                if delivered is not None and packets:
                    delivered(profile, packets)
    return journal.failure, journal


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('journal', type=Path)
    parser.add_argument('--database', type=Path, help='default: BB_DATABASE or the bundled sample save')
    parser.add_argument('--save-database', type=Path, help='keep the database of the replay in this new file')
    parser.add_argument('--require-rust', action='store_true', help='fail when a room used the Python engine')
    args = parser.parse_args()
    if args.database:
        os.environ['BB_DATABASE'] = str(args.database.resolve())

    import battle_journal
    import cpp_backend
    import rust_arena
    import storage

    lines = battle_journal.load(args.journal)
    with tempfile.TemporaryDirectory(prefix='bb-replay-') as scratch:
        copy = Path(scratch) / 'replay.sqlite3'
        storage.backup(copy)
        os.environ['BB_DATABASE'] = str(copy)
        cpp_backend.initialize()
        started = time.monotonic()
        # The journal has the packets before the presentation step. This digest is of the
        # packets after it, so that two replays can compare what the players get.
        digest, count = hashlib.blake2b(digest_size=8), 0

        def delivered(profile, packets):
            nonlocal count
            count += len(packets)
            for mid, body in packets:
                digest.update(struct.pack('<QHI', profile, mid, len(body)) + body)

        failure, journal = replay(lines, delivered)
        seconds = time.monotonic() - started
        if args.save_database:
            storage.backup(args.save_database)
    kinds = collections.Counter(line['k'] for line in journal.lines[:journal.cursor])
    summary = ', '.join(f'{count} {kind}' for kind, count in sorted(kinds.items()))
    print(f'delivered to the players: {count} packets, digest {digest.hexdigest()}')
    if rust_arena.requested():
        rooms = rust_arena.rooms
        print(f'BB_ENGINE=rust: {rooms["rust"]} room(s) on the Rust engine, {rooms["python"]} on the Python engine;'
              ' "save" digests are not compared')
        for reason in rust_arena.reasons:
            print(f'  Python engine: {reason}')
    if args.require_rust and (not rust_arena.requested() or rust_arena.rooms['python'] or not rust_arena.rooms['rust']):
        print('FAILED: --require-rust, but the Rust engine did not run all rooms')
        return 1
    if failure is None:
        print(f'IDENTICAL: {journal.cursor} of {len(journal.lines)} lines in {seconds:.1f} s ({summary})')
        return 0
    print(f'DIFFERENT at line {failure["line"] + 1} of {len(journal.lines)}: {failure["message"]}')
    print(f'  equal before it: {summary or "nothing"}')

    expected, actual = failure['expected'] or {}, failure['actual'] or {}
    # Print only the fields that differ; the start arguments alone are 40 KB.
    for key in dict.fromkeys((*expected, *actual)):
        if expected.get(key) != actual.get(key):
            for name, line in (('journal', expected), ('replay ', actual)):
                text = json.dumps(line.get(key), ensure_ascii=False)
                print(f'  {name} {key}: {text if len(text) <= 400 else text[:400] + " ..."}')
    return 1


if __name__ == '__main__':
    sys.exit(main())
