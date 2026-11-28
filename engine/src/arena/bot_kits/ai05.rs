//! The bot rules of Zhao Yun, Lu Bu, Zoro, Sword God, Kirito and Mulan (`server/bot_ai05.py`).

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{perform, Brain, Observation};
use super::super::tanks::common::{aimed, in_strip};
use super::super::tanks::{kirito, lubu, mulan, swordgod, zhaoyun, zoro, TankState};
use super::super::{Arena, Id, Ms, Out, R};
use super::ai01::{aim_in_range, ratio};
use super::ai04::{mobility, mobility_goal_ok, near};
use super::{BotKit, Choice, Fight, DEFAULT};
use crate::tank_state;

const ZHAO: i64 = zhaoyun::TANK;
const LUBU: i64 = lubu::TANK;
const ZORO: i64 = zoro::TANK;
const SWORD: i64 = swordgod::TANK;
const KIRITO: i64 = kirito::TANK;
const MULAN: i64 = mulan::TANK;

/// `TANKS`.
const TANKS: [i64; 6] = [ZHAO, LUBU, ZORO, SWORD, KIRITO, MULAN];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    observation: Some(observation),
    desired_range,
    holds_close,
    basic_range,
    structure_range: Some(basic_range),
    last_stand,
    recast,
    cleanse,
    support_choices,
    steer,
    before_attack_check,
    choices,
    ..DEFAULT
};

/// The keys of `observation(actor, target, now)`.
#[derive(Clone, Debug)]
pub(crate) struct Seen {
    /// `ai05_mark`: the target has the mark of the kit of the bot.
    pub mark: bool,
    /// `hp_raw`: `float(target.hp)`.
    pub hp_raw: f64,
}
tank_state!(Seen);

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        ZHAO | ZORO | SWORD => &[10, 2],
        LUBU => &[1, 2],
        KIRITO => &[2, 10],
        MULAN => &[1, 10],
        _ => &[],
    }
}

/// `tank in bot_ai05.TANKS and desired <= 200` of `decide`.
fn holds_close(_: &Arena, _: usize, desired: f64) -> bool {
    desired <= 200.0
}

/// `desired_range(actor, now)`.
fn desired_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        LUBU => {
            if arena.has(i, 349_204, now) {
                130.0
            } else {
                200.0
            }
        }
        ZHAO => 170.0,
        ZORO => 260.0,
        SWORD => 430.0,
        KIRITO => 180.0,
        _ => 170.0,
    })
}

/// `basic_range(actor, now)`.
fn basic_range(arena: &Arena, i: usize, now: Ms) -> R<f64> {
    let tank = arena.actors[i].info.tank_id;
    if tank == LUBU && arena.has(i, 349_111, now) {
        return Ok(480.0);
    }
    if tank == KIRITO {
        return Ok(408.0);
    }
    Ok(arena.actors[i].stat_int("nFireRange")? as f64)
}

/// `observation(actor, target, now)`.
fn observation(arena: &Arena, i: usize, target: usize, now: Ms) -> R<Box<dyn TankState>> {
    let mark = match arena.actors[i].info.tank_id {
        ZHAO => Some(342_208),
        ZORO => Some(351_112),
        SWORD => Some(355_202),
        MULAN => Some(374_405),
        _ => None,
    };
    let marked = mark.is_some_and(|mark| arena.has(target, mark, now) && arena.buff_from(target, mark, arena.actors[i].id));
    Ok(Box::new(Seen {
        mark: marked,
        hp_raw: arena.actors[target].hp.to_f64(),
    }))
}

/// The keys of the kit in a row of `seen`.
fn seen(row: &Observation) -> Option<&Seen> {
    row.kit.as_ref().and_then(|kit| kit.as_any().downcast_ref::<Seen>())
}

fn marked(row: &Observation) -> bool {
    seen(row).is_some_and(|seen| seen.mark)
}

/// `recast(actor, slot, now)`.
fn recast(arena: &Arena, i: usize, slot: u8, now: Ms) -> R<bool> {
    Ok(match arena.actors[i].info.tank_id {
        LUBU => slot == 1 && arena.has(i, 349_204, now),
        MULAN => (slot == 10 && mulan::r_window(arena, i)? > now) || (slot == 2 && mulan::ready(arena, i)?.is_some()),
        _ => false,
    })
}

/// `actor.info['tank_id'] == 10000081 and slot == 10` of `perform`: the R cleanses.
fn cleanse(arena: &Arena, i: usize, slot: u8, _: Ms) -> R<bool> {
    Ok(arena.actors[i].info.tank_id == SWORD && slot == 10)
}

/// `support_choices(actor, allies, seen, now)`.
fn support_choices(
    arena: &mut Arena,
    i: usize,
    _allies: &[usize],
    _seen: &[&Observation],
    now: Ms,
    _: Option<&mut Brain>,
    _: bool,
) -> R<Vec<Choice>> {
    // Native Sword God R cleanses hard control and also supplies energy.
    if arena.actors[i].info.tank_id == SWORD && arena.blocked(i, false, now)? {
        return Ok(vec![(10, arena.position_at(i, now), arena.actors[i].id)]);
    }
    Ok(Vec::new())
}

/// `steer(actor, brain, dest)`.
fn steer(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<()> {
    brain.aim = Some(fight.dest); // Also the mouse direction used by Zoro's reflected shots.
    if arena.actors[i].info.tank_id == KIRITO {
        kirito::steer_vanish(arena, i, fight.dest)?; // Native C514 permits this; Mulan charge does not.
    }
    Ok(())
}

/// `incoming(actor, brain, now)`: a seen projectile comes at the bot.
pub(super) fn incoming(arena: &Arena, i: usize, brain: &Brain, now: Ms) -> bool {
    let pos = arena.position_at(i, now);
    for shot in &brain.bullets {
        let (vx, vy) = shot.velocity;
        let speed2 = vx * vx + vy * vy;
        if speed2 == 0.0 {
            continue;
        }
        let age = (now - shot.observed_at) as f64 / 1000.0;
        let age = if 0.0 < age { age } else { 0.0 };
        let (bx, by) = (shot.pos.0 + vx * age, shot.pos.1 + vy * age);
        let eta = ((pos.0 - bx) * vx + (pos.1 - by) * vy) / speed2;
        if (0.0..=0.8).contains(&eta) && dist(pos, (bx + vx * eta, by + vy * eta)) < 90.0 {
            return true;
        }
    }
    false
}

/// `mulan_recast_point(actor, brain, seen, now)`: the marked target of the second R.
fn mulan_recast_point<'a>(arena: &Arena, i: usize, brain: &Brain, seen: &[&'a Observation], now: Ms) -> R<Option<&'a Observation>> {
    let pos = arena.position_at(i, now);
    let mut target: Option<&Observation> = None;
    for row in seen {
        if !marked(row) || dist(pos, row.pos) > 600.0 {
            continue;
        }
        let hp = seen_hp(row);
        if target.is_none_or(|best| hp < seen_hp(best) || (hp == seen_hp(best) && row.id < best.id)) {
            target = Some(row);
        }
    }
    let Some(target) = target else {
        return Ok(None);
    };
    let first = arena.move_destination(i, pos, target.pos)?;
    let (dx, dy) = (target.pos.0 - pos.0, target.pos.1 - pos.1);
    let end = arena.move_destination(i, first, aimed(first, (first.0 + dx, first.1 + dy), 168.0, true))?;
    let camp = arena.actors[i].camp;
    let friends = (0..arena.actors.len())
        .filter(|&a| {
            let actor = &arena.actors[a];
            actor.alive() && actor.camp == camp && !actor.is_npc() && dist(end, arena.position_at(a, now)) <= 480.0
        })
        .count();
    if ratio(arena, i)? < 0.45 || near(end, seen, 360.0) > friends + 1 || !mobility_goal_ok(brain, pos, end) {
        return Ok(None);
    }
    Ok(Some(target))
}

fn seen_hp(row: &Observation) -> f64 {
    seen(row).map_or(0.0, |seen| seen.hp_raw)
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
        ZHAO => {
            if distance <= 225.0 {
                result.push((10, dest, ident));
            }
            if distance <= 470.0 && (cluster >= 2 || retreat || target.hp < 0.55) {
                result.push((2, dest, ident));
            }
            if (retreat && distance < 320.0) || (!retreat && 240.0 < distance && distance < 500.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 360.0, true, false)? {
                    result.push((1, point, ident));
                }
            }
        }
        LUBU => {
            let second = arena.has(i, 349_204, now);
            if second && distance <= 160.0 {
                result.push((1, dest, ident));
            }
            if !blocked && distance <= basic_range(arena, i, now)? && arena.has(i, 349_111, now) {
                result.push((0, dest, ident));
            }
            if distance <= 160.0 && !retreat {
                result.push((1, dest, ident));
            }
            if !second && ((retreat && distance < 320.0) || (!retreat && 180.0 < distance && distance < 390.0)) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 240.0, false, true)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 700.0 && (retreat || cluster >= 2 || target.hp < 0.55) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 720.0, false, true)? {
                    result.push((2, point, ident));
                } else if !retreat && distance < 180.0 {
                    let point = aim_in_range(arena, i, dest, 120.0, now);
                    if mobility_goal_ok(brain, pos, arena.blink_destination(i, pos, point)) {
                        result.push((2, point, ident));
                    }
                }
            }
            if distance <= 480.0 {
                result.push((10, dest, ident));
            }
        }
        ZORO => {
            if !arena.has(i, 351_401, now) && incoming(arena, i, brain, now) {
                result.push((10, dest, ident));
            }
            if !blocked && distance <= 330.0 && (marked(target) || zoro::scatter_count(arena, i)? != 0) {
                result.push((0, dest, ident));
            }
            if (retreat && distance < 360.0) || (!retreat && 280.0 < distance && distance < 600.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 456.0, true, true)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 480.0 {
                result.push((2, dest, ident));
            }
        }
        SWORD => {
            if (retreat && distance < 450.0) || distance < 196.0 || (swordgod::energy(arena, i) < 25 && distance < 840.0) {
                result.push((10, pos, id));
            }
            let any = fight
                .nearby
                .iter()
                .filter(|s| s.barrier.is_none())
                .any(|s| dist(pos, s.pos) <= 1200.0 && (marked(s) || s.hp < 0.5));
            if any {
                result.push((2, dest, ident));
            }
            if distance <= 820.0 {
                result.push((1, dest, ident));
            }
        }
        KIRITO => {
            if distance <= 210.0 && (!retreat || ratio(arena, i)? < 0.5) {
                result.push((2, dest, ident));
            }
            if !blocked && distance <= basic_range(arena, i, now)? && arena.has(i, 371_121, now) {
                result.push((0, dest, ident));
            }
            if (retreat && distance < 350.0) || (!retreat && 230.0 < distance && distance < 490.0) {
                // E stops at ordinary walls too, unlike most other dashes.
                let direction = if retreat { point_at(pos, target.pos, -1.0) } else { dest };
                let requested = aimed(pos, direction, 336.0, true);
                let wall = arena.map.wall_contact(pos, requested, 36.0, &[], false);
                let least = if 72.0 < distance - 50.0 { distance - 50.0 } else { 72.0 };
                if wall.is_none_or(|wall| wall * 336.0 >= least) {
                    if let Some(point) = mobility(arena, i, brain, fight, retreat, 336.0, true, false)? {
                        result.push((1, point, ident));
                    }
                }
            }
            if (retreat && distance < 350.0) || (!retreat && 210.0 < distance && distance < 450.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 360.0, false, true)? {
                    result.push((10, point, ident));
                }
            }
        }
        MULAN => {
            if let Some((begin, ready_dest)) = mulan::ready(arena, i)? {
                let elapsed = now - begin;
                let part = elapsed as f64 / 3000.0;
                let length = 120.0 + 360.0 * if part < 1.0 { part } else { 1.0 };
                if elapsed >= 700 && fight.nearby.iter().any(|s| in_strip(s.pos, pos, ready_dest, length, 300.0)) {
                    result.push((2, ready_dest, ident));
                }
                return Ok(result);
            }
            if mulan::r_window(arena, i)? > now {
                let selected = if retreat { None } else { mulan_recast_point(arena, i, brain, fight.nearby, now)? };
                if let Some(selected) = selected {
                    result.push((10, selected.pos, selected.id));
                }
            } else if distance <= 470.0 {
                result.push((10, aim_in_range(arena, i, dest, 480.0, now), ident));
            }
            if (retreat && distance < 320.0) || (!retreat && 210.0 < distance && distance < 500.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 360.0, true, false)? {
                    result.push((1, point, ident));
                }
            }
            if !retreat && distance < 430.0 && (cluster >= 2 || distance < 230.0) {
                result.push((2, dest, ident));
            }
        }
        _ => {}
    }
    Ok(result)
}

/// The ready skill of Mulan: its release before the check `actor.blocked('attack', now)`.
fn before_attack_check(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Out>> {
    if arena.actors[i].info.tank_id != MULAN || mulan::ready(arena, i)?.is_none() {
        return Ok(Vec::new());
    }
    for (slot, point, ident) in choices(arena, i, brain, fight)? {
        let packets = perform(arena, i, slot, point, ident, fight.now)?;
        if !packets.is_empty() {
            return Ok(packets);
        }
    }
    Ok(Vec::new())
}
