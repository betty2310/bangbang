//! The skills of the Thanh Giong tank (`server/giong_actions.py`).

use crate::combat_math::School;
use crate::decimal::{float_repr, Decimal};
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Thanh Giong.
pub(crate) const TANK: i64 = 10_000_043;

/// `ready`: the bamboo of slot 2 or 10 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    pub target: Option<Id>,
    pub target_generation: Option<u32>,
}

/// The state of a Thanh Giong (`GiongActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Giong {
    pub shot_count: i64,
    pub enhanced_count: i64,
    pub ready: Option<Ready>,
    pub serial: u32,
}
tank_state!(Giong);

/// The timed events of a Thanh Giong.
#[derive(Clone, Debug)]
pub(crate) enum GiongEvent {
    /// `bamboo_ready`: the prepared skill shoots.
    BambooReady { token: u32 },
}
tank_state!(GiongEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    on_target_death,
    blocked,
    flag,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(317_100),
        1 => Some(317_201),
        2 => Some(317_301),
        10 => Some(317_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Giong::default()));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Giong> {
    arena.actors[i].state::<Giong>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Giong> {
    arena.actors[i].state_mut::<Giong>()
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    state.shot_count = 0;
    state.enhanced_count = 0;
    arena.buff(i, 317_101, now, None, None, None)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.ready.take() else {
        return Ok(Vec::new());
    };
    let skill = slot_skill(cast.slot).unwrap_or(0);
    let mut writer = Writer::new();
    writer.u32(arena.actors[i].id).u32(skill as u32);
    let mut packets = vec![Out::new(1583, writer.finish())];
    if cast.slot == 2 {
        let wait = arena.skill_cooldown(i, 6000, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        packets.push(cooldown_packet(arena, i, 2)?);
    }
    Ok(packets)
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let id = arena.actors[target].id;
    if state(arena, i)?.ready.as_ref().is_some_and(|ready| ready.target == Some(id)) {
        return interrupt(arena, i, now, false);
    }
    Ok(Vec::new())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let Some(ready) = (if stage == Resume::Presentation { state(arena, i)?.ready.as_ref() } else { None }) else {
        return Ok(Vec::new());
    };
    let Some(skill) = slot_skill(ready.slot) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    let target = ready.target.unwrap_or(0);
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, ready.dest, target, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `_bamboo(pos, power, now, primary)`: the bamboo explodes; the damage falls with the distance.
fn bamboo(arena: &mut Arena, i: usize, pos: Point, power: &Decimal, now: Ms, primary: Option<usize>) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let count = arena.actors.len();
    for target in 0..count {
        let actor = &arena.actors[target];
        if !actor.alive() || actor.camp == arena.actors[i].camp {
            continue;
        }
        let distance = dist(pos, arena.position_at(target, now));
        if distance <= 144.0 {
            let part: Decimal = float_repr(distance).parse()?;
            let ratio = dec("2.5").sub(&dec("1.25").mul(&part, &CTX)?.div(&Decimal::from(144), &CTX)?, &CTX)?;
            let opts = DamageOpts::new(target, School::Physical).basic(true);
            packets.extend(arena.damage_with(i, power.mul(&ratio, &CTX)?, now, opts)?.0);
        }
    }
    if let Some(primary) = primary {
        let id = arena.actors[primary].id;
        packets.extend(arena.buff(i, 317_103, now, Some(id), None, None)?);
    }
    Ok(packets)
}

/// `_space_blast(flight, pos, now)`: the homing bamboo of slot 2 explodes.
fn space_blast(arena: &mut Arena, i: usize, flight: &Flight, pos: Point, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    // Each victim's missing HP is captured before either damage component.
    let camp = arena.actors[i].camp;
    let mut targets = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 168.0 {
            targets.push((target, actor.max_hp.sub(&actor.hp, &CTX)?));
        }
    }
    for (target, missing) in targets {
        let actor = &arena.actors[target];
        let locked = Some(actor.id) == flight.target && Some(actor.generation) == flight.target_generation;
        let raw = flight.power.mul(&Decimal::from(if locked { 3 } else { 2 }), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
        let raw = missing.mul(&dec(".2"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::True))?.0);
        let id = arena.actors[target].id;
        packets.extend(arena.buff(i, 317_304, now, Some(id), None, None)?);
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(GiongEvent::BambooReady { token }) = event.as_any().downcast_ref::<GiongEvent>() else {
        return Err(ArenaError::Failure(format!("not a Thanh Giong event: {event:?}")));
    };
    let Some(cast) = state(arena, i)?.ready.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != *token || !actor.alive() || actor.generation != cast.generation {
        return Ok(Vec::new());
    }
    let target = cast.target.and_then(|id| arena.find(id));
    if cast.slot == 2
        && target.is_none_or(|target| {
            !arena.actors[target].alive() || Some(arena.actors[target].generation) != cast.target_generation
        })
    {
        return interrupt(arena, i, now, false);
    }
    state_mut(arena, i)?.ready = None;
    let start = arena.position_at(i, now);
    let dest = match target {
        Some(target) => arena.position_at(target, now),
        None => cast.dest,
    };
    let skill = slot_skill(cast.slot).unwrap_or(0);
    let mut opts = ShootOpts::new(School::Physical);
    opts.basic = cast.slot == 10;
    opts.target = target;
    opts.speed_multiplier = if cast.slot == 10 { 1.5 } else { 1.0 };
    opts.power = Some(cast.power.clone());
    opts.through_walls = true;
    arena.shoot_with(i, skill, start, dest, now, cast.power, opts)
}

/// The `(id, generation)` keys of `flight['hits']`. A new projectile has an empty set.
fn hit_keys(flight: &Flight) -> &[(Id, u32)] {
    match &flight.hits {
        HitSet::Keys(keys) => keys,
        _ => &[],
    }
}

fn add_hit(flight: &mut Flight, key: (Id, u32)) {
    match &mut flight.hits {
        HitSet::Keys(keys) => keys.push(key),
        hits => *hits = HitSet::Keys(vec![key]),
    }
}

fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// `_flight` of the shots of the kit: the basic attack, the third bamboo, the piercing
/// spear of slot 1, the homing bamboo of slot 2 and the bamboo of slot 10.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let template = flight.template;
    if !matches!(template, 317_100 | 317_102 | 317_201 | 317_301 | 317_401) {
        return arena.base_flight(i, flight, now);
    }
    let previous = flight.previous;
    let mut packets = Vec::new();
    let homing = template == 317_301;
    let (start, end);
    if homing {
        let target = flight.target.and_then(|id| arena.find(id));
        let Some(target) = target.filter(|&target| {
            arena.actors[target].alive() && Some(arena.actors[target].generation) == flight.target_generation
        }) else {
            return Ok(vec![expired_bullet(flight.id)?]);
        };
        start = flight.pos;
        let dest = arena.position_at(target, now);
        let distance = dist(start, dest);
        let reach =
            flight.speed as f64 * (now - previous) as f64 / 1000.0 / if distance > 1.0 { distance } else { 1.0 };
        end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
        if dest != flight.end {
            let mut writer = Writer::new();
            writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
            packets.push(Out::new(1562, writer.finish()));
            flight.end = dest;
        }
    } else {
        let (begin, finish) = (flight.begin, flight.finish);
        let span = (finish - begin) as f64;
        start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
        let fraction = (now - begin) as f64 / span;
        end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    }
    let camp = arena.actors[i].camp;
    let radius = if template == 317_201 { 72.0 } else { 36.0 };
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        let key = (actor.id, actor.generation);
        if actor.alive() && actor.camp != camp && !hit_keys(&flight).contains(&key) {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, radius) {
                contacts.push((hit, actor.id));
            }
        }
    }
    let wall = if flight.through_walls { None } else { arena.map.wall_contact(start, end, 0.0, &[], false) };
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (contact, ident) in contacts {
        if wall.is_some_and(|wall| contact >= wall) {
            break;
        }
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        add_hit(&mut flight, (arena.actors[target].id, arena.actors[target].generation));
        match template {
            317_100 => {
                let opts = DamageOpts::new(target, School::Physical).basic(true);
                packets.extend(arena.damage_with(i, flight.raw.clone(), now, opts)?.0);
                packets.push(blown(flight.id)?);
                return Ok(packets);
            }
            317_201 => {
                let raw = flight.power.mul(&dec("2.15"), &CTX)?;
                packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
                let id = arena.actors[target].id;
                packets.extend(arena.buff(i, 317_211, now, Some(id), None, None)?);
            }
            _ => {
                let pos = arena.position_at(target, now);
                packets.extend(if homing {
                    space_blast(arena, i, &flight, pos, now)?
                } else {
                    let power = flight.power.clone();
                    bamboo(arena, i, pos, &power, now, Some(target))?
                });
                packets.push(blown(flight.id)?);
                return Ok(packets);
            }
        }
    }
    if wall.is_some() {
        // Base third-shot bamboo stops at walls like other normal attacks;
        // no enemy contact means no on-hit explosion.
        packets.push(blown(flight.id)?);
        return Ok(packets);
    }
    if now >= flight.finish {
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.pos = end;
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

/// `prepare_displacement(actor, now, interrupt=False, cancel_motion=True)`.
fn cancel_motion(arena: &mut Arena, i: usize, now: Ms) -> R<(Point, Vec<Out>)> {
    let mut packets = Vec::new();
    let actor = &arena.actors[i];
    let (motion, forced_until) = (actor.motion, actor.forced_until);
    if let Some(motion) = motion {
        let mut position = arena.position_at(i, now);
        if (actor.motion_kind != 0 || forced_until > now) && motion.end > now {
            position = arena.stop_position(i, now);
        }
        let id = actor.id;
        arena.actors[i].position = position;
        arena.actors[i].motion = None;
        packets.push(protocol::stop_move(arena.scene_id, id, position)?.into());
        if forced_until > now && forced_until == motion.end {
            arena.actors[i].forced_until = now;
        }
    }
    Ok((arena.position_at(i, now), packets))
}

/// `GiongActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if !arena.map.inside(dest) || start == dest {
        return Ok(Vec::new());
    }
    let target = if slot == 2 { arena.find(target_id) } else { None };
    if slot == 2 {
        let valid = match target {
            Some(target) => {
                let other = &arena.actors[target];
                other.alive()
                    && other.camp != arena.actors[i].camp
                    && !arena.is_untargetable(target)?
                    && dist(start, arena.position_at(target, now)) <= 960.0
            }
            None => false,
        };
        if !valid {
            return Ok(Vec::new());
        }
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        2 => 25000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets;
    if slot == 0 {
        // User: casts count, even misses; R does not.
        let shot_count = {
            let state = state_mut(arena, i)?;
            state.shot_count = (state.shot_count + 1) % 3;
            state.shot_count
        };
        let template = if shot_count == 0 { 317_102 } else { 317_100 };
        let enhanced = state(arena, i)?.enhanced_count > 0 && arena.has(i, 317_402, now);
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.speed_multiplier = 1.5;
        opts.power = Some(power.clone());
        if enhanced {
            opts.range_multiplier = dec("1.25");
        }
        packets = arena.shoot_with(i, template, start, dest, now, power.mul(&dec("1.5"), &CTX)?, opts)?;
        if enhanced {
            let left = {
                let state = state_mut(arena, i)?;
                state.enhanced_count -= 1;
                state.enhanced_count
            };
            if left == 0 {
                for buff in [317_402, 317_403] {
                    packets.extend(arena.remove_buff(i, buff, now)?);
                }
            }
        }
    } else if slot == 1 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.power = Some(power.clone());
        opts.through_walls = true;
        packets = arena.shoot_with(i, 317_201, start, dest, now, power.mul(&dec("2.15"), &CTX)?, opts)?;
    } else {
        packets = Vec::new();
        let (origin, stopped) = cancel_motion(arena, i, now)?;
        if slot == 10 {
            packets.extend(arena.cleanse(i, now)?);
            for template in [317_401, 317_402, 317_403] {
                packets.extend(arena.buff(i, template, now, None, None, None)?);
            }
            state_mut(arena, i)?.enhanced_count = 3;
        } else if let Some(target) = target {
            let id = arena.actors[target].id;
            packets.extend(arena.buff(i, 317_311, now, Some(id), None, None)?);
        }
        let generation = arena.actors[i].generation;
        let (target_key, aim) = match target {
            Some(target) => {
                let other = &arena.actors[target];
                ((Some(other.id), Some(other.generation)), arena.position_at(target, now))
            }
            None => ((None, None), dest),
        };
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Ready {
                token: state.serial,
                slot,
                dest,
                power,
                generation,
                target: target_key.0,
                target_generation: target_key.1,
            });
            state.serial
        };
        arena.actors[i].position = if stopped.is_empty() { start } else { origin };
        arena.actors[i].motion = None;
        let id = arena.actors[i].id;
        let due = now + if slot == 2 { 1000 } else { 50 };
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(GiongEvent::BambooReady { token })));
        let shown = if target.is_some() { target_id } else { 0 };
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(skill as u32, start, aim, shown, id, 1)?],
            ..Default::default()
        })?);
        packets.extend(stopped);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
