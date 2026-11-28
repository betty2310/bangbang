"""The Rust battle engine (engine/, module bb_engine) behind the BattleArena interface.

BB_ENGINE selects the engine of a shared room:
    python  (default) battle_runtime.BattleArena for all rooms.
    rust    bb_engine.Arena for the rooms that the Rust engine has all the rules of.
            All other rooms use the Python engine, so the game stays playable.

The Rust arena owns the battle state of its room. This module gives the battle worker
(multiplayer_battle.py) the names that it reads from a BattleArena: scene_id, state,
clock, geometry.id, pk, actors, tick() and handle_for(). The module functions that
get an arena (pk_rules.finish and settlement, battle_entry.entry_packets,
battle_persistence.resume_packets and dump_arena) call the methods of RustArena
when the arena has engine == 'rust'.

The Rust arena has no clock and reads no database. This module gives it the time in
each call, and the map definition, the template tables and the seed at the start.
"""
import importlib
import importlib.machinery
import importlib.util
import logging
import os
from pathlib import Path
from types import SimpleNamespace

log = logging.getLogger(__name__)

REPO = Path(__file__).resolve().parents[1]
LIBRARY_NAMES = ('libbb_engine.so', 'bb_engine.dll', 'libbb_engine.dylib')
# The template tables that the Rust arena reads.
TABLES = ('BuffTemplate_table.xml', 'BulletExhibit_table.xml', 'EffectTemplate_table.xml',
          'NpcTemplate_table.xml', 'SkillTemplate_table.xml', 'TankBaseTemplate_table.xml',
          'TankStrengthenTemplate_table.xml', 'TankUpTemplate_table.xml')
# Builds of a player that change the battle and that the Rust engine does not have.
UNSUPPORTED_BUILDS = ('guild_build', 'booster_build')

_engine = None
_engine_reason = None
_tables = {}
# The rooms that each engine got while BB_ENGINE=rust, and why a room got the Python engine.
rooms = {'rust': 0, 'python': 0}
reasons = []


class Unsupported(Exception):
    """The Rust engine does not have a rule of this room; the Python engine has it."""


def requested():
    return os.environ.get('BB_ENGINE', 'python').strip().lower() == 'rust'


def _library():
    explicit = os.environ.get('BB_ENGINE_LIB')
    if explicit:
        return Path(explicit)
    directories = [REPO / 'engine' / 'target' / 'release']
    if os.environ.get('CARGO_TARGET_DIR'):
        directories.insert(0, Path(os.environ['CARGO_TARGET_DIR']) / 'release')
    return next((directory / name for directory in directories for name in LIBRARY_NAMES
                 if (directory / name).is_file()), None)


def load_engine():
    """The bb_engine module, or None with a reason in the log when it is not available."""
    global _engine, _engine_reason
    if _engine is not None or _engine_reason is not None:
        return _engine
    try:
        try:
            module = importlib.import_module('bb_engine')
        except ImportError:
            path = _library()
            if path is None or not path.is_file():
                raise ImportError('bb_engine is not built; run "cargo build --release" in engine/')
            loader = importlib.machinery.ExtensionFileLoader('bb_engine', str(path))
            module = importlib.util.module_from_spec(importlib.util.spec_from_loader('bb_engine', loader))
            loader.exec_module(module)
        if 'arena' not in module.PARTS:
            raise ImportError('this bb_engine build has no arena')
        _engine = module
    except (ImportError, OSError, AttributeError) as exc:
        _engine_reason = str(exc)
        log.warning('[battle] BB_ENGINE=rust is not available, all rooms use the Python engine: %s', exc)
    return _engine


def _engine_tables(engine):
    """The template tables of the current database, loaded into the engine one time."""
    import combat_data
    from storage import database_path
    database = str(database_path())
    tables = _tables.get(database)
    if tables is None:
        tables = engine.Tables()
        for name in TABLES:
            tables.load(name, [list(row.items()) for row in combat_data._rows(name, database)])
        _tables.clear()  # One database for each process, but a replay uses a new copy.
        _tables[database] = tables
    return tables


def create(state, clock, seed):
    """A RustArena for the new room, or None when the room must use the Python engine.

    The call changes nothing outside the new arena, so the caller can make a Python
    BattleArena from the same arguments.
    """
    if not requested():
        return None
    room = (state.get('battle') or {}).get('room_id')
    engine = load_engine()
    try:
        if engine is None:
            raise Unsupported(_engine_reason)
        arena = RustArena(engine, state, clock, seed)
    except Exception as exc:
        if isinstance(exc, (Unsupported, getattr(engine, 'Unsupported', Unsupported))):
            log.info('[battle] Room %s uses the Python engine: %s', room, exc)
        else:
            log.exception('[battle] The Rust engine did not start room %s; the room uses the Python engine', room)
        rooms['python'] += 1
        del reasons[:-9]
        reasons.append(f'room {room}: {type(exc).__name__}: {exc}')
        return None
    rooms['rust'] += 1
    log.info('[battle] Room %s uses the Rust engine', room)
    return arena


def _whole(value):
    """The int that the Python engine has for a position; Rust has only floats."""
    return int(value) if value == int(value) else value


def _point(point):
    return _whole(point[0]), _whole(point[1])


def _attributes(items):
    # str() keeps the exact decimal value; the engine reads it as Decimal(text).
    return [(int(attr), int(kind), str(value)) for attr, kind, value in items]


def _player(object_id, camp, state):
    for build in UNSUPPORTED_BUILDS:
        if state.get(build):
            raise Unsupported(f'a player with {build}')
    # quanvu_hint.sync shows the execute hint to a Quan Vu player; the engine has no hint.
    if int(state['tank_id']) == 10000056 and (state.get('room') or {}).get('quanvu_execute_hint'):
        raise Unsupported('a Quan Vu player with the execute hint')
    return (int(object_id), int(camp), int(state['char_id']), state['name'], int(state['tank_id']),
            int(state['tank_level']), int(state.get('tank_strength', 0)),
            not state.get('multiplayer_left', False),
            _attributes((state.get('military_build') or {}).get('attributes', [])),
            _attributes(state.get('crystal_build') or []))


def _bots(state, room, battle):
    """The bots of the room, the level of the bots of each camp and the policy of each camp.

    The Rust engine has the bots with the policies legacy (bot_ai.py) and elite_v1
    (bot_elite.py) that have no build.
    """
    from bot_setup import room_bots
    bots = room_bots(state)
    if not bots:
        return [], ('normal', 'normal'), ('legacy', 'legacy')
    if room.get('tank_test'):
        raise Unsupported('a tank test room')
    camp = room.get('camp', 1)
    policies = battle.get('bot_ai_camps')
    if policies is not None and not isinstance(policies, dict):
        raise Unsupported('a camp-policy map that is not valid')

    def policy_for(side):
        # bot_policy.policy_for: the policy of the camp, or else the policy of the room.
        if room.get('room_type') == 4:
            return 'legacy'
        policy = (policies or {}).get(side, (policies or {}).get(str(side)))
        if policy is None:
            policy = battle.get('bot_ai', 'legacy')
        if policy not in ('legacy', 'elite_v1'):
            raise Unsupported(f'bots with the policy {policy}')
        return policy

    items = []
    for bot in bots:
        side = bot.get('camp', camp if bot['side'] == 'allies' else 3 - camp)
        policy_for(side)
        if bot.get('bot_loadout_version') or any(bot.get(key) for key in ('guild', 'crystals', 'military')):
            raise Unsupported('a bot with a build')
        items.append((int(bot['object_id']), int(side), int(bot['acct_id']), bot['name'], int(bot['tank_id']),
                      int(bot['tank_level']), int(bot.get('tank_strength', 0))))
    # bot_difficulty.level_for: JSON gives the camps as text.
    levels = battle.get('bot_difficulty_camps') or {}
    return (items, tuple(levels.get(str(side), levels.get(side, 'normal')) for side in (1, 2)),
            tuple(policy_for(side) for side in (1, 2)))


class _Info(dict):
    """actor.info: the worker sets in_room when a player leaves."""

    def __init__(self, rust, ident, values):
        super().__init__(values)
        self._rust, self._ident = rust, ident

    def __setitem__(self, key, value):
        if key == 'in_room':
            self._rust.set_in_room(self._ident, bool(value))
        super().__setitem__(key, value)


class _Actor:
    """The data of one actor that the worker and the presentation code read and set."""

    def __init__(self, rust, ident, tank_ext=0):
        camp, acct_id, name, tank_id, tank_level, human, npc_template, map_object = rust.actor_info(ident)
        self._rust, self.id, self.camp = rust, ident, camp
        values = dict(acct_id=acct_id, name=name, tank_id=tank_id, tank_level=tank_level, human=human,
                      in_room=rust.actor_state(ident)[4])
        if npc_template is None and not human:
            values.update(tank_ext=tank_ext, object_id=ident)
        elif npc_template is None:
            values.update(tank_ext=tank_ext, human_profile_id=acct_id, object_id=ident)
        else:
            values.update(npc_template=npc_template, map_object=map_object)
        self.info = _Info(rust, ident, values)

    @property
    def generation(self):
        return self._rust.actor_state(self.id)[0]

    @generation.setter
    def generation(self, value):
        self._rust.set_generation(self.id, value)

    @property
    def position(self):
        return _point(self._rust.actor_state(self.id)[1])

    @position.setter
    def position(self, value):
        self._rust.set_position(self.id, (float(value[0]), float(value[1])))

    @property
    def motion(self):
        motion = self._rust.actor_state(self.id)[2]
        return motion and (_point(motion[0]), _point(motion[1]), motion[2], motion[3])

    @motion.setter
    def motion(self, value):
        if value is not None:
            raise ValueError('The worker only stops a motion of a Rust actor.')
        self._rust.clear_motion(self.id)

    @property
    def alive(self):
        return self._rust.actor_state(self.id)[3]

    def position_at(self, now):
        return _point(self._rust.position_at(self.id, now))

    def _cooldown(self, slot):
        return self._rust.cooldown(self.id, slot)


class _Pk:
    """arena.pk: the score data that the worker and the settlement read."""

    def __init__(self, rust):
        self._rust = rust

    def __getitem__(self, key):
        if key == 'finished':  # The worker reads it some times in each tick.
            return self._rust.finished()
        return self._rust.pk()[key]

    def get(self, key, default=None):
        return self._rust.pk().get(key, default)

    def __contains__(self, key):
        return key in self._rust.pk()

    def __setitem__(self, key, value):
        if key != 'winner':
            raise KeyError(f'The worker cannot set pk[{key!r}] of a Rust arena.')
        self._rust.set_winner(int(value))


class RustArena:
    engine = 'rust'

    def __init__(self, engine, state, clock, seed):
        from battle_map import _definition
        from storage import database_path
        room, battle = state['room'], state['battle']
        map_id = room.get('map_id', 101)
        if map_id not in engine.ARENA_MAPS:
            raise Unsupported(f'map {map_id}')
        members = state.get('multiplayer_players') or []
        if not members:
            raise Unsupported('a room that is not shared')
        bots, bot_difficulty, bot_policy = _bots(state, room, battle)
        definition = _definition(str(database_path()), map_id)
        if definition.get('robos') or definition.get('pve_barriers'):
            raise Unsupported(f'map {map_id} has robots or barriers')
        if any(npc.get('script_only') for npc in definition['npcs']):
            raise Unsupported(f'map {map_id} has script objects')
        # battle_runtime.BattleArena makes object 1 from the canonical state.
        players = [_player(1, room.get('camp', 1), state)]
        tank_ext = {1: state.get('tank_ext', 0)}
        for member in members:
            if member['object_id'] != 1:
                players.append(_player(member['object_id'], member['camp'], member['state']))
                tank_ext[member['object_id']] = member['state'].get('tank_ext', 0)
        points = lambda name: tuple([tuple(point) for point in definition[name][camp]] for camp in ('1', '2'))
        self.state = state
        self.clock = clock
        self.scene_id = battle['scene_id']
        self.geometry = SimpleNamespace(id=map_id)
        self._shared_input_dispatch = False
        self._rust = engine.Arena(
            _engine_tables(engine), scene_id=self.scene_id, map_id=map_id,
            width=definition['width'], height=definition['height'], bounds=tuple(definition['bounds']),
            walls=[tuple(rect) for rect in definition['walls']],
            movement_walls=[tuple(rect) for rect in definition['movement_walls']],
            npcs=[(npc['instance'], npc['template'], npc['x'], npc['y'], npc['camp'], npc['hp'])
                  for npc in definition['npcs']],
            spawns=points('spawns'), respawns=points('respawns'),
            air_drops=[tuple(point) for point in definition.get('air_drops', ())],
            players=players, seed_hex=seed, now=clock(),
            uid=battle.get('match_uuid') or f'local-pk-{self.scene_id}', ranked=bool(room.get('ranked')),
            bots=bots, bot_difficulty=bot_difficulty, bot_policy=bot_policy)
        self.pk = _Pk(self._rust)
        # The Python engine keeps these values in the dictionary of each bot, which is a
        # part of the saved state of the room.
        from bot_setup import room_bots
        self._bots = {bot['object_id']: bot for bot in room_bots(state)}
        for ident, bot in self._bots.items():
            tank_ext[ident] = bot.get('tank_ext', 0)
            bot['hp'] = bot['max_hp'] = self._rust.hp(ident)
        for ident, index in self._rust.spawn_indices():
            if ident in self._bots:
                self._bots[ident]['spawn_index'] = index
        self.actors = {ident: _Actor(self._rust, ident, tank_ext.get(ident, 0)) for ident in self._rust.actor_ids()}
        self.player = self.actors[1]

    @staticmethod
    def _packets(items):
        from battle_participants import TargetedPacket
        return [(mid, body) if viewers is None and not exclude
                else TargetedPacket(mid, body, viewers=viewers, exclude=exclude)
                for mid, body, viewers, exclude in items]

    def _sync_bots(self):
        # The Python engine keeps actor.info['hp'] of each bot up to date, and a player who
        # binds again gets the bot dictionaries of state['bots'].
        for ident, bot in self._bots.items():
            bot['hp'] = self._rust.hp(ident)
            # A kit writes or pops these keys of actor.info, which is this dictionary. A new key
            # goes to the end of the dictionary, so the order of the keys follows the kit.
            for key, value in self._rust.info_flags(ident):
                if value is None:
                    bot.pop(key, None)
                else:
                    bot[key] = value

    def tick(self):
        packets = self._packets(self._rust.tick(self.clock()))
        self._sync_bots()
        return packets

    def handle_for(self, object_id, mid, payload):
        packets = self._packets(self._rust.handle_for(object_id, mid, bytes(payload), self.clock()))
        self._sync_bots()
        return packets

    def finish(self, now):
        """pk_rules.finish(arena, now)."""
        return self._packets(self._rust.finish(now))

    def settlement(self):
        """pk_rules.settlement(arena), with the ratings that the worker calculated."""
        ranks = (self.state.get('battle') or {}).get('rank_result') or {}
        rows = [(int(account), rank.get('old', 0), rank.get('new', 0), rank.get('section', 0))
                for account, rank in ranks.items()]
        return self._packets([self._rust.settlement(rows)])[0]

    def entry_packets(self, viewer, wall_seconds):
        """battle_entry.entry_packets(state, arena, viewer, wall_seconds=...)."""
        return self._packets(self._rust.entry_packets(viewer.id, wall_seconds, self.clock()))

    def resume_packets(self, viewer):
        """battle_persistence.resume_packets(arena, viewer)."""
        return self._packets(self._rust.resume_packets(viewer.id, self.clock()))

    def dump(self):
        """battle_persistence.dump_arena(arena): a short text for the checkpoint column."""
        self._sync_bots()
        return self._rust.dump()

    def rebase(self, delta):
        """All times of the battle move by delta ms, after the clock of the room changed."""
        self._rust.rebase(delta)
