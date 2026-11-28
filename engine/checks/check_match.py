"""Compare full matches of the Rust arena with the Python battle code.

For each case, the check:
1. records a match with the Python engine (record_match.py: no browser, no socket);
2. replays the journal with the Python engine, which must give the same journal;
3. replays the journal with BB_ENGINE=rust. The Rust engine must run the room, and the
   packets must be the same: the packets of the room in the journal, and the bytes that
   each player gets after the presentation step (the digest that the replay prints);
4. compares what the two replays wrote to the database: the match history, the ratings
   and the saved state of each player.

The last cases are rooms that the Rust engine does not have the rules of. There, the
server must use the Python engine, and the match must be the same.

Usage:
    python3 -I -B engine/checks/check_match.py [--keep DIRECTORY] [--only NAME]
"""
import argparse
import concurrent.futures
import os
import sqlite3
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))  # Also works with python3 -I.
import _engine

HERE = Path(__file__).resolve().parent
GUNDAMS = '--bots 0 --tanks 10000019,10000019'
# Ten Gundams: the players and the bots with the policy legacy.
BOTS = '--policy legacy --tanks ' + ','.join(['10000019'] * 10)
# The tanks of the batch gen: Iron Man, Quan Vu, Captain and Mermaid. Object N has item N, and
# the players have objects 1, 6, 2, 7, 3 and 8.
IRON_MAN, QUAN_VU, CAPTAIN, MERMAID, GUNDAM = '10000001', '10000056', '10000031', '10000065', '10000019'
GEN_PLAYERS = ','.join([IRON_MAN, QUAN_VU, GUNDAM, MERMAID, CAPTAIN, CAPTAIN, MERMAID, QUAN_VU, IRON_MAN, GUNDAM])
GEN_PLAYERS_4 = ','.join([QUAN_VU, QUAN_VU, GUNDAM, GUNDAM, GUNDAM, MERMAID, IRON_MAN, GUNDAM, GUNDAM, GUNDAM])
GEN_BOTS = '--policy legacy --tanks ' + ','.join([IRON_MAN, QUAN_VU, CAPTAIN, MERMAID] * 2 + [IRON_MAN, QUAN_VU])
GEN_BOTS_4 = '--policy legacy --tanks ' + ','.join([MERMAID, CAPTAIN, QUAN_VU, IRON_MAN] * 2 + [CAPTAIN, MERMAID])
# The tanks of the batch k01: Panda, Chopper, Teddy, Legolas and Thach Sanh (bot kit bot_ai01).
PANDA, CHOPPER, TEDDY, LEGOLAS, THACH_SANH = '10000003', '10000029', '10000032', '10000041', '10000063'
K01_PLAYERS = ','.join([THACH_SANH, LEGOLAS, TEDDY, GUNDAM, GUNDAM, PANDA, CHOPPER, LEGOLAS, GUNDAM, GUNDAM])
K01_PLAYERS_4 = ','.join([LEGOLAS, THACH_SANH, GUNDAM, GUNDAM, GUNDAM, GUNDAM, CHOPPER, GUNDAM, GUNDAM, GUNDAM])
K01_BOTS = '--policy legacy --tanks ' + ','.join([PANDA, CHOPPER, TEDDY, LEGOLAS, THACH_SANH] * 2)
K01_BOTS_4 = '--policy legacy --tanks ' + ','.join([CHOPPER, PANDA, LEGOLAS, THACH_SANH, TEDDY] * 2)
# The tanks of the batch k02 (bot kit bot_ai02): Groot, Hulu, Baymax and Athena.
GROOT, HULU, BAYMAX, ATHENA = '10000002', '10000037', '10000073', '10000085'
K02_OPTIONS = '--player-tanks --skill-targets --ally-skills --tank-targets'
K02_PLAYERS = ','.join([HULU, BAYMAX, GROOT, GUNDAM, GUNDAM, GROOT, ATHENA, GUNDAM, GUNDAM, GUNDAM])
K02_PLAYERS_4 = ','.join([BAYMAX, ATHENA, GUNDAM, GUNDAM, GUNDAM, HULU, GROOT, GUNDAM, GUNDAM, GUNDAM])
K02_BOTS = '--policy legacy --tanks ' + ','.join([GROOT, HULU, BAYMAX, ATHENA] * 2 + [GROOT, HULU])
K02_BOTS_4 = '--policy legacy --tanks ' + ','.join([ATHENA, BAYMAX, HULU, GROOT] * 2 + [ATHENA, BAYMAX])
# The tanks of the batch k03 (bot kit bot_ai03): Thor, Thanh Giong, Pikachu, Scorpion and Star-Lord.
THOR, GIONG, PIKACHU, SCORPION, STAR_LORD = '10000039', '10000043', '10000047', '10000069', '10000089'
K03_OPTIONS = '--player-tanks --skill-targets --tank-targets'
K03_PLAYERS = ','.join([THOR, PIKACHU, SCORPION, GUNDAM, GUNDAM, GIONG, STAR_LORD, PIKACHU, GUNDAM, GUNDAM])
K03_PLAYERS_4 = ','.join([STAR_LORD, GIONG, GUNDAM, GUNDAM, GUNDAM, GUNDAM, THOR, GUNDAM, GUNDAM, GUNDAM])
# The Star-Lord of these two bot cases is a player: object 1, and on map 4 also player 2 (the last
# tank of --tanks). K03_BOT_STAR_LORD has bot Star-Lords (see k03_bot_star_lord).
K03_BOTS = '--policy legacy --tanks ' + ','.join([STAR_LORD] + [THOR, GIONG, PIKACHU, SCORPION] * 2 + [THOR])
K03_BOT_STAR_LORD = '--policy legacy --tanks ' + ','.join([THOR] + [STAR_LORD, GIONG, PIKACHU, SCORPION] * 2 + [STAR_LORD])
K03_BOTS_4 = '--policy legacy --tanks ' + ','.join([PIKACHU, SCORPION, THOR, GIONG] * 2 + [PIKACHU, STAR_LORD])
# The tanks of the batch k04 (bot kit bot_ai04): Hulk, Wukong, Luffy, Edwina and Ox King.
HULK, WUKONG, LUFFY, EDWINA, OX = '10000034', '10000036', '10000046', '10000066', '10000103'
K04_OPTIONS = '--player-tanks --skill-targets'
K04_PLAYERS = ','.join([HULK, WUKONG, LUFFY, GUNDAM, GUNDAM, EDWINA, OX, HULK, GUNDAM, GUNDAM])
K04_PLAYERS_4 = ','.join([EDWINA, OX, GUNDAM, GUNDAM, GUNDAM, WUKONG, LUFFY, GUNDAM, GUNDAM, GUNDAM])
K04_BOTS = '--policy legacy --tanks ' + ','.join([HULK, WUKONG, LUFFY, EDWINA, OX] * 2)
K04_BOTS_4 = '--policy legacy --tanks ' + ','.join([OX, EDWINA, LUFFY, WUKONG, HULK] * 2)
# The tanks of the batch k05 (bot kit bot_ai05): Zhao Yun, Lu Bu, Zoro, Sword God, Kirito and Mulan.
ZHAO_YUN, LU_BU, ZORO, SWORD_GOD, KIRITO, MULAN = ('10000067', '10000075', '10000077', '10000081', '10000096',
                                                   '10000099')
K05_OPTIONS = '--player-tanks --skill-targets --aim --origin-attacks'
K05_PLAYERS = ','.join([ZHAO_YUN, LU_BU, ZORO, SWORD_GOD, KIRITO, MULAN] + [ZHAO_YUN, LU_BU, ZORO, SWORD_GOD])
K05_PLAYERS_4 = ','.join([KIRITO, SWORD_GOD, MULAN, ZORO, GUNDAM, LU_BU, ZHAO_YUN, KIRITO, SWORD_GOD, MULAN])
K05_BOTS = '--policy legacy --tanks ' + K05_PLAYERS
K05_BOTS_4 = '--policy legacy --tanks ' + ','.join(([MULAN, KIRITO, SWORD_GOD, ZORO, LU_BU, ZHAO_YUN] * 2)[:10])
# The tanks of the batch k06 (bot kit bot_ai06): SpongeBob, Diao Chan, Thuy Tinh, Fox, Elsa and Hikari.
SPONGE, DIAO_CHAN, THUY_TINH, FOX, ELSA, HIKARI = '10000045', '10000074', '10000079', '10000086', '10000106', '10000107'
K06_OPTIONS = '--player-tanks --skill-targets'
K06_PLAYERS = ','.join([THUY_TINH, SPONGE, ELSA, GUNDAM, DIAO_CHAN, FOX, HIKARI, THUY_TINH, GUNDAM, GUNDAM])
K06_PLAYERS_4 = ','.join([ELSA, THUY_TINH, FOX, GUNDAM, GUNDAM, HIKARI, DIAO_CHAN, GUNDAM, GUNDAM, GUNDAM])
K06_BOTS = '--policy legacy --tanks ' + ','.join([SPONGE, DIAO_CHAN, THUY_TINH, FOX, ELSA, HIKARI] * 2)
K06_WATER = '--policy legacy --tanks ' + ','.join([THUY_TINH, LUFFY, ELSA, HIKARI, THUY_TINH, LUFFY, THUY_TINH, LUFFY, ELSA, HIKARI])
# The tanks of the batch k07: Medusa, Gilgamesh, Fire God and Chu Du (bot kit bot_ai07).
MEDUSA, GILGAMESH, FIRE_GOD, CHU_DU = '10000058', '10000088', '10000105', '10000112'
K07_OPTIONS = '--player-tanks --skill-targets --aim'
K07_PLAYERS = ','.join([MEDUSA, FIRE_GOD, CHU_DU, GILGAMESH, GUNDAM, MEDUSA, GILGAMESH, CHU_DU, FIRE_GOD, GUNDAM])
K07_PLAYERS_4 = ','.join([CHU_DU, MEDUSA, FIRE_GOD, GILGAMESH, GUNDAM, FIRE_GOD, GILGAMESH, CHU_DU, MEDUSA, GUNDAM])
K07_BOTS = '--policy legacy --tanks ' + ','.join([FIRE_GOD, CHU_DU, MEDUSA, GILGAMESH] * 2 + [FIRE_GOD, CHU_DU])
# Against tanks that silence and stun (the channels and the prepared skills end early), and
# Lu Bu and Sword God, whose resource a Medusa drains.
K07_MIXED = '--policy legacy --tanks ' + ','.join([MEDUSA, GILGAMESH, FIRE_GOD, CHU_DU, MEDUSA,
                                                   PANDA, GROOT, IRON_MAN, LU_BU, SWORD_GOD])
# The tanks of the batch k08 (bot kit bot_ai08): Spider Man, Mikasa, Black Panther, Aquaman and Tsubasa.
SPIDER, MIKASA, PANTHER, AQUAMAN, TSUBASA = '10000008', '10000078', '10000100', '10000110', '10000111'
K08_OPTIONS = '--player-tanks --skill-targets --aim'
K08_PLAYERS = ','.join([PANTHER, SPIDER, TSUBASA, MIKASA, AQUAMAN, PANTHER, TSUBASA, SPIDER, AQUAMAN, MIKASA])
K08_PLAYERS_4 = ','.join([AQUAMAN, PANTHER, GUNDAM, GUNDAM, GUNDAM, TSUBASA, MIKASA, GUNDAM, GUNDAM, GUNDAM])
K08_BOTS = '--policy legacy --tanks ' + ','.join([PANTHER] + [SPIDER, MIKASA, AQUAMAN, TSUBASA] * 2 + [SPIDER])
K08_BOTS_4 = '--policy legacy --tanks ' + ','.join([TSUBASA, AQUAMAN, MIKASA, SPIDER, AQUAMAN, TSUBASA, MIKASA, SPIDER,
                                                    TSUBASA, AQUAMAN])
# Ten Gundams, the bots with the policy elite_v1 (Bot V3).
ELITE = BOTS.replace('legacy', 'elite_v1')
# (name, engine that must run the room, options of record_match.py)
CASES = (
    ('duel_map34', 'rust', f'{GUNDAMS} --humans 2 --map 34 --inputs 2 --seed 97 --origin-attacks --meet 200'),
    ('duel_map4_reconnect_pause', 'rust',
     f'{GUNDAMS} --humans 2 --map 4 --inputs 3 --seed e5 --origin-attacks --reconnect 5000 --pause 800'),
    ('duel_crystals', 'rust', f'{GUNDAMS} --humans 2 --map 34 --inputs 2 --seed 11 --origin-attacks --meet 200 --crystals'),
    ('four_players_level6_crystals', 'rust',
     f'{GUNDAMS} --humans 4 --map 4 --inputs 1 --seed 12 --origin-attacks --meet 150 --crystals --level 6 --strength 0'),
    ('six_players_reconnect_leave', 'rust',
     f'{GUNDAMS} --humans 6 --map 34 --inputs 1 --seed 13 --meet 100 --level 3 --strength 4 --reconnect 4000 --leave 8000'),
    ('ranked_forfeit', 'rust', f'{GUNDAMS} --humans 2 --map 34 --inputs 2 --seed 21 --meet 200 --ranked --forfeit 3000'),
    ('ranked_four_players', 'rust', f'{GUNDAMS} --humans 4 --map 4 --inputs 1 --seed 22 --meet 150 --ranked --crystals'),
    ('no_inputs_time_limit', 'rust', f'{GUNDAMS} --humans 2 --map 34 --inputs 0 --seed 31'),
    # Bots with the policy legacy. The bots fight to the end of the match.
    ('bots_5v5_map34', 'rust', f'{BOTS} --map 34 --inputs 3 --seed b0'),
    ('bots_5v5_map4', 'rust', f'{BOTS} --map 4 --inputs 3 --seed b1'),
    ('bots_hard_nightmare', 'rust', f'{BOTS} --map 34 --inputs 2 --seed b2 --difficulty hard,nightmare --meet 150'),
    ('bots_four_players', 'rust',
     f'{BOTS} --map 34 --inputs 1 --seed b3 --humans 4 --difficulty nightmare,normal --meet 120 --origin-attacks'),
    ('bots_reconnect_pause', 'rust',
     f'{BOTS} --map 4 --inputs 2 --seed b4 --humans 2 --bots 2 --crystals --level 6 --strength 0 --reconnect 3000 --pause 5000'),
    # Iron Man, Quan Vu, Captain and Mermaid (batch gen), with Gundams, players and bots.
    ('gen_players_map34', 'rust', f'--bots 0 --humans 6 --player-tanks --tanks {GEN_PLAYERS} --map 34 --inputs 1 '
     '--seed c22 --meet 100 --skill-targets --aim --reconnect 4000 --pause 6000'),
    # Quan Vu hits an Iron Man in its beam (tick 3060); the pause shows a kit object.
    ('gen_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --player-tanks --tanks {GEN_PLAYERS_4} --map 4 '
     '--inputs 1 --seed d5 --meet 100 --skill-targets --aim --attack .8 --crystals --pause 3405 --seconds 80'),
    ('gen_bots_map34', 'rust', f'{GEN_BOTS} --map 34 --inputs 2 --seed c24 --difficulty hard,nightmare --meet 150 '
     '--skill-targets --aim --seconds 110'),
    # The pause comes when a bot Iron Man turns its beam.
    ('gen_bots_map4', 'rust', f'{GEN_BOTS_4} --map 4 --inputs 2 --seed c25 --humans 2 --difficulty nightmare,normal '
     '--skill-targets --aim --crystals --pause 3460 --seconds 110'),
    # Panda, Chopper, Teddy, Legolas and Thach Sanh (batch k01). The pause comes when the Panda
    # prepares its E and has its aura, and the reconnect later.
    ('k01_players_map34', 'rust', f'--bots 0 --humans 6 --player-tanks --tanks {K01_PLAYERS} --map 34 --inputs 1 '
     '--seed c7 --meet 100 --skill-targets --attack .8 --pause 184 --reconnect 2500 --seconds 90'),
    # The pause comes when the Legolas prepares its R, with a Gundam.
    ('k01_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --player-tanks --tanks {K01_PLAYERS_4} --map 4 '
     '--inputs 1 --seed c8 --meet 100 --skill-targets --attack .8 --crystals --pause 181 --seconds 80'),
    # A bot Thach Sanh uses its Space on an obstacle (line 365) and its R under a stun.
    ('k01_bots_map34', 'rust', f'{K01_BOTS} --map 34 --inputs 3 --seed c1 --difficulty hard,nightmare '
     '--skill-targets --seconds 96'),
    # The pause comes when a bot Panda prepares its Space on a target.
    ('k01_bots_map4', 'rust', f'{K01_BOTS_4} --map 4 --inputs 2 --seed c4 --humans 2 --player-tanks '
     '--difficulty nightmare,normal --skill-targets --crystals --pause 1064 --seconds 110'),
    # Groot, Hulu, Baymax and Athena (batch k02). Each pause comes when a Hulu turret is alive and a
    # Baymax prepares its flight or holds its tether.
    ('k02_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K02_PLAYERS} {K02_OPTIONS} --map 34 --inputs 1 '
     '--seed c31 --meet 100 --seconds 80 --pause 3262'),
    ('k02_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K02_PLAYERS_4} {K02_OPTIONS} --map 4 '
     '--inputs 1 --seed d31 --meet 100 --attack .8 --crystals --seconds 80 --pause 2542'),
    ('k02_bots_map34', 'rust', f'{K02_BOTS} {K02_OPTIONS} --map 34 --inputs 2 --seed b1 --difficulty hard,nightmare '
     '--meet 150 --seconds 75 --pause 1940'),
    ('k02_bots_map4', 'rust', f'{K02_BOTS_4} {K02_OPTIONS} --map 4 --inputs 2 --seed b5 --humans 2 '
     '--difficulty nightmare,normal --crystals --seconds 75 --pause 1312'),
    # Thor, Thanh Giong, Pikachu, Scorpion and Star-Lord (batch k03). The pause comes when a Thor and a
    # Thanh Giong prepare a skill, and the reconnect when Scorpion and Star-Lord marks are on targets.
    ('k03_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K03_PLAYERS} {K03_OPTIONS} --map 34 --inputs 1 '
     '--seed c33 --meet 100 --attack .8 --seconds 80 --pause 182 --reconnect 715'),
    # A Gundam fights a Star-Lord, which is untargetable in its jump. The pause comes when the Star-Lord
    # prepares its jump and has burns on targets.
    ('k03_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K03_PLAYERS_4} {K03_OPTIONS} --map 4 '
     '--inputs 1 --seed d33 --meet 100 --attack .8 --crystals --seconds 80 --pause 2133'),
    # The pause comes when a bot Thor and a bot Thanh Giong prepare a skill.
    ('k03_bots_map34', 'rust', f'{K03_BOTS} --skill-targets --tank-targets --map 34 --inputs 2 --seed c34 '
     '--difficulty hard,nightmare --meet 150 --seconds 70 --pause 457'),
    # The pause comes when a bot Thor and two bot Thanh Giongs prepare a skill.
    ('k03_bots_map4', 'rust', f'{K03_BOTS_4} --skill-targets --tank-targets --map 4 --inputs 2 --seed c35 --humans 2 '
     '--difficulty nightmare,normal --crystals --seconds 70 --pause 385'),
    # Hulk, Wukong, Luffy, Edwina and Ox King (batch k04). Each pause comes when several of these
    # tanks prepare a skill (ready), leap, vanish, channel or dash.
    ('k04_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K04_PLAYERS} {K04_OPTIONS} --map 34 --inputs 1 '
     '--seed c41 --meet 100 --seconds 80 --pause 2310'),
    ('k04_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K04_PLAYERS_4} {K04_OPTIONS} --map 4 '
     '--inputs 1 --seed d41 --meet 100 --attack .8 --crystals --seconds 80 --pause 1337'),
    ('k04_bots_map34', 'rust', f'{K04_BOTS} --map 34 --inputs 3 --seed c1 --seconds 80 --pause 3183'),
    # A bot Star-Lord jumps (info keys untargetable and damage_immune in state['bots']), and a bot
    # Edwina holds its sword at the pause (info key damage_immune until the end of the sword).
    ('k03_bot_star_lord', 'rust', f'{K03_BOT_STAR_LORD} --skill-targets --tank-targets --map 34 --inputs 2 '
     '--seed c36 --difficulty hard,nightmare --meet 150 --seconds 70 --pause 2500'),
    ('k04_bot_edwina_sword', 'rust', f'{K04_BOTS} {K04_OPTIONS} --map 34 --inputs 2 --seed c42 '
     '--difficulty hard,nightmare --meet 150 --seconds 80 --pause 1893'),
    ('k04_bots_map4', 'rust', f'{K04_BOTS_4} {K04_OPTIONS} --map 4 --inputs 2 --seed c43 --humans 2 '
     '--difficulty nightmare,normal --crystals --seconds 80 --pause 2775'),
    # Zhao Yun, Lu Bu, Zoro, Sword God, Kirito and Mulan (batch k05). Each pause comes when several of
    # these tanks channel, leap, vanish, dash or hold a sword field, and a Mulan can cast its second R.
    ('k05_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K05_PLAYERS} {K05_OPTIONS} --map 34 --inputs 1 '
     '--seed c51 --meet 100 --attack .8 --seconds 80 --pause 1051 --reconnect 2279'),
    ('k05_players_map4_crystals', 'rust', f'--bots 0 --humans 6 --tanks {K05_PLAYERS_4} {K05_OPTIONS} --map 4 '
     '--inputs 1 --seed d51 --meet 100 --attack .8 --crystals --seconds 80 --pause 2201 --reconnect 324'),
    # A bot Kirito vanishes at the pause; at the reconnect its vanish has ended, and its dictionary in
    # state['bots'] keeps the info keys untargetable and damage_immune with False.
    ('k05_bots_map34', 'rust', f'{K05_BOTS} --aim --map 34 --inputs 3 --seed c1 --seconds 80 --pause 748 '
     '--reconnect 1500'),
    ('k05_bots_map4', 'rust', f'{K05_BOTS_4} --player-tanks --skill-targets --aim --crystals --map 4 --inputs 2 '
     '--seed c52 --humans 2 --difficulty nightmare,hard --seconds 80 --pause 569'),
    # SpongeBob, Diao Chan, Thuy Tinh, Fox, Elsa and Hikari (batch k06). The pauses come when a Thuy
    # Tinh is frozen or holds a water wall, an Elsa channels, a Hikari holds its temple or a Diao Chan
    # prepares a skill.
    ('k06_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K06_PLAYERS} {K06_OPTIONS} --map 34 --inputs 1 '
     '--seed c61 --meet 100 --seconds 80 --pause 2152 --reconnect 3000'),
    ('k06_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K06_PLAYERS_4} {K06_OPTIONS} --map 4 '
     '--inputs 1 --seed d61 --meet 100 --crystals --seconds 60 --pause 336'),
    ('k06_bots_map34', 'rust', f'{K06_BOTS} --map 34 --inputs 3 --seed c1 --seconds 90 --pause 3266'),
    # A water wall of a Thuy Tinh cuts the push of a Luffy (melee_common.accept_water_reclip).
    ('k06_bots_map4_water', 'rust', f'{K06_WATER} {K06_OPTIONS} --map 4 --inputs 2 --humans 2 --seed a4 '
     '--difficulty hard,nightmare --seconds 120'),
    # Medusa, Gilgamesh, Fire God and Chu Du (batch k07). The pauses come when a Medusa or a Chu Du
    # prepares its skill or channels, a Gilgamesh throws its weapons, a Fire God leaps, and orbs
    # and burns exist.
    ('k07_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K07_PLAYERS} {K07_OPTIONS} --map 34 --inputs 1 '
     '--seed c71 --meet 100 --seconds 80 --pause 1860 --reconnect 1691'),
    ('k07_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K07_PLAYERS_4} {K07_OPTIONS} --map 4 '
     '--inputs 1 --seed d71 --meet 100 --crystals --seconds 60 --pause 2765'),
    ('k07_bots_map34', 'rust', f'{K07_BOTS} --map 34 --inputs 3 --seed c72 --seconds 80 --pause 711'),
    ('k07_bots_map4_mixed', 'rust', f'{K07_MIXED} --map 4 --inputs 3 --seed c4 --difficulty hard,nightmare '
     '--seconds 80'),
    # The pauses and reconnections come while kits hold state: a Panther R or Space, an Aquaman
    # charge, a Mikasa reload or hook, Tsubasa reflections, Spider fields.
    ('k08_players_map34', 'rust', f'--bots 0 --humans 6 --tanks {K08_PLAYERS} {K08_OPTIONS} --origin-attacks '
     '--map 34 --inputs 1 --seed b6 --meet 100 --seconds 90 --pause 1800 --reconnect 2800'),
    ('k08_players_map4_crystals', 'rust', f'--bots 0 --humans 4 --tanks {K08_PLAYERS_4} {K08_OPTIONS} --map 4 '
     '--inputs 2 --seed b7 --meet 150 --crystals --seconds 90 --pause 2200'),
    ('k08_bots_map34', 'rust', f'{K08_BOTS} --skill-targets --aim --map 34 --inputs 3 --seed c1 --seconds 100 '
     '--pause 624 --reconnect 1799'),
    ('k08_bots_map4', 'rust', f'{K08_BOTS_4} --skill-targets --aim --origin-attacks --map 4 --inputs 3 --seed c2 '
     '--difficulty hard,nightmare --seconds 100 --pause 1256 --reconnect 1829'),
    # Bot Black Panthers. The Space adds info['damage_immune'] before info['untargetable'], and the
    # bind after the reconnect sends the dictionaries of state['bots'] with that key order.
    ('k08_bots_panther_map34', 'rust', f'--policy legacy --tanks {PANTHER},{SPIDER},{PANTHER},{MIKASA},{AQUAMAN},'
     f'{PANTHER},{TSUBASA},{PANTHER},{SPIDER},{MIKASA} --map 34 --inputs 3 --seed c81 --seconds 80 --pause 564 '
     '--reconnect 2500'),
    # Bots with the policy elite_v1: the team orders, the fights in contact, the held basic
    # attack, the route search of a bot that is off the grid, and a pause (the times move).
    ('elite_5v5_map34', 'rust', f'{ELITE} --map 34 --inputs 3 --seed b0'),
    ('elite_5v5_map4', 'rust', f'{ELITE} --map 4 --inputs 3 --seed c1'),
    ('elite_hard_nightmare', 'rust', f'{ELITE} --map 34 --inputs 3 --seed d2 --difficulty hard,nightmare'),
    ('elite_four_players', 'rust', f'{ELITE} --map 34 --humans 4 --inputs 2 --seed e3 --meet 150'),
    ('elite_against_legacy', 'rust', f'{BOTS.replace("legacy", "legacy,elite_v1")} --map 34 --inputs 3 --seed e4'),
    ('elite_reconnect_pause', 'rust',
     f'{ELITE} --map 4 --inputs 2 --seed e6 --humans 2 --reconnect 3000 --pause 5000'),
    # A bot that goes to a repair box gets stuck off the grid and searches again (seed a4).
    ('elite_stuck_repair', 'rust', f'{ELITE} --map 34 --inputs 3 --seed a4'),
    # Searches on real steps after obstacles broke (the node memo must forget them), a
    # step around a corner, and a bot that is alone against two enemies (map 4).
    ('elite_memo_map4', 'rust', f'{ELITE} --map 4 --inputs 3 --seed f4'),
    ('elite_corner_map4', 'rust', f'{ELITE} --map 4 --inputs 3 --seed f3'),
    ('elite_two_players_alone', 'rust', f'{ELITE} --map 4 --seed c4 --bots 3 --humans 2 --inputs 0'),
    # Rooms for the Python engine: bots with a build or another tank, Bot V3 bots with a tank
    # that is not a Gundam, a player with a tank that the engine does not have, a map with
    # other rules.
    ('fallback_elite_build', 'python', f'{ELITE} --bot-build --map 34 --seconds 30 --seed 41'),
    ('fallback_elite_other_tank', 'python',
     '--policy elite_v1 --tanks ' + ','.join(['10000019'] * 9 + [IRON_MAN]) + ' --map 34 --seconds 30 --seed 45'),
    ('fallback_quanvu_hint', 'python',
     f'--bots 0 --humans 2 --tanks {QUAN_VU},{GUNDAM} --map 34 --quanvu-hint --seconds 30 --seed 46'),
    ('fallback_bot_tanks', 'python', '--policy legacy --tanks ' + ','.join(['10000019'] * 9 + ['10000055']) + ' --map 34 --seconds 30 --seed 44'),
    # The jump of a bot Star-Lord sets keys of its dictionary in state['bots'], which
    # server/rust_arena.py does not copy.
    ('fallback_other_tank', 'python', '--bots 0 --tanks 10000019,10000055 --humans 2 --map 34 --seconds 30 --seed 42'),
    ('fallback_other_map', 'python', f'{GUNDAMS} --humans 2 --map 19 --seconds 30 --seed 43'),
)
# What a match writes to the database. Columns with the time of the write are not here.
RESULTS = ('SELECT profile_id,match_uuid,season_id,ended_ms,ranked,summary FROM match_history ORDER BY 1,2',
           'SELECT season_id,entry_key,rating,played,wins,losses,draws FROM rank_entries ORDER BY 1,2',
           'SELECT profile_id,state FROM worlds ORDER BY 1',
           'SELECT room_id,match_uuid,phase,state FROM multiplayer_matches ORDER BY 1')


def run(command, **environment):
    env = dict(os.environ, **environment)
    env.pop('BB_DATABASE', None)
    if 'BB_ENGINE' not in environment:
        env.pop('BB_ENGINE', None)
    done = subprocess.run([sys.executable, '-I', '-B', *map(str, command)], env=env, capture_output=True, text=True)
    return done.returncode, [line for line in (done.stdout + done.stderr).splitlines() if not line.startswith('[combat]')]


def results(database):
    db = sqlite3.connect(database)
    try:
        return [db.execute(query).fetchall() for query in RESULTS]
    finally:
        db.close()


def check(case, directory, library):
    """The failure of one case as text, or None."""
    name, engine, options = case
    out = directory / name
    status, lines = run([HERE / 'record_match.py', out, *options.split()])
    if status or not (out / 'journal.jsonl').is_file():
        return 'the recorder failed: ' + ' | '.join(lines[-3:])
    replay = [_engine.REPO / 'server' / 'battle_replay.py', out / 'journal.jsonl', '--database', out / 'start.sqlite3']
    status, lines = run([*replay, '--save-database', out / 'python.sqlite3'])
    if status or not lines[-1].startswith('IDENTICAL'):
        return 'the Python replay is different: ' + ' | '.join(lines[-4:])
    delivered = next(line for line in lines if line.startswith('delivered'))
    extra = ['--require-rust'] if engine == 'rust' else []
    status, lines = run([*replay, '--save-database', out / 'rust.sqlite3', *extra], BB_ENGINE='rust', BB_ENGINE_LIB=library)
    if status or not lines[-1].startswith('IDENTICAL'):
        return 'the replay with BB_ENGINE=rust is different: ' + ' | '.join(line[:300] for line in lines[-5:])
    if delivered not in lines:
        return ('the players get different bytes: ' + delivered + ' | '
                + next((line for line in lines if line.startswith('delivered')), 'no digest'))
    used = '1 room(s) on the Rust engine, 0 on the Python engine' if engine == 'rust' else \
        '0 room(s) on the Rust engine, 1 on the Python engine'
    if not any(used in line for line in lines):
        return f'the room did not use the {engine} engine: ' + ' | '.join(lines[:3])
    ours, theirs = results(out / 'rust.sqlite3'), results(out / 'python.sqlite3')
    for query, a, b in zip(RESULTS, ours, theirs):
        if a != b:
            return f'the database results are different: {query}'
    if not theirs[0] and 'fallback' not in name:
        return 'the match wrote no match history, so the case did not test the settlement'
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--keep', type=Path, help='keep the journals and the databases in this directory')
    parser.add_argument('--only', help='run only the case with this name')
    args = parser.parse_args()
    engine = _engine.load_engine()
    if 'arena' not in engine.PARTS:
        print('match: SKIPPED, this build has no arena')
        return
    cases = [case for case in CASES if args.only in (None, case[0])]
    with tempfile.TemporaryDirectory(prefix='bb-match-') as scratch:
        directory = args.keep or Path(scratch)
        directory.mkdir(parents=True, exist_ok=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=os.cpu_count() or 1) as pool:
            outcomes = list(pool.map(lambda case: check(case, directory, engine.__file__), cases))
    failures = [f'{case[0]}: {failure}' for case, failure in zip(cases, outcomes) if failure]
    _engine.report('match', len(cases), failures)


if __name__ == '__main__':
    main()
