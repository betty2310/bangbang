//! The bot kit of `server/bot_ai03.py`: Thor, Thanh Giong, Pikachu, Scorpion and Star-Lord.
//!
//! The kit has no `support_choices`: `bot_ai.support` calls `bot_ai01.support_choices`,
//! which gives nothing for these tanks. `structure_range` is not in the kit
//! (`bot_ai.structure_range` does not list `bot_ai03`).

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{Brain, Observation};
use super::super::tanks::{giong, pikachu, scorpion, starlord, thor, TankState};
use super::super::{Arena, Id, Ms, CTX, R};
use super::ai01::{aim_in_range, ratio};
use super::{BotKit, Choice, Fight, DEFAULT};
use crate::tank_state;

pub(crate) static KIT: BotKit = BotKit {
    tanks: &[thor::TANK, pikachu::TANK, giong::TANK, scorpion::TANK, starlord::TANK],
    observation: Some(observation),
    desired_range,
    holds_close,
    basic_range,
    last_stand,
    structure_choices,
    choices,
    ..DEFAULT
};

/// The keys `ai03_marks` and `ai03_controlled` of a row of `observe`.
#[derive(Clone, Debug)]
pub(crate) struct Ai03Row {
    pub marks: i64,
    pub controlled: bool,
}
tank_state!(Ai03Row);

/// `observation(actor, target, now)`.
fn observation(arena: &Arena, i: usize, target: usize, now: Ms) -> R<Box<dyn TankState>> {
    let marks = match arena.actors[i].info.tank_id {
        thor::TANK => {
            if arena.has(target, 313_132, now) {
                2
            } else {
                i64::from(arena.has(target, 313_131, now))
            }
        }
        pikachu::TANK => pikachu::MARKS
            .iter()
            .enumerate()
            .filter(|(_, template)| arena.has(target, **template, now))
            .map(|(index, _)| index as i64 + 1)
            .max()
            .unwrap_or(0),
        scorpion::TANK => scorpion::observed_stacks(arena, i, target, now)?,
        starlord::TANK => starlord::observed_stacks(arena, i, target, now)?,
        _ => 0,
    };
    let controlled = arena.buff_types(target, now)?.iter().any(|kind| matches!(kind, 30 | 35 | 36 | 62));
    Ok(Box::new(Ai03Row { marks, controlled }))
}

/// `target.get('ai03_marks', 0)` and `target.get('ai03_controlled', False)`.
fn row(row: &Observation) -> (i64, bool) {
    row.kit
        .as_ref()
        .and_then(|kit| kit.as_any().downcast_ref::<Ai03Row>())
        .map_or((0, false), |kit| (kit.marks, kit.controlled))
}

/// `LAST_STAND`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        10000039 => &[1, 10],
        10000047 => &[2, 10],
        10000043 => &[1, 2],
        10000069 => &[2, 10],
        10000089 => &[2, 10],
        _ => &[],
    }
}

/// `basic_range(actor, now)`: the empowered shots of Thanh Giong reach farther.
fn basic_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    let reach = arena.actors[i].stat_int("nFireRange")? as f64;
    if arena.actors[i].info.tank_id == giong::TANK
        && giong::state(arena, i)?.enhanced_count != 0
        && arena.has(i, 317_402, now)
    {
        return Ok(reach * 1.25);
    }
    Ok(reach)
}

/// `desired_range(actor)`.
fn desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    match arena.actors[i].info.tank_id {
        pikachu::TANK => {
            let state = pikachu::state(arena, i)?;
            if state.discharge.is_some() || state.contact.is_some() {
                return Ok(175.0);
            }
        }
        starlord::TANK => {
            if starlord::state(arena, i)?.sweep.is_some() {
                return Ok(210.0);
            }
        }
        _ => {}
    }
    Ok(410.min(arena.actors[i].stat_int("nFireRange")? - 36) as f64)
}

/// `decide` does not step back when `tank in bot_ai03.TANKS and desired < 240`.
fn holds_close(_: &Arena, _: usize, desired: f64) -> bool {
    desired < 240.0
}

/// `jump_point(actor, dest, target, seen, retreat, now)`: the end of a full dash, when
/// it brings the tank near the target with enough friends (or away from it).
fn jump_point(arena: &Arena, i: usize, fight: &Fight) -> R<Option<Point>> {
    let now = fight.now;
    let target = fight.target;
    let pos = arena.position_at(i, now);
    let distance = dist(pos, target.pos);
    let pika = arena.actors[i].info.tank_id == pikachu::TANK;
    let direction = if fight.retreat { point_at(pos, target.pos, -1.0) } else { fight.dest };
    let direction = arena.map.clamp_tank_position(direction);
    let reach = dist(pos, direction);
    let length = if pika { 360.0 } else if 408.0 <= reach { 408.0 } else { reach };
    if reach < 1.0 {
        return Ok(None);
    }
    let end = arena.move_destination(i, pos, point_at(pos, direction, length / reach))?;
    if dist(pos, end) < 96.0 || !arena.map.inside(end) {
        return Ok(None);
    }
    let after = dist(end, target.pos);
    let point = if pika { direction } else { end };
    if fight.retreat {
        return Ok((after > distance + 72.0).then_some(point));
    }
    if after >= distance - 72.0 || after > 220.0 {
        return Ok(None);
    }
    let camp = arena.actors[i].camp;
    let friends = (0..arena.actors.len())
        .filter(|&a| {
            let actor = &arena.actors[a];
            actor.alive() && actor.camp == camp && !actor.is_npc() && dist(end, arena.position_at(a, now)) < 480.0
        })
        .count();
    let threats = fight.nearby.iter().filter(|s| s.barrier.is_none() && dist(end, s.pos) < 360.0).count();
    Ok((ratio(arena, i)? > 0.55 && threats <= friends + 1).then_some(point))
}

/// `structure_choices(actor, dest, now)`: empower the basic attack on an obstacle.
fn structure_choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    match arena.actors[i].info.tank_id {
        giong::TANK if !arena.has(i, 317_402, now) => Ok(vec![(10, fight.dest, 0)]),
        scorpion::TANK if !arena.has(i, 343_201, now) => {
            Ok(vec![(1, arena.position_at(i, now), arena.actors[i].id)])
        }
        _ => Ok(Vec::new()),
    }
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`; `seen` is `nearby`.
fn choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let (tank, id): (i64, Id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let (ident, dest, retreat, blocked) = (target.id, fight.dest, fight.retreat, fight.blocked);
    let distance = dist(pos, target.pos);
    let (marks, controlled) = row(target);
    let cluster = fight.nearby.iter().filter(|s| s.barrier.is_none() && dist(target.pos, s.pos) <= 180.0).count();
    let mut result = Vec::new();
    match tank {
        thor::TANK => {
            if distance <= 600.0 && (marks == 2 || retreat || cluster >= 2 || distance < 320.0) {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            let no_fields = thor::state(arena, i)?.fields.is_empty();
            if distance <= 700.0 && no_fields && (cluster >= 2 || controlled || target.hp < 0.55) {
                result.push((2, aim_in_range(arena, i, dest, 720.0, now), ident));
            }
            if distance <= 600.0 {
                result.push((1, dest, ident));
            }
        }
        pikachu::TANK => {
            let (discharge, contact, r_count) = {
                let state = pikachu::state(arena, i)?;
                (state.discharge.is_some(), state.contact.is_some(), state.r_count)
            };
            if distance <= 230.0 && !discharge {
                result.push((2, pos, id));
            }
            if (retreat && distance < 300.0) || (!retreat && 270.0 < distance && distance < 540.0 && !contact) {
                if let Some(end) = jump_point(arena, i, fight)? {
                    result.push((1, end, ident));
                }
            }
            if distance <= 600.0 && (marks >= 3 || r_count == 2 || retreat || cluster >= 2) {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
        }
        giong::TANK => {
            // No hard-CC exception: the native cast guard decides if R can cleanse.
            if distance <= basic_range(arena, i, now)? && !blocked && !arena.has(i, 317_402, now) {
                result.push((10, aim_in_range(arena, i, dest, 552.0, now), ident));
            }
            if distance <= 480.0 {
                result.push((1, aim_in_range(arena, i, dest, 480.0, now), ident));
            }
            if distance <= 940.0 && !retreat && (target.hp < 0.55 || cluster >= 2 || controlled) {
                result.push((2, dest, ident));
            }
        }
        scorpion::TANK => {
            let marked = fight.nearby.iter().filter(|s| row(s).0 >= 4 && dist(pos, s.pos) <= 600.0).count();
            let low = {
                let actor = &arena.actors[i];
                actor.hp.div(&actor.max_hp, &CTX)?.to_f64() < 0.55
            };
            if distance <= 600.0
                && (marks >= 7
                    || marked >= 2
                    || (marks >= 4 && target.hp < 0.55)
                    || (distance < 360.0 && (retreat || low)))
            {
                result.push((2, pos, ident));
            }
            if distance <= 480.0 && scorpion::state(arena, i)?.spray.is_none() {
                result.push((10, aim_in_range(arena, i, dest, 480.0, now), ident));
            }
            if distance <= basic_range(arena, i, now)? && !arena.has(i, 343_201, now) {
                result.push((1, pos, id));
            }
        }
        starlord::TANK => {
            if distance <= 270.0 && (!retreat || ratio(arena, i)? < 0.5) {
                result.push((2, pos, id));
            }
            if (retreat && distance < 300.0) || (!retreat && 300.0 < distance && distance < 600.0) {
                if let Some(end) = jump_point(arena, i, fight)? {
                    result.push((10, end, ident));
                }
            }
            if distance <= 600.0 && !blocked {
                result.push((1, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
        }
        _ => {}
    }
    Ok(result)
}
