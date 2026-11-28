//! The bot rules of Groot, Hulu, Baymax and Athena (`server/bot_ai02.py`).

use crate::geometry::{dist, point_at, Point};

use super::super::bots::{Brain, Observation};
use super::super::tanks::{athena, baymax, groot, hulu, Flag};
use super::super::{round_point, sum_floats, Arena, Id, Ms, CTX, R};
use super::{BotKit, Choice, Fight, DEFAULT};

const GROOT: i64 = groot::TANK;
const HULU: i64 = hulu::TANK;
const BAYMAX: i64 = baymax::TANK;
const ATHENA: i64 = athena::TANK;

/// `TANKS`.
const TANKS: [i64; 4] = [GROOT, HULU, BAYMAX, ATHENA];

pub(crate) static KIT: BotKit = BotKit {
    tanks: &TANKS,
    desired_range,
    holds_close,
    last_stand,
    adjust_goal,
    support_choices,
    choices,
    ..DEFAULT
};

/// `LAST_STAND[tank]`.
fn last_stand(tank: i64) -> &'static [u8] {
    match tank {
        GROOT | BAYMAX => &[2, 10],
        HULU | ATHENA => &[1, 2],
        _ => &[],
    }
}

/// `tank in bot_ai02.TANKS and desired < 200` of `decide`.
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

/// `desired_range(actor)`.
fn desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        GROOT => {
            if groot::draining(arena, i)? {
                155.0
            } else {
                300.0
            }
        }
        BAYMAX => {
            if baymax::has_form(arena, i)? {
                100.0
            } else {
                350.0
            }
        }
        _ => 420.min(arena.actors[i].stat_int("nFireRange")? - 36) as f64,
    })
}

/// `friends(actor, now, radius)`: the tanks of the camp near the actor, with the actor.
pub(super) fn friends(arena: &Arena, i: usize, now: Ms, radius: f64) -> R<Vec<usize>> {
    let pos = arena.position_at(i, now);
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if actor.alive()
            && actor.camp == camp
            && !actor.is_npc()
            && !arena.is_untargetable(j)?
            && dist(pos, arena.position_at(j, now)) <= radius
        {
            found.push(j);
        }
    }
    Ok(found)
}

/// `threats(pos, seen, radius)`: the enemy tanks of the observation near a point.
fn threats(pos: Point, seen: &[&Observation], radius: f64) -> i64 {
    seen.iter().filter(|s| s.barrier.is_none() && dist(pos, s.pos) <= radius).count() as i64
}

/// `controlled(actor, now)`.
pub(super) fn controlled(arena: &Arena, j: usize, now: Ms) -> R<bool> {
    Ok(arena.buff_types(j, now)?.iter().any(|kind| matches!(kind, 30 | 35 | 36 | 62 | 66)))
}

/// `field_point(actor, allies, seen, now, reach)`: the best center of a field near the
/// allies, or `None`.
fn field_point(arena: &Arena, i: usize, allies: &[usize], seen: &[&Observation], now: Ms, reach: f64) -> R<Option<Point>> {
    let pos = arena.position_at(i, now);
    let mut points = vec![pos];
    for &ally in allies {
        points.push(aim_in_range(arena, i, arena.position_at(ally, now), reach, now));
    }
    // `max(scored)`: the first of the largest `(score, -distance, point)`.
    let mut best: Option<(f64, f64, Point)> = None;
    for point in points {
        if !arena.map.inside(point) {
            continue;
        }
        let covered: Vec<usize> = allies
            .iter()
            .copied()
            .filter(|&a| dist(point, arena.position_at(a, now)) <= 240.0)
            .collect();
        let mut wounded = Vec::new();
        for &a in &covered {
            let value = ratio(arena, a)?;
            if value < 0.8 {
                wounded.push(value);
            }
        }
        let pressure = threats(point, seen, 264.0);
        if !(wounded.len() >= 2 || wounded.iter().any(|value| *value < 0.55) || (pressure >= 2 && covered.len() >= 2)) {
            continue;
        }
        let mut parts = Vec::new();
        for &a in &covered {
            parts.push((1.0 - ratio(arena, a)?) * 4.0 + f64::from(u8::from(controlled(arena, a, now)?)));
        }
        let score = sum_floats(&parts) + pressure as f64 * 0.35;
        let key = (score, -dist(pos, point), point);
        if best.is_none_or(|old| key.partial_cmp(&old) == Some(std::cmp::Ordering::Greater)) {
            best = Some(key);
        }
    }
    Ok(best.map(|(_, _, point)| point))
}

/// The first item with the least key (`min(items, key=...)`).
fn least<K: PartialOrd>(items: impl IntoIterator<Item = (K, usize)>) -> Option<usize> {
    let mut best: Option<(K, usize)> = None;
    for (key, item) in items {
        if best.as_ref().is_none_or(|(old, _)| key.partial_cmp(old) == Some(std::cmp::Ordering::Less)) {
            best = Some((key, item));
        }
    }
    best.map(|(_, item)| item)
}

/// `support_choices(actor, allies, seen, now)`.
fn support_choices(
    arena: &mut Arena,
    i: usize,
    _: &[usize],
    seen: &[&Observation],
    now: Ms,
    _: Option<&mut Brain>,
    _: bool,
) -> R<Vec<Choice>> {
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    if !TANKS.contains(&tank) || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    // Cancelling a live tether is legal even during CC; no new cast is needed.
    if tank == BAYMAX {
        if let Some(target) = baymax::link_target(arena, i)?.and_then(|id| arena.find(id)) {
            if (ratio(arena, i)? > 0.97 && ratio(arena, target)? > 0.97) || arena.actors[i].ext.mp < 10 {
                return Ok(vec![(10, pos, arena.actors[target].id)]);
            }
        }
    }
    let rules = arena.actors[i].rules;
    if (rules.flag)(arena, i, Flag::Ready) || (rules.flag)(arena, i, Flag::Dash) {
        return Ok(Vec::new());
    }
    let mut result = Vec::new();
    let allies = friends(arena, i, now, if tank == BAYMAX { 1200.0 } else { 600.0 })?;
    let at = |j: usize| arena.position_at(j, now);
    match tank {
        GROOT => {
            let point = field_point(arena, i, &allies, seen, now, 360.0)?;
            if let Some(point) = point {
                if !groot::has_fields(arena, i)? {
                    result.push((2, point, 0));
                }
            }
        }
        HULU => {
            if let Some(point) = field_point(arena, i, &allies, seen, now, 480.0)? {
                result.push((2, point, 0));
            }
            let mut eligible = Vec::new();
            for &a in &allies {
                if dist(pos, at(a)) <= 480.0
                    && !arena.has(a, 311_201, now)
                    && (ratio(arena, a)? < 0.85 || threats(at(a), seen, 360.0) != 0)
                {
                    let key = (ratio(arena, a)? - 0.12 * threats(at(a), seen, 240.0) as f64, arena.actors[a].id);
                    eligible.push((key, a));
                }
            }
            if let Some(target) = least(eligible) {
                result.push((1, at(target), arena.actors[target].id));
            }
        }
        BAYMAX => {
            let others: Vec<usize> = allies.iter().copied().filter(|&a| a != i).collect();
            let own = ratio(arena, i)?;
            let mut rescue = Vec::new();
            let mut escape = Vec::new();
            for &a in &others {
                let value = ratio(arena, a)?;
                if threats(at(a), seen, 360.0) != 0
                    && value < 0.65
                    && (own >= 0.35 || threats(at(a), seen, 240.0) < threats(pos, seen, 240.0))
                {
                    rescue.push(a);
                }
                if own < 0.4
                    && threats(pos, seen, 300.0) != 0
                    && dist(pos, at(a)) >= 180.0
                    && threats(at(a), seen, 420.0) == 0
                {
                    escape.push(a);
                }
            }
            if !baymax::has_form(arena, i)? && (!rescue.is_empty() || !escape.is_empty()) {
                let pool = if rescue.is_empty() { &escape } else { &rescue };
                let mut keyed = Vec::new();
                for &a in pool {
                    keyed.push(((ratio(arena, a)?, dist(pos, at(a)), arena.actors[a].id), a));
                }
                if let Some(target) = least(keyed) {
                    result.push((2, at(target), arena.actors[target].id));
                }
            }
            if baymax::link_target(arena, i)?.is_none() && arena.actors[i].ext.mp >= 30 {
                let mut eligible = Vec::new();
                for &a in &others {
                    if dist(pos, at(a)) <= 336.0 && (ratio(arena, a)? < 0.8 || own < 0.8) {
                        eligible.push(((ratio(arena, a)?, dist(pos, at(a)), arena.actors[a].id), a));
                    }
                }
                if let Some(target) = least(eligible) {
                    result.push((10, at(target), arena.actors[target].id));
                }
            }
        }
        _ => {
            let eligible: Vec<usize> = allies.iter().copied().filter(|&a| dist(pos, at(a)) <= 480.0).collect();
            let mut urgent = Vec::new();
            for &a in &eligible {
                if ratio(arena, a)? < 0.32 && !arena.has(a, 359_301, now) && threats(at(a), seen, 480.0) != 0 {
                    urgent.push(((ratio(arena, a)?, arena.actors[a].id), a));
                }
            }
            if let Some(target) = least(urgent) {
                result.push((2, at(target), arena.actors[target].id));
            }
            let mut shield = Vec::new();
            for &a in &eligible {
                if arena.has(a, 359_201, now) {
                    continue;
                }
                let value = ratio(arena, a)?;
                let cc = controlled(arena, a, now)?;
                if cc || value < 0.72 || (value < 0.9 && threats(at(a), seen, 360.0) != 0) {
                    let key = (value - 0.25 * f64::from(u8::from(cc)), arena.actors[a].id);
                    shield.push((key, a));
                }
            }
            if let Some(target) = least(shield) {
                result.push((1, at(target), arena.actors[target].id));
            }
        }
    }
    Ok(result)
}

/// `turret_point(actor, target, now)`: a free point for the turret of Hulu.
fn turret_point(arena: &Arena, i: usize, target: &Observation, now: Ms) -> R<Option<Point>> {
    let pos = arena.position_at(i, now);
    let dest = target.pos;
    let distance = dist(pos, dest);
    let reach = distance - 220.0;
    let reach = if reach > 0.0 { reach } else { 0.0 };
    let reach = if reach < 240.0 { reach } else { 240.0 };
    let center = point_at(pos, dest, reach / if distance > 1.0 { distance } else { 1.0 });
    let mut taken: Vec<Point> = friends(arena, i, now, 600.0)?.into_iter().map(|a| arena.position_at(a, now)).collect();
    for j in hulu::turrets(arena, i) {
        taken.push(arena.position_at(j, now));
    }
    let mut best: Option<(f64, f64, Point)> = None;
    for (dx, dy) in [
        (0.0, 0.0),
        (96.0, 0.0),
        (-96.0, 0.0),
        (0.0, 96.0),
        (0.0, -96.0),
        (72.0, 72.0),
        (-72.0, 72.0),
        (72.0, -72.0),
        (-72.0, -72.0),
    ] {
        let point = round_point((center.0 + dx, center.1 + dy));
        let map = &arena.map;
        if dist(pos, point) > 336.0
            || dist(point, dest) > 350.0
            || taken.iter().any(|p| dist(point, *p) < 72.0)
            || map.clamp_tank_position(point) != point
            || map.wall_contact(point, point, 36.0, &[], false).is_some()
            || map.wall_contact(point, dest, 0.0, &[], false).is_some()
        {
            continue;
        }
        let key = ((dist(point, dest) - 220.0).abs(), dist(pos, point), point);
        if best.is_none_or(|old| key.partial_cmp(&old) == Some(std::cmp::Ordering::Less)) {
            best = Some(key);
        }
    }
    Ok(best.map(|(_, _, point)| point))
}

/// `choices(actor, brain, target, seen, dest, retreat, blocked, now)`.
fn choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> R<Vec<Choice>> {
    let now = fight.now;
    let tank = arena.actors[i].info.tank_id;
    let pos = arena.position_at(i, now);
    let target = fight.target;
    let distance = dist(pos, target.pos);
    let mut result: Vec<Choice> = Vec::new();
    match tank {
        GROOT => {
            if distance <= 192.0 && !groot::draining(arena, i)? {
                result.push((10, pos, arena.actors[i].id));
            }
            if distance <= 480.0 {
                result.push((1, aim_in_range(arena, i, fight.dest, 480.0, now), target.id));
            }
            if distance <= 550.0 && (target.hp < 0.55 || threats(target.pos, fight.nearby, 240.0) >= 2) {
                result.push((2, aim_in_range(arena, i, fight.dest, 360.0, now), 0));
            }
        }
        HULU if !fight.blocked && !fight.retreat && distance <= 650.0 => {
            if let Some(point) = turret_point(arena, i, target, now)? {
                result.push((10, point, 0));
            }
        }
        BAYMAX => {
            if distance <= 600.0 {
                result.push((1, aim_in_range(arena, i, fight.dest, 600.0, now), target.id));
            }
            // Use the form offensively only around an ally already in combat.
            if !fight.retreat && !baymax::has_form(arena, i)? && ratio(arena, i)? > 0.55 {
                let mut front = Vec::new();
                for a in friends(arena, i, now, 1200.0)? {
                    let gap = dist(arena.position_at(a, now), target.pos);
                    if a != i && gap <= 216.0 {
                        front.push(((gap, arena.actors[a].id), a));
                    }
                }
                if let Some(ally) = least(front) {
                    let id: Id = arena.actors[ally].id;
                    result.push((2, arena.position_at(ally, now), id));
                }
            }
        }
        ATHENA => {
            let mp = arena.actors[i].ext.mp;
            if distance <= 600.0
                && mp >= 50
                && athena::r_count(arena, i)? != 0
                && (mp >= 100 || target.hp < 0.65 || fight.retreat)
            {
                result.push((10, pos, target.id));
            }
        }
        _ => {}
    }
    Ok(result)
}

/// `adjust_goal(actor, brain, seen, now, recovering)`: stay close enough to help,
/// without abandoning a contested mode goal.
fn adjust_goal(arena: &mut Arena, i: usize, brain: &mut Brain, seen: &[&Observation], now: Ms, recovering: bool) -> R<()> {
    let tank = arena.actors[i].info.tank_id;
    if !TANKS.contains(&tank)
        || recovering
        || matches!(
            brain.objective,
            Some("flag_hold" | "survive" | "base_defend" | "bomb_escort" | "bomb_intercept")
        )
    {
        return Ok(());
    }
    let pos = arena.position_at(i, now);
    if tank == BAYMAX {
        if let Some(target) = baymax::link_target(arena, i)?.and_then(|id| arena.find(id)) {
            if arena.actors[target].alive() && (ratio(arena, target)? < 0.95 || ratio(arena, i)? < 0.95) {
                let point = arena.position_at(target, now);
                let distance = dist(pos, point);
                if distance > 240.0 && threats(point, seen, 240.0) <= threats(pos, seen, 240.0) {
                    brain.goal = Some(point_at(point, pos, 192.0 / if distance > 1.0 { distance } else { 1.0 }));
                    return Ok(());
                }
            }
        }
    }
    if !seen.is_empty() {
        return Ok(());
    }
    let mut wounded = Vec::new();
    for a in friends(arena, i, now, 600.0)? {
        let value = ratio(arena, a)?;
        if a != i && value < 0.6 {
            wounded.push(((value, arena.actors[a].id), a));
        }
    }
    if let Some(target) = least(wounded) {
        let point = arena.position_at(target, now);
        let distance = dist(pos, point);
        if distance > 300.0 {
            brain.goal = Some(point_at(point, pos, 240.0 / distance));
        }
    }
    Ok(())
}
