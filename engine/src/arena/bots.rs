//! The bots of a room with the policy `legacy` (`server/bot_ai.py`), with the parts of
//! `bot_obstacles.py`, `bot_difficulty.py` and `base_mode.firing_position` that they use.
//! The bots with the policy `elite_v1` ("Bot V3", `elite.rs`) use these functions too.
//!
//! A bot acts on what its camp saw at its last decision, not on the state of the
//! arena now. Each function follows the Python function of the same name, and uses the
//! random generator in the same order. Only the rules for the tanks and the maps of
//! this engine are here.

use std::f64::consts::TAU;

use crate::geometry::{dist, hypot, point_at, py_round, rect_contact, BattleMap, Point, Rect};
use crate::protocol::{self, Scene, Writer};

use super::actor::{pack_i16, scene, DIRECTIONS};
use super::bot_kits::{kit_for, try_choices, Fight};
use super::tanks::{Action, TankState};
use super::{elite, map_objects, pro_navigation, sum_floats, ActorEvent, Arena, AttackKey, Callback, Id, Ms, Out, R};

/// The AI of the bots of one camp (`bot_policy.policy_for`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Policy {
    /// "Bot gốc" (`legacy`).
    #[default]
    Legacy,
    /// "Bot V3" (`elite_v1`).
    Elite,
}

impl Policy {
    pub fn from_name(name: &str) -> Option<Policy> {
        match name {
            "legacy" => Some(Policy::Legacy),
            "elite_v1" => Some(Policy::Elite),
            _ => None,
        }
    }
}

/// The level of the bots of one camp (`bot_difficulty.LEVELS`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Difficulty {
    #[default]
    Normal,
    Hard,
    Nightmare,
}

/// The constants of the AI for one level (`bot_difficulty._AI`).
pub(super) struct Tuning {
    /// The factor of the random aim error.
    pub(super) error: f64,
    /// The limits of the part of the target motion that the bot aims for.
    legacy_lead: (f64, f64),
    /// The part of the target motion that a Bot V3 bot aims for with a basic attack.
    pub(super) elite_lead: f64,
    /// The limits of the time between two decisions, in ms.
    legacy_notice: (i64, i64),
    pub(super) elite_notice: (i64, i64),
    /// The miss distance at which a bullet that the bot sees starts a step to the side.
    dodge: f64,
    /// The danger of the bullets at which a Bot V3 bot steps to the side.
    pub(super) risk: f64,
}

impl Difficulty {
    pub fn from_name(name: &str) -> Option<Difficulty> {
        match name {
            "normal" => Some(Difficulty::Normal),
            "hard" => Some(Difficulty::Hard),
            "nightmare" => Some(Difficulty::Nightmare),
            _ => None,
        }
    }

    /// `bot_difficulty._STATS`: the factor of each base stat of a bot.
    pub(crate) fn stat_factors(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Difficulty::Normal => &[],
            Difficulty::Hard => &[
                ("iHp", "1.3"),
                ("iAttack", "1.2"),
                ("iEgAtk", "1.2"),
                ("iArmor", "1.15"),
                ("iEgArmor", "1.15"),
            ],
            Difficulty::Nightmare => &[
                ("iHp", "1.6"),
                ("iAttack", "1.4"),
                ("iEgAtk", "1.4"),
                ("iArmor", "1.3"),
                ("iEgArmor", "1.3"),
            ],
        }
    }

    pub(super) fn tuning(self) -> Tuning {
        match self {
            Difficulty::Normal => Tuning {
                error: 1.0,
                legacy_lead: (0.5, 0.95),
                elite_lead: 0.5,
                legacy_notice: (180, 350),
                elite_notice: (180, 220),
                dodge: 68.0,
                risk: 18.0,
            },
            Difficulty::Hard => Tuning {
                error: 0.6,
                legacy_lead: (0.7, 1.0),
                elite_lead: 0.7,
                legacy_notice: (180, 240),
                elite_notice: (180, 200),
                dodge: 84.0,
                risk: 12.0,
            },
            Difficulty::Nightmare => Tuning {
                error: 0.35,
                legacy_lead: (0.8, 1.05),
                elite_lead: 0.85,
                legacy_notice: (180, 210),
                elite_notice: (180, 190),
                dodge: 96.0,
                risk: 8.0,
            },
        }
    }
}

/// One enemy or obstacle that the camp of the bot saw (a row of `brain['observations']`).
#[derive(Clone, Debug)]
pub struct Observation {
    pub id: Id,
    pub generation: u32,
    pub pos: Point,
    pub velocity: Point,
    /// The part of the HP that the target had.
    pub hp: f64,
    pub observed_at: Ms,
    /// An obstacle that a bot can break to open its route (`barrier`, and then also
    /// `objective`). `turret_rect` is the rectangle of the obstacle.
    pub barrier: Option<Rect>,
    /// The keys that the kit of the bot adds (`BotKit::observation`).
    pub kit: Option<Box<dyn TankState>>,
    /// The fields that a Bot V3 bot adds (`bot_elite.observe`).
    pub elite: Option<elite::Sample>,
}

/// A projectile of the other camp that the bot saw (a row of `brain['bullets']`).
#[derive(Clone, Debug)]
pub struct SeenBullet {
    pub pos: Point,
    pub velocity: Point,
    pub observed_at: Ms,
}

/// The obstacle that stopped a walk step (`brain['route_blocker']`).
#[derive(Clone, Debug)]
pub struct RouteBlocker {
    pub id: Id,
    pub generation: u32,
    pub goal: Point,
    pub origin: Point,
}

/// The memory of one bot (`arena.bot_brains[actor.id]`). A time of 0 is a key that the
/// Python dictionary does not have.
#[derive(Clone, Debug, Default)]
pub struct Brain {
    pub generation: u32,
    pub notice_at: Ms,
    pub observations: Vec<Observation>,
    pub bullets: Vec<SeenBullet>,
    pub path: Vec<Point>,
    pub goal: Option<Point>,
    pub repath_at: Ms,
    pub target: Option<Id>,
    pub advance_stage: usize,
    pub repair_check_at: Ms,
    pub repair_box: Option<Id>,
    pub repair_goal: Option<Point>,
    pub repair_threats: Vec<Point>,
    pub avoid_allies_until: Ms,
    pub avoid_repath_at: Ms,
    pub route_blocker: Option<RouteBlocker>,
    /// `brain['objective']`: the kind of the objective of the map mode.
    pub objective: Option<&'static str>,
    /// The keys that the kit of the bot adds to the brain.
    pub kit: Option<Box<dyn TankState>>,
    /// `brain['aim']`: the mouse direction of the last fight (`steer` of bot_ai05, 08 and 19).
    /// Zoro and Tsubasa aim their reflected shots there.
    pub aim: Option<Point>,
    /// Bot V3: `elite_micro_policy == 'legacy_contact'`. The last decision used the
    /// legacy fight code, because the camp saw an enemy tank near the bot.
    pub contact: bool,
    /// Bot V3: `elite_target_generation` and `elite_target_until`, the lock on the target.
    pub elite_target_generation: Option<u32>,
    pub elite_target_until: Ms,
    /// Bot V3: `elite_contact_target` and `elite_contact_generation`, the target of the
    /// last fight in contact.
    pub elite_contact_target: Option<Id>,
    pub elite_contact_generation: Option<u32>,
    /// Bot V3: `pro_fire_plan`, the basic attack that the bot holds between decisions.
    pub fire_plan: Option<elite::FirePlan>,
}

impl Brain {
    /// The changes of `_rebase_clock`: the times of the brain move by `delta`.
    pub(crate) fn rebase(&mut self, shift: impl Fn(&mut Ms)) {
        shift(&mut self.notice_at);
        shift(&mut self.repath_at);
        shift(&mut self.repair_check_at);
        shift(&mut self.avoid_allies_until);
        shift(&mut self.avoid_repath_at);
        for row in &mut self.observations {
            shift(&mut row.observed_at);
        }
        for row in &mut self.bullets {
            shift(&mut row.observed_at);
        }
        for row in &mut self.observations {
            if let Some(kit) = &mut row.kit {
                kit.rebase(&shift);
            }
        }
        if let Some(kit) = &mut self.kit {
            kit.rebase(&shift);
        }
        shift(&mut self.elite_target_until);
        if let Some(plan) = &mut self.fire_plan {
            shift(&mut plan.observed_at);
            shift(&mut plan.contact.observed_at);
        }
    }
}

/// The caches of the bot code that depend on the walls of the map. `rebuild_geometry`
/// clears them. Each one keeps the result of a function of the map only.
#[derive(Clone, Debug, Default)]
pub struct Caches {
    /// `nav.siege_cells`: the cells from which a tank with a range can hit an obstacle.
    /// The last part of the key is true for the full grid near the obstacle.
    siege_cells: Vec<((Id, u64, bool), Vec<Point>)>,
    /// `nav.obstacle_probes`: the map without some obstacles.
    probes: Vec<(Vec<[u64; 4]>, BattleMap)>,
    /// The open 24 px steps of each node of the Bot V3 route search.
    pub(super) steps: pro_navigation::StepMemo,
}

impl Caches {
    pub(crate) fn clear(&mut self) {
        self.siege_cells.clear();
        self.probes.clear();
        self.steps.clear();
    }
}

/// `max(1, value)` of Python.
fn at_least_one(value: f64) -> f64 {
    if value > 1.0 {
        value
    } else {
        1.0
    }
}

/// `round((v - 12) / 24) * 24 + 12` for each axis: the cell of the walk grid.
fn cell(point: Point) -> Point {
    let axis = |v: f64| py_round((v - 12.0) / 24.0) * 24.0 + 12.0;
    (axis(point.0), axis(point.1))
}

/// The eight walk steps from `pos`, sorted as Python sorts `(distance, index, point)`.
pub(super) fn steps_toward(pos: Point, waypoint: Point) -> Vec<(f64, usize, Point)> {
    let mut steps: Vec<(f64, usize, Point)> = DIRECTIONS[..8]
        .iter()
        .enumerate()
        .map(|(index, (dx, dy))| {
            let point = (pos.0 + 24.0 * dx, pos.1 + 24.0 * dy);
            (dist(point, waypoint), index, point)
        })
        .collect();
    steps.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    steps
}

/// `bot_ai.tick(arena, now)`: each bot decides, looks and walks.
pub(crate) fn tick(arena: &mut Arena, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for i in 0..arena.actors.len() {
        let actor = &arena.actors[i];
        if actor.human() || !actor.alive() || actor.is_npc() {
            continue;
        }
        let (id, generation) = (actor.id, actor.generation);
        // Python makes the default value of `setdefault` in each call, so each call
        // uses the random generator, also when the bot has a brain.
        let first_notice = now + arena.rng.randint(180, 350)?;
        if !arena.bot_brains.contains(&id) {
            let brain = Brain {
                generation,
                notice_at: first_notice,
                ..Default::default()
            };
            arena.bot_brains.insert(id, brain);
        }
        // The functions below read the brains of the other bots only.
        let Some(slot) = arena.bot_brains.get_mut(&id) else {
            continue;
        };
        let mut brain = std::mem::take(slot);
        if brain.generation != generation {
            brain = Brain {
                generation,
                notice_at: now + 250,
                ..Default::default()
            };
        }
        let result = if elite::policy(arena, i) == Policy::Elite {
            elite::think(arena, i, &mut brain, now)
        } else {
            think(arena, i, &mut brain, now)
        };
        arena.bot_brains.insert(id, brain);
        packets.extend(result?);
        if arena.pk.finished {
            break;
        }
    }
    Ok(packets)
}

/// The part of `tick` for one bot.
fn think(arena: &mut Arena, i: usize, brain: &mut Brain, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if now >= brain.notice_at {
        // The bot acts on the observation before this one, then looks for the next decision.
        let seen = std::mem::take(&mut brain.observations);
        let geometry = arena.geometry_version;
        packets.extend(decide(arena, i, brain, &seen, None, now)?);
        // `rebuild_geometry` resets all brains; this brain is out of `bot_brains` now.
        if arena.geometry_version != geometry {
            brain.repath_at = 0;
            brain.path.clear();
        }
        evade(arena, i, brain, now);
        brain.observations = observe(arena, i, &seen, now)?;
        brain.bullets = observe_bullets(arena, i, now);
        let (low, high) = arena.actors[i].info.difficulty.tuning().legacy_notice;
        brain.notice_at = now + arena.rng.randint(low, high)?;
    }
    if arena.pk.finished {
        return Ok(packets);
    }
    if let Some(goal) = brain.goal {
        packets.extend(walk(arena, i, brain, goal, now)?);
    }
    Ok(packets)
}

/// `_visible_kind(arena, observer, target, now, navigation=...)`: `None` when the bot
/// cannot select the target, else the rectangle of the target when it is an obstacle.
fn visible_kind(arena: &Arena, observer: usize, target: usize, now: Ms, navigation: bool) -> R<Option<Option<Rect>>> {
    let (actor, other) = (&arena.actors[observer], &arena.actors[target]);
    let object = other.map_object();
    let barrier = object.is_some_and(|state| {
        (navigation && !actor.is_npc() && state.ordinary_obstacle)
            || (arena.map_id == 34 && matches!(other.info.npc_template, Some(2034 | 2035)))
    });
    if other.info.map_object && !barrier {
        return Ok(None);
    }
    if !other.alive() || other.camp == actor.camp || arena.is_untargetable(target)? {
        return Ok(None);
    }
    let types = arena.buff_types(target, now)?;
    if types.contains(&26) && !types.contains(&32) {
        return Ok(None);
    }
    Ok(Some(object.filter(|_| barrier).map(|state| state.map_rect)))
}

/// `observable(arena, observer, target, now)`: the observer sees the target in 960 px.
pub(crate) fn observable(arena: &Arena, observer: usize, target: usize, now: Ms) -> R<bool> {
    let Some(barrier) = visible_kind(arena, observer, target, now, false)? else {
        return Ok(false);
    };
    let (start, pos) = (arena.position_at(observer, now), arena.position_at(target, now));
    let exclude: Vec<Rect> = barrier.into_iter().collect();
    Ok(dist(start, pos) <= 960.0 && arena.map.wall_contact(start, pos, 0.0, &exclude, false).is_none())
}

/// `team_visible(arena, actor, target, now)`: a tank of the camp of the actor sees the
/// target (the target lock of some skills, also for players).
pub(crate) fn team_visible(arena: &Arena, i: usize, target: usize, now: Ms) -> R<bool> {
    let camp = arena.actors[i].camp;
    for scout in 0..arena.actors.len() {
        let actor = &arena.actors[scout];
        if actor.alive() && actor.camp == camp && !actor.is_npc() && observable(arena, scout, target, now)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `observe(arena, actor, brain, now)`: the enemies and the obstacles that a tank of the
/// camp sees. `previous` is the observation before this one, for the speed of a target.
pub(super) fn observe(arena: &Arena, i: usize, previous: &[Observation], now: Ms) -> R<Vec<Observation>> {
    let camp = arena.actors[i].camp;
    let scouts: Vec<Point> = (0..arena.actors.len())
        .filter(|&a| arena.actors[a].alive() && arena.actors[a].camp == camp && !arena.actors[a].is_npc())
        .map(|a| arena.position_at(a, now))
        .collect();
    let radius = 960.0;
    let mut seen = Vec::new();
    for target in 0..arena.actors.len() {
        let Some(barrier) = visible_kind(arena, i, target, now, true)? else {
            continue;
        };
        let pos = arena.position_at(target, now);
        let exclude: Vec<Rect> = barrier.into_iter().collect();
        let visible = scouts.iter().any(|&start| {
            dist(start, pos) <= radius && arena.map.wall_contact(start, pos, 0.0, &exclude, false).is_none()
        });
        if !visible {
            continue;
        }
        let other = &arena.actors[target];
        let mut velocity = (0.0, 0.0);
        // `{o['id']: o for o in ...}` keeps the last row of an ID.
        if let Some(old) = previous.iter().rev().find(|row| row.id == other.id) {
            if old.generation == other.generation {
                let dt = (now - old.observed_at).max(1) as f64 / 1000.0;
                // `max(-400, min(400, v))`.
                let limit = |v: f64| {
                    let v = if v < 400.0 { v } else { 400.0 };
                    if v > -400.0 {
                        v
                    } else {
                        -400.0
                    }
                };
                velocity = (limit((pos.0 - old.pos.0) / dt), limit((pos.1 - old.pos.1) / dt));
            }
        }
        let kit = match kit_for(arena.actors[i].info.tank_id).observation {
            Some(observation) => Some(observation(arena, i, target, now)?),
            None => None,
        };
        seen.push(Observation {
            id: other.id,
            generation: other.generation,
            pos,
            velocity,
            hp: other.hp.div(&other.max_hp, &super::CTX)?.to_f64(),
            observed_at: now,
            barrier,
            kit,
            elite: None,
        });
    }
    Ok(seen)
}

/// `observe_bullets(arena, actor, now)`: the projectiles of the other camp that the bot
/// sees now, in the order of the event heap.
pub(super) fn observe_bullets(arena: &Arena, i: usize, now: Ms) -> Vec<SeenBullet> {
    let pos = arena.position_at(i, now);
    let camp = arena.actors[i].camp;
    let mut seen = Vec::new();
    let mut ids = Vec::new();
    for event in arena.pending.events() {
        let Callback::Actor(owner, ActorEvent::Flight(shot)) = &event.payload else {
            continue;
        };
        let source_camp = arena.find(*owner).map(|source| arena.actors[source].camp);
        if source_camp == Some(camp) || ids.contains(&shot.id) {
            continue;
        }
        ids.push(shot.id);
        let point = if shot.target.is_some_and(|target| target != 0) {
            shot.pos
        } else {
            let fraction = (now - shot.begin) as f64 / (shot.finish - shot.begin).max(1) as f64;
            let fraction = if fraction > 0.0 { fraction } else { 0.0 };
            let fraction = if fraction < 1.0 { fraction } else { 1.0 };
            point_at(shot.start, shot.end, fraction)
        };
        if dist(pos, point) > 600.0 || arena.map.wall_contact(pos, point, 0.0, &[], false).is_some() {
            continue;
        }
        let (dx, dy) = (shot.end.0 - point.0, shot.end.1 - point.1);
        let length = hypot(dx, dy);
        if length != 0.0 {
            let speed = shot.speed as f64;
            seen.push(SeenBullet {
                pos: point,
                velocity: (dx / length * speed, dy / length * speed),
                observed_at: now,
            });
        }
    }
    seen
}

/// `evade(arena, actor, brain, now)`: a step to the side of a bullet that comes near.
pub(super) fn evade(arena: &Arena, i: usize, brain: &mut Brain, now: Ms) {
    let pos = arena.position_at(i, now);
    let dodge = arena.actors[i].info.difficulty.tuning().dodge;
    let side = if arena.actors[i].id % 2 == 1 { 1.0 } else { -1.0 };
    for shot in &brain.bullets {
        let (vx, vy) = shot.velocity;
        let speed2 = vx * vx + vy * vy;
        if speed2 == 0.0 {
            continue;
        }
        let age = (now - shot.observed_at) as f64 / 1000.0;
        let (bx, by) = (shot.pos.0 + vx * age, shot.pos.1 + vy * age);
        let arrival = ((pos.0 - bx) * vx + (pos.1 - by) * vy) / speed2;
        if !(0.0 < arrival && arrival < 0.7) || dist(pos, (bx + vx * arrival, by + vy * arrival)) > dodge {
            continue;
        }
        let speed = speed2.sqrt();
        for sign in [side, -side] {
            let dest = (
                py_round(pos.0 - sign * vy / speed * 96.0),
                py_round(pos.1 + sign * vx / speed * 96.0),
            );
            if arena.map.walk_end(pos, dest, &arena.water_rects(now)) == dest {
                brain.goal = Some(dest);
                brain.repath_at = 0;
                return;
            }
        }
    }
}

/// `stop(actor, now)`: the tank stops its walk.
fn stop(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if arena.actors[i].motion.is_none() || arena.actors[i].motion_kind != 0 {
        return Ok(Vec::new());
    }
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    Ok(vec![protocol::stop_move(arena.scene_id, actor.id, position)?.into()])
}

/// The positions of the tanks of the camp that are in the way of a walk.
pub(super) fn friends(arena: &Arena, i: usize, now: Ms) -> Vec<Point> {
    let actor = &arena.actors[i];
    (0..arena.actors.len())
        .filter(|&a| {
            let other = &arena.actors[a];
            other.id != actor.id && other.camp == actor.camp && other.alive() && !other.info.map_object
        })
        .map(|a| arena.position_at(a, now))
        .collect()
}

/// `walk(arena, actor, brain, goal, now)`: one step of 24 px on the route to the goal.
pub(super) fn walk(arena: &mut Arena, i: usize, brain: &mut Brain, goal: Point, now: Ms) -> R<Vec<Out>> {
    if arena.blocked(i, true, now)? || arena.speed(i, now)? <= 0 {
        return Ok(Vec::new());
    }
    if arena.actors[i].motion.is_some_and(|motion| motion.end > now) {
        return Ok(Vec::new());
    }
    let pos = arena.position_at(i, now);
    if dist(pos, goal) < 20.0 {
        return stop(arena, i, now);
    }
    let friends = friends(arena, i, now);
    let nearby: Vec<Point> = friends.iter().copied().filter(|&p| dist(pos, p) < 240.0).collect();
    if now >= brain.repath_at {
        let blockers: &[Point] = if now < brain.avoid_allies_until { &nearby } else { &[] };
        brain.path = if elite::policy(arena, i) == Policy::Elite {
            let caches = &mut arena.bot_caches.steps;
            pro_navigation::path(
                &mut arena.nav,
                &arena.map,
                caches,
                pos,
                goal,
                &brain.repair_threats,
                blockers,
            )
        } else {
            arena.nav.path(&arena.map, pos, goal, &brain.repair_threats, blockers)
        };
        brain.repath_at = now + 1000;
    }
    let arrived = brain.path.iter().take_while(|&&p| dist(pos, p) < 18.0).count();
    brain.path.drain(..arrived);
    if brain.path.is_empty() {
        note_blockage(arena, i, brain, goal, goal, now);
        return Ok(Vec::new());
    }
    let water = arena.water_rects(now);
    let forward_step = |arena: &Arena, waypoint: Point| -> R<Option<(f64, usize, Point)>> {
        let limit = dist(pos, waypoint);
        for step in steps_toward(pos, waypoint) {
            if step.0 < limit
                && arena.map.walk_end(pos, step.2, &water) == step.2
                && !arena.walk_blocked(i, pos, step.2, now)?
            {
                return Ok(Some(step));
            }
        }
        Ok(None)
    };
    let mut step = forward_step(arena, brain.path[0])?;
    if step.is_none() && brain.path.len() > 1 && dist(pos, brain.path[0]) < 24.0 {
        // A bot that is not on the grid can be near a waypoint with no step that
        // brings it nearer. It goes around the corner toward the next waypoint.
        step = forward_step(arena, brain.path[1])?;
        if step.is_some() {
            brain.path.remove(0);
        }
    }
    let Some((_, direction, dest)) = step else {
        // The bot is some pixels off the grid: it moves to the grid cell near it.
        if let Some(node) = arena.nav.nearest(&arena.map, pos) {
            if node != pos
                && dist(pos, node) <= 12.0
                && arena.map.walk_end(pos, node, &water) == node
                && !arena.walk_blocked(i, pos, node, now)?
            {
                let actor = &mut arena.actors[i];
                actor.position = node;
                actor.motion = None;
                brain.repath_at = now;
                return Ok(vec![protocol::stop_move(arena.scene_id, actor.id, node)?.into()]);
            }
        }
        let waypoint = brain.path[0];
        note_blockage(arena, i, brain, waypoint, goal, now);
        brain.path.clear();
        brain.repath_at = now + 500;
        return stop(arena, i, now);
    };
    if friends
        .iter()
        .any(|&p| dist(dest, p) < 64.0 && dist(dest, p) < dist(pos, p) - 1.0)
    {
        // The step goes into a tank of the camp. The next routes go around the tanks.
        brain.avoid_allies_until = now + 2000;
        if now >= brain.avoid_repath_at {
            brain.path = arena.nav.path(&arena.map, pos, goal, &brain.repair_threats, &nearby);
            brain.repath_at = now + 1000;
            brain.avoid_repath_at = now + 1000;
        }
        return stop(arena, i, now);
    }
    let speed = arena.speed(i, now)?;
    let duration = super::round_float(dist(pos, dest) * 1000.0 / speed as f64).max(1);
    let actor = &mut arena.actors[i];
    actor.position = pos;
    actor.motion = Some(super::Motion {
        start: pos,
        dest,
        begin: now,
        end: now + duration,
    });
    actor.motion_kind = 0;
    let mut packets = (kit_for(actor.info.tank_id).activity)(arena, i, now)?;
    let actor = &arena.actors[i];
    let mut writer = Writer::new();
    writer
        .u32(actor.id)
        .position(pos)?
        .i16(pack_i16(speed)?)
        .u8(direction as u8)
        .u8(0);
    packets.push(scene(Scene {
        moves: vec![writer.finish()],
        ..Default::default()
    })?);
    Ok(packets)
}

/// `_legacy_aim(arena, actor, observation, now)`: the point at which the bot aims.
fn legacy_aim(arena: &mut Arena, i: usize, observation: &Observation, now: Ms) -> Point {
    let start = arena.position_at(i, now);
    let pos = observation.pos;
    let distance = dist(start, pos);
    // `min(.65, distance / 850)`.
    let travel = if distance / 850.0 < 0.65 {
        distance / 850.0
    } else {
        0.65
    };
    let velocity = observation.velocity;
    let tune = arena.actors[i].info.difficulty.tuning();
    let lead = arena.rng.uniform(tune.legacy_lead.0, tune.legacy_lead.1);
    let error = arena.rng.gauss(0.0, 8.0 + distance * 0.025) * tune.error;
    let angle = (pos.1 - start.1).atan2(pos.0 - start.0);
    arena.map.clamp_tank_position((
        pos.0 + velocity.0 * travel * lead - angle.sin() * error,
        pos.1 + velocity.1 * travel * lead + angle.cos() * error,
    ))
}

/// `perform(arena, actor, slot, dest, target, now)`: the bot uses a skill slot.
///
/// A Bot V3 bot does not fire a basic attack at the target of its fight
/// (`_pro_cast_context`, `Arena::elite.cast_context`) when it saw a guard against bullets.
pub(crate) fn perform(arena: &mut Arena, i: usize, slot: u8, dest: Point, target: Id, now: Ms) -> R<Vec<Out>> {
    if slot == 0 && elite::policy(arena, i) == Policy::Elite {
        if let Some(context) = &arena.elite.cast_context {
            if context.observed_at == now
                && context.sample.id == target
                && context.cursor == dest
                && arena.actors[i].cooldown(0).is_some_and(|end| end <= now)
                && !elite::basic_target_open(&context.sample, now)
            {
                return Ok(Vec::new());
            }
        }
    }
    let kit = kit_for(arena.actors[i].info.tank_id);
    if !(kit.can_perform)(arena, i, now)? {
        return Ok(Vec::new());
    }
    let repeat = (kit.recast)(arena, i, slot, now)?;
    let cleanse = (kit.cleanse)(arena, i, slot, now)?;
    if !(repeat || cleanse) && arena.skill_sealed(i, slot, now)? {
        return Ok(Vec::new());
    }
    // `actor.cooldowns.get(slot, now + 1) > now`.
    if !repeat && arena.actors[i].cooldown(slot).is_none_or(|end| end > now) {
        return Ok(Vec::new());
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let command = arena.new_id(2);
    arena.damage_context = Some(AttackKey::Attack(id, generation, 0, command));
    let start = arena.position_at(i, now);
    arena.current_slot = Some(slot);
    let cast = (arena.actors[i].rules.cast)(arena, i, slot, start, dest, target, now);
    arena.damage_context = None;
    arena.current_slot = None;
    let mut packets = cast?;
    if !packets.is_empty() {
        arena.actors[i].pk_safe_until = 0;
        // Basic shots (slot 0) keep fog and item stealth.
        for buff in [358902, 30105] {
            if slot != 0 && arena.has_buff(id, buff, now) {
                packets.extend(arena.remove_buff(i, buff, now)?);
            }
        }
    }
    Ok(packets)
}

/// `useful_last_stand(actor, allies, tanks, now)`: with few HP, the bot stays in a
/// fight that its camp can win.
pub(super) fn useful_last_stand(arena: &Arena, i: usize, allies: &[usize], tanks: &[&Observation], now: Ms) -> R<bool> {
    let pos = arena.position_at(i, now);
    let close: Vec<&&Observation> = tanks.iter().filter(|s| dist(pos, s.pos) <= 360.0).collect();
    let support = allies
        .iter()
        .filter(|&&a| a != i && dist(pos, arena.position_at(a, now)) <= 450.0)
        .count();
    if close.is_empty() || support == 0 || close.len() > support + 1 {
        return Ok(false);
    }
    if close.iter().any(|s| s.hp < 0.25) {
        return Ok(true);
    }
    let actor = &arena.actors[i];
    let slots = (kit_for(actor.info.tank_id).last_stand)(actor.info.tank_id);
    for &slot in slots {
        if actor.cooldown(slot).is_some_and(|end| end <= now) && !arena.skill_sealed(i, slot, now)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `support(arena, actor, allies, seen, now, brain, recovering)`: the skills that help
/// the camp, before the fight.
fn support(
    arena: &mut Arena,
    i: usize,
    allies: &[usize],
    seen: &[&Observation],
    now: Ms,
    brain: Option<&mut Brain>,
    recovering: bool,
) -> R<Vec<Out>> {
    let kit = kit_for(arena.actors[i].info.tank_id);
    let choices = match brain {
        Some(brain) => {
            (kit.adjust_goal)(arena, i, brain, seen, now, recovering)?;
            (kit.support_choices)(arena, i, allies, seen, now, Some(brain), recovering)?
        }
        None => (kit.support_choices)(arena, i, allies, seen, now, None, recovering)?,
    };
    try_choices(arena, i, choices, now)
}

/// `seek_repair(arena, actor, brain, seen, now)`: the bot selects a repair box and a
/// point at the box. True when the bot goes to a repair box.
pub(super) fn seek_repair(arena: &mut Arena, i: usize, brain: &mut Brain, seen: &[&Observation], now: Ms) -> bool {
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    if now < arena.actors[i].repair_ready_at || arena.has_buff(id, 10, now) {
        return false;
    }
    let pos = arena.position_at(i, now);
    if now >= brain.repair_check_at {
        brain.repair_check_at = now + 1000;
        let threats: Vec<Point> = seen.iter().filter(|s| s.barrier.is_none()).map(|s| s.pos).collect();
        let friends: Vec<Point> = (0..arena.actors.len())
            .filter(|&a| {
                let other = &arena.actors[a];
                other.id != id && other.camp == camp && other.alive() && !other.is_npc()
            })
            .map(|a| arena.position_at(a, now))
            .collect();
        let mut options: Vec<(f64, Id, Point)> = Vec::new();
        for object in 0..arena.actors.len() {
            let actor = &arena.actors[object];
            let Some(state) = actor.map_object() else {
                continue;
            };
            if !actor.alive() || !state.repair_box || (actor.camp != 0 && actor.camp != camp) {
                continue;
            }
            let (box_id, rect, centre) = (actor.id, state.map_rect, actor.position);
            // A bot with a smaller ID that goes to this box has it first.
            let waiting = state.repair.is_some()
                || arena.bot_brains.iter().any(|(other, other_brain)| {
                    *other < id
                        && other_brain.repair_box == Some(box_id)
                        && arena
                            .find(*other)
                            .is_some_and(|a| arena.actors[a].alive() && arena.actors[a].camp == camp)
                        && other_brain.repair_check_at > now
                });
            let gap = if waiting { 144.0 } else { 36.0 };
            let candidates = [
                (rect.left - gap, centre.1),
                (rect.right + gap, centre.1),
                (centre.0, rect.top - gap),
                (centre.0, rect.bottom + gap),
            ];
            for candidate in candidates {
                let Some(point) = arena.nav.nearest(&arena.map, candidate) else {
                    continue;
                };
                if !waiting && !map_objects::repair_contact(arena, object, point) {
                    continue;
                }
                if friends.iter().any(|&p| dist(point, p) < 64.0) {
                    continue;
                }
                // `sum(max(0, 400 - d) * 3 for p in threats)`: only the floats change the sum.
                let danger: Vec<f64> = threats
                    .iter()
                    .map(|&p| 400.0 - dist(point, p))
                    .filter(|&value| value > 0.0)
                    .map(|value| value * 3.0)
                    .collect();
                let score = dist(pos, point) + sum_floats(&danger) + if waiting { 120.0 } else { 0.0 };
                options.push((score, box_id, point));
            }
        }
        options.sort_by(|a, b| {
            a.0.total_cmp(&b.0)
                .then(a.1.cmp(&b.1))
                .then(a.2 .0.total_cmp(&b.2 .0))
                .then(a.2 .1.total_cmp(&b.2 .1))
        });
        brain.repair_goal = None;
        brain.repair_box = None;
        if !options.is_empty() {
            if let Some(source) = arena.nav.nearest(&arena.map, pos) {
                let reachable = arena.nav.reachable(&arena.map, source);
                if let Some((_, ident, point)) = options.iter().find(|option| reachable.contains(option.2)) {
                    brain.repair_box = Some(*ident);
                    brain.repair_goal = Some(*point);
                    brain.repair_threats = threats;
                    brain.repath_at = 0;
                }
            }
        }
    }
    let Some(goal) = brain.repair_goal else {
        return false;
    };
    brain.goal = Some(goal);
    true
}

/// `advance_goal(arena, actor, brain, now)`: a point on the lane of the bot between the
/// start points of the two camps.
pub(super) fn advance_goal(arena: &Arena, i: usize, brain: &mut Brain, now: Ms) -> Point {
    let actor = &arena.actors[i];
    let start = arena.spawn(actor.camp, 0, false);
    let end = arena.spawn(3 - actor.camp, 0, false);
    let stage = brain.advance_stage;
    let fraction = [0.5, 0.7][stage];
    let (x, y) = point_at(start, end, fraction);
    let (dx, dy) = (end.0 - start.0, end.1 - start.1);
    let length = at_least_one(hypot(dx, dy));
    let lane = (f64::from(actor.id % 3) - 1.0) * 96.0;
    let goal = arena
        .map
        .clamp_tank_position((x - dy / length * lane, y + dx / length * lane));
    if dist(arena.position_at(i, now), goal) < 120.0 {
        brain.advance_stage = 1 - stage;
    }
    goal
}

/// `bot_obstacles._without(arena, rectangles)`: the map without some obstacles, for a
/// test only. No tank moves on this map.
fn without<'a>(arena: &'a mut Arena, rectangles: &[Rect]) -> &'a BattleMap {
    let mut key: Vec<[u64; 4]> = rectangles
        .iter()
        .map(|r| [r.left.to_bits(), r.top.to_bits(), r.right.to_bits(), r.bottom.to_bits()])
        .collect();
    key.sort_unstable();
    let probes = &mut arena.bot_caches.probes;
    let position = match probes.iter().position(|(cached, _)| *cached == key) {
        Some(position) => position,
        None => {
            if probes.len() >= 16 {
                probes.remove(0);
            }
            probes.push((key, arena.map.without(rectangles)));
            probes.len() - 1
        }
    };
    &probes[position].1
}

/// `bot_obstacles.note_blockage(arena, actor, brain, waypoint, goal, now)`: the bot
/// keeps the obstacle that stops its step. Its next decision can attack the obstacle.
fn note_blockage(arena: &mut Arena, i: usize, brain: &mut Brain, waypoint: Point, goal: Point, now: Ms) {
    let pos = arena.position_at(i, now);
    let camp = arena.actors[i].camp;
    let mut observed: Vec<(usize, Rect)> = Vec::new();
    for (index, row) in brain.observations.iter().enumerate() {
        let Some(target) = arena.find(row.id).map(|a| &arena.actors[a]) else {
            continue;
        };
        let Some(state) = target.map_object() else {
            continue;
        };
        if row.barrier.is_some()
            && target.alive()
            && target.generation == row.generation
            && state.ordinary_obstacle
            && target.camp != camp
            && dist(pos, row.pos) < 480.0
        {
            observed.push((index, state.map_rect));
        }
    }
    if observed.is_empty() {
        return;
    }
    let water = arena.water_rects(now);
    let limit = dist(pos, waypoint);
    for (distance, _, dest) in steps_toward(pos, waypoint) {
        if distance >= limit {
            continue;
        }
        let blocked: Vec<(usize, Rect)> = observed
            .iter()
            .copied()
            .filter(|(_, rect)| rect_contact(dest, dest, &[*rect], 35.999).is_some())
            .collect();
        if blocked.is_empty() {
            continue;
        }
        // The step must be open without these obstacles. If not, a wall stops the step.
        let rectangles: Vec<Rect> = blocked.iter().map(|(_, rect)| *rect).collect();
        if without(arena, &rectangles).walk_end(pos, dest, &water) != dest {
            continue;
        }
        let visible = blocked.iter().filter(|(index, rect)| {
            arena
                .map
                .wall_contact(pos, brain.observations[*index].pos, 12.0, &[*rect], true)
                .is_none()
        });
        // `min(visible, key=lambda pair: (distance, id))`.
        let mut best: Option<(f64, &Observation)> = None;
        for (index, _) in visible {
            let row = &brain.observations[*index];
            let distance = dist(pos, row.pos);
            if best.is_none_or(|(least, kept)| distance < least || (distance == least && row.id < kept.id)) {
                best = Some((distance, row));
            }
        }
        let Some((_, row)) = best else {
            continue;
        };
        brain.route_blocker = Some(RouteBlocker {
            id: row.id,
            generation: row.generation,
            goal,
            origin: pos,
        });
        return;
    }
}

/// `bot_obstacles.selected(brain, seen, objective, position)`: the obstacle of the
/// route, when the bot sees it and is near the place where the obstacle stopped it.
pub(super) fn selected<'a>(
    brain: &mut Brain,
    seen: &[&'a Observation],
    objective: Option<Point>,
    position: Point,
) -> Option<&'a Observation> {
    let hint = brain.route_blocker.as_ref()?;
    if objective.is_some_and(|goal| dist(hint.goal, goal) > 96.0) || dist(position, hint.origin) > 96.0 {
        brain.route_blocker = None;
        return None;
    }
    let row = seen
        .iter()
        .copied()
        .find(|s| s.id == hint.id && s.generation == hint.generation && s.barrier.is_some());
    if row.is_none() {
        brain.route_blocker = None;
    }
    row
}

/// The part of `base_mode.firing_position` that the map decides: the cells of a set
/// from which a tank with the range `reach` can hit the obstacle.
fn siege_cells(arena: &mut Arena, target: usize, reach: f64, near: bool) -> &[Point] {
    // A Python key `(id, 300)` is equal to `(id, 300.0)`: the bits of the float are the key.
    let key = (arena.actors[target].id, reach.to_bits(), near);
    if let Some(position) = arena
        .bot_caches
        .siege_cells
        .iter()
        .position(|(cached, _)| *cached == key)
    {
        return &arena.bot_caches.siege_cells[position].1;
    }
    let centre = arena.actors[target].position;
    let exclude: Vec<Rect> = arena.actors[target]
        .map_object()
        .map(|state| state.map_rect)
        .into_iter()
        .collect();
    let reach_px = reach;
    let (nav, map) = (&mut arena.nav, &arena.map);
    let mut fits = |p: Point| {
        nav.clear(map, p, p)
            && dist(p, centre) <= reach_px - 12.0
            && map.wall_contact(p, centre, 12.0, &exclude, true).is_none()
    };
    let mut cells = Vec::new();
    if near {
        // The full grid near the obstacle. The range is a maximum, not a minimum.
        let middle = cell(centre);
        let steps = (reach_px / 24.0).ceil() as i64;
        for dx in -steps..=steps {
            for dy in -steps..=steps {
                let p = (middle.0 + dx as f64 * 24.0, middle.1 + dy as f64 * 24.0);
                if dist(p, centre) <= reach_px - 12.0 && fits(p) {
                    cells.push(p);
                }
            }
        }
    } else {
        // `max(72, reach - 36)` and `max(72, reach * .65)`.
        let rings = [reach_px - 36.0, reach_px * 0.65].map(|radius| if radius > 72.0 { radius } else { 72.0 });
        for radius in rings {
            for step in 0..32 {
                let angle = f64::from(step) * TAU / 32.0;
                let p = cell((centre.0 + angle.cos() * radius, centre.1 + angle.sin() * radius));
                if fits(p) {
                    cells.push(p);
                }
            }
        }
        // `sorted(set(cells))`.
        cells.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        cells.dedup();
    }
    let caches = &mut arena.bot_caches.siege_cells;
    caches.push((key, cells));
    &caches[caches.len() - 1].1
}

/// `base_mode.firing_position(arena, actor, target, now)`: a cell that the bot can
/// reach and from which it can hit the obstacle.
pub(super) fn firing_position(arena: &mut Arena, i: usize, target: usize, reach: f64, now: Ms) -> R<Option<Point>> {
    let pos = arena.position_at(i, now);
    let Some(source) = arena.nav.nearest(&arena.map, pos) else {
        return Ok(None);
    };
    let reachable = arena.nav.reachable(&arena.map, source);
    let mut cells: Vec<Point> = siege_cells(arena, target, reach, false)
        .iter()
        .copied()
        .filter(|&p| reachable.contains(p))
        .collect();
    if cells.is_empty() {
        cells = siege_cells(arena, target, reach, true)
            .iter()
            .copied()
            .filter(|&p| reachable.contains(p))
            .collect();
    }
    if cells.is_empty() {
        return Ok(None);
    }
    let friends = friends(arena, i, now);
    let other = &arena.actors[target];
    let centre = other.position;
    let exclude: Vec<Rect> = other.map_object().map(|state| state.map_rect).into_iter().collect();
    // The bot stays and fires when it is in range.
    if dist(pos, centre) <= reach - 12.0
        && arena.map.wall_contact(pos, centre, 12.0, &exclude, true).is_none()
        && friends.iter().all(|&p| dist(pos, p) >= 64.0)
    {
        return Ok(Some(pos));
    }
    // `min(cells, key=lambda p: dist(pos, p) + sum(max(0, 96 - dist(p, q)) * 4 for q in friends))`.
    let mut best: Option<(f64, Point)> = None;
    for p in cells {
        let crowd: Vec<f64> = friends
            .iter()
            .map(|&q| 96.0 - dist(p, q))
            .filter(|&value| value > 0.0)
            .map(|value| value * 4.0)
            .collect();
        let score = dist(pos, p) + sum_floats(&crowd);
        if best.is_none_or(|(least, _)| score < least) {
            best = Some((score, p));
        }
    }
    Ok(best.map(|(_, p)| p))
}

/// `decide(arena, actor, brain, seen, now)`: the bot selects its goal and its target
/// from the last observation, and then fights.
///
/// A Bot V3 bot in contact (`elite.rs`) gives the goal of its brain before its decision
/// in `contact`. Then the bot aims and fights with the functions of `bot_elite`.
pub(super) fn decide(
    arena: &mut Arena,
    i: usize,
    brain: &mut Brain,
    seen: &[Observation],
    contact: Option<Option<Point>>,
    now: Ms,
) -> R<Vec<Out>> {
    let pos = arena.position_at(i, now);
    let (id, camp, spawn_index, tank) = {
        let actor = &arena.actors[i];
        (actor.id, actor.camp, actor.info.spawn_index, actor.info.tank_id)
    };
    let kit = kit_for(tank);
    let mut nearby: Vec<&Observation> = seen.iter().filter(|s| dist(pos, s.pos) < 960.0).collect();
    let allies: Vec<usize> = (0..arena.actors.len())
        .filter(|&a| {
            let other = &arena.actors[a];
            other.alive() && other.camp == camp && !other.is_npc() && dist(pos, arena.position_at(a, now)) < 600.0
        })
        .collect();
    let tanks: Vec<&Observation> = nearby.iter().copied().filter(|s| s.barrier.is_none()).collect();
    let ratio = {
        let actor = &arena.actors[i];
        actor.hp.div(&actor.max_hp, &super::CTX)?.to_f64()
    };
    let commit = ratio < 0.4 && useful_last_stand(arena, i, &allies, &tanks, now)?;
    let can_recover = (kit.can_recover)(arena, i, now)?;
    let recovering = can_recover && ratio < 0.4 && !commit && seek_repair(arena, i, brain, &nearby, now);
    // On map 34 a bot with no enemy tank in view opens the route to the other camp.
    let objective = if arena.map_id == 34 && !recovering && tanks.is_empty() {
        Some(advance_goal(arena, i, brain, now))
    } else {
        None
    };
    let blocker = selected(brain, &nearby, objective, pos);
    // An obstacle is a target only when it stops the route and no enemy tank is in view.
    nearby.retain(|s| {
        let Some(rect) = s.barrier else {
            return true;
        };
        tanks.is_empty()
            && !recovering
            && (blocker.is_some_and(|row| std::ptr::eq(row, *s))
                || (arena.map_id == 34
                    && objective.is_some_and(|goal| rect_contact(pos, goal, &[rect], 0.0).is_some())))
    });
    brain.objective = objective.map(|_| "clear_path");
    if !recovering {
        brain.repair_box = None;
        brain.repair_goal = None;
        brain.repair_threats.clear();
    }
    // `support` gets all rows for tank 10000112, else the rows that the bot can select.
    let all: Vec<&Observation> = seen.iter().collect();
    if nearby.is_empty() {
        brain.target = None;
        if !recovering {
            brain.goal = Some(match objective {
                Some(goal) => goal,
                None => advance_goal(arena, i, brain, now),
            });
        }
        let rows = if tank == 10000112 { &all } else { &nearby };
        return support(arena, i, &allies, rows, now, Some(brain), recovering);
    }
    // The targets of the other bots of the camp, also of the bots that are dead.
    let focus: Vec<Id> = arena
        .bot_brains
        .iter()
        .filter(|(other, _)| **other != id && arena.find(**other).is_some_and(|a| arena.actors[a].camp == camp))
        .filter_map(|(_, other_brain)| other_brain.target)
        .collect();
    let candidates = if tanks.is_empty() { &nearby } else { &tanks };
    let mut best: Option<(f64, &Observation)> = None;
    for s in candidates.iter().copied() {
        let aimed = focus.iter().filter(|&&target| target == s.id).count();
        let mut score = dist(pos, s.pos) + s.hp * 180.0 - 40.0 * aimed as f64;
        if let Some(goal) = objective {
            score += dist(goal, s.pos) * 0.4;
        }
        if best.is_none_or(|(least, _)| score < least) {
            best = Some((score, s));
        }
    }
    let Some((_, target)) = best else {
        return Ok(Vec::new());
    };
    brain.target = Some(target.id);
    let distance = dist(pos, target.pos);
    let dest = if contact.is_some() {
        elite::aim(arena, i, target, now)
    } else {
        legacy_aim(arena, i, target, now)
    };
    let exclude: Vec<Rect> = target.barrier.into_iter().collect();
    let blocked = arena.map.wall_contact(pos, target.pos, 0.0, &exclude, false).is_some();
    let outnumbered = tanks.len() > allies.len() + 1;
    let retreat =
        recovering || (!commit && ((ratio < 0.28 && !(kit.soul)(arena, i)?) || (outnumbered && ratio < 0.55)));
    let desired = (kit.desired_range)(arena, i, now)?;
    if recovering {
        // The bot keeps the point at the repair box. It can fire on its way.
    } else if retreat {
        brain.goal = Some(arena.spawn(camp, spawn_index, true));
    } else if target.barrier.is_some() {
        let object = arena.must_find(target.id)?;
        let reach = match kit.structure_range {
            Some(range) => range(arena, i, now)?,
            None => arena.actors[i].stat_int("nFireRange")? as f64,
        };
        let position = firing_position(arena, i, object, reach, now)?;
        brain.goal = Some(position.or(objective).unwrap_or(target.pos));
    } else if distance > desired + 50.0 || blocked {
        brain.goal = Some(if blocked {
            target.pos
        } else {
            point_at(target.pos, pos, desired / at_least_one(distance))
        });
    } else if distance < desired - 70.0 && !matches!(tank, 10000056 | 10000003) && !(kit.holds_close)(arena, i, desired)
    {
        brain.goal = Some(point_at(pos, target.pos, -120.0 / at_least_one(distance)));
    } else {
        // A small move to the side keeps the line of fire open.
        let side = if id % 2 == 1 { 1.0 } else { -1.0 };
        let (dx, dy) = (target.pos.0 - pos.0, target.pos.1 - pos.1);
        let length = at_least_one(distance);
        brain.goal = Some((pos.0 - side * dy / length * 72.0, pos.1 + side * dx / length * 72.0));
    }
    if let Some(previous_goal) = contact {
        let rows: Vec<&Observation> = seen.iter().collect();
        let fight = elite::Fight {
            seen: &rows,
            nearby: &nearby,
            allies: &allies,
            target,
            dest,
            retreat,
            blocked,
            recovering,
        };
        return elite::combat(arena, i, brain, fight, Some(previous_goal), now);
    }
    let rows: Vec<&Observation> = seen.iter().collect();
    let fight = Fight {
        allies: &allies,
        target,
        nearby: &nearby,
        seen: &rows,
        dest,
        retreat,
        blocked,
        recovering,
        now,
    };
    native_combat(arena, i, brain, &fight)
}

/// `_native_combat(...)`: the kit of the tank selects the skill, then the basic attack.
pub(super) fn native_combat(arena: &mut Arena, i: usize, brain: &mut Brain, fight: &Fight) -> R<Vec<Out>> {
    let now = fight.now;
    let target = fight.target;
    let pos = arena.position_at(i, now);
    let distance = dist(pos, target.pos);
    let exclude: Vec<Rect> = target.barrier.into_iter().collect();
    let tank = arena.actors[i].info.tank_id;
    let kit = kit_for(tank);
    if let Some(decide) = kit.decide {
        return decide(arena, i, brain, fight);
    }
    (kit.steer)(arena, i, brain, fight)?;
    if let Some(packets) = (kit.channel)(arena, i, fight)? {
        return Ok(packets);
    }
    let rows = if tank == 10000112 { fight.seen } else { fight.nearby };
    let packets = support(arena, i, fight.allies, rows, now, Some(brain), fight.recovering)?;
    if !packets.is_empty() {
        return Ok(packets);
    }
    let packets = (kit.before_attack_check)(arena, i, brain, fight)?;
    if !packets.is_empty() {
        return Ok(packets);
    }
    if arena.blocked_action(i, Action::Attack, now)? {
        return Ok(Vec::new());
    }
    if (kit.hold)(arena, i, fight)? {
        return Ok(Vec::new());
    }
    let basic_range = (kit.basic_range)(arena, i, now)?;
    let in_line = |arena: &Arena| {
        distance <= basic_range && arena.map.wall_contact(pos, fight.dest, 0.0, &exclude, false).is_none()
    };
    if target.barrier.is_some() {
        if !in_line(arena) {
            return Ok(Vec::new());
        }
        if !fight.retreat {
            let choices = (kit.structure_choices)(arena, i, brain, fight)?;
            let packets = try_choices(arena, i, choices, now)?;
            if !packets.is_empty() {
                return Ok(packets);
            }
        }
        return perform(arena, i, 0, fight.dest, target.id, now);
    }
    let choices = (kit.choices)(arena, i, brain, fight)?;
    let packets = try_choices(arena, i, choices, now)?;
    if !packets.is_empty() {
        return Ok(packets);
    }
    if in_line(arena) && (kit.basic_allowed)(arena, i, brain, fight)? {
        return perform(arena, i, 0, fight.dest, target.id, now);
    }
    Ok(Vec::new())
}
