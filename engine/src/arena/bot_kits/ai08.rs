//! The bot rules of Spider Man, Black Panther, Mikasa, Aquaman and Tsubasa
//! (`server/bot_ai08.py`): hooks, a charged release, a carry and a delayed reflection aim.

use crate::geometry::{circle_contact, dist, point_at, rect_contact, Point, TANK_CONTACT_RADIUS};

use super::super::bots::{Brain, Observation};
use super::super::tanks::common::aimed;
use super::super::tanks::{aquaman, mikasa, panther, spider, tsubasa, Action};
use super::super::{round_float, Arena, Ms, R};
use super::ai01::ratio;
use super::ai04::{mobility, mobility_goal_ok, near};
use super::ai05::incoming;
use super::{BotKit, Choice, Fight, DEFAULT};

const SPIDER: i64 = spider::TANK;
const PANTHER: i64 = panther::TANK;
const MIKASA: i64 = mikasa::TANK;
const AQUAMAN: i64 = aquaman::TANK;
const TSUBASA: i64 = tsubasa::TANK;

/// `TANKS`.
const TANKS: [i64; 5] = [SPIDER, PANTHER, MIKASA, AQUAMAN, TSUBASA];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    desired_range,
    holds_close,
    last_stand,
    recast,
    support_choices,
    steer,
    choices,
    basic_allowed,
    ..DEFAULT
};

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        SPIDER => &[2, 1],
        PANTHER | MIKASA | AQUAMAN | TSUBASA => &[2, 10],
        _ => &[],
    }
}

/// `desired_range(actor, now)`.
fn desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        SPIDER => 210.0,
        PANTHER => 190.0,
        MIKASA => 120.0,
        AQUAMAN => 140.0,
        _ => 340.0,
    })
}

/// `tank in bot_ai08.TANKS and desired <= 210` of `decide`.
fn holds_close(_: &Arena, _: usize, desired: f64) -> bool {
    desired <= 210.0
}

/// `recast(actor, slot, now)`: the charged Space of Aquaman releases.
fn recast(arena: &Arena, i: usize, slot: u8, _: Ms) -> R<bool> {
    Ok(arena.actors[i].info.tank_id == AQUAMAN && slot == 2 && aquaman::view(arena, i)?.ready.is_some())
}

/// `basic_allowed(actor, brain, target, now)`: the web shot pulls the bot only to a
/// point that keeps its objective.
fn basic_allowed(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<bool> {
    let now = fight.now;
    let target = fight.target;
    if arena.actors[i].info.tank_id != SPIDER || !arena.has(i, 303_113, now) || target.barrier.is_some() {
        return Ok(true);
    }
    let pos = arena.position_at(i, now);
    let distance = dist(pos, target.pos);
    let pull = if distance - 72.0 > 0.0 { distance - 72.0 } else { 0.0 };
    let span = if 2.0 * distance > 1.0 { 2.0 * distance } else { 1.0 };
    let end = spider::clipped(arena, pos, point_at(pos, target.pos, pull / span));
    Ok(mobility_goal_ok(brain, pos, end))
}

/// `safe_endpoint(actor, brain, seen, end, now, retreat)`.
fn safe_endpoint(arena: &Arena, i: usize, brain: &Brain, seen: &[&Observation], end: Point, now: Ms, retreat: bool) -> R<bool> {
    let pos = arena.position_at(i, now);
    if !mobility_goal_ok(brain, pos, end) {
        return Ok(false);
    }
    if retreat {
        return Ok(near(end, seen, 300.0) <= near(pos, seen, 300.0));
    }
    let camp = arena.actors[i].camp;
    let allies = (0..arena.actors.len())
        .filter(|&a| {
            let actor = &arena.actors[a];
            actor.alive() && actor.camp == camp && !actor.is_npc() && dist(end, arena.position_at(a, now)) <= 480.0
        })
        .count();
    Ok(ratio(arena, i)? >= 0.45 && near(end, seen, 360.0) <= allies + 1)
}

/// `hook_aim(actor, brain, target, seen, now, retreat)`: a thin hook must find a
/// surface; rank its body-sized landing, not the ray.
fn hook_aim(arena: &Arena, i: usize, brain: &Brain, fight: &Fight, retreat: bool) -> R<Option<Point>> {
    let now = fight.now;
    let target = fight.target;
    let pos = arena.position_at(i, now);
    let goal = if retreat { brain.goal.unwrap_or(pos) } else { target.pos };
    let angle = (goal.1 - pos.1).atan2(goal.0 - pos.0);
    let water = arena.water_rects(now);
    let mut best: Option<(f64, Point)> = None;
    for offset in [0.0f64, -25.0, 25.0, -50.0, 50.0, -80.0, 80.0] {
        let rad = angle + offset.to_radians();
        let ray = (
            round_float(pos.0 + 720.0 * rad.cos()) as f64,
            round_float(pos.1 + 720.0 * rad.sin()) as f64,
        );
        let hits: Vec<f64> = [arena.map.wall_contact(pos, ray, 0.0, &[], false), rect_contact(pos, ray, &water, 0.0)]
            .into_iter()
            .flatten()
            .collect();
        let Some(first) = hits.iter().copied().reduce(|a, b| if b < a { b } else { a }) else {
            continue;
        };
        let latch = point_at(pos, ray, first);
        let request = match arena.map.wall_contact(pos, latch, TANK_CONTACT_RADIUS, &[], false) {
            Some(hit) => {
                let fraction = hit - 0.0001;
                point_at(pos, latch, if fraction > 0.0 { fraction } else { 0.0 })
            }
            None => latch,
        };
        let end = arena.move_destination(i, pos, request)?;
        if dist(pos, end) < 72.0 || !safe_endpoint(arena, i, brain, fight.nearby, end, now, retreat)? {
            continue;
        }
        if retreat {
            if dist(end, goal) > dist(pos, goal) - 60.0 {
                continue;
            }
        } else if dist(end, target.pos) > 180.0 || dist(end, target.pos) > dist(pos, target.pos) - 60.0 {
            continue;
        }
        let option = (dist(end, goal), ray);
        let better = best.is_none_or(|(d, r)| {
            option.0 < d || (option.0 == d && (option.1 .0 < r.0 || (option.1 .0 == r.0 && option.1 .1 < r.1)))
        });
        if better {
            best = Some(option);
        }
    }
    Ok(best.map(|(_, ray)| ray))
}

/// `steer(actor, brain, dest, seen, retreat, now)`.
fn steer(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<()> {
    let now = fight.now;
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    let (dest, retreat) = (fight.dest, fight.retreat);
    brain.aim = Some(dest);
    if tank == PANTHER && panther::combo_kind(arena, i)? == Some(panther::Kind::R) {
        panther::steer_aim(arena, i, dest)?; // Native C514 can steer only the later bombs.
    }
    if tank == TSUBASA && tsubasa::view(arena, i)?.dash == Some(false) {
        let point = if retreat { brain.goal.unwrap_or(dest) } else { dest };
        let end = arena.move_destination(i, pos, aimed(pos, point, 300.0, true))?;
        let aim = if safe_endpoint(arena, i, brain, fight.nearby, end, now, retreat)? { point } else { pos };
        tsubasa::steer_dash(arena, i, aim)?;
    }
    if tank == SPIDER && !retreat && brain.objective.is_none() {
        let fields = spider::fields(arena, i)?;
        if !fields.is_empty() {
            let mut field: Option<Point> = None;
            for (center, end) in fields {
                if end > now && dist(pos, center) < 280.0 && field.is_none_or(|best| dist(pos, center) < dist(pos, best)) {
                    field = Some(center);
                }
            }
            if let Some(center) = field {
                let goal = brain.goal.unwrap_or(pos);
                if dist(goal, center) > 240.0 && near(center, fight.nearby, 300.0) > 0 {
                    brain.goal = Some(point_at(center, goal, 240.0 / dist(goal, center)));
                }
            }
        }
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
    let empty = Brain::default();
    let brain: &Brain = match brain {
        Some(brain) => brain,
        None => &empty,
    };
    let pos = arena.position_at(i, now);
    let (tank, id) = (arena.actors[i].info.tank_id, arena.actors[i].id);
    if tank == AQUAMAN {
        if let Some(begin) = aquaman::view(arena, i)?.ready {
            let elapsed = now - begin;
            let part = elapsed as f64 / 3000.0;
            let radius = 120.0 + 240.0 * if part < 1.0 { part } else { 1.0 };
            let combat: Vec<&Observation> = seen.iter().copied().filter(|s| s.barrier.is_none()).collect();
            if elapsed >= 750
                && (recovering
                    || combat.is_empty()
                    || (near(pos, &combat, radius) > 0 && (elapsed >= 1500 || ratio(arena, i)? < 0.35)))
            {
                return Ok(vec![(2, pos, id)]);
            }
        }
    }
    if tank == MIKASA {
        let view = mikasa::view(arena, i)?;
        if !view.ready && !view.reload && !view.dash && !view.hook {
            let wanted = arena.actors[i].ext.mp <= 50
                || (ratio(arena, i)? < 0.5 && near(pos, seen, 480.0) > 0)
                || arena.blocked_action(i, Action::Attack, now)?;
            if wanted {
                let mut point = brain.goal.unwrap_or(pos);
                if point == pos {
                    point = (pos.0 + 1.0, pos.1);
                }
                let end = arena.move_destination(i, pos, aimed(pos, point, 336.0, true))?;
                if safe_endpoint(arena, i, brain, seen, end, now, true)? {
                    return Ok(vec![(10, point, id)]);
                }
            }
        }
    }
    Ok(Vec::new())
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`.
fn choices(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let target = fight.target;
    let seen = fight.nearby;
    let (dest, retreat) = (fight.dest, fight.retreat);
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    let (id, ident) = (arena.actors[i].id, target.id);
    let distance = dist(pos, target.pos);
    let cluster = near(target.pos, seen, 180.0);
    let mut result = Vec::new();
    match tank {
        SPIDER => {
            if spider::dashing(arena, i)? {
                return Ok(result);
            }
            let webbed = arena.has(i, 303_113, now);
            if webbed
                && !fight.blocked
                && distance <= arena.actors[i].stat_int("nFireRange")? as f64
                && basic_allowed(arena, i, brain, fight)?
            {
                result.push((0, dest, ident));
            }
            if distance <= 270.0 && (!retreat || distance < 180.0) {
                result.push((2, pos, id));
            }
            if (retreat && distance < 300.0) || (!retreat && 230.0 < distance && distance < 520.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 360.0, true, false)? {
                    let end = spider::clipped(arena, pos, aimed(pos, point, 360.0, true));
                    if dist(pos, end) >= 72.0 && (retreat || dist(end, target.pos) <= 180.0) {
                        result.push((1, point, ident));
                    }
                }
            }
            if distance <= 600.0 && !webbed {
                result.push((10, dest, ident));
            }
        }
        PANTHER => {
            if panther::combo_kind(arena, i)?.is_some() {
                return Ok(result);
            }
            if distance <= 240.0 && safe_endpoint(arena, i, brain, seen, target.pos, now, false)? && (cluster >= 2 || target.hp < 0.6) {
                result.push((2, dest, ident));
            }
            if distance <= 408.0 && safe_endpoint(arena, i, brain, seen, target.pos, now, retreat)? {
                let back = arena.move_destination(i, target.pos, aimed(target.pos, pos, 336.0, true))?;
                if safe_endpoint(arena, i, brain, seen, back, now, retreat)? {
                    result.push((10, dest, ident));
                }
            }
            if (retreat && distance < 320.0) || (!retreat && 240.0 < distance && distance < 550.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 408.0, true, false)? {
                    let end = arena.move_destination(i, pos, aimed(pos, point, 408.0, true))?;
                    // A first hit adds a second 240-unit carry past the victim.
                    let carry = arena.move_destination(i, pos, aimed(pos, point, distance + 168.0, true))?;
                    if safe_endpoint(arena, i, brain, seen, end, now, retreat)?
                        && safe_endpoint(arena, i, brain, seen, carry, now, retreat)?
                    {
                        result.push((1, point, ident));
                    }
                }
            }
        }
        MIKASA => {
            let view = mikasa::view(arena, i)?;
            if view.ready || view.hook {
                return Ok(result);
            }
            if distance <= 144.0 {
                result.push((2, pos, id));
            }
            if !view.dash
                && view.e_count != 0
                && arena.actors[i].ext.mp >= 50
                && arena.actors[i].cooldown(1).unwrap_or(0) <= now
                && (retreat || distance > 190.0)
            {
                if let Some(point) = hook_aim(arena, i, brain, fight, retreat)? {
                    result.push((1, point, ident));
                }
            }
        }
        AQUAMAN => {
            let view = aquaman::view(arena, i)?;
            if view.ready.is_some() || view.dash {
                return Ok(result);
            }
            if distance <= if view.r_window == Some(2) { 192.0 } else { 168.0 } {
                result.push((10, dest, ident));
            }
            if view.r_window.is_some() {
                return Ok(result); // Do not spend its short follow-up window charging Space.
            }
            if distance <= 300.0 && (cluster >= 2 || distance < 210.0 || incoming(arena, i, brain, now)) {
                result.push((2, pos, id));
            }
            if (retreat && distance < 350.0) || (!retreat && 300.0 < distance && distance < 630.0) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 480.0, true, false)? {
                    result.push((1, point, ident));
                }
            }
        }
        TSUBASA => {
            let view = tsubasa::view(arena, i)?;
            if view.ready || view.dash.is_some() {
                return Ok(result);
            }
            if distance <= 570.0 {
                result.push((10, dest, ident));
            }
            if distance <= 660.0 && (cluster >= 2 || target.hp < 0.6 || distance < 420.0) {
                result.push((2, dest, ident));
            }
            if (retreat && distance < 380.0) || (!retreat && 280.0 < distance && distance < 500.0 && incoming(arena, i, brain, now)) {
                if let Some(point) = mobility(arena, i, brain, fight, retreat, 300.0, true, false)? {
                    let end = arena.move_destination(i, pos, aimed(pos, point, 300.0, true))?;
                    let camp = arena.actors[i].camp;
                    let mut bodies: Vec<Point> = (0..arena.actors.len())
                        .filter(|&a| {
                            let actor = &arena.actors[a];
                            actor.id != id && actor.alive() && actor.camp == camp && !actor.is_npc()
                        })
                        .map(|a| arena.position_at(a, now))
                        .collect();
                    bodies.extend(seen.iter().filter(|s| s.barrier.is_none()).map(|s| s.pos));
                    let first = bodies
                        .iter()
                        .filter_map(|&p| circle_contact(pos, end, p, p, TANK_CONTACT_RADIUS))
                        .reduce(|a, b| if b < a { b } else { a });
                    if let Some(hit) = first {
                        let bounce = point_at(pos, end, hit);
                        let second = arena.move_destination(i, bounce, aimed(bounce, point, 300.0, true))?;
                        if !safe_endpoint(arena, i, brain, seen, second, now, retreat)? {
                            return Ok(result);
                        }
                    }
                    result.push((1, point, ident));
                }
            }
        }
        _ => {}
    }
    Ok(result)
}
