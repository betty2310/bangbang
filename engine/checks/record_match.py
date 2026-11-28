"""Record the journal of a bot match without a browser, a socket or a wait.

The script runs the Python BattleService on a copy of the sample save with a clock
that the script advances by 20 ms for each tick, so a match of 4 minutes takes less
than a minute. The players send moves and attacks that a random generator selects, and
all other tanks are bots. The result
is a journal that server/battle_replay.py replays, and the copy of the save that the
replay needs.

Usage:
    python3 -I -B engine/checks/record_match.py OUT_DIRECTORY [options]

Options:
    --start FILE      start arguments as JSON (default: fixtures/start_5v5.json)
    --map ID          map of the room
    --policy A[,B]    bot AI of camp 1 and of camp 2 (one name: both camps): legacy or elite_v1
    --difficulty A,B  bot level of camp 1 and of camp 2: normal, hard or nightmare
    --tanks A,B,...   tank IDs for object 1 (the player) to object 10
    --bots N          keep only the first N bots of each camp
    --bot-build       each bot has crystals and the military rank (bot_loadouts.apply)
    --humans N        1 to 10 players; player 2 is in camp 2, player 3 in camp 1 and so on.
                      Each player after the first replaces the first bot of its camp.
    --crystals        each player has crystals of each kind, with different values
    --level L         the tank level of the players (1 to 6)
    --strength S      the strengthening level of the tanks of the players
    --ranked          a ranked room
    --quanvu-hint     the room shows the execute hint of Quan Vu to its players
    --forfeit TICK    the last player gives up at this tick, which ends a ranked match
    --seconds S       game time to record (default: until the match ends, 400 at most)
    --inputs N        the player sends a move or a basic attack on each Nth tick (0: none)
    --seed HEX        random seed of the match and of the player inputs
    --origin-attacks  half of the basic attacks use message 510, which names the start point
    --reconnect TICK  the last player disconnects at this tick and enters again 3 s later
    --pause TICK      all players disconnect at this tick and enter again after 3 s without a tick
    --leave TICK      the last player leaves the match at this tick
    --passive         the last player sends no inputs, so the other players kill it
    --attack P        the chance of an attack, not a move, when an enemy is near (default .55)
    --meet N          on each Nth tick, a player that is far from its enemy sends a move from a
                      point near the enemy. The server accepts the start point of a move when a
                      tank can be there, so the tanks meet and fight although walls are between them.
    --skill-targets   the skills 1 and 2 name the nearest enemy as the target, and the skill 10 the
                      nearest ally (the player itself when no ally is alive), or the nearest enemy for the
                      tanks of ENEMY_SKILLS
    --player-tanks    each player after the first has the tank of its object in --tanks (object N is
                      item N), not the last tank of --tanks
    --ally-skills     the skills of ALLY_SKILLS (support skills on a teammate) name the nearest ally,
                      or the player itself when no ally is alive
    --tank-targets    an attack or a skill names a summon (an NPC that is not a map object) as target 0:
                      server/rust_arena.py knows only the actors of the room start, so the worker drops
                      an input that names a summon of the Rust arena
    --aim             a player whose tank channels a beam (Iron Man, Zhao Yun), cuts in its Space (Kirito),
                      jumps in its R (Black Panther) or dashes in its E (Tsubasa) sends message 514 to aim it at
                      the nearest enemy, instead of a move or an attack
"""
import argparse
import json
import os
import random
import shutil
import struct
import sys
import types
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parents[1]
sys.path.insert(0, str(REPO / 'server'))
TICK = .02
# The direction codes of message 501, as in battle_runtime.DIRECTIONS.
DIRECTIONS = ((-1, -1), (0, -1), (1, -1), (1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (0, 0))
# The skill slots that need a teammate as the target (--ally-skills), for each tank.
ALLY_SKILLS = {10000037: (1,), 10000073: (2, 10), 10000085: (1, 2)}
# Skills 10 that need an enemy target (Black Panther): --skill-targets names the nearest enemy.
ENEMY_SKILLS = {10000100: (10,)}


class Clock:
    """The time module of multiplayer_battle.py, under the control of the script."""

    def __init__(self):
        self.seconds = 1000.0
        self.wall_ms = 1_795_800_000_000

    def advance(self, seconds):
        self.seconds += seconds
        self.wall_ms += round(seconds * 1000)

    def module(self):
        return types.SimpleNamespace(monotonic=lambda: self.seconds, time=lambda: self.wall_ms / 1000,
                                     time_ns=lambda: self.wall_ms * 1_000_000)


def crystal_build(number):
    """[attribute, kind, value] of each kind of crystal. The values are larger than those of
    real crystals, so that critical hits, life steal and regeneration occur many times."""
    step = number % 4
    return [[1, 1, '2.4'], [2, 1, '1.4'], [3, 1, '2.4'], [4, 1, f'{25 + 5 * step}.5'], [5, 1, '22.5'],
            [6, 1, '3'], [7, 1, f'{3 + step}'], [8, 1, '1.5'], [9, 1, '1.05'], [10, 2, f'0.0{3 + step}'],
            [11, 2, f'0.0{1 + 2 * step}'], [12, 1, f'{40 + 60 * step}'], [14, 2, '-0.005'],
            [16, 2, f'-0.0{2 + 2 * step}'], [26, 1, f'{25 + 10 * step}.5'], [27, 2, f'0.{2 + step}'],
            [28, 2, f'0.1{step}'], [29, 2, '0.07']]


def start_arguments(options):
    import battle_journal
    room_id, config, humans, bots = battle_journal.unpack(json.loads(Path(options.start).read_text(encoding='utf-8')))
    profile = next(iter(humans))
    state = humans[profile]
    # Each player after the first takes the object of the first bot of its camp.
    seats = []
    for number in range(1, options.humans):
        camp = 2 if number % 2 else 1
        position = next((i for i, bot in enumerate(bots) if bot['camp'] == camp), None)
        if position is None:
            sys.exit(f'--humans {options.humans}: camp {camp} has no free object')
        seats.append((camp, bots.pop(position)['object_id']))
    if options.bots is not None:
        kept = {camp: 0 for camp in (1, 2)}
        selected = []
        for bot in bots:
            if kept[bot['camp']] < options.bots:
                kept[bot['camp']] += 1
                selected.append(bot)
        bots = selected
    if options.map:
        for room in (config, state['room']):
            room['map_id'] = options.map
    if options.policy:
        policies = options.policy.split(',') * 2
        if any(policy not in ('legacy', 'elite_v1') for policy in policies):
            raise SystemExit(f'unknown --policy {options.policy}')
        for room in (config, state['room']):
            room['bot_ai'] = policies[0]
            room['bot_ai_camps'] = {'1': policies[0], '2': policies[1]}
    if options.difficulty:
        levels = dict(zip('12', options.difficulty.split(',')))
        for room in (config, state['room']):
            room['bot_difficulty_camps'] = dict(levels)
    if options.tanks:
        import bot_setup
        tanks = [int(tank) for tank in options.tanks.split(',')]
        state['tank_id'] = tanks[0]
        state['selected_tank_uuid'] = state['match_tank_uuid'] = f'char-{profile}-tank-{tanks[0]}'
        state['tank_ext'] = 0
        for bot, tank in zip(bots, tanks[1:]):
            bot.update(tank_id=tank, cosmetics_tank_id=tank, tank_ext=bot_setup.AI_EXTERNALS.get(tank, 0),
                       name=f'{bot_setup.AI_TANKS.get(tank, tank)} {bot["object_id"] - 1}')
    if options.bot_build:
        import bot_loadouts
        for bot in bots:
            bot_loadouts.apply(bot, {'bot_crystals': True, 'bot_military': True})
    if options.ranked:
        config['ranked'] = True
    if options.quanvu_hint:
        for room in (config, state['room']):
            room['quanvu_execute_hint'] = True
    for number, (camp, object_id) in enumerate(seats, 1):
        other = battle_journal.unpack(battle_journal.pack(state))
        other.update(char_id=profile + number, char_uuid=f'multiplayer-char-{profile + number}',
                     name=f'p{number + 1}_player', multiplayer_object_id=object_id)
        other['room']['camp'] = camp
        if options.tanks and len(options.tanks.split(',')) > 1:
            other['tank_id'] = int(options.tanks.split(',')[-1])
            if options.player_tanks:
                other['tank_id'] = int(options.tanks.split(',')[object_id - 1])
            other['tank_ext'] = 0
        humans[profile + number] = other
    for number, human in enumerate(humans.values()):
        human['bots'] = [dict(bot) for bot in bots]
        if options.level:
            human['tank_level'] = options.level
        if options.strength is not None:
            human['tank_strength'] = options.strength
        if options.crystals:
            human['crystal_build'] = crystal_build(number)
    return room_id, config, humans, bots, profile


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('out', type=Path)
    parser.add_argument('--start', default=str(HERE / 'fixtures' / 'start_5v5.json'))
    parser.add_argument('--map', type=int)
    parser.add_argument('--policy')
    parser.add_argument('--difficulty')
    parser.add_argument('--tanks')
    parser.add_argument('--bots', type=int)
    parser.add_argument('--bot-build', action='store_true')
    parser.add_argument('--humans', type=int, choices=range(1, 11), default=1)
    parser.add_argument('--crystals', action='store_true')
    parser.add_argument('--level', type=int, choices=range(1, 7))
    parser.add_argument('--strength', type=int)
    parser.add_argument('--ranked', action='store_true')
    parser.add_argument('--quanvu-hint', action='store_true')
    parser.add_argument('--forfeit', type=int)
    parser.add_argument('--seconds', type=float, default=400)
    parser.add_argument('--inputs', type=int, default=7)
    parser.add_argument('--seed', default='5eed')
    parser.add_argument('--origin-attacks', action='store_true')
    parser.add_argument('--reconnect', type=int)
    parser.add_argument('--pause', type=int)
    parser.add_argument('--leave', type=int)
    parser.add_argument('--passive', action='store_true')
    parser.add_argument('--attack', type=float, default=.55)
    parser.add_argument('--meet', type=int)
    parser.add_argument('--skill-targets', action='store_true')
    parser.add_argument('--aim', action='store_true')
    parser.add_argument('--ally-skills', action='store_true')
    parser.add_argument('--tank-targets', action='store_true')
    parser.add_argument('--player-tanks', action='store_true')
    options = parser.parse_args()

    options.out.mkdir(parents=True, exist_ok=True)
    database = options.out / 'start.sqlite3'
    work = options.out / 'work.sqlite3'
    shutil.copyfile(os.environ.get('BB_DATABASE', REPO / 'data' / 'bangbang.sqlite3'), database)
    os.environ['BB_DATABASE'] = str(database)

    import battle_journal
    import cpp_backend
    import multiplayer_battle
    import storage

    room_id, config, humans, bots, profile = start_arguments(options)
    # The save needs the row of the player, as after a login.
    with storage.connection(write=True) as db:
        columns = [c[1] for c in db.execute('PRAGMA table_info(worlds)')]
        first = db.execute('SELECT * FROM worlds ORDER BY profile_id LIMIT 1').fetchone()
        for ident in humans:
            if db.execute('SELECT 1 FROM worlds WHERE profile_id=?', (ident,)).fetchone() is None:
                values = [ident if c == 'profile_id' else first[c] for c in columns]
                db.execute(f'INSERT INTO worlds({",".join(columns)}) VALUES({",".join("?" * len(columns))})', values)
    shutil.copyfile(database, work)
    os.environ['BB_DATABASE'] = str(work)
    cpp_backend.initialize()

    clock = Clock()
    multiplayer_battle.time = clock.module()
    multiplayer_battle.secrets = types.SimpleNamespace(token_hex=lambda size: (options.seed * 32)[:size * 2])
    multiplayer_battle.uuid = types.SimpleNamespace(uuid4=lambda: types.SimpleNamespace(hex='%032x' % int(options.seed, 16)))
    journal_directory = options.out / 'journal'
    shutil.rmtree(journal_directory, ignore_errors=True)
    service = multiplayer_battle.BattleService(journal=battle_journal.Recorder(journal_directory))
    source = random.Random(int(options.seed, 16))
    with storage.connection() as db:
        service._db = db
        service._recover()

        def command(operation, *args):
            result = []
            service._execute((operation, args, None, result))
            ok, value = result[0]
            if not ok:
                raise value
            for ident in list(service._mailboxes):
                service.drain_presented(ident)
            return value

        seed = multiplayer_battle.prepare_navigation(config, humans, bots)
        command('start', room_id, config, humans, bots, seed)
        for ident in humans:
            command('bind', ident)
            command('loaded', ident, 100)
        for ident in humans:
            command('entry', ident)
        match = service.matches[room_id]
        players = [(ident, match.arena.actors[match.objects[ident]]) for ident in humans]
        scene = match.arena.scene_id
        ticks = 0
        last = players[-1][0]
        absent, gone = {}, set()                  # Profile: the tick at which it enters again.

        def enter(ident):
            command('bind', ident)
            command('loaded', ident, 100)
            command('entry', ident)

        while ticks < options.seconds / TICK and not match.arena.pk['finished']:
            clock.advance(TICK)
            if ticks == options.reconnect and last not in gone:
                command('disconnect', last)
                absent[last] = ticks + 150
            if ticks == options.pause:
                for ident in humans:
                    if ident not in gone and ident not in absent:
                        command('disconnect', ident)
                        absent[ident] = ticks + 1
                clock.advance(3)                  # The clock of the room does not move.
            for tick, forfeit in ((options.leave, False), (options.forfeit, True)):
                if ticks == tick and last not in gone:
                    absent.pop(last, None)
                    gone.add(last)
                    command('leave', last, forfeit)
            for ident in [ident for ident, due in absent.items() if due <= ticks]:
                del absent[ident]
                enter(ident)
            profile, actor = players[ticks % len(players)]
            present = profile not in absent and profile not in gone and not (options.passive and profile == last)
            if options.inputs and ticks % options.inputs < len(players) and actor.alive and present:
                now = match.clock()
                x, y = (round(v) for v in actor.position_at(now))
                enemies = [a for a in match.arena.actors.values() if a.camp != actor.camp and a.alive]
                target = min(enemies, key=lambda a: (a.position_at(now)[0] - x) ** 2 + (a.position_at(now)[1] - y) ** 2) if enemies else None
                tx, ty = (round(v) for v in target.position_at(now)) if target else (x, y)
                far = abs(tx - x) + abs(ty - y) > 500
                vanish = getattr(actor, 'vanish', None)
                combo = getattr(actor, 'combo', None) if actor.info['tank_id'] == 10000100 else None
                dash = getattr(actor, 'dash', None) if actor.info['tank_id'] == 10000111 else None
                if options.aim and (getattr(actor, 'channel', None) or isinstance(vanish, dict) and vanish.get('slot') == 2
                                    or isinstance(combo, dict) and combo['kind'] == 'r' or dash) and target:
                    command('handle', profile, 514, struct.pack('<Ihh', scene, tx, ty))
                elif options.meet and ticks % options.meet < len(players) and target and abs(tx - x) + abs(ty - y) > 300:
                    walkable = match.arena.geometry.can_walk_to
                    offsets = [(dx * 24, dy * 24) for dx in range(-8, 9) for dy in range(-8, 9) if 4 <= abs(dx) + abs(dy) <= 9]
                    source.shuffle(offsets)
                    near = next(((tx + dx, ty + dy) for dx, dy in offsets
                                 if 0 <= tx + dx < 65536 and 0 <= ty + dy < 65536 and walkable((tx + dx, ty + dy))), None)
                    if near:
                        command('handle', profile, 501, struct.pack('<HHBI', *near, 8, scene))
                elif target is None or source.random() < (.9 if far else 1 - options.attack):
                    # Mostly toward the nearest enemy, so that the players fight.
                    toward = DIRECTIONS.index(((tx > x + 12) - (tx < x - 12), (ty > y + 12) - (ty < y - 12)))
                    direction = toward if source.random() < .75 else source.randrange(9)
                    command('handle', profile, 501, struct.pack('<HHBI', x, y, direction, scene))
                else:
                    slot = source.choice((0, 0, 0, 1, 2, 10))
                    if slot == 0 and options.origin_attacks and source.random() < .5:
                        # Sometimes from a point that is not the position of the tank.
                        ox, oy = (x, y) if source.random() < .8 else (x + source.randrange(-60, 61), y + source.randrange(-60, 61))
                        command('handle', profile, 510, struct.pack('<Ihhhh', scene, ox, oy, tx, ty))
                    else:
                        ident = target.id if slot == 0 else 0
                        if options.skill_targets and slot in (1, 2):
                            ident = target.id
                        if options.skill_targets and slot in ENEMY_SKILLS.get(actor.info['tank_id'], ()):
                            ident = target.id
                        elif options.ally_skills and slot in ALLY_SKILLS.get(actor.info['tank_id'], ()) or options.skill_targets and slot == 10:
                            allies = [a for a in match.arena.actors.values() if a.camp == actor.camp and a.alive
                                      and a is not actor and not a.info.get('npc_template')]
                            ident = min(allies, key=lambda a: (a.position_at(now)[0] - x) ** 2 + (a.position_at(now)[1] - y) ** 2).id if allies else actor.id
                        summon = match.arena.actors.get(ident)
                        if options.tank_targets and summon and summon.info.get('npc_template') and not summon.info.get('map_object'):
                            ident = 0
                        command('handle', profile, 503, struct.pack('<IIBhh', scene, ident, slot, tx, ty))
            service._step(clock.seconds)
            for ident in list(service._mailboxes):
                service.drain_presented(ident)
            ticks += 1
        finished = bool(match.arena.pk['finished'])
        for _ in range(100):                      # The settlement and two more seconds.
            clock.advance(TICK)
            service._step(clock.seconds)
        for ident in humans:
            if ident not in gone:
                command('leave', ident, False)
        clock.advance(TICK)
        service._step(clock.seconds)
    journal = next(journal_directory.glob('match-*.jsonl'))
    target = options.out / 'journal.jsonl'
    shutil.move(journal, target)
    shutil.rmtree(journal_directory)
    work.unlink()
    for extra in options.out.glob('work.sqlite3-*'):
        extra.unlink()
    lines = sum(1 for _ in target.open(encoding='utf-8'))
    print(f'recorded {ticks} ticks, {lines} journal lines, match finished: {finished}')
    print(f'replay: python3 -I -B server/battle_replay.py {target} --database {database}')


if __name__ == '__main__':
    sys.exit(main())
