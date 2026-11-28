//! The bot rules of SpongeBob, Diao Chan, Thuy Tinh, Fox, Elsa and Hikari
//! (`server/bot_ai06.py`).
//!
//! Kit 06 is in the list of the kits that continue the combat during a channel, and
//! not in the exceptions of `decide` to the step back (`holds_close`), the
//! `basic_range` chain or the `structure_range` chain.

use crate::geometry::{dist, point_at, rect_contact, Point, Rect};

use super::super::bots::{Brain, Observation};
use super::super::tanks::{diaochan, elsa, fox, hikari, sponge, thuytinh, TankState};
use super::super::{round_float, Arena, Id, Ms, R};
use super::ai01::{aim_in_range, ratio};
use super::ai02::{controlled, friends};
use super::ai04::{mobility, near};
use super::{continue_channel, BotKit, Choice, Fight, DEFAULT};
use crate::tank_state;

const SPONGE: i64 = sponge::TANK;
const DIAO: i64 = diaochan::TANK;
const HIKARI: i64 = hikari::TANK;
const FOX: i64 = fox::TANK;
const ELSA: i64 = elsa::TANK;
const THUY: i64 = thuytinh::TANK;

/// `TANKS`.
const TANKS: [i64; 6] = [SPONGE, DIAO, HIKARI, FOX, ELSA, THUY];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    observation: Some(observation),
    desired_range,
    last_stand,
    can_perform,
    recast,
    adjust_goal,
    support_choices,
    channel: continue_channel,
    choices,
    ..DEFAULT
};

/// The keys `ai06_cc` and `ai06_frozen` of a row of `observe`.
#[derive(Clone, Debug)]
pub(crate) struct Ai06Row {
    pub cc: bool,
    pub frozen: bool,
}
tank_state!(Ai06Row);

/// `observation(actor, target, now)`.
fn observation(arena: &Arena, _i: usize, target: usize, now: Ms) -> R<Box<dyn TankState>> {
    Ok(Box::new(Ai06Row {
        cc: controlled(arena, target, now)?,
        frozen: arena.has(target, 353_401, now),
    }))
}

/// `target.get('ai06_cc')` and `target.get('ai06_frozen')`.
fn row(row: &Observation) -> (bool, bool) {
    row.kit
        .as_ref()
        .and_then(|kit| kit.as_any().downcast_ref::<Ai06Row>())
        .map_or((false, false), |kit| (kit.cc, kit.frozen))
}

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        SPONGE => &[2, 1],
        DIAO | FOX | THUY => &[10, 2],
        HIKARI => &[2, 10],
        ELSA => &[10, 1],
        _ => &[],
    }
}

/// `desired_range(actor, now)`.
fn desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        SPONGE => 250.0,
        DIAO => 300.0,
        HIKARI | FOX => 350.0,
        _ => 420.0,
    })
}

/// The part of `perform` before the checks: `tank == 10000079 and actor.ice`.
fn can_perform(arena: &Arena, i: usize, _: Ms) -> R<bool> {
    Ok(!(arena.actors[i].info.tank_id == THUY && thuytinh::ice(arena, i)?))
}

/// `recast(actor, slot, now)`.
fn recast(arena: &Arena, i: usize, slot: u8, now: Ms) -> R<bool> {
    Ok(match arena.actors[i].info.tank_id {
        ELSA => slot == 2 && elsa::channel(arena, i)?.is_some(),
        THUY => slot == 1 && thuytinh::has_wall(arena, i)? && arena.has(i, 353_501, now),
        _ => false,
    })
}

/// The rectangle of a block at a point.
fn block(p: Point) -> Rect {
    Rect::new(p.0 - 36.0, p.1 - 36.0, p.0 + 36.0, p.1 + 36.0)
}

/// `wall_rects(actor, center, now)`: the blocks of a wall at `center`.
fn wall_rects(arena: &Arena, i: usize, center: Point, now: Ms) -> Vec<Rect> {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, center);
    if distance < 1.0 {
        return Vec::new();
    }
    let axis = (-(center.1 - pos.1) / distance, (center.0 - pos.0) / distance);
    (-4..=4)
        .map(|index: i64| {
            (
                round_float(center.0 + axis.0 * index as f64 * 72.0) as f64,
                round_float(center.1 + axis.1 * index as f64 * 72.0) as f64,
            )
        })
        .filter(|&p| arena.map.clamp_tank_position(p) == p)
        .map(block)
        .collect()
}

/// `blocks_friends(actor, rects, brain, now)`: the wall is on an ally or on its route.
fn blocks_friends(arena: &Arena, i: usize, rects: &[Rect], brain: Option<&Brain>, now: Ms) -> R<bool> {
    for ally in friends(arena, i, now, 1000.0)? {
        let pos = arena.position_at(ally, now);
        let other = if ally == i { brain } else { arena.bot_brains.get(&arena.actors[ally].id) };
        let mut destinations: Vec<Point> = other
            .map(|other| [other.repair_goal, other.goal].into_iter().flatten().collect())
            .unwrap_or_default();
        if let Some(motion) = arena.actors[ally].motion {
            if motion.end > now {
                destinations.push(motion.dest);
            }
        }
        if rect_contact(pos, pos, rects, 36.0).is_some() {
            return Ok(true);
        }
        if destinations.iter().any(|&dest| rect_contact(pos, dest, rects, 36.0).is_some()) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `wall_point(actor, brain, target, seen, dest, retreat, now)`.
fn wall_point(arena: &Arena, i: usize, brain: &Brain, fight: &Fight) -> R<Option<Point>> {
    let now = fight.now;
    let pos = arena.position_at(i, now);
    let distance = dist(pos, fight.dest);
    // First try the aimed line; then a line behind it to preserve allied routes.
    let offsets: [f64; 2] = if fight.retreat { [-108.0, 0.0] } else { [0.0, 108.0] };
    for offset in offsets {
        let point = point_at(pos, fight.dest, (distance + offset) / if distance > 1.0 { distance } else { 1.0 });
        let center = aim_in_range(arena, i, point, 600.0, now);
        if dist(pos, center) < 144.0 || near(center, fight.nearby, 216.0) == 0 {
            continue;
        }
        let rects = wall_rects(arena, i, center, now);
        if !rects.is_empty() && !blocks_friends(arena, i, &rects, Some(brain), now)? {
            return Ok(Some(center));
        }
    }
    Ok(None)
}

/// `bot_ai05.incoming(actor, brain, now)`: a seen bullet hits the bot soon.
fn incoming(arena: &Arena, i: usize, brain: &Brain, now: Ms) -> bool {
    let pos = arena.position_at(i, now);
    for shot in &brain.bullets {
        let (vx, vy) = shot.velocity;
        let speed2 = vx * vx + vy * vy;
        if speed2 == 0.0 {
            continue;
        }
        let age = (now - shot.observed_at) as f64 / 1000.0;
        let age = if age > 0.0 { age } else { 0.0 };
        let (bx, by) = (shot.pos.0 + vx * age, shot.pos.1 + vy * age);
        let eta = ((pos.0 - bx) * vx + (pos.1 - by) * vy) / speed2;
        if (0.0..=0.8).contains(&eta) && dist(pos, (bx + vx * eta, by + vy * eta)) < 90.0 {
            return true;
        }
    }
    false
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
    let brain = brain.map(|brain| &*brain);
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    if tank == ELSA {
        if let Some((begin, field)) = elsa::channel(arena, i)? {
            let survive = brain.is_some_and(|brain| {
                brain.objective == Some("survive") && dist(pos, brain.goal.unwrap_or(pos)) > 250.0
            });
            if now >= begin + 1000
                && (near(field, seen, 264.0) == 0
                    || recovering
                    || (ratio(arena, i)? < 0.35 && brain.is_some_and(|brain| incoming(arena, i, brain, now)))
                    || survive)
            {
                return Ok(vec![(2, pos, id)]);
            }
        }
    }
    if tank == THUY {
        if thuytinh::ice(arena, i)? {
            return Ok(Vec::new()); // Casting breaks the native rescue before its heal ticks.
        }
        if thuytinh::has_wall(arena, i)? {
            let rects: Vec<Rect> = thuytinh::wall_blocks(arena, i).into_iter().map(block).collect();
            if blocks_friends(arena, i, &rects, brain, now)? {
                return Ok(vec![(1, pos, id)]);
            }
        }
    }
    if tank == HIKARI && !hikari::temple(arena, i)? {
        let covered = friends(arena, i, now, 432.0)?;
        let mut hit = false;
        for &a in &covered {
            if controlled(arena, a, now)? {
                hit = true;
                break;
            }
        }
        if !hit {
            for &a in &covered {
                if ratio(arena, a)? < 0.55 {
                    hit = true;
                    break;
                }
            }
        }
        if !hit {
            let mut wounded = 0;
            for &a in &covered {
                if ratio(arena, a)? < 0.8 {
                    wounded += 1;
                }
            }
            hit = wounded >= 2;
        }
        if hit {
            return Ok(vec![(2, pos, id)]);
        }
    }
    Ok(Vec::new())
}

/// `adjust_goal(actor, brain, seen, now, recovering)`.
fn adjust_goal(arena: &mut Arena, i: usize, brain: &mut Brain, seen: &[&Observation], now: Ms, recovering: bool) -> R<()> {
    if recovering
        || matches!(
            brain.objective,
            Some("flag_hold" | "survive" | "base_defend" | "bomb_escort" | "bomb_intercept")
        )
    {
        return Ok(());
    }
    let pos = arena.position_at(i, now);
    let tank = arena.actors[i].info.tank_id;
    if tank == SPONGE && ratio(arena, i)? < 0.8 {
        let here = near(pos, seen, 216.0);
        let soaps: Vec<Point> = sponge::soaps(arena, i)?
            .iter()
            .filter(|s| {
                s.end > now
                    && dist(pos, s.pos) <= 240.0
                    && near(s.pos, seen, 216.0) <= here
                    && arena.map.wall_contact(pos, s.pos, 36.0, &[], false).is_none()
            })
            .map(|s| s.pos)
            .collect();
        // `min(soaps, key=distance)`: the first nearest.
        let mut best: Option<Point> = None;
        for p in soaps {
            if best.is_none_or(|b| dist(pos, p) < dist(pos, b)) {
                best = Some(p);
            }
        }
        if let Some(goal) = best {
            brain.goal = Some(goal);
        }
    }
    if tank == HIKARI && seen.is_empty() {
        let mut best: Option<(f64, Id, usize)> = None;
        for a in friends(arena, i, now, 600.0)? {
            if a == i {
                continue;
            }
            let r = ratio(arena, a)?;
            if r >= 0.6 {
                continue;
            }
            let id = arena.actors[a].id;
            if best.is_none_or(|(least, ident, _)| r < least || (r == least && id < ident)) {
                best = Some((r, id, a));
            }
        }
        if let Some((_, _, a)) = best {
            let point = arena.position_at(a, now);
            let distance = dist(pos, point);
            if distance > 350.0 {
                brain.goal = Some(point_at(point, pos, 300.0 / distance));
            }
        }
    }
    Ok(())
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`; `seen` is `nearby`.
fn choices(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let (distance, ident, dest, retreat) = (dist(pos, target.pos), target.id, fight.dest, fight.retreat);
    let cluster = near(target.pos, fight.nearby, 180.0);
    let (cc, frozen) = row(target);
    let mut result: Vec<Choice> = Vec::new();
    match tank {
        SPONGE => {
            if distance <= 288.0 {
                result.push((2, pos, ident));
            }
            if distance <= 420.0 {
                result.push((1, aim_in_range(arena, i, dest, 360.0, now), ident));
            }
        }
        DIAO => {
            if (retreat && distance < 360.0) || (!retreat && 240.0 < distance && distance < 600.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 360.0, true, false)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 480.0 {
                result.push((10, dest, ident));
            }
            if distance <= 480.0 {
                result.push((2, dest, ident));
            }
        }
        HIKARI => {
            if !hikari::temple(arena, i)? && distance <= 400.0 && (cluster >= 2 || target.hp < 0.5) {
                result.push((2, pos, ident));
            }
            if distance <= 600.0 {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if distance <= 600.0 {
                result.push((1, dest, ident));
            }
        }
        FOX => {
            if (retreat && distance < 360.0) || (!retreat && 240.0 < distance && distance < 550.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 336.0, false, true)? {
                    result.push((2, point, ident));
                }
            }
            if distance <= 480.0 {
                result.push((10, dest, ident));
            }
            if distance <= 600.0 {
                result.push((1, dest, ident));
            }
        }
        ELSA => {
            if elsa::channel(arena, i)?.is_some() {
                return Ok(Vec::new());
            }
            if distance < 300.0 && (retreat || distance < 200.0) {
                result.push((1, dest, ident));
            }
            if distance <= 600.0 {
                // Put the delayed aim in the outer freezing ring, not its hollow center.
                let length = dist(pos, dest);
                let ring = point_at(pos, dest, (length + 100.0) / if length > 1.0 { length } else { 1.0 });
                result.push((10, aim_in_range(arena, i, ring, 600.0, now), ident));
            }
            if !retreat && distance <= 600.0 && (cluster >= 2 || cc) {
                result.push((2, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if distance <= 350.0 {
                result.push((1, dest, ident));
            }
        }
        THUY => {
            if thuytinh::ice(arena, i)? {
                return Ok(Vec::new());
            }
            if distance <= 600.0 && frozen {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if !thuytinh::has_wall(arena, i)? && distance <= 580.0 {
                if let Some(point) = wall_point(arena, i, brain, fight)? {
                    result.push((1, point, ident));
                }
            }
            if distance <= 600.0 {
                result.push((10, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
            if distance <= 600.0 && (cluster >= 2 || cc || ratio(arena, i)? < 0.65) {
                result.push((2, aim_in_range(arena, i, dest, 600.0, now), ident));
            }
        }
        _ => {}
    }
    Ok(result)
}
