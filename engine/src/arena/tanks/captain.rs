//! The skills of the Captain tank (`server/captain_actions.py`).

use crate::combat_math::{self, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, fire_packet, id_bytes, scene, Stat};
use super::super::{dec, round_float, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, Flag, Resume, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of the Captain.
pub(crate) const TANK: i64 = 10_000_031;

/// `ready`: the shield of slot 2 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The state of a Captain (`CaptainActions`).
#[derive(Clone, Debug)]
pub(crate) struct Captain {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Ready>,
    pub serial: u32,
}
tank_state!(Captain, |state, shift| shift(&mut state.e_next_charge));

/// The timed events of a Captain.
#[derive(Clone, Debug)]
pub(crate) enum CaptainEvent {
    /// `command_aura`: the aura of the passive skill, each second.
    CommandAura { generation: u32 },
    /// `courage`: the prepared shield of slot 2.
    Courage { token: u32 },
    /// `shield_decay`: the shield of slot 2 on an ally gets smaller.
    ShieldDecay {
        target: Id,
        generation: u32,
        version: Option<u32>,
        amount: Decimal,
    },
}
tank_state!(CaptainEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    update,
    on_spawn,
    blocked,
    flag,
    resume_actor,
    charge_slots: &[1],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(323_100),
        1 => Some(323_201),
        2 => Some(323_301),
        10 => Some(323_401),
        _ => None,
    }
}

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Captain {
        e_count: 2,
        e_next_charge: 0,
        ready: None,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Captain> {
    arena.actors[i].state::<Captain>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Captain> {
    arena.actors[i].state_mut::<Captain>()
}

/// `_cooldown(slot)`: slot 1 has charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = if slot == 1 { (state.e_count as i8, state.e_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    arena.queue_actor(id, now, ActorEvent::Kit(Box::new(CaptainEvent::CommandAura { generation })));
    arena.buff(i, 323_101, now, None, None, None)
}

/// `_allies(now, radius)`: the living tanks of the camp near the Captain.
fn allies(arena: &Arena, i: usize, now: Ms, radius: f64) -> Vec<usize> {
    let camp = arena.actors[i].camp;
    let pos = arena.position_at(i, now);
    (0..arena.actors.len())
        .filter(|&j| {
            let actor = &arena.actors[j];
            actor.alive() && actor.camp == camp && !actor.info.map_object && dist(pos, arena.position_at(j, now)) <= radius
        })
        .collect()
}

/// `_inspire(now)`.
fn inspire(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for target in allies(arena, i, now, 480.0) {
        let id = arena.actors[target].id;
        for template in [323_121, 323_122] {
            packets.extend(arena.buff_full(i, template, now, Some(id), None, None, true)?);
        }
    }
    Ok(packets)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.ready.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let wait = arena.skill_cooldown(i, 10000, 2)?;
    arena.actors[i].set_cooldown(2, now + wait);
    let mut writer = Writer::new();
    writer.u32(arena.actors[i].id).u32(323_301);
    Ok(vec![Out::new(1583, writer.finish()), cooldown_packet(arena, i, 2)?])
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.e_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 8000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        while state.e_count < 2 && now >= state.e_next_charge {
            state.e_count += 1;
            state.e_next_charge += recharge;
        }
        if state.e_count == 2 {
            state.e_next_charge = 0;
        }
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    Ok(packets)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let Some(ready) = (if stage == Resume::Presentation { state(arena, i)?.ready.as_ref() } else { None }) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(323_301, start, ready.dest, 0, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<CaptainEvent>() else {
        return Err(ArenaError::Failure(format!("not a Captain event: {event:?}")));
    };
    match event.clone() {
        CaptainEvent::CommandAura { generation } => {
            let actor = &arena.actors[i];
            if !actor.alive() || actor.generation != generation {
                return Ok(Vec::new());
            }
            let id = actor.id;
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(CaptainEvent::CommandAura { generation })));
            let mut packets = Vec::new();
            for target in allies(arena, i, now, 480.0) {
                let target_id = arena.actors[target].id;
                for template in [323_102, 323_103, 323_104] {
                    packets.extend(arena.buff_full(i, template, now, Some(target_id), None, None, true)?);
                }
            }
            Ok(packets)
        }
        CaptainEvent::Courage { token } => {
            let Some(ready) = state(arena, i)?.ready.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if ready.token != token || !actor.alive() || ready.generation != actor.generation {
                return Ok(Vec::new());
            }
            let id = actor.id;
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(323_301, start, start, id, id, 0)?],
                ..Default::default()
            })?];
            let amount = ready.power.mul(&dec("7.2"), &CTX)?;
            for target in allies(arena, i, now, 360.0) {
                let previous = arena.actors[target].buff_versions.get(&323_301).copied();
                packets.extend(arena.add_shield(target, 323_301, amount.clone(), now, None, None)?);
                let version = arena.actors[target].buff_versions.get(&323_301).copied();
                if version == previous {
                    // A rejected shield has no bonus and no decay.
                    continue;
                }
                let (target_id, target_generation) = (arena.actors[target].id, arena.actors[target].generation);
                for template in [323_302, 323_303] {
                    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
                }
                for offset in (500..=5000).step_by(500) {
                    let event = CaptainEvent::ShieldDecay {
                        target: target_id,
                        generation: target_generation,
                        version,
                        amount: ready.power.mul(&dec(".72"), &CTX)?,
                    };
                    arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(event)));
                }
            }
            Ok(packets)
        }
        CaptainEvent::ShieldDecay {
            target,
            generation,
            version,
            amount,
        } => {
            let target = arena.must_find(target)?;
            let victim = &arena.actors[target];
            if !victim.alive() || victim.generation != generation || victim.buff_versions.get(&323_301).copied() != version {
                return Ok(Vec::new());
            }
            let Some(index) = victim.shields.iter().position(|shield| shield.id == "323301") else {
                return Ok(Vec::new());
            };
            let left = victim.shields[index].remaining.sub(&amount, &CTX)?;
            let zero = Decimal::zero();
            let remaining = combat_math::quantize(Decimal::py_max(&zero, &left))?;
            if remaining.is_zero() {
                let mut packets = arena.remove_buff(target, 323_301, now)?;
                packets.push(arena.shield_packet(target, now)?);
                return Ok(packets);
            }
            arena.actors[target].shields[index].remaining = remaining;
            let mut packets = vec![arena.shield_packet(target, now)?];
            packets.extend(arena.sync_speed(target, now)?);
            Ok(packets)
        }
    }
}

fn expired(ident: u32) -> R<Vec<Out>> {
    Ok(vec![expired_bullet(ident)?])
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

/// `_flight(flight, now)`: the shield of slot 1 flies out through the walls and back
/// to the Captain.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 323_201 && flight.template != 323_211 {
        return arena.base_flight(i, flight, now);
    }
    let previous = flight.previous;
    let returning = flight.template == 323_211;
    let mut packets = Vec::new();
    let (start, end, reached);
    if returning {
        if !arena.actors[i].alive() || arena.actors[i].generation != flight.source_generation {
            return expired(flight.id);
        }
        start = flight.pos;
        let dest = arena.position_at(i, now);
        let distance = dist(start, dest);
        let reach = flight.speed as f64 * (now - previous) as f64 / 1000.0 / if distance > 1.0 { distance } else { 1.0 };
        end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
        if dest != flight.end {
            let mut writer = Writer::new();
            writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
            packets.push(Out::new(1562, writer.finish()));
            flight.end = dest;
        }
        reached = dist(end, dest) < 1.0;
    } else {
        let span = (flight.finish - flight.begin) as f64;
        start = point_at(flight.start, flight.end, (previous - flight.begin) as f64 / span);
        let fraction = (now - flight.begin) as f64 / span;
        end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        reached = now >= flight.finish;
    }
    let camp = arena.actors[i].camp;
    for target in 0..arena.actors.len() {
        let victim = &arena.actors[target];
        let key = (victim.id, victim.generation);
        if !victim.alive() || victim.camp == camp || hit_keys(&flight).contains(&key) {
            continue;
        }
        if arena.actor_contact(start, end, target, previous, now, 72.0).is_none() {
            continue;
        }
        if arena.projectile_blocked(i, target, now)? {
            packets.extend(expired(flight.id)?);
            return Ok(packets);
        }
        add_hit(&mut flight, key);
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Physical, false, None)?.0);
        packets.extend(arena.buff(i, if returning { 323_212 } else { 323_202 }, now, Some(key.0), None, None)?);
        let next = state(arena, i)?.e_next_charge;
        if returning && next != 0 {
            state_mut(arena, i)?.e_next_charge = now.max(next - 1200);
            packets.extend(arena.update(i, now)?);
            packets.push(cooldown_packet(arena, i, 1)?);
        }
    }
    flight.pos = end;
    if reached {
        packets.push(scene(Scene {
            expired_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?);
        let actor = &arena.actors[i];
        if !returning && actor.alive() && actor.generation == flight.source_generation {
            let position = round_point(end);
            let bonus = Decimal::one().add(&arena.attr_bonus(i, &[37], now)?, &CTX)?.to_f64();
            let speed = round_float(800.0 * bonus);
            let dest = arena.position_at(i, now);
            let duration = ((dist(position, dest) * 1000.0 / speed as f64).ceil() as Ms).max(1);
            let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
            let mut back = flight.clone();
            back.id = arena.new_id(2);
            back.template = 323_211;
            back.start = position;
            back.end = dest;
            back.pos = position;
            back.begin = now;
            back.previous = now;
            back.finish = now + duration;
            back.speed = speed;
            back.target = Some(id);
            back.target_generation = Some(generation);
            back.raw = flight.power.mul(&dec("1.59"), &CTX)?;
            back.hits = HitSet::Keys(Vec::new());
            packets.push(fire_packet(back.id, id, position, dest, speed, 323_211)?);
            arena.queue_flight(i, now + duration.min(20), *back, now);
        }
        return Ok(packets);
    }
    flight.previous = now;
    // The way back follows the Captain when it moves.
    if returning {
        let rest = dist(end, arena.position_at(i, now)) * 1000.0 / flight.speed as f64;
        flight.finish = now + (rest.ceil() as Ms).max(1);
    }
    let id = arena.actors[i].id;
    let due = (now + 20).min(flight.finish);
    arena.queue_actor(id, due, ActorEvent::Flight(flight));
    Ok(packets)
}

/// The order of `{a, b}` of two small positive ints in CPython: the order of the slots
/// of a table of 8 entries, with the probe of the second item on a collision.
fn int_set_order(a: Id, b: Id) -> Vec<Id> {
    if a == b {
        return vec![a];
    }
    let mask = 7u64;
    let first = u64::from(a) & mask;
    let mut slot = u64::from(b) & mask;
    let mut perturb = u64::from(b);
    while slot == first {
        perturb >>= 5;
        slot = (slot * 5 + 1 + perturb) & mask;
    }
    if first < slot {
        vec![a, b]
    } else {
        vec![b, a]
    }
}

/// `cast(slot, start, dest, target_id, now)`.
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
    if ((slot == 0 || slot == 1) && (start == dest || !arena.map.inside(dest))) || (slot == 1 && state(arena, i)?.e_count == 0) {
        return Ok(Vec::new());
    }
    let target = arena.find(target_id);
    let camp = arena.actors[i].camp;
    if slot == 10 {
        let valid = target.is_some_and(|t| {
            let ally = &arena.actors[t];
            ally.alive() && ally.camp == camp && dist(start, arena.position_at(t, now)) <= 600.0
        });
        if !valid {
            return Ok(Vec::new());
        }
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    // The dictionary of the cooldowns has the fire interval in each case.
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 4000,
        2 => 30000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = if slot != 0 { inspire(arena, i, now)? } else { Vec::new() };
    let id = arena.actors[i].id;
    if slot == 0 || slot == 1 {
        if slot == 1 {
            let recharge = arena.skill_cooldown(i, 8000, NO_SLOT)?;
            let state = state_mut(arena, i)?;
            state.e_count -= 1;
            if state.e_next_charge == 0 {
                state.e_next_charge = now + recharge;
            }
        }
        let raw = power.mul(&if slot == 1 { dec(".76") } else { Decimal::one() }, &CTX)?;
        packets.extend(arena.shoot(i, skill, start, dest, now, raw, School::Physical, slot == 0, None, 1.0, false, power)?);
    } else if slot == 10 {
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        let ally = arena.actors[target].id;
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(323_401, start, arena.position_at(target, now), ally, id, 0)?],
            ..Default::default()
        })?);
        for owner in int_set_order(id, ally) {
            for template in [323_401, 323_402] {
                packets.extend(arena.buff(i, template, now, Some(owner), Some(1250), None)?);
            }
        }
    } else {
        let generation = arena.actors[i].generation;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Ready {
                token: state.serial,
                dest: start,
                power,
                generation,
            });
            state.serial
        };
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(CaptainEvent::Courage { token })));
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(323_301, start, start, id, id, 1)?],
            ..Default::default()
        })?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
