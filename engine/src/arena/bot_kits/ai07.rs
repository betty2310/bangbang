//! The bot rules of Fire God, Chu Du, Medusa, Gilgamesh and Si Ma Y
//! (`server/bot_ai07.py`).
//!
//! Kit 07 is in the list of the kits that continue the combat during a channel, in the
//! exceptions of `decide` to the step back (`desired <= 200`), and in the
//! `basic_range` and `structure_range` chains. Si Ma Y is not in `tanks::ALL` yet (it
//! needs the borrowed E of the last batch): its choices with the ground orbs
//! (`ground_orbs`, `push_aim`, `orb_count`) are not here, so its `choices` are empty.

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{Brain, Observation};
use super::super::tanks::{chudu, firegod, gilgamesh, medusa};
use super::super::{round_float, Arena, Id, Ms, R};
use super::ai01::aim_in_range;
use super::ai04::{mobility, mobility_goal_ok, near};
use super::ai05::incoming;
use super::{continue_channel, fire_range, BotKit, Choice, Fight, DEFAULT};

const FIRE: i64 = firegod::TANK;
const CHU: i64 = chudu::TANK;
const MEDUSA: i64 = medusa::TANK;
const GIL: i64 = gilgamesh::TANK;
/// Si Ma Y.
const SIMA: i64 = 10_000_098;

/// `TANKS`.
const TANKS: [i64; 5] = [FIRE, CHU, MEDUSA, GIL, SIMA];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    desired_range,
    holds_close,
    basic_range,
    structure_range: Some(basic_range),
    last_stand,
    recast,
    support_choices,
    steer,
    channel: continue_channel,
    choices,
    ..DEFAULT
};

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        FIRE => &[2, 10],
        CHU => &[2, 1],
        MEDUSA | SIMA => &[10, 2],
        GIL => &[10, 1],
        _ => &[],
    }
}

/// `basic_range(actor, now)`: the melee stage of the Fire God R.
fn basic_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    if arena.actors[i].info.tank_id == FIRE {
        if let Some(stage) = firegod::melee(arena, i, now) {
            return Ok(if stage == 2 { 216.0 } else { 192.0 });
        }
    }
    fire_range(arena, i, now)
}

/// `desired_range(actor, now)`.
fn desired_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        FIRE => {
            if firegod::melee(arena, i, now).is_some() || arena.has(i, 380_301, now) {
                160.0
            } else {
                330.0
            }
        }
        CHU => 420.0,
        MEDUSA => 380.0,
        GIL => 500.0,
        _ => 340.0,
    })
}

/// The exception of `decide` to the step back: `desired <= 200`.
fn holds_close(_: &Arena, _: usize, desired: f64) -> bool {
    desired <= 200.0
}

/// `recast(actor, slot, now)`: the R of Chu Du ends its channel.
fn recast(arena: &Arena, i: usize, slot: u8, _: Ms) -> R<bool> {
    Ok(arena.actors[i].info.tank_id == CHU && slot == 10 && chudu::channel(arena, i)?)
}

/// `steer(actor, brain, dest, retreat, now)`.
fn steer(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<()> {
    let tank = arena.actors[i].info.tank_id;
    let now = fight.now;
    let pos = arena.position_at(i, now);
    if tank == CHU || tank == MEDUSA {
        let channel = if tank == CHU { chudu::channel(arena, i)? } else { medusa::channel(arena, i)? };
        if channel {
            // Same aim operation as native C514.
            (arena.actors[i].rules.channel_dest)(arena, i, fight.dest)?;
        }
    }
    if tank != GIL || fight.retreat {
        return Ok(());
    }
    let Some((dx, dy)) = gilgamesh::sweep_direction(arena, i)? else {
        return Ok(());
    };
    let dest = fight.dest;
    // Move perpendicular to the FIXED volley; never rotate its cast direction.
    let lateral = (dest.0 - pos.0) * (-dy) + (dest.1 - pos.1) * dx;
    let step = if lateral < 96.0 { lateral } else { 96.0 };
    let step = if -96.0 > step { -96.0 } else { step };
    let point = (round_float(pos.0 - dy * step) as f64, round_float(pos.1 + dx * step) as f64);
    if mobility_goal_ok(brain, pos, point) && arena.map.walk_end(pos, point, &arena.water_rects(now)) == point {
        brain.goal = Some(point);
    }
    Ok(())
}

/// `support_choices(actor, allies, seen, now, brain, recovering)`.
fn support_choices(
    arena: &mut Arena,
    i: usize,
    _allies: &[usize],
    seen: &[&Observation],
    now: Ms,
    brain: Option<&mut Brain>,
    recovering: bool,
) -> R<Vec<Choice>> {
    let pos = arena.position_at(i, now);
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let incoming = |arena: &Arena| brain.as_ref().is_some_and(|brain| incoming(arena, i, brain, now));
    if tank == CHU {
        if chudu::channel(arena, i)? && !arena.skill_sealed(i, 10, now)? {
            if recovering || near(pos, seen, 480.0) == 0 || arena.actors[i].ext.mp < 20 {
                return Ok(vec![(10, pos, id)]);
            }
        }
        // Shared sightings can justify the native global spell; no live enemy scan.
        let combat: Vec<&&Observation> = seen.iter().filter(|s| s.barrier.is_none()).collect();
        if combat.len() >= 2 || combat.iter().any(|s| s.hp < 0.4) {
            return Ok(vec![(2, pos, id)]);
        }
    }
    if tank == GIL && !arena.has(i, 362_401, now) && ((near(pos, seen, 650.0) > 0 && !recovering) || incoming(arena)) {
        return Ok(vec![(10, pos, id)]);
    }
    if tank == FIRE && !arena.has(i, 380_401, now) && incoming(arena) {
        return Ok(vec![(10, pos, id)]);
    }
    Ok(Vec::new())
}

/// `safe_chu_e(actor, brain, seen, point, now)`: the push back of the E does not land
/// the tank nearer to more enemies.
fn safe_chu_e(arena: &Arena, i: usize, brain: &Brain, seen: &[&Observation], point: Point, now: Ms) -> R<bool> {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, point);
    if !(0.0 < distance && distance <= 168.0) || arena.cc_immune(i, now, false)? {
        return Ok(true);
    }
    let endpoint = arena.move_destination(i, pos, point_at(point, pos, 1.0 + 240.0 / distance))?;
    Ok(mobility_goal_ok(brain, pos, endpoint) && near(endpoint, seen, 216.0) <= near(pos, seen, 216.0))
}

/// `choices(actor, brain, target, nearby, dest, retreat, blocked, now)`.
fn choices(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let ident: Id = target.id;
    let (dest, retreat, seen) = (fight.dest, fight.retreat, fight.nearby);
    let distance = dist(pos, target.pos);
    let cluster = near(target.pos, seen, 180.0);
    let mut result = Vec::new();
    match tank {
        FIRE => {
            if firegod::melee(arena, i, now).is_some() && distance <= basic_range(arena, i, now)? {
                result.push((0, dest, ident));
            }
            if (retreat && distance < 360.0) || (!retreat && 220.0 < distance && distance < 600.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 480.0, false, false)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 250.0 && !arena.has(i, 380_401, now) {
                result.push((10, dest, ident));
            }
            if distance <= 240.0 && (!retreat || distance < 160.0) {
                result.push((2, dest, ident));
            }
        }
        CHU => {
            if distance <= 600.0 {
                let point = aim_in_range(arena, i, dest, 480.0, now);
                if safe_chu_e(arena, i, brain, seen, point, now)? {
                    result.push((1, point, ident));
                }
            }
            if !chudu::channel(arena, i)? && !retreat && distance <= 450.0 && arena.actors[i].ext.mp >= 30 {
                result.push((10, dest, ident));
            }
        }
        MEDUSA => {
            if distance <= 600.0 {
                result.push((1, dest, ident));
            }
            if distance <= 460.0 {
                result.push((10, dest, ident));
            }
            if !medusa::channel(arena, i)?
                && distance <= 570.0
                && arena.actors[i].ext.mp >= 50
                && (cluster >= 2 || distance <= 420.0)
            {
                result.push((2, dest, ident));
            }
        }
        GIL => {
            if distance <= 600.0 {
                result.push((1, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if !retreat
                && gilgamesh::sweep_direction(arena, i)?.is_none()
                && distance <= 800.0
                && (cluster >= 2 || distance <= 600.0)
            {
                result.push((2, dest, ident));
            }
        }
        _ => {}
    }
    Ok(result)
}
