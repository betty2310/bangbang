"""Journal of one shared battle: its inputs in worker order and digests of its output.

A journal holds everything the battle code cannot derive by itself: the start
arguments, each command, each clock reading, the match UUID and the random
seed. battle_replay.py feeds a journal to the same BattleService code without
sockets and compares the output digests line by line. Another engine is
equal to this one when it produces the same lines from the same journal.

One file per match, one JSON object per line:

    {"k":"journal", ...}                      header
    {"k":"start"|"entry"|"handle"|..., "args":[...], "t":[...], "out":[...]}
    {"k":"tick", "now":12.5, "t":[...], "out":[...]}
    {"k":"save"|"pub", "v":"<digest>"}        output outside a command or tick
    {"k":"read", "v":1795799689123}           reading outside a command or tick

"t" lists the values the code read inside that event, in order. "out" lists
the [kind, digest] outputs made inside it: "pub" for packets released to the
players, "save" for a durable checkpoint, "ret" for the command's result.

Recording is off unless BB_BATTLE_JOURNAL_DIR names a directory.
"""
from contextlib import contextmanager
from decimal import Decimal
import hashlib
import json
import os
from pathlib import Path
import time

VERSION = 1
# Events that replay must execute. Every other line is an output to compare.
DRIVERS = frozenset(('start', 'bind', 'loaded', 'entry', 'handle', 'disconnect',
                     'leave', 'abort_start', 'tick'))


def pack(value):
    """JSON form that keeps the Python types the battle code tells apart."""
    if value is None or type(value) in (str, bool, int, float):
        return value
    if isinstance(value, (bytes, bytearray)):
        return {'$bytes': bytes(value).hex()}
    if isinstance(value, Decimal):
        return {'$decimal': str(value)}
    if isinstance(value, dict):
        if all(type(key) is str and not key.startswith('$') for key in value):
            return {key: pack(item) for key, item in value.items()}
        return {'$dict': [[pack(key), pack(item)] for key, item in value.items()]}
    if isinstance(value, tuple):
        packed = {'$tuple': [pack(item) for item in value]}
        # TargetedPacket: the recipients are part of what the server sends.
        if getattr(value, 'viewers', None) is not None:
            packed['viewers'] = sorted(value.viewers)
        if getattr(value, 'exclude', None):
            packed['exclude'] = sorted(value.exclude)
        return packed
    if isinstance(value, list):
        return [pack(item) for item in value]
    if isinstance(value, (set, frozenset)):
        return {'$set': sorted((pack(item) for item in value), key=_json)}
    raise TypeError(f'Unsupported journal value {type(value).__name__}')


def unpack(value):
    if isinstance(value, list):
        return [unpack(item) for item in value]
    if not isinstance(value, dict):
        return value
    if '$bytes' in value:
        return bytes.fromhex(value['$bytes'])
    if '$decimal' in value:
        return Decimal(value['$decimal'])
    if '$dict' in value:
        return {unpack(key): unpack(item) for key, item in value['$dict']}
    if '$tuple' in value:
        return tuple(unpack(item) for item in value['$tuple'])
    if '$set' in value:
        return {unpack(item) for item in value['$set']}
    return {key: unpack(item) for key, item in value.items()}


def _json(value):
    return json.dumps(value, ensure_ascii=False, separators=(',', ':'))


def digest(value):
    """64-bit BLAKE2b of the packed JSON text; text input is hashed as is."""
    text = value if isinstance(value, str) else _json(pack(value))
    return hashlib.blake2b(text.encode('utf-8'), digest_size=8).hexdigest()


class _Event:
    __slots__ = ('line', 'tape', 'position')

    def __init__(self, line, tape=None):
        self.line, self.tape, self.position = line, tape, 0


class Recorder:
    """Writes the journal of every match the worker starts."""

    def __init__(self, directory):
        self.directory = Path(directory)
        self.directory.mkdir(parents=True, exist_ok=True)
        self._files = {}
        self._closing = set()
        self._event = None
        self._room = None

    def _write(self, room, line):
        out = self._files.get(room)
        if out is not None:
            out.write(_json(line) + '\n')

    @contextmanager
    def scope(self, room, kind, **fields):
        created = kind == 'start' and room not in self._files
        if created:
            path = self.directory / f'match-{time.time_ns()}-room{room}.jsonl'
            # Line buffered: after a crash the journal ends at the last complete event.
            self._files[room] = path.open('w', encoding='utf-8', buffering=1)
            self._write(room, dict(k='journal', version=VERSION, room=room))
        event = self._event = _Event(dict(k=kind, **fields, t=[], out=[]))
        self._room = room
        try:
            yield
        except BaseException as exc:
            event.line['err'] = type(exc).__name__
            if created:
                self._closing.add(room)  # The match never started.
            raise
        finally:
            self._event = self._room = None
            self._write(room, event.line)
            if room in self._closing:
                self._closing.discard(room)
                self._files.pop(room).close()

    def reading(self, value, room=None):
        if self._event is not None:
            self._event.line['t'].append(value)
        elif room is not None:
            self._write(room, dict(k='read', v=value))
        return value

    def output(self, room, kind, value):
        if self._event is not None and self._room == room:
            self._event.line['out'].append([kind, value])
            return
        self._write(room, dict(k=kind, v=value))

    def close(self, room):
        if self._event is not None and self._room == room:
            self._closing.add(room)  # The open event is the last line of this match.
        elif room in self._files:
            self._files.pop(room).close()


class Divergence(AssertionError):
    pass


class Replay:
    """Feeds recorded readings to the battle code and checks each line it produces."""

    def __init__(self, lines, unchecked=()):
        """unchecked: the kinds of output that must occur, but whose value is not compared."""
        self.lines = [line for line in lines if line['k'] != 'journal']
        self.unchecked = frozenset(unchecked)
        self.cursor = 0
        self.failure = None
        self._event = None
        self._room = None

    def _fail(self, message, actual=None):
        if self.failure is None:
            expected = self.lines[self.cursor] if self.cursor < len(self.lines) else None
            self.failure = dict(line=self.cursor, message=message, expected=expected, actual=actual)
        raise Divergence(message)

    @contextmanager
    def scope(self, room, kind, **fields):
        if self.cursor >= len(self.lines):
            self._fail('event after the end of the journal', dict(k=kind, **fields))
        expected = self.lines[self.cursor]
        actual = dict(k=kind, **fields, t=[], out=[])
        if any(expected.get(key) != value for key, value in dict(k=kind, **fields).items()):
            self._fail('different event', actual)
        event = self._event = _Event(actual, expected.get('t', []))
        self._room = room
        try:
            yield
        except Divergence:
            raise
        except BaseException as exc:
            actual['err'] = type(exc).__name__
            raise
        finally:
            self._event = self._room = None
            if self.failure is None:
                actual['t'] = event.tape[:event.position]
                if self._checked(actual) != self._checked(expected):
                    self._fail('different readings, output or error in this event', actual)
                self.cursor += 1

    def _checked(self, line):
        if not self.unchecked:
            return line
        return dict(line, out=[[kind, None if kind in self.unchecked else value] for kind, value in line.get('out', [])])

    def reading(self, value, room=None):
        event = self._event
        if event is None:
            if room is None:
                return value
            if self.cursor >= len(self.lines) or self.lines[self.cursor]['k'] != 'read':
                self._fail('a reading that the journal does not have', dict(k='read'))
            self.cursor += 1
            return self.lines[self.cursor - 1]['v']
        if event.position >= len(event.tape):
            self._fail('more readings than the journal has', event.line)
        event.position += 1
        return event.tape[event.position - 1]

    def output(self, room, kind, value):
        if self._event is not None and self._room == room:
            self._event.line['out'].append([kind, value])
            return
        actual = dict(k=kind, v=value)
        expected = self.lines[self.cursor] if self.cursor < len(self.lines) else None
        if expected != actual and not (kind in self.unchecked and expected and expected['k'] == kind):
            self._fail('different output', actual)
        self.cursor += 1

    def close(self, room):
        pass


def from_environment():
    directory = os.environ.get('BB_BATTLE_JOURNAL_DIR')
    return Recorder(directory) if directory else None


def load(path):
    with open(path, encoding='utf-8') as source:
        return [json.loads(line) for line in source if line.strip()]
