//! The bots with the policy `elite_v1` ("Bot V3"): `server/bot_elite.py`, with
//! `bot_execution.py` (the basic attack that a bot holds between two decisions) and
//! `bot_engagement.py` (the retreat of a bot that is alone in a fight).
//!
//! A Bot V3 bot uses the legacy code of `bots.rs` when its camp saw an enemy tank near
//! it ("contact"), with its own aim and target choice. Else it follows the orders of its
//! team (`teamwork.rs`). Each function follows the Python function of the same name and
//! uses the random generator in the same order. Only the rules that a Gundam room on the
//! maps of this engine (4 and 34) reaches are here:
//!
//! - all tanks are Gundams: the role of a bot is `fighter`, its range is `nFireRange`,
//!   its basic attack is the projectile 302600, and `ready` (the laser of slot 2) is the
//!   only state of the kit that stops the extra moves of a bot;
//! - `support` and the native combat of a Gundam do not change the goal, so
//!   `elite_native_goal` is always false;
//! - a sample without `barrier` is a tank. A bot with such a sample within 960 px is in
//!   contact, so the team code sees no enemy tank near the bot: no retreat, no
//!   `elite_retreat_until` and no pressure;
//! - `bot_pro_hazards` reads only the warning 388311 of Chu Du, which no Gundam makes;
//! - no Gundam gives the buffs of `_PROJECTILE_GUARDS` or the spread buffs of
//!   `_contagion_friends`. The code reads the buffs, so these rules stay correct.

use crate::decimal::Decimal;
use crate::geometry::{dist, hypot, point_at, py_round, rect_contact, Point, Rect};

use super::actor::DIRECTIONS;
use super::bot_kits;
use super::bots::{self, Brain, Observation, Policy};
use super::teamwork::{self, Order, Task};
use super::tanks::Flag;
use super::{sum_floats, Arena, Id, Ms, Out, CTX, R};

/// `MIN_REACTION_MS` and `MAX_CONTACT_AGE_MS`: the age of a sample that a bot uses.
const MIN_REACTION_MS: Ms = 180;
const MAX_CONTACT_AGE_MS: Ms = 1000;

/// `_PROJECTILE_GUARDS`: the buffs that block or reflect projectiles.
const PROJECTILE_GUARDS: [i64; 8] = [332206, 386111, 351401, 323401, 382121, 334212, 341401, 318402];

/// The Bot V3 state of the arena.
#[derive(Clone, Debug, Default)]
pub(crate) struct State {
    /// The policy of the bots of camp 1 and of camp 2.
    pub(crate) camps: [Policy; 2],
    /// `arena.pk['elite_teams']`: the plan of camp 1 and of camp 2.
    pub(crate) teams: [Option<teamwork::Team>; 2],
    /// `brain['_pro_cast_context']` of the bot that fights now (see `bots::perform`).
    pub(crate) cast_context: Option<CastContext>,
}

/// `_pro_cast_context`: the target and the cursor of the fight of a Bot V3 bot.
#[derive(Clone, Debug)]
pub(crate) struct CastContext {
    pub(crate) sample: Observation,
    pub(crate) cursor: Point,
    pub(crate) observed_at: Ms,
}

impl State {
    pub(crate) fn new(camps: [Policy; 2]) -> State {
        State {
            camps,
            teams: [None, None],
            cast_context: None,
        }
    }

    /// The changes of `_rebase_clock` (`battle_persistence.TIMES`).
    pub(crate) fn rebase(&mut self, shift: impl Fn(&mut Ms)) {
        for team in self.teams.iter_mut().flatten() {
            team.rebase(&shift);
        }
    }
}

/// The fields that `bot_elite.observe` adds to a sample.
#[derive(Clone, Debug)]
pub struct Sample {
    /// `elite_shield`: the shields of the target, as a part of its HP (2 at most).
    pub shield: f64,
    /// `elite_guarded`: the target takes no damage.
    pub guarded: bool,
    /// `elite_control_ms`: the time left of a stun, a root or a charm of the target.
    pub control_ms: Ms,
    /// `elite_projectile_guard_ms`: the time left of a guard against projectiles.
    pub projectile_guard_ms: Ms,
    /// `elite_track_stability`: 1 when the target moves on a straight line.
    pub track_stability: f64,
}

/// `pro_fire_plan`: a basic attack that the bot can fire until its next decision.
#[derive(Clone, Debug)]
pub struct FirePlan {
    pub generation: u32,
    pub contact: Observation,
    pub cursor: Point,
    pub observed_at: Ms,
}

/// The fields of `sample.get(...)` with the defaults of `bot_elite`. A sample of a legacy
/// bot has none of these fields.
impl Observation {
    fn shield(&self) -> f64 {
        self.elite.as_ref().map_or(0.0, |extra| extra.shield)
    }

    pub(super) fn guarded(&self) -> bool {
        self.elite.as_ref().is_some_and(|extra| extra.guarded)
    }

    pub(super) fn control_ms(&self) -> Ms {
        self.elite.as_ref().map_or(0, |extra| extra.control_ms)
    }

    fn projectile_guard_ms(&self) -> Ms {
        self.elite.as_ref().map_or(0, |extra| extra.projectile_guard_ms)
    }

    fn track_stability(&self) -> f64 {
        self.elite.as_ref().map_or(0.85, |extra| extra.track_stability)
    }
}

/// `bot_policy.policy_for(arena, actor)`.
pub(crate) fn policy(arena: &Arena, i: usize) -> Policy {
    let actor = &arena.actors[i];
    if actor.human() || actor.is_npc() {
        return Policy::Legacy;
    }
    let camp = usize::from(actor.camp);
    arena.elite.camps.get(camp.wrapping_sub(1)).copied().unwrap_or_default()
}

/// `float(actor.hp / actor.max_hp)`.
pub(super) fn ratio(arena: &Arena, i: usize) -> R<f64> {
    let actor = &arena.actors[i];
    Ok(actor.hp.div(&actor.max_hp, &CTX)?.to_f64())
}

/// `MIN_REACTION_MS <= now - observed_at <= MAX_CONTACT_AGE_MS`.
pub(super) fn mature_sample(sample: &Observation, now: Ms) -> bool {
    (MIN_REACTION_MS..=MAX_CONTACT_AGE_MS).contains(&(now - sample.observed_at))
}

/// `mature_contacts(seen, now)`.
fn mature<'a>(seen: &[&'a Observation], now: Ms) -> Vec<&'a Observation> {
    seen.iter()
        .copied()
        .filter(|sample| mature_sample(sample, now))
        .collect()
}

/// `max(lower, min(upper, value))` with the order of the arguments of Python.
fn bound(lower: f64, upper: f64, value: f64) -> f64 {
    let value = if value < upper { value } else { upper };
    if value > lower {
        value
    } else {
        lower
    }
}

/// `min(a, b)` of Python: `b` only when it is smaller.
fn least(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}

/// `tuple(round(value) for value in goal)`.
fn rounded(goal: Point) -> Point {
    (py_round(goal.0), py_round(goal.1))
}

/// `wall_contact(start, dest, exclude=...) is not None`, with no padding.
fn wall(arena: &Arena, start: Point, dest: Point, exclude: Option<Rect>) -> bool {
    let exclude: Vec<Rect> = exclude.into_iter().collect();
    arena.map.wall_contact(start, dest, 0.0, &exclude, false).is_some()
}

/// The states of a kit that the extra moves of a bot leave alone: `any(getattr(actor,
/// key) for key in ('channel', 'ready', 'dash', ...))`, `now < actor.forced_until`, and a
/// forced motion. A Gundam has only `ready` of these keys.
fn busy(arena: &Arena, i: usize, now: Ms) -> bool {
    let actor = &arena.actors[i];
    (actor.rules.flag)(arena, i, Flag::Ready)
        || now < actor.forced_until
        || actor
            .motion
            .is_some_and(|motion| actor.motion_kind != 0 && motion.end > now)
}

/// `actor.is_untargetable()` for the buffs of this engine (stasis 357402, fog 358902).
pub(super) fn untargetable(arena: &Arena, i: usize, now: Ms) -> R<bool> {
    let id = arena.actors[i].id;
    if arena.has_buff(id, 357402, now) {
        return Ok(true);
    }
    Ok(arena.has_buff(id, 358902, now) && !arena.buff_types(i, now)?.contains(&32))
}

/// `bot_execution.basic_range(actor, now)`.
fn basic_range(arena: &Arena, i: usize) -> R<f64> {
    Ok(arena.actors[i].stat_int("nFireRange")? as f64)
}

/// The part of `bot_ai.tick` for one Bot V3 bot.
pub(super) fn think(arena: &mut Arena, i: usize, brain: &mut Brain, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if now >= brain.notice_at {
        // The brain keeps its observations during the decision: the team reads them.
        let seen = brain.observations.clone();
        packets.extend(decide(arena, i, brain, &seen, now)?);
        if arena.pk.finished {
            return Ok(packets);
        }
        prepare(arena, i, brain, &seen, now)?;
        evade(arena, i, brain, now)?;
        brain.observations = observe(arena, i, &seen, now)?;
        brain.bullets = bots::observe_bullets(arena, i, now);
        let (low, high) = arena.actors[i].info.difficulty.tuning().elite_notice;
        brain.notice_at = now + arena.rng.randint(low, high)?;
    }
    if arena.pk.finished {
        return Ok(packets);
    }
    if brain.fire_plan.is_some() {
        packets.extend(fire(arena, i, brain, now)?);
        if arena.pk.finished {
            return Ok(packets);
        }
    }
    if let Some(goal) = brain.goal {
        packets.extend(bots::walk(arena, i, brain, goal, now)?);
    }
    Ok(packets)
}

/// `observe(arena, actor, brain, now)`: the samples of `bot_ai.observe` with the public
/// state of each target at this time.
fn observe(arena: &Arena, i: usize, previous: &[Observation], now: Ms) -> R<Vec<Observation>> {
    let mut seen = bots::observe(arena, i, previous, now)?;
    for sample in &mut seen {
        let target = &arena.actors[arena.must_find(sample.id)?];
        // `sum(shield.remaining for ...) / target.max_hp`; the sum of no shield is 0.
        let mut shields = Decimal::zero();
        for shield in target.shields.iter().filter(|shield| shield.expires_ms > now) {
            shields = shields.add(&shield.remaining, &CTX)?;
        }
        let shield = least(2.0, shields.div(&target.max_hp, &CTX)?.to_f64());
        // `damage_immune('physical') and damage_immune('energy')`: the spawn protection
        // is the only immunity of this engine (see `Arena::damage_immune`).
        let guarded = now < target.pk_safe_until;
        let (mut control_ms, mut projectile_guard_ms) = (0, 0);
        for ((owner, template), (_, end)) in arena.active_buffs.iter() {
            if *owner != target.id || *end <= now {
                continue;
            }
            let types = arena.tables.buff_effect_types(&[*template])?;
            if types.iter().any(|kind| [30, 36, 62].contains(kind)) {
                control_ms = control_ms.max((end - now).min(3000));
            }
            if PROJECTILE_GUARDS.contains(template)
                && (*template != 386111 || [10_000_111, 10_000_055].contains(&target.info.tank_id))
            {
                projectile_guard_ms = projectile_guard_ms.max((end - now).min(10000));
            }
        }
        let mut track_stability = 0.85;
        if let Some(old) = previous.iter().rev().find(|row| row.id == sample.id) {
            if old.generation == sample.generation {
                let (vx, vy) = sample.velocity;
                let (ox, oy) = old.velocity;
                let (speed, prior_speed) = (hypot(vx, vy), hypot(ox, oy));
                if speed > 20.0 && prior_speed > 20.0 {
                    let alignment = bound(-1.0, 1.0, (vx * ox + vy * oy) / (speed * prior_speed));
                    track_stability = 0.65 + 0.35 * if alignment > 0.0 { alignment } else { 0.0 };
                } else if speed <= 20.0 && prior_speed <= 20.0 {
                    track_stability = 1.0;
                }
            }
        }
        sample.elite = Some(Sample {
            shield,
            guarded,
            control_ms,
            projectile_guard_ms,
            track_stability,
        });
    }
    Ok(seen)
}

/// `aim(arena, actor, sample, now)`: a short prediction from two old samples, with an
/// error.
pub(super) fn aim(arena: &mut Arena, i: usize, sample: &Observation, now: Ms) -> Point {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, sample.pos);
    let age = bound(0.0, 0.5, (now - sample.observed_at) as f64 / 1000.0);
    let travel = least(0.40, distance / 1100.0);
    let mut horizon = least(0.55, age + travel) * arena.rng.uniform(0.75, 0.95);
    let (mut vx, mut vy) = sample.velocity;
    let speed = hypot(vx, vy);
    if speed > 400.0 {
        (vx, vy) = (vx * 400.0 / speed, vy * 400.0 / speed);
    }
    // A stun can end before the bot acts: a short prediction only while it lasts.
    if sample.control_ms() > now - sample.observed_at + 120 {
        horizon *= 0.15;
    }
    let tune = arena.actors[i].info.difficulty.tuning();
    let error = arena.rng.gauss(0.0, 5.0 + distance * 0.014) * tune.error;
    let angle = (sample.pos.1 - pos.1).atan2(sample.pos.0 - pos.0);
    arena.map.clamp_tank_position((
        sample.pos.0 + vx * horizon - angle.sin() * error,
        sample.pos.1 + vy * horizon + angle.cos() * error,
    ))
}

/// `basic_target_open(sample, now, actor)` for a Gundam, whose basic attack is a
/// projectile: false when the sample is too new or too old, or when the target had a
/// guard against projectiles that did not end yet.
pub(super) fn basic_target_open(sample: &Observation, now: Ms) -> bool {
    let age = now - sample.observed_at;
    if !(MIN_REACTION_MS..=MAX_CONTACT_AGE_MS).contains(&age) {
        return false;
    }
    sample.projectile_guard_ms() <= age
}

/// `_intercept_time(delta, velocity, speed)`: the first time at which a projectile of
/// this speed meets a target with this velocity, 0.75 s at most.
fn intercept_time(delta: Point, velocity: Point, speed: f64) -> f64 {
    let (dx, dy) = delta;
    let (vx, vy) = velocity;
    let a = vx * vx + vy * vy - speed * speed;
    let b = 2.0 * (dx * vx + dy * vy);
    let c = dx * dx + dy * dy;
    // `max(1, speed)`: the speed is 1 or more.
    let straight = least(0.75, c.sqrt() / speed);
    if a.abs() < 1e-6 {
        return if b < -1e-6 {
            least(0.75, bound(0.0, f64::INFINITY, -c / b))
        } else {
            straight
        };
    }
    let discriminant = b * b - 4.0 * a * c;
    if discriminant < 0.0 {
        return straight;
    }
    let root = discriminant.sqrt();
    let mut positive = [(-b - root) / (2.0 * a), (-b + root) / (2.0 * a)]
        .into_iter()
        .filter(|value| *value >= 0.0);
    match positive.next() {
        Some(first) => least(0.75, positive.fold(first, least)),
        None => straight,
    }
}

/// `basic_aim(arena, actor, sample, now)`: the cursor of a basic attack, with the lead
/// for the projectile 302600 of a Gundam (twice the speed of the table).
fn basic_aim(arena: &mut Arena, i: usize, sample: &Observation, now: Ms) -> R<Point> {
    let start = arena.position_at(i, now);
    let age = bound(0.0, 0.8, (now - sample.observed_at) as f64 / 1000.0);
    let (mut vx, mut vy) = sample.velocity;
    let speed = hypot(vx, vy);
    if speed > 400.0 {
        (vx, vy) = (vx * 400.0 / speed, vy * 400.0 / speed);
    }
    let stability = bound(0.65, 1.0, sample.track_stability());
    (vx, vy) = (vx * stability, vy * stability);
    let observed = sample.pos;
    let current = (observed.0 + vx * age, observed.1 + vy * age);
    let row = arena.skill_row(302600)?;
    let (life, distance) = (row.int("iLifeTime")?, row.int("iFlyRange")?);
    if life <= 0 || distance <= 0 {
        return Ok(aim(arena, i, sample, now));
    }
    let bonus = Decimal::one().add(&arena.attr_bonus(i, &[23], now)?, &CTX)?.to_f64();
    let bonus = if bonus > 0.01 { bonus } else { 0.01 };
    let own_speed = py_round((distance * 1000) as f64 / life as f64 * 2.0 * bonus);
    let own_speed = if own_speed > 1.0 { own_speed } else { 1.0 };
    let travel = intercept_time((current.0 - start.0, current.1 - start.1), (vx, vy), own_speed);
    let mut horizon = least(1.0, age + 0.0 + travel);
    let controlled = sample.control_ms() as f64 / 1000.0;
    if controlled != 0.0 {
        // The velocity of a target that a stun stopped is its walk before the stun.
        let left = horizon - controlled;
        horizon = if left > 0.0 { left } else { 0.0 } * 0.5;
    }
    let tune = arena.actors[i].info.difficulty.tuning();
    horizon *= tune.elite_lead * arena.rng.uniform(0.92, 1.02);
    let point = (observed.0 + vx * horizon, observed.1 + vy * horizon);
    let distance = dist(start, observed);
    let error = arena.rng.gauss(0.0, 4.0 + distance * 0.008) * tune.error;
    let angle = (point.1 - start.1).atan2(point.0 - start.0);
    Ok(arena
        .map
        .clamp_tank_position((point.0 - angle.sin() * error, point.1 + angle.cos() * error)))
}

/// The lock of a bot on its target: `brain['target']`, `elite_target_generation` and
/// `elite_target_until`.
struct Lock {
    target: Option<Id>,
    generation: Option<u32>,
    until: Ms,
}

/// `_guard_preference_context(arena, actor, candidates, now)`: the targets with a guard
/// against projectiles, when the bot has a target without a guard in its line of fire.
fn guard_preference(arena: &Arena, i: usize, candidates: &[&Observation], now: Ms) -> R<Vec<(Id, u32)>> {
    if busy(arena, i, now) {
        return Ok(Vec::new());
    }
    let contacts = mature(candidates, now);
    let guarded: Vec<(Id, u32)> = contacts
        .iter()
        .filter(|s| !s.guarded() && s.projectile_guard_ms() - (now - s.observed_at) > 180)
        .map(|s| (s.id, s.generation))
        .collect();
    if guarded.is_empty() {
        return Ok(guarded);
    }
    let reach = basic_range(arena, i)?;
    let pos = arena.position_at(i, now);
    for s in &contacts {
        if guarded.contains(&(s.id, s.generation))
            || s.guarded()
            || s.projectile_guard_ms() > now - s.observed_at
            || dist(pos, s.pos) > reach
        {
            continue;
        }
        if !wall(arena, pos, s.pos, s.barrier) {
            return Ok(guarded);
        }
    }
    Ok(Vec::new())
}

/// `_target_score(actor, brain, sample, allies, order, now, guarded)[0]`. A Gundam has
/// the role `fighter`, so the bonus of a `skirmisher` does not apply.
#[allow(clippy::too_many_arguments)]
fn target_score(
    arena: &Arena,
    i: usize,
    lock: &Lock,
    sample: &Observation,
    allies: &[usize],
    order: &Order,
    guarded: &[(Id, u32)],
    now: Ms,
) -> R<f64> {
    let pos = arena.position_at(i, now);
    let distance = dist(pos, sample.pos);
    let mut score = distance * 0.72 + sample.hp * 240.0;
    score += sample.shield() * 150.0;
    if sample.guarded() {
        score += 560.0;
    }
    if guarded.contains(&(sample.id, sample.generation)) {
        score += 360.0;
    }
    if order.focus == Some((sample.id, sample.generation)) {
        score -= 240.0;
    }
    if lock.target == Some(sample.id) && lock.generation == Some(sample.generation) && now < lock.until {
        score -= 85.0;
    }
    if sample.hp <= 0.23 {
        score -= 140.0;
    }
    if sample.control_ms() > now - sample.observed_at + 120 {
        score -= 90.0;
    }
    if sample.barrier.is_none() {
        // Help an ally with few HP near this target.
        let mut endangered: Option<f64> = None;
        for &ally in allies {
            if ally == i || dist(arena.position_at(ally, now), sample.pos) >= 264.0 {
                continue;
            }
            let health = ratio(arena, ally)?;
            if health < 0.55 {
                let value = (1.0 - health) * 250.0;
                endangered = Some(endangered.map_or(value, |best| if value > best { value } else { best }));
            }
        }
        if let Some(value) = endangered {
            score -= value;
        }
        let nearby_friends = allies
            .iter()
            .filter(|&&ally| dist(arena.position_at(ally, now), sample.pos) <= 420.0)
            .count();
        score -= (nearby_friends.min(3) * 30) as f64;
    }
    if !matches!(order.task, Task::Skirmish | Task::Regroup) {
        let over = dist(order.goal, sample.pos) - 200.0;
        score += if over > 0.0 { over } else { 0.0 } * 0.28;
    }
    Ok(score)
}

/// `min(candidates, key=lambda s: (score(s), s['id']))`.
fn best_by<'a>(
    candidates: &[&'a Observation],
    mut score: impl FnMut(&Observation) -> R<f64>,
) -> R<Option<&'a Observation>> {
    let mut best: Option<(f64, &Observation)> = None;
    for &sample in candidates {
        let value = score(sample)?;
        if best.is_none_or(|(least, kept)| value < least || (value == least && sample.id < kept.id)) {
            best = Some((value, sample));
        }
    }
    Ok(best.map(|(_, sample)| sample))
}

/// `select_target(actor, brain, candidates, allies, order, now)`.
fn select_target<'a>(
    arena: &Arena,
    i: usize,
    brain: &mut Brain,
    candidates: &[&'a Observation],
    allies: &[usize],
    order: &Order,
    now: Ms,
) -> R<Option<&'a Observation>> {
    if candidates.is_empty() {
        brain.target = None;
        brain.elite_target_generation = None;
        brain.elite_target_until = 0;
        return Ok(None);
    }
    let guarded = guard_preference(arena, i, candidates, now)?;
    let lock = Lock {
        target: brain.target,
        generation: brain.elite_target_generation,
        until: brain.elite_target_until,
    };
    let target = best_by(candidates, |s| {
        target_score(arena, i, &lock, s, allies, order, &guarded, now)
    })?;
    let Some(target) = target else {
        return Ok(None);
    };
    if (brain.target, brain.elite_target_generation) != (Some(target.id), Some(target.generation)) {
        brain.elite_target_until = now + 650;
    }
    brain.target = Some(target.id);
    brain.elite_target_generation = Some(target.generation);
    Ok(Some(target))
}

/// `_refresh_route(brain, previous)`: a new route when the goal moved by more than 96 px.
fn refresh_route(brain: &mut Brain, previous: Option<Point>) {
    let goal = brain.goal.unwrap_or_default();
    if previous.is_none_or(|previous| dist(previous, goal) > 96.0) {
        brain.repath_at = 0;
    }
}

/// `_retreat_goal(arena, actor, allies, tanks, order, now)`: a point behind a healthy
/// ally, or away from the nearest enemy, or the goal of the order.
fn retreat_goal(arena: &Arena, i: usize, allies: &[usize], tanks: &[&Observation], goal: Point, now: Ms) -> R<Point> {
    let pos = arena.position_at(i, now);
    let mut friends = Vec::new();
    for &ally in allies {
        if ally != i && ratio(arena, ally)? > 0.38 {
            friends.push(ally);
        }
    }
    if !friends.is_empty() {
        let mut best: Option<(f64, Id, usize)> = None;
        for &ally in &friends {
            let point = arena.position_at(ally, now);
            let danger: Vec<f64> = tanks
                .iter()
                .map(|s| 360.0 - dist(point, s.pos))
                .filter(|value| *value > 0.0)
                .collect();
            let score = dist(pos, point) + sum_floats(&danger) * 1.3 - ratio(arena, ally)? * 180.0;
            let id = arena.actors[ally].id;
            if best.is_none_or(|(least, kept, _)| score < least || (score == least && id < kept)) {
                best = Some((score, id, ally));
            }
        }
        let friend = best.map(|(_, _, ally)| ally).unwrap_or(friends[0]);
        let mut goal = arena.position_at(friend, now);
        if let Some(nearest) = nearest_to(tanks, goal) {
            let distance = at_least_one(dist(goal, nearest.pos));
            goal = point_at(goal, nearest.pos, -144.0 / distance);
        }
        let goal = arena.map.clamp_tank_position(goal);
        if arena.map.can_walk_to(goal) {
            return Ok(goal);
        }
        return Ok(arena.position_at(friend, now));
    }
    if let Some(threat) = nearest_to(tanks, pos) {
        let distance = at_least_one(dist(pos, threat.pos));
        let point = arena
            .map
            .clamp_tank_position(point_at(pos, threat.pos, -216.0 / distance));
        if arena.map.can_walk_to(point) {
            return Ok(point);
        }
    }
    // `order.get('goal') or spawn(...)`: the goal of the order is a point here.
    Ok(goal)
}

/// `max(1, value)`.
fn at_least_one(value: f64) -> f64 {
    if value > 1.0 {
        value
    } else {
        1.0
    }
}

/// `min(tanks, key=lambda s: math.dist(point, s['pos']))`.
fn nearest_to<'a>(tanks: &[&'a Observation], point: Point) -> Option<&'a Observation> {
    let mut best: Option<(f64, &Observation)> = None;
    for &s in tanks {
        let distance = dist(point, s.pos);
        if best.is_none_or(|(least, _)| distance < least) {
            best = Some((distance, s));
        }
    }
    best.map(|(_, s)| s)
}

/// `bot_engagement.spacing_range(arena, actor, target, order, desired, now)`: the bot
/// keeps the distance of its basic attack while all its skills cool down.
fn spacing_range(arena: &Arena, i: usize, target: &Observation, order: &Order, desired: f64, now: Ms) -> R<f64> {
    if !matches!(order.task, Task::Skirmish | Task::ClearPath) || target.barrier.is_some() || busy(arena, i, now) {
        return Ok(desired);
    }
    for slot in [1, 2, 10] {
        if arena.skill_sealed(i, slot, now)? {
            continue;
        }
        // `actor.cooldowns.get(slot, now + 1000) <= now + 350`.
        if arena.actors[i].cooldown(slot).unwrap_or(now + 1000) <= now + 350 {
            return Ok(desired);
        }
    }
    let reach = basic_range(arena, i)?;
    if reach < desired + 120.0 {
        return Ok(desired);
    }
    Ok(least(reach - 45.0, desired + 180.0))
}

/// `_combat_goal(arena, actor, allies, tanks, target, order, desired, blocked, now)`: a
/// point on a ring around the target, at the distance of the fight. A Gundam room has
/// no spreading burn (`_contagion_friends` is empty).
#[allow(clippy::too_many_arguments)]
fn combat_goal(
    arena: &Arena,
    i: usize,
    allies: &[usize],
    tanks: &[&Observation],
    target: &Observation,
    order: &Order,
    desired: f64,
    blocked: bool,
    now: Ms,
) -> R<Point> {
    let desired = spacing_range(arena, i, target, order, desired, now)?;
    let pos = arena.position_at(i, now);
    let distance = dist(pos, target.pos);
    let task = order.task;
    let objective = order.goal;
    if task == Task::Regroup && distance > 240.0 {
        return Ok(objective);
    }
    let roaming = matches!(task, Task::Skirmish | Task::ClearPath);
    if !roaming
        && (dist(target.pos, objective) > order.target_radius || (dist(pos, objective) > 300.0 && distance > 300.0))
    {
        return Ok(objective);
    }
    let friends: Vec<Point> = allies
        .iter()
        .filter(|&&ally| ally != i)
        .map(|&ally| arena.position_at(ally, now))
        .collect();
    let crowded = friends.iter().any(|&p| dist(pos, p) < 88.0);
    let close = least(260.0, desired - 70.0);
    let threats_close = tanks.iter().any(|s| dist(pos, s.pos) < close);
    if !blocked && (distance - desired).abs() < 65.0 && !crowded && !threats_close {
        return Ok(pos);
    }
    let angle = (pos.1 - target.pos.1).atan2(pos.0 - target.pos.0);
    let turn = if arena.actors[i].id % 2 == 1 { 1.0 } else { -1.0 };
    let radius = if desired > 84.0 { desired } else { 84.0 };
    let mut points = Vec::new();
    for offset in [0.0, turn * 0.28, -turn * 0.28, turn * 0.56, -turn * 0.56] {
        let p = arena.map.clamp_tank_position((
            target.pos.0 + (angle + offset).cos() * radius,
            target.pos.1 + (angle + offset).sin() * radius,
        ));
        if !arena.map.can_walk_to(p) {
            continue;
        }
        if task != Task::Regroup && !roaming && dist(p, objective) > order.target_radius {
            continue;
        }
        points.push(p);
    }
    if points.is_empty() {
        return Ok(if blocked && roaming { target.pos } else { objective });
    }
    if blocked {
        // A point with a line of fire, out of the 48 px in which the walk stops.
        let clear: Vec<Point> = points
            .iter()
            .copied()
            .filter(|&p| dist(pos, p) >= 48.0 && !wall(arena, p, target.pos, None))
            .collect();
        if clear.is_empty() {
            return Ok(if roaming { target.pos } else { objective });
        }
        points = clear;
    }
    let role_factor = 0.7;
    let mut best: Option<(f64, Point)> = None;
    for p in points {
        let spacing: Vec<f64> = friends
            .iter()
            .map(|&q| 100.0 - dist(p, q))
            .filter(|value| *value > 0.0)
            .map(|value| value * 4.0)
            .collect();
        let danger: Vec<f64> = tanks
            .iter()
            .filter(|s| s.id != target.id)
            .map(|s| 240.0 - dist(p, s.pos))
            .filter(|value| *value > 0.0)
            .collect();
        let line = if wall(arena, p, target.pos, None) { 160.0 } else { 0.0 };
        let leash = if roaming { 0.0 } else { dist(p, objective) * 0.18 };
        let score = dist(pos, p) + sum_floats(&spacing) + sum_floats(&danger) * role_factor + line + leash;
        if best.is_none_or(|(least, _)| score < least) {
            best = Some((score, p));
        }
    }
    Ok(best.map_or(objective, |(_, p)| p))
}

/// `_distant_contact_focus(arena, actor, candidates, order, now)`: the focus of the team
/// when it is out of range and the bot has another target in range.
fn distant_focus(
    arena: &Arena,
    i: usize,
    candidates: &[&Observation],
    focus: Option<(Id, u32)>,
    now: Ms,
) -> R<Option<(Id, u32)>> {
    if busy(arena, i, now) {
        return Ok(None);
    }
    let contacts: Vec<&Observation> = mature(candidates, now)
        .into_iter()
        .filter(|s| s.barrier.is_none())
        .collect();
    let Some(chosen) = contacts.iter().copied().find(|s| Some((s.id, s.generation)) == focus) else {
        return Ok(None);
    };
    let reach = basic_range(arena, i)?;
    let pos = arena.position_at(i, now);
    if dist(pos, chosen.pos) <= reach + 24.0 {
        return Ok(None);
    }
    let other = contacts.iter().any(|s| {
        !std::ptr::eq(*s, chosen) && !s.guarded() && dist(pos, s.pos) <= reach && !wall(arena, pos, s.pos, None)
    });
    Ok(other.then_some((chosen.id, chosen.generation)))
}

/// `_recover_blocker(arena, actor, brain, seen, now)`: the obstacle that stops the route
/// of the bot to a repair box, when the bot can hit it and sees no enemy tank.
fn recover_blocker<'a>(
    arena: &Arena,
    i: usize,
    brain: &Brain,
    seen: &[&'a Observation],
    now: Ms,
) -> R<Option<&'a Observation>> {
    let (Some(repair), Some(hint), Some(goal)) = (brain.repair_goal, &brain.route_blocker, brain.goal) else {
        return Ok(None);
    };
    let actor = &arena.actors[i];
    if !brain.path.is_empty()
        || dist(goal, repair) > 20.0
        || dist(hint.goal, repair) > 96.0
        || !actor.alive()
        || actor.is_npc()
        || arena.blocked(i, true, now)?
        || arena.blocked(i, false, now)?
        || actor.motion.is_some_and(|motion| motion.end > now)
        || (actor.rules.flag)(arena, i, Flag::Ready)
    {
        return Ok(None);
    }
    let pos = arena.position_at(i, now);
    if dist(pos, hint.origin) > 96.0 || dist(pos, repair) < 20.0 {
        return Ok(None);
    }
    let contacts = mature(seen, now);
    let Some(blocker) = contacts
        .iter()
        .copied()
        .find(|s| s.barrier.is_some() && s.id == hint.id && s.generation == hint.generation)
    else {
        return Ok(None);
    };
    let reach = basic_range(arena, i)?;
    let rect = blocker.barrier;
    let rectangles: Vec<Rect> = rect.into_iter().collect();
    if dist(pos, blocker.pos) > reach
        || rect_contact(pos, repair, &rectangles, 35.999).is_none()
        || wall(arena, pos, blocker.pos, rect)
    {
        return Ok(None);
    }
    let sight = if reach > 360.0 { reach } else { 360.0 };
    if contacts
        .iter()
        .any(|s| s.barrier.is_none() && dist(pos, s.pos) <= sight && !wall(arena, pos, s.pos, None))
    {
        return Ok(None);
    }
    Ok(Some(blocker))
}

/// The arguments of `bot_ai.combat` that the fight code changes.
pub(super) struct Fight<'a> {
    pub seen: &'a [&'a Observation],
    pub nearby: &'a [&'a Observation],
    pub allies: &'a [usize],
    pub target: &'a Observation,
    pub dest: Point,
    pub retreat: bool,
    pub blocked: bool,
    pub recovering: bool,
}

/// `bot_ai.combat` for a Bot V3 bot: the choice of the target in contact, the retreat of
/// a bot that is alone, then the native combat of the kit.
pub(super) fn combat(
    arena: &mut Arena,
    i: usize,
    brain: &mut Brain,
    mut fight: Fight<'_>,
    contact: Option<Option<Point>>,
    now: Ms,
) -> R<Vec<Out>> {
    if let Some(previous_goal) = contact {
        contact_combat(arena, i, brain, &mut fight, previous_goal, now)?;
    }
    fight.retreat = engagement(arena, i, brain, &fight, now)?;
    arena.elite.cast_context = Some(CastContext {
        sample: fight.target.clone(),
        cursor: fight.dest,
        observed_at: now,
    });
    let native = bot_kits::Fight {
        allies: fight.allies,
        target: fight.target,
        nearby: fight.nearby,
        seen: fight.seen,
        dest: fight.dest,
        retreat: fight.retreat,
        blocked: fight.blocked,
        recovering: fight.recovering,
        now,
    };
    let result = bots::native_combat(arena, i, brain, &native);
    arena.elite.cast_context = None;
    result
}

/// `contact_combat(...)`: the bot prefers the focus of its team among the tanks that
/// it saw, keeps its target for a short time, and selects a point of the ring.
fn contact_combat(
    arena: &mut Arena,
    i: usize,
    brain: &mut Brain,
    fight: &mut Fight<'_>,
    previous_goal: Option<Point>,
    now: Ms,
) -> R<()> {
    let pos = arena.position_at(i, now);
    let tanks: Vec<&Observation> = mature(fight.nearby, now)
        .into_iter()
        .filter(|s| s.barrier.is_none())
        .collect();
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let focus = teamwork::order_for(arena, camp, id, brain, now)?.and_then(|order| order.focus);
    // `brain['objective']` of the legacy decision is None here: it saw an enemy tank.
    let order = Order {
        task: Task::Skirmish,
        goal: brain.goal.unwrap_or(pos),
        focus,
        observed_at: 0,
        target_radius: 720.0,
    };
    let repair_blocker = if fight.recovering {
        recover_blocker(arena, i, brain, fight.seen, now)?
    } else {
        None
    };
    let candidates: Vec<&Observation> = match repair_blocker {
        Some(blocker) => vec![blocker],
        None if !tanks.is_empty() => tanks.clone(),
        None => vec![fight.target],
    };
    // The lock of the last fight in contact, not the target of the legacy decision.
    let lock = Lock {
        target: brain.elite_contact_target,
        generation: brain.elite_contact_generation,
        until: brain.elite_target_until,
    };
    let distant = distant_focus(arena, i, &candidates, order.focus, now)?;
    let guarded = guard_preference(arena, i, &candidates, now)?;
    let allies = fight.allies;
    let chosen = best_by(&candidates, |s| {
        let mut value = target_score(arena, i, &lock, s, allies, &order, &guarded, now)?;
        if distant == Some((s.id, s.generation)) {
            value += 180.0;
        }
        if wall(arena, pos, s.pos, None) {
            value += 200.0;
        }
        let over = dist(pos, s.pos) - 540.0;
        value += if over > 0.0 { over } else { 0.0 } * 0.5;
        Ok(value)
    })?;
    if let Some(chosen) = chosen.filter(|chosen| chosen.id != fight.target.id) {
        fight.target = chosen;
        fight.dest = aim(arena, i, chosen, now);
        let exclude = if repair_blocker.is_some() { chosen.barrier } else { None };
        fight.blocked = wall(arena, pos, chosen.pos, exclude);
        brain.target = Some(chosen.id);
    }
    let target = fight.target;
    brain.elite_target_generation = Some(target.generation);
    brain.elite_contact_target = Some(target.id);
    brain.elite_contact_generation = Some(target.generation);
    brain.elite_target_until = now + 700;
    if fight.retreat && !fight.recovering {
        let goal = retreat_goal(arena, i, allies, &tanks, order.goal, now)?;
        brain.goal = Some(rounded(goal));
    } else if !fight.recovering && target.barrier.is_none() {
        // `legacy.desired_range` of a Gundam is 420.
        let goal = combat_goal(arena, i, allies, &tanks, target, &order, 420.0, fight.blocked, now)?;
        brain.goal = Some(rounded(goal));
    }
    refresh_route(brain, previous_goal);
    Ok(())
}

/// `bot_engagement.prepare(...)`: a bot with two enemies near it and no ready ally near
/// it or its target goes back to its team. True when the bot retreats.
fn engagement(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight<'_>, now: Ms) -> R<bool> {
    let retreat = fight.retreat;
    if retreat || fight.recovering || !arena.actors[i].alive() || arena.blocked(i, true, now)? || busy(arena, i, now) {
        return Ok(retreat);
    }
    let contacts: Vec<&Observation> = mature(fight.nearby, now)
        .into_iter()
        .filter(|s| s.barrier.is_none())
        .collect();
    let position = arena.position_at(i, now);
    if contacts.iter().filter(|s| dist(position, s.pos) <= 600.0).count() < 2 {
        return Ok(retreat);
    }
    let camp = arena.actors[i].camp;
    let allies: Vec<usize> = (0..arena.actors.len())
        .filter(|&a| {
            let friend = &arena.actors[a];
            friend.camp == camp && a != i && friend.alive() && !friend.is_npc()
        })
        .collect();
    if ratio(arena, i)? < 0.4 {
        let team: Vec<usize> = std::iter::once(i).chain(allies.iter().copied()).collect();
        if bots::useful_last_stand(arena, i, &team, &contacts, now)? {
            return Ok(retreat);
        }
    }
    // An ally with few HP, a stun or a route to a repair box does not help now.
    let mut ready = Vec::new();
    for &friend in &allies {
        let repairing = arena
            .bot_brains
            .get(&arena.actors[friend].id)
            .is_some_and(|other| other.repair_goal.is_some());
        if ratio(arena, friend)? >= 0.35 && !arena.blocked(friend, false, now)? && !repairing {
            ready.push(friend);
        }
    }
    if ready
        .iter()
        .any(|&friend| dist(position, arena.position_at(friend, now)) <= 420.0)
    {
        return Ok(retreat);
    }
    let target = fight.target;
    if ready
        .iter()
        .any(|&friend| dist(target.pos, arena.position_at(friend, now)) <= 480.0)
    {
        return Ok(retreat);
    }
    if target.hp <= 0.18 && dist(position, target.pos) <= 220.0 {
        return Ok(retreat);
    }
    let goal = retreat_goal(arena, i, &ready, &contacts, brain.goal.unwrap_or(position), now)?;
    let old_goal = brain.goal;
    let goal = rounded(goal);
    brain.goal = Some(goal);
    if old_goal.is_none_or(|old| dist(old, goal) > 96.0) {
        brain.repath_at = 0;
    }
    Ok(true)
}

/// `decide(arena, actor, brain, seen, now)`: the legacy fight in contact, else the order
/// of the team.
fn decide(arena: &mut Arena, i: usize, brain: &mut Brain, seen: &[Observation], now: Ms) -> R<Vec<Out>> {
    brain.contact = false;
    let pos = arena.position_at(i, now);
    let previous_goal = brain.goal;
    let all: Vec<&Observation> = seen.iter().collect();
    let delivered = mature(&all, now);
    if delivered
        .iter()
        .any(|s| s.barrier.is_none() && dist(pos, s.pos) < 960.0)
    {
        brain.contact = true;
        if brain.elite_contact_target.is_none() {
            brain.elite_target_generation = None;
            brain.elite_target_until = 0;
        }
        let delivered: Vec<Observation> = delivered.into_iter().cloned().collect();
        return bots::decide(arena, i, brain, &delivered, Some(previous_goal), now);
    }
    // No enemy tank near the bot: `tanks` of `bot_elite.decide` is empty.
    let nearby: Vec<&Observation> = delivered.iter().copied().filter(|s| dist(pos, s.pos) < 960.0).collect();
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let allies: Vec<usize> = (0..arena.actors.len())
        .filter(|&a| {
            let other = &arena.actors[a];
            other.camp == camp && other.alive() && !other.is_npc() && dist(pos, arena.position_at(a, now)) < 720.0
        })
        .collect();
    let order = match teamwork::order_for(arena, camp, id, brain, now)? {
        Some(order) => order,
        None => Order {
            task: Task::Skirmish,
            goal: bots::advance_goal(arena, i, brain, now),
            focus: None,
            observed_at: 0,
            target_radius: 720.0,
        },
    };
    brain.goal = Some(rounded(order.goal));
    let ratio = ratio(arena, i)?;
    let commit = ratio < 0.4 && bots::useful_last_stand(arena, i, &allies, &[], now)?;
    let recovering = ratio < 0.40 && !commit && bots::seek_repair(arena, i, brain, &nearby, now);
    if !recovering {
        brain.repair_box = None;
        brain.repair_goal = None;
        brain.repair_threats.clear();
    }
    let retreat = recovering;
    let objective = order.goal;
    let repair_blocker = if recovering {
        recover_blocker(arena, i, brain, &delivered, now)?
    } else {
        None
    };
    let blocker = match repair_blocker {
        Some(blocker) => Some(blocker),
        None => bots::selected(brain, &nearby, Some(objective), pos),
    };
    // An obstacle is a target after a blocked step, or when it is on the way to the goal
    // of the order (map 34 only).
    let same = |a: Option<&Observation>, b: &Observation| a.is_some_and(|a| std::ptr::eq(a, b));
    let nearby: Vec<&Observation> = nearby
        .into_iter()
        .filter(|s| {
            let Some(rect) = s.barrier.filter(|_| !same(repair_blocker, s)) else {
                return true;
            };
            !recovering
                && (same(blocker, s) || (arena.map_id == 34 && rect_contact(pos, objective, &[rect], 0.0).is_some()))
        })
        .collect();
    let candidates: Vec<&Observation> = match repair_blocker {
        Some(blocker) => vec![blocker],
        None => nearby.clone(),
    };
    let Some(target) = select_target(arena, i, brain, &candidates, &allies, &order, now)? else {
        refresh_route(brain, previous_goal);
        return Ok(Vec::new());
    };
    let dest = aim(arena, i, target, now);
    let blocked = wall(arena, pos, target.pos, target.barrier);
    if !retreat {
        if target.barrier.is_some() {
            if let Some(structure) = arena.find(target.id) {
                if arena.actors[structure].generation == target.generation {
                    let reach = arena.actors[i].stat_int("nFireRange")? as f64;
                    let point = bots::firing_position(arena, i, structure, reach, now)?;
                    brain.goal = Some(rounded(point.unwrap_or(order.goal)));
                }
            }
        } else {
            let goal = combat_goal(arena, i, &allies, &[], target, &order, 420.0, blocked, now)?;
            brain.goal = Some(rounded(goal));
        }
    }
    refresh_route(brain, previous_goal);
    let fight = Fight {
        seen: &delivered,
        nearby: &nearby,
        allies: &allies,
        target,
        dest,
        retreat,
        blocked,
        recovering,
    };
    combat(arena, i, brain, fight, None, now)
}

/// `_projectile_risk(pos, point, shots, now, move_speed)`: the danger of the bullets
/// that the bot saw, on a walk from `pos` to `point`.
fn projectile_risk(pos: Point, point: Point, shots: &[bots::SeenBullet], now: Ms, move_speed: i64) -> f64 {
    let walk_time = dist(pos, point) / move_speed.max(1) as f64;
    let walk_time = if walk_time > 0.05 { walk_time } else { 0.05 };
    let mut risk = 0.0;
    for shot in shots {
        let age = (now - shot.observed_at) as f64 / 1000.0;
        if !((MIN_REACTION_MS as f64 / 1000.0) <= age && age <= 0.8) {
            continue;
        }
        let (vx, vy) = shot.velocity;
        let speed2 = vx * vx + vy * vy;
        if speed2 == 0.0 {
            continue;
        }
        let (bx, by) = (shot.pos.0 + vx * age, shot.pos.1 + vy * age);
        let arrival = ((pos.0 - bx) * vx + (pos.1 - by) * vy) / speed2;
        if !(-0.1..=0.65).contains(&arrival) {
            continue;
        }
        for future in [0.12, 0.28, 0.45, 0.60] {
            let tank = point_at(pos, point, least(1.0, future / walk_time));
            let gap = dist(tank, (bx + vx * future, by + vy * future));
            if 88.0 - gap > 0.0 {
                risk += (88.0 - gap) * (1.0 - future * 0.5);
            }
        }
    }
    risk
}

/// `evade(arena, actor, brain, now)`: the legacy step to the side in contact, else the
/// step that is the safest from the bullets that the bot saw.
fn evade(arena: &Arena, i: usize, brain: &mut Brain, now: Ms) -> R<()> {
    let actor = &arena.actors[i];
    let ready = (actor.rules.flag)(arena, i, Flag::Ready);
    if brain.contact {
        if arena.blocked(i, true, now)?
            || ready
            || actor
                .motion
                .is_some_and(|motion| motion.end > now && actor.motion_kind != 0)
        {
            return Ok(());
        }
        bots::evade(arena, i, brain, now);
        return Ok(());
    }
    if arena.blocked(i, true, now)? || ready || brain.bullets.is_empty() {
        return Ok(());
    }
    let pos = arena.position_at(i, now);
    let speed = arena.speed(i, now)?;
    if speed <= 0 {
        return Ok(());
    }
    let shots = &brain.bullets;
    let stay_risk = projectile_risk(pos, pos, shots, now, speed);
    if stay_risk < actor.info.difficulty.tuning().risk {
        return Ok(());
    }
    let goal = brain.goal.unwrap_or(pos);
    let friends: Vec<Point> = (0..arena.actors.len())
        .filter(|&a| {
            let other = &arena.actors[a];
            a != i && other.camp == actor.camp && other.alive() && !other.is_npc()
        })
        .map(|a| arena.position_at(a, now))
        .collect();
    let mut best: Option<(f64, f64, Point)> = None;
    for (dx, dy) in &DIRECTIONS[..8] {
        let norm = hypot(*dx, *dy);
        let norm = if norm > 1.0 { norm } else { 1.0 };
        let point = (py_round(pos.0 + dx * 96.0 / norm), py_round(pos.1 + dy * 96.0 / norm));
        if arena.map.walk_end(pos, point, &[]) != point {
            continue;
        }
        if friends.iter().any(|&p| dist(point, p) < least(68.0, dist(pos, p))) {
            continue;
        }
        let risk = projectile_risk(pos, point, shots, now, speed);
        if risk >= stay_risk - 12.0 {
            continue;
        }
        let penalty = dist(point, goal) * 0.025;
        let candidate = (risk + penalty, dist(point, goal), point);
        let smaller = |(a, b, c): (f64, f64, Point), (x, y, z): (f64, f64, Point)| {
            a < x || (a == x && (b < y || (b == y && (c.0 < z.0 || (c.0 == z.0 && c.1 < z.1)))))
        };
        if best.is_none_or(|kept| smaller(candidate, kept)) {
            best = Some(candidate);
        }
    }
    if let Some((_, _, point)) = best {
        brain.goal = Some(rounded(point));
        brain.repath_at = 0;
    }
    Ok(())
}

/// `bot_execution.prepare(arena, actor, brain, seen, now)`: the bot keeps a cursor for a
/// basic attack at its target until its next decision. A Gundam does not read the
/// `retreat` of the plan.
fn prepare(arena: &mut Arena, i: usize, brain: &mut Brain, seen: &[Observation], now: Ms) -> R<()> {
    brain.fire_plan = None;
    let Some(target) = seen
        .iter()
        .find(|s| mature_sample(s, now) && Some(s.id) == brain.target)
    else {
        return Ok(());
    };
    let cursor = basic_aim(arena, i, target, now)?;
    brain.fire_plan = Some(FirePlan {
        generation: arena.actors[i].generation,
        contact: target.clone(),
        cursor,
        observed_at: now,
    });
    Ok(())
}

/// `bot_execution._permitted(actor, brain, contact, now, retreat)` for a Gundam.
fn permitted(arena: &Arena, i: usize, now: Ms) -> R<bool> {
    let actor = &arena.actors[i];
    if !actor.alive()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, 0, now)?
        // Stealth does not stop basic fire; stasis and phase forms still do.
        || arena.in_stasis(i)
        || actor.ext.damage_immune
        || actor.cooldown(0).is_none_or(|end| end > now)
    {
        return Ok(false);
    }
    Ok(!busy(arena, i, now))
}

/// `bot_execution.tick(arena, actor, brain, now)`: the held basic attack, when it is
/// legal now.
fn fire(arena: &mut Arena, i: usize, brain: &mut Brain, now: Ms) -> R<Vec<Out>> {
    let Some(plan) = &brain.fire_plan else {
        return Ok(Vec::new());
    };
    if plan.generation != arena.actors[i].generation {
        brain.fire_plan = None;
        return Ok(Vec::new());
    }
    // The PK maps use the next input after 20 ms.
    if !(20..=350).contains(&(now - plan.observed_at)) {
        return Ok(Vec::new());
    }
    let contact = &plan.contact;
    if !(180..=1000).contains(&(now - contact.observed_at)) {
        return Ok(Vec::new());
    }
    if !permitted(arena, i, now)? || !basic_target_open(contact, now) {
        return Ok(Vec::new());
    }
    if arena
        .find(contact.id)
        .is_none_or(|t| arena.actors[t].generation != contact.generation)
    {
        return Ok(Vec::new());
    }
    let position = arena.position_at(i, now);
    if dist(position, contact.pos) > basic_range(arena, i)? {
        return Ok(Vec::new());
    }
    let cursor = plan.cursor;
    if wall(arena, position, cursor, contact.barrier) {
        return Ok(Vec::new());
    }
    let target = contact.id;
    bots::perform(arena, i, 0, cursor, target, now)
}
