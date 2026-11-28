//! The bot rules of Hulk, Wukong, Luffy, Edwina and Ox King (`server/bot_ai04.py`).

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{perform, Brain, Observation};
use super::super::tanks::common::aimed;
use super::super::tanks::{edwina, hulk, luffy, ox, wukong};
use super::super::{round_point, Arena, Id, Ms, Out, CTX, R};
use super::{continue_channel, BotKit, Choice, Fight, DEFAULT};

const HULK: i64 = hulk::TANK;
const WUKONG: i64 = wukong::TANK;
const LUFFY: i64 = luffy::TANK;
const EDWINA: i64 = edwina::TANK;
const OX: i64 = ox::TANK;

/// `TANKS`.
const TANKS: [i64; 5] = [HULK, WUKONG, LUFFY, EDWINA, OX];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    desired_range,
    holds_close,
    basic_range,
    structure_range: Some(basic_range),
    last_stand,
    support_choices,
    channel: continue_channel,
    before_attack_check,
    choices,
    ..DEFAULT
};

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        HULK | WUKONG | EDWINA | OX => &[2, 10],
        LUFFY => &[1, 2],
        _ => &[],
    }
}

/// `tank in bot_ai04.TANKS and desired < 200` of `decide`.
fn holds_close(_: &Arena, _: usize, desired: f64) -> bool {
    desired < 200.0
}

/// `bot_ai01.ratio(actor)`.
fn ratio(arena: &Arena, j: usize) -> R<f64> {
    let actor = &arena.actors[j];
    Ok(actor.hp.div(&actor.max_hp, &CTX)?.to_f64())
}

/// `bot_ai01.aim_in_range(actor, dest, radius, now)`.
fn aim_in_range(arena: &Arena, i: usize, dest: Point, radius: f64, now: Ms) -> Point {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, dest);
    let fraction = (radius - 8.0) / if distance > 1.0 { distance } else { 1.0 };
    round_point(point_at(pos, dest, if fraction < 1.0 { fraction } else { 1.0 }))
}

/// `basic_range(actor, now)`: the sweep of an empowered Wukong reaches 192 px.
fn basic_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    if arena.actors[i].info.tank_id == WUKONG && arena.has(i, 310_111, now) {
        return Ok(192.0);
    }
    Ok(arena.actors[i].stat_int("nFireRange")? as f64)
}

/// `desired_range(actor, now)`.
fn desired_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        HULK => 140.0,
        WUKONG => 135.0,
        LUFFY => 250.0,
        OX => 180.0,
        _ => {
            let actor = &arena.actors[i];
            let close = edwina::channel(arena, i)?
                || (actor.ext.mp >= 30 && ratio(arena, i)? > 0.4 && actor.cooldown(1).unwrap_or(0) <= now);
            if close {
                90.0
            } else {
                340.0
            }
        }
    })
}

/// `near(pos, seen, radius)`: the rows in the radius that are not obstacles.
pub(super) fn near(pos: Point, seen: &[&Observation], radius: f64) -> usize {
    seen.iter().filter(|s| s.barrier.is_none() && dist(pos, s.pos) <= radius).count()
}

/// `mobility_goal_ok(brain, pos, endpoint)`.
pub(super) fn mobility_goal_ok(brain: &Brain, pos: Point, endpoint: Point) -> bool {
    if !matches!(
        brain.objective,
        Some("flag_hold" | "bomb_escort" | "bomb_intercept" | "survive" | "base_defend")
    ) {
        return true;
    }
    let goal = brain.goal.unwrap_or(pos);
    let distance = dist(pos, goal);
    dist(endpoint, goal) <= if distance > 144.0 { distance } else { 144.0 }
}

/// `mobility(actor, brain, target, seen, dest, retreat, now, length, fixed=, blink=)`:
/// the aim of a dash, from its real endpoint. Hidden enemies do not rank it.
#[allow(clippy::too_many_arguments)]
pub(super) fn mobility(
    arena: &Arena,
    i: usize,
    brain: &Brain,
    fight: &Fight,
    retreat: bool,
    length: f64,
    fixed: bool,
    blink: bool,
) -> R<Option<Point>> {
    let now = fight.now;
    let target = fight.target;
    let pos = arena.position_at(i, now);
    let distance = dist(pos, target.pos);
    let direction = if retreat { point_at(pos, target.pos, -1.0) } else { fight.dest };
    let direction = arena.map.clamp_tank_position(direction);
    if dist(pos, direction) < 1.0 {
        return Ok(None);
    }
    let requested = aimed(pos, direction, length, fixed);
    let endpoint = if blink {
        arena.blink_destination(i, pos, requested)
    } else {
        arena.move_destination(i, pos, requested)?
    };
    if dist(pos, endpoint) < 72.0 || !mobility_goal_ok(brain, pos, endpoint) {
        return Ok(None);
    }
    let after = dist(endpoint, target.pos);
    if retreat {
        if after < distance + 72.0 {
            return Ok(None);
        }
    } else {
        if after > 200.0 || after > distance - 60.0 {
            return Ok(None);
        }
        let camp = arena.actors[i].camp;
        let friends = (0..arena.actors.len())
            .filter(|&a| {
                let actor = &arena.actors[a];
                actor.alive() && actor.camp == camp && !actor.is_npc() && dist(endpoint, arena.position_at(a, now)) <= 480.0
            })
            .count();
        if ratio(arena, i)? < 0.45 || near(endpoint, fight.nearby, 360.0) > friends + 1 {
            return Ok(None);
        }
    }
    // Fixed dashes must retain the input direction; a clipped endpoint would
    // otherwise be extended to full length a second time in native cast.
    Ok(Some(if fixed { direction } else { round_point(requested) }))
}

/// `support_choices(actor, allies, seen, now)`.
fn support_choices(
    arena: &mut Arena,
    i: usize,
    _allies: &[usize],
    seen: &[&Observation],
    now: Ms,
    _: Option<&mut Brain>,
    _: bool,
) -> R<Vec<Choice>> {
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    if tank == HULK && !arena.has(i, 308_601, now) {
        let ratio = ratio(arena, i)?;
        if ratio < 0.45 || (ratio < 0.8 && near(pos, seen, 300.0) != 0) {
            return Ok(vec![(2, pos, id)]);
        }
    }
    if tank == EDWINA {
        // The rows of structures (`structure`) are on the base maps only.
        let mp = arena.actors[i].ext.mp;
        if edwina::channel(arena, i)? {
            if mp < 20 || near(pos, seen, 200.0) == 0 {
                return Ok(vec![(1, pos, id)]);
            }
        } else if mp >= 30 && near(pos, seen, 140.0) != 0 {
            return Ok(vec![(1, pos, id)]);
        }
    }
    Ok(Vec::new())
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`; `seen` is `nearby`.
fn choices(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let (distance, ident, dest) = (dist(pos, target.pos), target.id, fight.dest);
    let (retreat, blocked) = (fight.retreat, fight.blocked);
    let cluster = near(target.pos, fight.nearby, 180.0);
    let mut result: Vec<(u8, Point, Id)> = Vec::new();
    match tank {
        HULK => {
            if distance <= 190.0 {
                result.push((10, pos, id));
            }
            if (retreat && distance < 320.0) || (!retreat && 220.0 < distance && distance < 550.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 408.0, false, false)? {
                    result.push((1, point, ident));
                }
            }
        }
        WUKONG => {
            // Let E carry the bot into reach before a new cast cuts it short.
            if arena.has(i, 310_211, now) && distance > 192.0 {
                return Ok(Vec::new());
            }
            if !retreat && !blocked && distance <= 185.0 && arena.has(i, 310_111, now) {
                result.push((0, dest, ident));
            }
            if distance <= 210.0 {
                result.push((10, pos, id));
            }
            if (retreat && distance < 320.0) || (!retreat && 220.0 < distance && distance < 560.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 384.0, true, false)? {
                    result.push((1, point, ident));
                }
            }
            if retreat && distance < 260.0 {
                if let Some(point) = mobility(arena, i, brain, fight, true, 264.0, false, true)? {
                    result.push((2, point, ident));
                }
            } else if !retreat && distance <= 430.0 && (cluster >= 2 || target.hp < 0.55 || distance < 200.0) {
                let point = aim_in_range(arena, i, dest, 264.0, now);
                let endpoint = arena.blink_destination(i, pos, point);
                if dist(endpoint, target.pos) <= 185.0 && mobility_goal_ok(brain, pos, endpoint) {
                    result.push((2, point, ident));
                }
            }
        }
        LUFFY => {
            if distance <= 335.0 && (!retreat || arena.has(i, 320_101, now)) {
                result.push((2, aim_in_range(arena, i, dest, 360.0, now), ident));
            }
            if distance <= 350.0 {
                result.push((1, aim_in_range(arena, i, dest, 360.0, now), ident));
            }
        }
        EDWINA => {
            if arena.actors[i].forced_until > now {
                return Ok(Vec::new());
            }
            let ratio = ratio(arena, i)?;
            let mp = arena.actors[i].ext.mp;
            let escape = retreat || (distance < 300.0 && (ratio < 0.45 || arena.blocked(i, false, now)?));
            if (escape && distance < 360.0) || (!escape && 200.0 < distance && distance < 520.0) {
                if let Some(point) = mobility(arena, i, brain, fight, escape, 336.0, true, false)? {
                    result.push((10, point, ident));
                }
            } else if distance < 240.0 && (ratio < 0.65 || mp < 40) {
                if let Some(point) = mobility(arena, i, brain, fight, true, 336.0, true, false)? {
                    result.push((10, point, ident));
                }
            }
            if distance <= 590.0 && (cluster >= 2 || target.hp < 0.65 || ratio < 0.65 || mp < 40) {
                result.push((2, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
        }
        OX => {
            if distance <= 235.0 {
                result.push((10, pos, id));
            }
            if (retreat && distance < 320.0) || (!retreat && 210.0 < distance && distance < 520.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 408.0, false, false)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 680.0 && (cluster >= 2 || target.hp < 0.6 || retreat || distance < 300.0) {
                result.push((2, aim_in_range(arena, i, dest, 720.0, now), ident));
            }
        }
        _ => {}
    }
    Ok(result)
}

/// Edwina's native R remains usable during attack CC, including with E on.
fn before_attack_check(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Out>> {
    if arena.actors[i].info.tank_id != EDWINA || !arena.blocked(i, false, fight.now)? {
        return Ok(Vec::new());
    }
    for (slot, point, ident) in choices(arena, i, brain, fight)? {
        if slot != 10 {
            continue;
        }
        let packets = perform(arena, i, slot, point, ident, fight.now)?;
        if !packets.is_empty() {
            return Ok(packets);
        }
    }
    Ok(Vec::new())
}
