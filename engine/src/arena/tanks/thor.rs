//! The skills of the Thor tank (`server/thor_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::dict::Dict;
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Thor.
pub(crate) const TANK: i64 = 10_000_039;

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the hammer of slot 2 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// A field of `fields`: the thunder field of the hammer.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub end: Ms,
}

/// The state of a Thor (`ThorActions`).
#[derive(Clone, Debug)]
pub(crate) struct Thor {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Ready>,
    pub fields: Dict<u32, Field>,
    pub serial: u32,
}
tank_state!(Thor, |state, shift| {
    shift(&mut state.e_next_charge);
    for field in state.fields.values_mut() {
        shift(&mut field.end);
    }
});

/// The timed events of a Thor.
#[derive(Clone, Debug)]
pub(crate) enum ThorEvent {
    /// `thor_visual_remove`: the lightning cue of slot 10 goes.
    VisualRemove { ident: u32 },
    /// `hammer_cast`: the prepared hammer flies.
    HammerCast { token: u32 },
    /// `thunder_strike`: the lightning of slot 10 hits.
    ThunderStrike { id: u32, pos: Point, power: Decimal, generation: u32 },
    /// `thunder_field`: a tick of a field.
    ThunderField { ident: u32 },
    /// `thunder_end`: a field ends.
    ThunderEnd { ident: u32 },
}
tank_state!(ThorEvent);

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
        0 => Some(313_100),
        1 => Some(313_201),
        2 => Some(313_301),
        10 => Some(313_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Thor {
        e_count: 2,
        e_next_charge: 0,
        ready: None,
        fields: Dict::new(),
        serial: 0,
    }));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Thor> {
    arena.actors[i].state::<Thor>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Thor> {
    arena.actors[i].state_mut::<Thor>()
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
    arena.buff(i, 313_101, now, None, None, None)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.e_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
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
    writer.u32(arena.actors[i].id).u32(313_301);
    Ok(vec![Out::new(1583, writer.finish()), cooldown_packet(arena, i, 2)?])
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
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
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, ready.dest, 0, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `_hit(target, raw, now, periodic=)`: a hit that takes HP adds 3% true damage and a mark.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: Decimal, now: Ms, periodic: bool) -> R<Vec<Out>> {
    let generation = arena.actors[target].generation;
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.periodic = periodic;
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    if !lost || !arena.actors[target].alive() || arena.actors[target].generation != generation {
        return Ok(packets);
    }
    let extra = arena.actors[target].max_hp.mul(&dec(".03"), &CTX)?;
    let mut opts = DamageOpts::new(target, School::True);
    opts.periodic = periodic;
    packets.extend(arena.damage_with(i, extra, now, opts)?.0);
    if !arena.actors[target].alive() || arena.has(target, 313_121, now) {
        return Ok(packets);
    }
    let stage = if arena.has(target, 313_132, now) {
        2
    } else if arena.has(target, 313_131, now) {
        1
    } else {
        0
    };
    for template in [313_131, 313_132] {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let target_id = arena.actors[target].id;
    if stage == 2 {
        packets.extend(arena.buff(i, 313_121, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 313_133, now, Some(target_id), None, None)?);
    } else {
        packets.extend(arena.buff(i, 313_131 + stage, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `_field(pos, power, now)`: the thunder field where the hammer lands.
fn add_field(arena: &mut Arena, i: usize, pos: Point, power: Decimal, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, 313_302, pos)?;
    state_mut(arena, i)?.fields.insert(
        ident,
        Field {
            id: ident,
            pos,
            power,
            end: now + 4000,
        },
    );
    let id = arena.actors[i].id;
    for offset in [900, 1800, 2700, 3600] {
        arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(ThorEvent::ThunderField { ident })));
    }
    arena.queue_actor(id, now + 4000, ActorEvent::Kit(Box::new(ThorEvent::ThunderEnd { ident })));
    Ok(vec![packet])
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ThorEvent>() else {
        return Err(ArenaError::Failure(format!("not a Thor event: {event:?}")));
    };
    match event.clone() {
        ThorEvent::VisualRemove { ident } => arena.remove_object(ident, true),
        ThorEvent::HammerCast { token } => {
            let Some(cast) = state(arena, i)?.ready.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if cast.token != token || !actor.alive() || cast.generation != actor.generation {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let raw = cast.power.mul(&dec("1.7"), &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.power = Some(cast.power);
            arena.shoot_with(i, 313_301, start, cast.dest, now, raw, opts)
        }
        ThorEvent::ThunderStrike { id, pos, power, generation } => {
            let mut packets = arena.remove_object(id, true)?;
            if !arena.actors[i].alive() || generation != arena.actors[i].generation {
                return Ok(packets);
            }
            let count = arena.actors.len();
            for target in 0..count {
                let actor = &arena.actors[target];
                if actor.alive()
                    && actor.camp != arena.actors[i].camp
                    && dist(pos, arena.position_at(target, now)) <= 120.0
                {
                    packets.extend(hit(arena, i, target, power.mul(&dec("2.29"), &CTX)?, now, false)?);
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 313_412, now, Some(target_id), None, None)?);
                }
            }
            Ok(packets)
        }
        ThorEvent::ThunderField { ident } => {
            let Some(field) = state(arena, i)?.fields.get(&ident).cloned() else {
                return Ok(Vec::new());
            };
            let mut packets = Vec::new();
            // User: an already-created field survives its owner's death.
            let count = arena.actors.len();
            for target in 0..count {
                let actor = &arena.actors[target];
                if actor.alive()
                    && actor.camp != arena.actors[i].camp
                    && dist(field.pos, arena.position_at(target, now)) <= 192.0
                {
                    packets.extend(hit(arena, i, target, field.power.mul(&dec(".85"), &CTX)?, now, true)?);
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 313_312, now, Some(target_id), None, None)?);
                }
            }
            Ok(packets)
        }
        ThorEvent::ThunderEnd { ident } => match state_mut(arena, i)?.fields.remove(&ident) {
            Some(field) => arena.remove_object(field.id, true),
            None => Ok(Vec::new()),
        },
    }
}

/// The IDs of `flight['hits']` of a chain lightning.
fn hit_ids(flight: &Flight) -> Vec<Id> {
    match &flight.hits {
        HitSet::Own(ids) => ids.clone(),
        _ => Vec::new(),
    }
}

/// `_flight` of the chain lightning of slot 1 and of the hammer of slot 2: they fly
/// through the walls.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if !matches!(flight.template, 313_201 | 313_211 | 313_301) {
        return arena.base_flight(i, flight, now);
    }
    let previous = flight.previous;
    let chain = flight.template != 313_301;
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    let (start, end);
    let candidates: Vec<usize>;
    if chain {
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
        candidates = vec![target];
    } else {
        let (begin, finish) = (flight.begin, flight.finish);
        let span = (finish - begin) as f64;
        start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
        let fraction = (now - begin) as f64 / span;
        end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        candidates = (0..arena.actors.len())
            .filter(|&target| arena.actors[target].alive() && arena.actors[target].camp != camp)
            .collect();
    }
    // `min(hits)`: the first contact, then the lowest ID.
    let mut contact: Option<(f64, Id, usize)> = None;
    for target in candidates {
        if let Some(hit) = arena.actor_contact(start, end, target, previous, now, TANK_CONTACT_RADIUS) {
            let id = arena.actors[target].id;
            if contact.is_none_or(|(least, least_id, _)| hit < least || (hit == least && id < least_id)) {
                contact = Some((hit, id, target));
            }
        }
    }
    if let Some((_, _, target)) = contact {
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
    }
    if contact.is_some() || now >= flight.finish {
        let pos = round_point(point_at(start, end, contact.map_or(1.0, |(hit, ..)| hit)));
        packets.push(scene(Scene {
            blown_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?);
        if !chain {
            let count = arena.actors.len();
            for target in 0..count {
                let actor = &arena.actors[target];
                if actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 192.0 {
                    packets.extend(hit(arena, i, target, flight.raw.clone(), now, false)?);
                }
            }
            if arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation {
                packets.extend(add_field(arena, i, pos, flight.power.clone(), now)?);
            }
        } else if let Some((_, _, target)) = contact {
            packets.extend(hit(arena, i, target, flight.raw.clone(), now, false)?);
            let mut visited = hit_ids(&flight);
            let target_id = arena.actors[target].id;
            if !visited.contains(&target_id) {
                visited.push(target_id);
            }
            let mut next_targets: Vec<(f64, Id, usize)> = Vec::new();
            for other in 0..arena.actors.len() {
                let actor = &arena.actors[other];
                if !actor.alive() || actor.camp == camp || visited.contains(&actor.id) || arena.is_untargetable(other)? {
                    continue;
                }
                let distance = dist(pos, arena.position_at(other, now));
                if distance <= 336.0 {
                    next_targets.push((distance, actor.id, other));
                }
            }
            next_targets.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            if visited.len() < 5
                && !next_targets.is_empty()
                && arena.actors[i].alive()
                && arena.actors[i].generation == flight.source_generation
            {
                let next = next_targets[0].2;
                let dest = arena.position_at(next, now);
                let raw = flight.raw.mul(&dec(".75"), &CTX)?;
                let mut opts = ShootOpts::new(School::Energy);
                opts.target = Some(next);
                opts.power = Some(flight.power.clone());
                opts.hit_ids = visited;
                packets.extend(arena.shoot_with(i, 313_211, pos, dest, now, raw, opts)?);
            }
        }
        return Ok(packets);
    }
    flight.pos = end;
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

/// `ThorActions.cast(slot, start, dest, target_id, now)`.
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
    if !arena.map.inside(dest) || (matches!(slot, 0 | 2) && start == dest) {
        return Ok(Vec::new());
    }
    let target = arena.find(target_id);
    if slot == 1 {
        let e_count = state(arena, i)?.e_count;
        let valid = match target {
            Some(target) => {
                let other = &arena.actors[target];
                other.alive()
                    && other.camp != arena.actors[i].camp
                    && !arena.is_untargetable(target)?
                    && dist(start, arena.position_at(target, now)) <= 600.0
            }
            None => false,
        };
        if e_count == 0 || !valid {
            return Ok(Vec::new());
        }
    }
    if slot == 10 && dist(start, dest) > 600.0 {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 3000,
        2 => 25000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    let mut packets = match slot {
        0 => {
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            arena.shoot_with(i, skill, start, dest, now, power, opts)?
        }
        1 => {
            let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
            let state = state_mut(arena, i)?;
            state.e_count -= 1;
            if state.e_next_charge == 0 {
                state.e_next_charge = now + recharge;
            }
            let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
            let aim = arena.position_at(target, now);
            let raw = power.mul(&dec("1.93"), &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.target = Some(target);
            opts.power = Some(power);
            arena.shoot_with(i, skill, start, aim, now, raw, opts)?
        }
        2 => {
            let generation = arena.actors[i].generation;
            let token = {
                let state = state_mut(arena, i)?;
                state.serial += 1;
                state.ready = Some(Ready {
                    token: state.serial,
                    slot: 2,
                    dest,
                    power,
                    generation,
                });
                state.serial
            };
            arena.queue_actor(id, now + 150, ActorEvent::Kit(Box::new(ThorEvent::HammerCast { token })));
            vec![scene(Scene {
                skills: vec![protocol::skill_event(313_301, start, dest, 0, id, 1)?],
                ..Default::default()
            })?]
        }
        _ => {
            let (ident, packet) = arena.add_object(i, 313_401, dest)?;
            let (other, other_packet) = arena.add_object(i, 313_402, dest)?;
            arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(ThorEvent::VisualRemove { ident })));
            let generation = arena.actors[i].generation;
            let strike = ThorEvent::ThunderStrike {
                id: other,
                pos: dest,
                power,
                generation,
            };
            arena.queue_actor(id, now + 600, ActorEvent::Kit(Box::new(strike)));
            vec![packet, other_packet]
        }
    };
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
