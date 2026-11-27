"""Replay a shared battle journal through the same battle code, without sockets.

Usage:
    python3 -I -B server/battle_replay.py JOURNAL.jsonl [--database PATH]

battle_journal.py describes the journal. The replay runs on a temporary copy
of the database, so its settlement never reaches the original file. Use a
database from the time of the match when the match was ranked: ratings in the
database are an input of a ranked start.

Exit status 0: every line of the journal was produced again, unchanged.
Exit status 1: the first different line is printed.
"""
import argparse
import collections
import json
import os
from pathlib import Path
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))


def replay(lines):
    """Run the journal; return (failure or None, Replay)."""
    import battle_journal
    import storage
    from multiplayer_battle import BattleService, prepare_navigation

    journal = battle_journal.Replay(lines)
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
                    service._execute((line['k'], tuple(args), None, []))
            except battle_journal.Divergence:
                break
            if journal.failure is None and journal.cursor == before:
                journal.failure = dict(line=before, expected=line, actual=None,
                                       message='the replay has no room for this event')
            # A healthy client reads its packets; a full mailbox would ask for a resnapshot.
            for profile in list(service._mailboxes):
                service.drain_presented(profile)
    return journal.failure, journal


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('journal', type=Path)
    parser.add_argument('--database', type=Path, help='default: BB_DATABASE or the bundled sample save')
    args = parser.parse_args()
    if args.database:
        os.environ['BB_DATABASE'] = str(args.database.resolve())

    import battle_journal
    import cpp_backend
    import storage

    lines = battle_journal.load(args.journal)
    with tempfile.TemporaryDirectory(prefix='bb-replay-') as scratch:
        copy = Path(scratch) / 'replay.sqlite3'
        storage.backup(copy)
        os.environ['BB_DATABASE'] = str(copy)
        cpp_backend.initialize()
        started = time.monotonic()
        failure, journal = replay(lines)
        seconds = time.monotonic() - started
    kinds = collections.Counter(line['k'] for line in journal.lines[:journal.cursor])
    summary = ', '.join(f'{count} {kind}' for kind, count in sorted(kinds.items()))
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
