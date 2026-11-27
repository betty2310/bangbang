"""Per-camp bot difficulty, frozen into the battle like bot_ai_camps.

The room owner picks a level for each camp. prepare_match (solo) and the
shared match builder copy it once into battle['bot_difficulty_camps'];
runtime and checkpoint restore only read that frozen map. An absent map
means 'normal', which keeps the historical stats, arithmetic and RNG draws.

Higher levels change two things only:
- base stats of roster bots (HP, attack, armor), applied once when the
  actor is built, so restore recomputes the same values;
- a few cheap AI constants: aim error, lead, reaction cadence and dodge
  width. Bots still act on old team-visible observations.
"""
from combat_math import D

NORMAL = 'normal'
HARD = 'hard'
NIGHTMARE = 'nightmare'
LEVELS = (NORMAL, HARD, NIGHTMARE)

_STATS = {
    HARD: {'iHp': D('1.3'), 'iAttack': D('1.2'), 'iEgAtk': D('1.2'),
           'iArmor': D('1.15'), 'iEgArmor': D('1.15')},
    NIGHTMARE: {'iHp': D('1.6'), 'iAttack': D('1.4'), 'iEgAtk': D('1.4'),
                'iArmor': D('1.3'), 'iEgArmor': D('1.3')},
}

# error: multiplier on the random aim error.
# lead: fraction of the predicted target motion the bot aims for.
# legacy_notice / elite_notice: (min, max) ms between decisions.
# dodge: miss distance (px) at which a visible bullet triggers a sidestep.
# risk: elite evade threshold; lower means it dodges earlier.
_AI = {
    NORMAL: dict(error=1.0, legacy_lead=(.5, .95), elite_lead=.5,
                 legacy_notice=(180, 350), elite_notice=(180, 220), dodge=68, risk=18),
    HARD: dict(error=.6, legacy_lead=(.7, 1.0), elite_lead=.7,
               legacy_notice=(180, 240), elite_notice=(180, 200), dodge=84, risk=12),
    NIGHTMARE: dict(error=.35, legacy_lead=(.8, 1.05), elite_lead=.85,
                    legacy_notice=(180, 210), elite_notice=(180, 190), dodge=96, risk=8),
}


def validate(value):
    if not isinstance(value, str) or value not in LEVELS:
        raise ValueError('Độ khó bot phải là Thường, Khó hoặc Ác mộng.')
    return value


def freeze(room, battle):
    """Copy the room's per-camp levels into a new battle, once."""
    camps = room.get('bot_difficulty_camps')
    if not camps or room.get('tank_test'):
        return
    if not isinstance(camps, dict) or set(map(str, camps)) - {'1', '2'}:
        raise ValueError('Invalid camp-difficulty map')
    frozen = {str(camp): validate(camps.get(str(camp), camps.get(camp, NORMAL))) for camp in (1, 2)}
    if any(level != NORMAL for level in frozen.values()):
        battle['bot_difficulty_camps'] = frozen


def _roster_bot(actor):
    info = actor.info
    return (not info.get('npc_template') and not info.get('human', actor.id == 1)
            and 2 <= actor.id <= 10 and info.get('object_id') == actor.id)


def level_for(arena, actor):
    if getattr(arena, 'tank_test', False):
        return NORMAL
    camps = ((getattr(arena, 'state', None) or {}).get('battle') or {}).get('bot_difficulty_camps')
    if not camps:
        return NORMAL
    # JSON world persistence stringifies numeric dictionary keys.
    return validate(camps.get(str(actor.camp), camps.get(actor.camp, NORMAL)))


def ai(arena, actor):
    # Robos, summons, NPCs and humans keep the historical constants.
    return _AI[level_for(arena, actor) if _roster_bot(actor) else NORMAL]


def apply_stats(actor):
    """Scale a roster bot's frozen base stats once, at actor construction."""
    if not _roster_bot(actor):
        return
    scale = _STATS.get(level_for(actor.arena, actor))
    if scale is None:
        return
    for field, factor in scale.items():
        if field in actor.stats:
            actor.stats[field] = str(int(D(actor.stats[field]) * factor))
