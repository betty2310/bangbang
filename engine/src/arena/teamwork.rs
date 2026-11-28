//! The orders of the team of Bot V3 bots (`server/bot_teamwork.py`), for the PK maps of
//! this engine (4 and 34): the squad meets at the enemy that the camp saw, or walks on
//! the lane to the other camp, and the bots of a squad fire at one focus.
//!
//! The plan of a camp is kept for 600 ms, while the members of the camp do not change.
//! A Gundam has the role `fighter`, so the order of the bots is the order of their IDs.

use crate::geometry::{dist, hypot, py_round, Point};

use super::bots::{Brain, Observation, Policy};
use super::elite::{mature_sample, policy, ratio, untargetable};
use super::{sum_floats, Arena, Id, Ms, R};

/// `PLAN_MS` and `ORDER_MS`.
const PLAN_MS: Ms = 600;
const ORDER_MS: Ms = 1800;

/// The task of an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Task {
    Skirmish,
    Regroup,
    ClearPath,
}

/// One order of the plan (`result[member['id']]`). All orders of a PK plan have the
/// group `pk:team` and the leash (`target_radius`) 720.
#[derive(Clone, Debug)]
pub struct Order {
    pub task: Task,
    pub goal: Point,
    /// `focus` and `focus_generation`: the enemy that the squad fires at.
    pub focus: Option<(Id, u32)>,
    /// `observed_at` of the focus, or 0.
    pub observed_at: Ms,
    pub target_radius: f64,
}

/// `(id, generation, controlled, eligible, recovering)` of one member.
type Signature = (Id, u32, bool, bool, bool);

/// The plan of one camp (`arena.pk['elite_teams'][camp]`).
#[derive(Clone, Debug)]
pub struct Team {
    signature: Vec<Signature>,
    /// `contacts`: the reports of the plan, which the next plan can use.
    contacts: Vec<Observation>,
    orders: Vec<(Id, Order)>,
    /// `advance`: the stage of the walk on the lane (0, 1 or 2).
    advance: usize,
    plan_at: Ms,
    order_until: Ms,
}

impl Team {
    pub(super) fn rebase(&mut self, shift: &impl Fn(&mut Ms)) {
        shift(&mut self.plan_at);
        shift(&mut self.order_until);
        for report in &mut self.contacts {
            shift(&mut report.observed_at);
        }
        for (_, order) in &mut self.orders {
            shift(&mut order.observed_at);
        }
    }
}

/// A tank of the camp (an item of `_members`).
struct Member {
    id: Id,
    generation: u32,
    pos: Point,
    hp: f64,
    eligible: bool,
    recovering: bool,
    controlled: bool,
}

/// `round((v - 12) / 24) * 24 + 12` for each axis.
fn cell(point: Point) -> Point {
    let axis = |v: f64| py_round((v - 12.0) / 24.0) * 24.0 + 12.0;
    (axis(point.0), axis(point.1))
}

/// `_unit(start, end)`.
fn unit(start: Point, end: Point) -> Point {
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = hypot(dx, dy);
    let length = if length > 1.0 { length } else { 1.0 };
    (dx / length, dy / length)
}

/// `_offset(center, facing, forward, lateral)`.
fn offset(center: Point, facing: Point, forward: f64, lateral: f64) -> Point {
    let (dx, dy) = facing;
    (
        center.0 + dx * forward - dy * lateral,
        center.1 + dy * forward + dx * lateral,
    )
}

/// `_centroid(members)`. The positions are whole numbers, so the sums are exact.
fn centroid(members: &[&Member]) -> Point {
    let count = members.len() as f64;
    let x: f64 = members.iter().map(|m| m.pos.0).sum();
    let y: f64 = members.iter().map(|m| m.pos.1).sum();
    (x / count, y / count)
}

/// `_formation_core(members)`: the members near the member with the most healthy
/// members near it.
fn formation_core<'a>(members: &[&'a Member]) -> Vec<&'a Member> {
    let ready: Vec<&Member> = {
        let ready: Vec<&Member> = members.iter().copied().filter(|m| !m.recovering).collect();
        if ready.is_empty() {
            members.to_vec()
        } else {
            ready
        }
    };
    // `min(ready, key=lambda m: (-sum(...), m['role'] != 'frontline', -m['hp'], m['id']))`.
    let mut anchor: Option<(f64, f64, Id, &Member)> = None;
    for &m in &ready {
        let weights: Vec<f64> = ready
            .iter()
            .filter(|n| dist(m.pos, n.pos) <= 480.0)
            .map(|n| 0.4 + 0.6 * n.hp)
            .collect();
        let key = (-sum_floats(&weights), -m.hp, m.id);
        let smaller =
            anchor.is_none_or(|(a, b, c, _)| key.0 < a || (key.0 == a && (key.1 < b || (key.1 == b && key.2 < c))));
        if smaller {
            anchor = Some((key.0, key.1, key.2, m));
        }
    }
    let Some((_, _, _, anchor)) = anchor else {
        return Vec::new();
    };
    ready.into_iter().filter(|m| dist(m.pos, anchor.pos) <= 480.0).collect()
}

/// `_members(arena, camp, now)`: the living tanks of the camp, in the order of the IDs.
/// The bot that decides now has `current` as its brain.
fn members(arena: &Arena, camp: u8, current: (Id, &Brain), now: Ms) -> R<Vec<Member>> {
    let mut members = Vec::new();
    for (index, actor) in arena.actors.iter().enumerate() {
        if actor.camp != camp || !actor.alive() || actor.is_npc() {
            continue;
        }
        // `_ratio`: the maximum HP of a tank is never 0.
        let hp = ratio(arena, index)?;
        // `_eligible`: no stasis, no fog and no buff of the type 26 (stealth).
        let eligible = !untargetable(arena, index, now)? && !arena.buff_types(index, now)?.contains(&26);
        let recovering = if actor.id == current.0 {
            current.1.repair_goal.is_some()
        } else {
            arena
                .bot_brains
                .get(&actor.id)
                .is_some_and(|brain| brain.repair_goal.is_some())
        };
        members.push(Member {
            id: actor.id,
            generation: actor.generation,
            pos: arena.position_at(index, now),
            hp,
            eligible,
            recovering,
            controlled: !actor.human() && policy(arena, index) == Policy::Elite,
        });
    }
    members.sort_by_key(|m| m.id);
    Ok(members)
}

/// `_reports(arena, members, previous, now)`: the newest mature sample of each enemy
/// that the camp saw, from the last plan and from the brain of each member.
fn reports(
    arena: &Arena,
    members: &[Member],
    previous: &[Observation],
    current: (Id, &Brain),
    now: Ms,
) -> Vec<Observation> {
    let mut reports: Vec<Observation> = Vec::new();
    let mut sources: Vec<&[Observation]> = vec![previous];
    for member in members {
        if member.id == current.0 {
            sources.push(&current.1.observations);
        } else if let Some(brain) = arena.bot_brains.get(&member.id) {
            sources.push(&brain.observations);
        }
    }
    for observations in sources {
        for observation in observations {
            if !mature_sample(observation, now) {
                continue;
            }
            match reports.iter_mut().find(|report| report.id == observation.id) {
                Some(old) if old.observed_at >= observation.observed_at => {}
                Some(old) => *old = observation.clone(),
                None => reports.push(observation.clone()),
            }
        }
    }
    reports.sort_by_key(|report| report.id);
    reports
}

/// `_goal(arena, member, wanted, reserved)`: the free cell near `wanted` that the member
/// can reach, away from the goals of the other members of the squad.
fn goal(arena: &mut Arena, member: &Member, wanted: Point, reserved: &[Point]) -> Option<Point> {
    let wanted = arena.map.clamp_tank_position(wanted);
    let source = arena.nav.nearest(&arena.map, member.pos);
    let reachable = source.map(|source| arena.nav.reachable(&arena.map, source));
    let base = cell(wanted);
    let around = |steps: i32| -> Vec<Point> {
        let mut cells = Vec::new();
        for dx in -steps..=steps {
            for dy in -steps..=steps {
                cells.push((base.0 + f64::from(dx) * 24.0, base.1 + f64::from(dy) * 24.0));
            }
        }
        cells
    };
    let cost = |point: Point| {
        let crowd: Vec<f64> = reserved
            .iter()
            .map(|&q| {
                let value = 64.0 - dist(point, q);
                if value > 0.0 {
                    value * 8.0
                } else {
                    0.0
                }
            })
            .collect();
        dist(point, wanted) + sum_floats(&crowd)
    };
    let choose = |arena: &mut Arena, candidates: Vec<Point>| {
        let mut sorted: Vec<(f64, Point)> = candidates.into_iter().map(|p| (cost(p), p)).collect();
        sorted.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1 .0.total_cmp(&b.1 .0))
                .then(a.1 .1.total_cmp(&b.1 .1))
        });
        let mut first_legal = None;
        for (_, point) in sorted {
            if !arena.nav.clear(&arena.map, point, point) {
                continue;
            }
            first_legal.get_or_insert(point);
            if reachable.as_ref().is_some_and(|component| component.contains(point)) {
                return Some(point);
            }
        }
        first_legal
    };
    if let Some(point) = choose(arena, around(3)) {
        return Some(point);
    }
    // A wide solid block (the ice of map 4) can cover all 49 cells near the point.
    if let Some(point) = choose(arena, around(12)) {
        return Some(point);
    }
    let cells: Vec<Point> = reachable
        .as_ref()
        .map(|component| component.iter().collect())
        .unwrap_or_default();
    if let Some(point) = choose(arena, cells) {
        return Some(point);
    }
    arena
        .nav
        .clear(&arena.map, member.pos, member.pos)
        .then_some(member.pos)
}

/// `_pk_plan(arena, camp, members, bots, reports, previous, now)` for maps 4 and 34, and
/// the new stage of the walk on the lane.
fn pk_plan(
    arena: &mut Arena,
    camp: u8,
    bots: &[&Member],
    reports: &[Observation],
    advance: usize,
) -> (Vec<(Id, Order)>, usize) {
    let mut result: Vec<(Id, Order)> = Vec::new();
    let mut advance = advance;
    let enemies: Vec<&Observation> = reports.iter().filter(|s| s.barrier.is_none()).collect();
    let core = formation_core(bots);
    let team_center = centroid(&core);
    let near: Vec<&Observation> = enemies
        .iter()
        .copied()
        .filter(|s| dist(s.pos, team_center) < 1100.0)
        .collect();
    let (mut center, facing);
    if near.is_empty() {
        let (start, end) = (arena.spawn(camp, 0, false), arena.spawn(3 - camp, 0, false));
        let stage = advance;
        let fraction = [0.50, 0.70, 0.86][stage.min(2)];
        center = (
            start.0 + (end.0 - start.0) * fraction,
            start.1 + (end.1 - start.1) * fraction,
        );
        if dist(team_center, center) < 180.0 {
            advance = (stage + 1).min(2);
        }
        facing = unit(start, end);
    } else {
        // `min(near, key=lambda s: (dist + hp * 300, id))`.
        let mut best: Option<(f64, &Observation)> = None;
        for &s in &near {
            let value = dist(s.pos, team_center) + s.hp * 300.0;
            if best.is_none_or(|(least, kept)| value < least || (value == least && s.id < kept.id)) {
                best = Some((value, s));
            }
        }
        let target = best.map(|(_, s)| s).unwrap_or(near[0]);
        facing = unit(team_center, target.pos);
        // The squad meets at the range of the fight, not on the enemy.
        center = offset(target.pos, facing, -280.0, 0.0);
    }
    let mut spread: f64 = 0.0;
    for (index, m) in bots.iter().enumerate() {
        let distance = dist(m.pos, team_center);
        if index == 0 || distance > spread {
            spread = distance;
        }
    }
    let separated = bots.len() > 1 && spread > 540.0 && !near.iter().any(|s| s.hp < 0.25);
    if separated && near.is_empty() {
        // `min(available, key=lambda m: (sum(dist to each member), role != 'frontline', id))`.
        let mut anchor: Option<(f64, &Member)> = None;
        for &m in bots {
            let distances: Vec<f64> = bots.iter().map(|n| dist(m.pos, n.pos)).collect();
            let total = sum_floats(&distances);
            if anchor.is_none_or(|(least, kept)| total < least || (total == least && m.id < kept.id)) {
                anchor = Some((total, m));
            }
        }
        if let Some((_, anchor)) = anchor {
            center = offset(anchor.pos, facing, 72.0, 0.0);
        }
    }
    let count = bots.len() as f64;
    for (i, member) in bots.iter().enumerate() {
        // `forward` of the role `fighter` is 20.
        let point = offset(center, facing, 20.0, (i as f64 - (count - 1.0) / 2.0) * 90.0);
        let regroup =
            separated && dist(member.pos, team_center) > 420.0 && !near.iter().any(|s| dist(member.pos, s.pos) < 360.0);
        let task = if regroup {
            Task::Regroup
        } else if near.is_empty() && arena.map_id == 34 {
            Task::ClearPath
        } else {
            Task::Skirmish
        };
        // `_order`: the goals of the squad are reserved.
        let reserved: Vec<Point> = result.iter().map(|(_, order)| order.goal).collect();
        if let Some(goal) = goal(arena, member, point, &reserved) {
            result.push((
                member.id,
                Order {
                    task,
                    goal,
                    focus: None,
                    observed_at: 0,
                    target_radius: 720.0,
                },
            ));
        }
    }
    (result, advance)
}

/// `_focus(result, reports, members, previous, now)`: the enemy that the squad fires at.
fn focus(result: &mut [(Id, Order)], reports: &[Observation], members: &[Member], old: &[(Id, Order)], now: Ms) {
    if result.is_empty() {
        return;
    }
    let squad: Vec<&Member> = result
        .iter()
        .filter_map(|(id, _)| members.iter().find(|m| m.id == *id))
        .collect();
    let ready: Vec<&Member> = {
        let ready: Vec<&Member> = squad.iter().copied().filter(|m| !m.recovering).collect();
        if ready.is_empty() {
            squad.clone()
        } else {
            ready
        }
    };
    let center = centroid(&ready);
    let tanks: Vec<&Observation> = reports.iter().filter(|s| s.barrier.is_none()).collect();
    let contacts: Vec<&Observation> = tanks
        .iter()
        .copied()
        .filter(|s| result.iter().any(|(_, o)| dist(s.pos, o.goal) <= o.target_radius))
        .collect();
    // No contact: a PK plan has no siege target, no cart and no robot.
    let mut best: Option<(f64, &Observation)> = None;
    for &contact in &contacts {
        let support = ready.iter().filter(|m| dist(m.pos, contact.pos) <= 650.0).count() as i64;
        let opposition = tanks.iter().filter(|s| dist(s.pos, contact.pos) <= 350.0).count() as i64;
        let peel = members.iter().any(|m| m.hp < 0.5 && dist(m.pos, contact.pos) < 260.0);
        let sticking = result
            .iter()
            .filter(|(id, _)| {
                old.iter()
                    .find(|(other, _)| other == id)
                    .is_some_and(|(_, order)| order.focus == Some((contact.id, contact.generation)))
            })
            .count() as i64;
        let control = contact.control_ms() > now - contact.observed_at + 180;
        let mut value = dist(center, contact.pos) + contact.hp * 270.0;
        value += contact.elite.as_ref().map_or(0.0, |extra| extra.shield) * 220.0;
        value += if contact.guarded() { 650.0 } else { 0.0 };
        value -= if control { 100.0 } else { 0.0 };
        value += ((opposition - support).max(0) * 130) as f64;
        value -= (support * 40) as f64;
        value -= if peel { 180.0 } else { 0.0 };
        value -= (sticking * 25).min(100) as f64;
        if best.is_none_or(|(least, kept)| value < least || (value == least && contact.id < kept.id)) {
            best = Some((value, contact));
        }
    }
    let Some((_, chosen)) = best else {
        return;
    };
    for (_, order) in result.iter_mut() {
        if dist(chosen.pos, order.goal) > order.target_radius {
            continue;
        }
        order.focus = Some((chosen.id, chosen.generation));
        order.observed_at = chosen.observed_at;
    }
}

/// `_fresh_orders`: a copy of the order, without a focus that is not mature now.
fn fresh(order: &Order, now: Ms) -> Order {
    let mut order = order.clone();
    if order.focus.is_some() && !(180..=1000).contains(&(now - order.observed_at)) {
        order.focus = None;
        order.observed_at = 0;
    }
    order
}

/// `orders(arena, camp, now).get(id)`: the order of one bot. The bot that decides now
/// gives its brain, because the arena does not have it during the decision.
pub(super) fn order_for(arena: &mut Arena, camp: u8, id: Id, brain: &Brain, now: Ms) -> R<Option<Order>> {
    if arena.pk.finished || !(1..=2).contains(&camp) {
        return Ok(None);
    }
    let current = (id, brain);
    let members = members(arena, camp, current, now)?;
    if !members.iter().any(|m| m.controlled) {
        return Ok(None);
    }
    let side = usize::from(camp) - 1;
    let signature: Vec<Signature> = members
        .iter()
        .map(|m| (m.id, m.generation, m.controlled, m.eligible, m.recovering))
        .collect();
    if let Some(team) = &arena.elite.teams[side] {
        if team.signature == signature && now < team.plan_at {
            return Ok(team
                .orders
                .iter()
                .find(|(other, _)| *other == id)
                .map(|(_, o)| fresh(o, now)));
        }
    }
    let previous = arena.elite.teams[side].take();
    let (contacts, old_orders, advance, lease) = match &previous {
        Some(team) => (&team.contacts[..], &team.orders[..], team.advance, team.order_until),
        None => (&[][..], &[][..], 0, 0),
    };
    let reports = reports(arena, &members, contacts, current, now);
    let bots: Vec<&Member> = members.iter().filter(|m| m.controlled).collect();
    let (mut result, advance) = pk_plan(arena, camp, &bots, &reports, advance);
    focus(&mut result, &reports, &members, old_orders, now);
    let order = result
        .iter()
        .find(|(other, _)| *other == id)
        .map(|(_, o)| fresh(o, now));
    arena.elite.teams[side] = Some(Team {
        signature,
        contacts: reports,
        orders: result,
        advance,
        plan_at: now + PLAN_MS,
        order_until: if now < lease { lease } else { now + ORDER_MS },
    });
    Ok(order)
}
