//! The bot kit of `server/bot_ai01.py`: Panda, Chopper, Teddy, Legolas and Thach Sanh.

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{perform, Brain, Observation};
use super::super::tanks::{chopper, legolas, panda, thachsanh, Flag, TankState};
use super::super::{round_point, Arena, Id, Ms, Out, CTX, R};
use super::{BotKit, Choice, Fight, DEFAULT};
use crate::tank_state;

pub(crate) static KIT: BotKit = BotKit {
    tanks: &[panda::TANK, chopper::TANK, super::super::tanks::teddy::TANK, legolas::TANK, thachsanh::TANK],
    observation: Some(observation),
    desired_range,
    holds_close,
    last_stand,
    support_choices,
    before_attack_check,
    structure_choices,
    choices,
    ..DEFAULT
};

/// The key `legolas_marks` of a row of `observe` for a Legolas bot.
#[derive(Clone, Debug)]
pub(crate) struct LegolasMarks {
    pub marks: i64,
}
tank_state!(LegolasMarks);

/// `seen[-1]['legolas_marks'] = actor._stage(target, now)` of `observe`.
fn observation(arena: &Arena, i: usize, target: usize, now: Ms) -> R<Box<dyn TankState>> {
    let marks = if arena.actors[i].info.tank_id == legolas::TANK { legolas::stage(arena, i, target, now) } else { 0 };
    Ok(Box::new(LegolasMarks { marks }))
}

/// `target.get('legolas_marks', 0)`.
fn marks(row: &Observation) -> i64 {
    row.kit
        .as_ref()
        .and_then(|kit| kit.as_any().downcast_ref::<LegolasMarks>())
        .map_or(0, |kit| kit.marks)
}

/// `LAST_STAND`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        10000003 => &[1, 2],
        10000029 => &[1, 2, 10],
        10000032 => &[1, 2],
        10000041 => &[2, 10],
        10000063 => &[2, 10],
        _ => &[],
    }
}

/// `ratio(actor)`.
pub(super) fn ratio(arena: &Arena, i: usize) -> R<f64> {
    let actor = &arena.actors[i];
    Ok(actor.hp.div(&actor.max_hp, &CTX)?.to_f64())
}

/// `desired_range(actor)`.
fn desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    let distance = match arena.actors[i].info.tank_id {
        10000003 => 140,
        10000029 => 340,
        _ => 420,
    };
    Ok(distance.min(arena.actors[i].stat_int("nFireRange")? - 36) as f64)
}

/// `decide` has no exception for this kit (bots.rs checks the Panda itself).
fn holds_close(_: &Arena, _: usize, _: f64) -> bool {
    false
}

/// `aim_in_range(actor, dest, radius, now)`.
pub(super) fn aim_in_range(arena: &Arena, i: usize, dest: Point, radius: f64, now: Ms) -> Point {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, dest);
    let fraction = (radius - 8.0) / if distance > 1.0 { distance } else { 1.0 };
    round_point(point_at(pos, dest, if fraction < 1.0 { fraction } else { 1.0 }))
}

/// `dash_point(actor, direction, length, now)`: the landing point of a dash, when it
/// moves the tank at least 96 px.
fn dash_point(arena: &Arena, i: usize, direction: Point, length: f64, now: Ms) -> R<Option<Point>> {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, direction);
    if distance < 1.0 {
        return Ok(None);
    }
    let end = arena.move_destination(i, pos, point_at(pos, direction, length / distance))?;
    Ok((dist(pos, end) >= 96.0).then_some(end))
}

/// `support_choices(actor, allies, seen, now)`.
fn support_choices(
    arena: &mut Arena,
    i: usize,
    allies: &[usize],
    seen: &[&Observation],
    now: Ms,
    _: Option<&mut Brain>,
    _: bool,
) -> R<Vec<Choice>> {
    let actor = &arena.actors[i];
    let (tank, id) = (actor.info.tank_id, actor.id);
    let pos = arena.position_at(i, now);
    if !KIT.tanks.contains(&tank) || !actor.alive() {
        return Ok(Vec::new());
    }
    if (actor.rules.flag)(arena, i, Flag::Ready) || (actor.rules.flag)(arena, i, Flag::Roll) {
        return Ok(Vec::new());
    }
    let control = arena.blocked(i, true, now)? || arena.blocked(i, false, now)?;
    match tank {
        10000003 => {
            let threatened = seen.iter().any(|s| dist(pos, s.pos) <= 192.0);
            if control || (threatened && ratio(arena, i)? < 0.8) {
                return Ok(vec![(1, pos, id)]);
            }
        }
        10000029 => {
            let mut in_range = Vec::new();
            for &a in allies {
                if dist(pos, arena.position_at(a, now)) <= 480.0 && !arena.is_untargetable(a)? {
                    in_range.push(a);
                }
            }
            let mut wounded = Vec::new();
            for a in in_range {
                if ratio(arena, a)? < 0.78 {
                    wounded.push(a);
                }
            }
            let group: Vec<usize> =
                wounded.iter().copied().filter(|&a| dist(pos, arena.position_at(a, now)) <= 300.0).collect();
            let mut result = Vec::new();
            let mut low = false;
            for &a in &group {
                low = low || ratio(arena, a)? < 0.4;
            }
            if chopper::state(arena, i)?.aura.is_none() && (group.len() >= 2 || low) {
                result.push((2, pos, id));
            }
            // `min(wounded, key=lambda a: (ratio(a), -float(a.max_hp - a.hp), a.id))`.
            let mut best: Option<((f64, f64, Id), usize)> = None;
            for &a in &wounded {
                let actor = &arena.actors[a];
                let key = (ratio(arena, a)?, -actor.max_hp.sub(&actor.hp, &CTX)?.to_f64(), actor.id);
                if best.as_ref().is_none_or(|(least, _)| key.partial_cmp(least) == Some(std::cmp::Ordering::Less)) {
                    best = Some((key, a));
                }
            }
            if let Some((_, target)) = best {
                result.push((1, arena.position_at(target, now), arena.actors[target].id));
            }
            return Ok(result);
        }
        10000032 => {
            // The E heals the tank and the two nearest allies at any range.
            let camp = arena.actors[i].camp;
            let mut recipients: Vec<(f64, Id, usize)> = (0..arena.actors.len())
                .filter(|&a| {
                    let other = &arena.actors[a];
                    other.id != id && other.camp == camp && other.alive() && !other.info.map_object
                })
                .map(|a| (dist(pos, arena.position_at(a, now)), arena.actors[a].id, a))
                .collect();
            recipients.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            let mut hurt = false;
            for a in std::iter::once(i).chain(recipients.iter().take(2).map(|item| item.2)) {
                if ratio(arena, a)? <= 0.78 {
                    hurt = true;
                    break;
                }
            }
            if control || hurt {
                return Ok(vec![(1, pos, id)]);
            }
        }
        10000063 => {
            if ratio(arena, i)? < 0.55 && !arena.has(i, 338_302, now) {
                return Ok(vec![(2, pos, id)]);
            }
        }
        _ => {}
    }
    Ok(Vec::new())
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`; `seen` is `nearby`.
fn choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let (distance, ident, dest) = (dist(pos, target.pos), target.id, fight.dest);
    let (retreat, blocked) = (fight.retreat, fight.blocked);
    let cluster = fight.nearby.iter().filter(|s| dist(target.pos, s.pos) <= 180.0).count();
    let mut result = Vec::new();
    match tank {
        10000003 => {
            if distance <= 192.0 {
                result.push((1, pos, id));
            }
            if !retreat && !blocked && distance <= 336.0 {
                result.push((2, dest, ident));
            }
            let direction = if retreat && distance < 300.0 {
                Some(point_at(pos, target.pos, -1.0))
            } else if !retreat && 210.0 < distance && distance < 450.0 && panda::state(arena, i)?.aura.is_none() {
                Some(dest)
            } else {
                None
            };
            if let Some(direction) = direction {
                if let Some(end) = dash_point(arena, i, direction, 336.0, now)? {
                    result.push((10, end, ident));
                }
            }
        }
        10000029 => {
            // The push is for a threat near the tank or for a group.
            if !blocked && distance <= 550.0 && (distance < 300.0 || retreat || cluster >= 2) {
                result.push((10, dest, ident));
            }
        }
        10000032 => {
            if distance <= 528.0 && (cluster >= 2 || target.hp < 0.65 || retreat || distance < 360.0) {
                result.push((2, aim_in_range(arena, i, dest, 528.0, now), ident));
            }
        }
        10000041 => {
            let marks = marks(target);
            // The fields and the marks of the observation are public effects.
            let state = legolas::state(arena, i)?;
            let rooted = state.fields.values().any(|field| {
                matches!(field.kind, legolas::FieldKind::RootStart | legolas::FieldKind::RootTick)
                    && dist(field.pos, target.pos) <= 144.0
            });
            let e_count = state.e_count;
            if distance <= 600.0 && (retreat || distance < 280.0 || marks >= 2 || cluster >= 2) {
                result.push((2, dest, ident));
            }
            if distance <= 600.0 && (rooted || marks >= 2 || cluster >= 2) {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if distance <= 600.0 && (marks != 0 || e_count == 3 || target.hp < 0.4 || retreat) {
                result.push((1, dest, ident));
            }
        }
        10000063 => {
            let rolling = thachsanh::state(arena, i)?.roll.is_some();
            if (retreat || distance < 250.0 || arena.blocked(i, true, now)?) && !rolling {
                let direction = point_at(pos, target.pos, -1.0);
                if let Some(end) = dash_point(arena, i, direction, 264.0, now)? {
                    if dist(end, target.pos) > distance + 48.0 {
                        result.push((10, end, ident));
                    }
                }
            }
            let range = arena.actors[i].stat_int("nFireRange")? as f64;
            if !blocked && distance <= range && !arena.has(i, 338_302, now) && (!retreat || ratio(arena, i)? < 0.75) {
                result.push((2, pos, id));
            }
            if !blocked && distance <= 600.0 {
                result.push((1, dest, ident));
            }
        }
        _ => {}
    }
    Ok(result)
}

/// Thach Sanh can use its R under attack control: the R of `choices`, before the check.
fn before_attack_check(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Out>> {
    if arena.actors[i].info.tank_id != thachsanh::TANK || !arena.blocked(i, false, fight.now)? {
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

/// Thach Sanh uses slot 2 on an obstacle in line before the basic attack.
fn structure_choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    if arena.actors[i].info.tank_id == thachsanh::TANK && !arena.has(i, 338_302, now) {
        let (pos, id) = (arena.position_at(i, now), arena.actors[i].id);
        return Ok(vec![(2, pos, id)]);
    }
    Ok(Vec::new())
}
