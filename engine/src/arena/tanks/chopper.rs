//! The skills of the Chopper tank (`server/chopper_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, hypot, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, pack_i16, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Chopper.
pub(crate) const TANK: i64 = 10_000_029;

/// `aura`: the heal aura of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Aura {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub generation: u32,
    pub end: Ms,
    pub power: Decimal,
}

/// The state of a Chopper (`ChopperActions`).
#[derive(Clone, Debug)]
pub(crate) struct Chopper {
    pub r_count: i64,
    pub r_next_charge: Ms,
    pub shield_epoch: u32,
    pub aura: Option<Aura>,
    pub serial: u32,
}
tank_state!(Chopper, |state, shift| {
    shift(&mut state.r_next_charge);
    if let Some(aura) = &mut state.aura {
        shift(&mut aura.end);
    }
});

/// The timed events of a Chopper.
#[derive(Clone, Debug)]
pub(crate) enum ChopperEvent {
    /// `shield_return`: the passive shield comes back.
    ShieldReturn { generation: u32, epoch: u32 },
    /// `heal_aura`: one heal of the aura of slot 2.
    HealAura { token: u32 },
}
tank_state!(ChopperEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_death,
    update,
    on_spawn,
    on_shield_break,
    charge_slots: &[10],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(304_100),
        1 => Some(304_201),
        2 => Some(304_301),
        10 => Some(304_401),
        _ => None,
    }
}

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Chopper {
        r_count: 2,
        r_next_charge: 0,
        shield_epoch: 0,
        aura: None,
        serial: 0,
    }));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Chopper> {
    arena.actors[i].state::<Chopper>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Chopper> {
    arena.actors[i].state_mut::<Chopper>()
}

/// `_cooldown(slot)`: slot 10 has charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = if slot == 10 { (state.r_count as i8, state.r_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `on_spawn`: the passive shield.
fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.shield_epoch += 1;
    let amount = arena.actors[i].max_hp.mul(&dec(".25"), &CTX)?;
    arena.add_shield(i, 304_111, amount, now, None, None)
}

fn on_shield_break(arena: &mut Arena, i: usize, template: i64, now: Ms) -> R<Vec<Out>> {
    if template != 304_111 || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let epoch = {
        let state = state_mut(arena, i)?;
        state.shield_epoch += 1;
        state.shield_epoch
    };
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let event = ChopperEvent::ShieldReturn { generation, epoch };
    arena.queue_actor(id, now + 15000, ActorEvent::Kit(Box::new(event)));
    arena.buff(i, 304_121, now, None, None, None)
}

/// `interrupt`: the aura is not a channel; it ends only at death.
fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if !arena.actors[i].alive() && state(arena, i)?.aura.is_some() {
        state_mut(arena, i)?.aura = None;
        let wait = arena.skill_cooldown(i, 25000, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        return Ok(vec![cooldown_packet(arena, i, 2)?]);
    }
    Ok(Vec::new())
}

fn on_death(arena: &mut Arena, i: usize) -> R<()> {
    let state = state_mut(arena, i)?;
    state.aura = None;
    state.shield_epoch += 1;
    Ok(())
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.r_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 8000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        while state.r_count < 2 && now >= state.r_next_charge {
            state.r_count += 1;
            state.r_next_charge += recharge;
        }
        if state.r_count == 2 {
            state.r_next_charge = 0;
        }
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ChopperEvent>() else {
        return Err(ArenaError::Failure(format!("not a Chopper event: {event:?}")));
    };
    match event.clone() {
        ChopperEvent::ShieldReturn { generation, epoch } => {
            let actor = &arena.actors[i];
            if actor.alive() && actor.generation == generation && state(arena, i)?.shield_epoch == epoch {
                return on_spawn(arena, i, now);
            }
            Ok(Vec::new())
        }
        ChopperEvent::HealAura { token } => {
            let Some(aura) = state(arena, i)?.aura.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if aura.token != token || !actor.alive() || actor.generation != aura.generation {
                return Ok(Vec::new());
            }
            let camp = actor.camp;
            let mut packets = Vec::new();
            for target in 0..arena.actors.len() {
                let pos = arena.position_at(i, now);
                if arena.actors[target].alive()
                    && arena.actors[target].camp == camp
                    && dist(pos, arena.position_at(target, now)) <= 300.0
                {
                    let amount = aura.power.mul(&dec(".7"), &CTX)?;
                    packets.extend(arena.restore_hp(target, &amount, now)?);
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 304_312, now, Some(target_id), None, None)?);
                }
            }
            if now == aura.end {
                state_mut(arena, i)?.aura = None;
                let wait = arena.skill_cooldown(i, 25000, 2)?;
                arena.actors[i].set_cooldown(2, now + wait);
                packets.push(cooldown_packet(arena, i, 2)?);
            }
            Ok(packets)
        }
    }
}

/// `prepare_displacement(target, now)` with the interrupt: the position after it.
fn displace(arena: &mut Arena, target: usize, now: Ms) -> R<(Point, Vec<Out>)> {
    let (_, mut packets) = arena.prepare_displacement(target, now)?;
    packets.extend(arena.interrupt(target, now)?);
    Ok((arena.position_at(target, now), packets))
}

/// `_flight`: the wave of slot 10 crosses each tank one time and pushes it.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 304_401 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    let mut packets = Vec::new();
    let camp = arena.actors[i].camp;
    let id = arena.actors[i].id;
    let count = arena.actors.len();
    for target in 0..count {
        let target_id = arena.actors[target].id;
        let hit_before = match &flight.hits {
            HitSet::Own(ids) => ids.contains(&target_id),
            _ => return Err(ArenaError::Failure("a Chopper wave without its own hit set".into())),
        };
        if !arena.actors[target].alive() || arena.actors[target].camp == camp || hit_before {
            continue;
        }
        let Some(hit) = arena.actor_contact(start, end, target, previous, now, 98.0 + TANK_CONTACT_RADIUS) else {
            continue;
        };
        if wall.is_some_and(|wall| hit >= wall) {
            continue;
        }
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        if let HitSet::Own(ids) = &mut flight.hits {
            ids.push(target_id);
        }
        packets.extend(arena.buff(i, 304_401, now, Some(target_id), None, None)?);
        if !arena.cc_immune(target, now, false)? {
            // Interrupt the old kit before the new push: the cleanup of a dash must not
            // cancel the segment that the packet below sends.
            let generation = arena.actors[target].generation;
            let (origin, stopped) = displace(arena, target, now)?;
            packets.extend(stopped);
            if arena.pk.finished {
                break;
            }
            if !arena.actors[target].alive() || arena.actors[target].generation != generation {
                continue;
            }
            let (dx, dy) = (flight.end.0 - flight.start.0, flight.end.1 - flight.start.1);
            let distance = hypot(dx, dy);
            let mut dest = arena
                .map
                .clamp_tank_position((origin.0 + dx / distance * 240.0, origin.1 + dy / distance * 240.0));
            if let Some(contact) = arena.map.wall_contact(origin, dest, TANK_CONTACT_RADIUS, &[], false) {
                let fraction = contact - 0.001;
                dest = point_at(origin, dest, if fraction > 0.0 { fraction } else { 0.0 });
            }
            let dest = round_point(dest);
            let duration = arena.set_motion(target, origin, dest, 480, now, 3)?;
            arena.actors[target].forced_until = now + duration;
            let dest = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
            packets.push(scene(Scene {
                moves: vec![protocol::move_event(dest, pack_i16(480)?, 3, target_id)?],
                ..Default::default()
            })?);
        }
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Energy, false, None)?.0);
        if arena.pk.finished {
            break;
        }
    }
    if wall.is_some() || now >= finish {
        packets.push(expired_bullet(flight.id)?);
    } else {
        flight.previous = now;
        arena.queue_actor(id, (now + 20).min(finish), ActorEvent::Flight(flight));
    }
    Ok(packets)
}

/// `ChopperActions.cast(slot, start, dest, target_id, now)`.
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
    let (aura, r_count) = {
        let state = state(arena, i)?;
        (state.aura.is_some(), state.r_count)
    };
    if (slot == 2 && aura) || (slot == 10 && r_count == 0) {
        return Ok(Vec::new());
    }
    if (slot == 0 || slot == 10) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let target = arena.find(target_id);
    if slot == 1 {
        let camp = arena.actors[i].camp;
        let valid = target.is_some_and(|t| {
            let ally = &arena.actors[t];
            ally.alive() && ally.camp == camp && dist(start, arena.position_at(t, now)) <= 480.0
        });
        if !valid {
            return Ok(Vec::new());
        }
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    // The dict of the Python code computes each value.
    let interval = arena.fire_interval(i, now)?;
    let e_wait = arena.skill_cooldown(i, 6000, 1)?;
    let r_wait = arena.skill_cooldown(i, 4000, 10)?;
    let wait = match slot {
        0 => interval,
        1 => e_wait,
        2 => 6000,
        _ => r_wait,
    };
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    if slot == 0 || slot == 10 {
        if slot == 10 {
            let recharge = arena.skill_cooldown(i, 8000, NO_SLOT)?;
            let state = state_mut(arena, i)?;
            state.r_count -= 1;
            if state.r_next_charge == 0 {
                state.r_next_charge = now + recharge;
            }
        }
        let ratio = if slot == 10 { dec("2.26") } else { Decimal::one() };
        let raw = power.mul(&ratio, &CTX)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = slot == 0;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
        packets.push(cooldown_packet(arena, i, slot)?);
        return Ok(packets);
    }
    let mut packets;
    if slot == 1 {
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        let target_pos = arena.position_at(target, now);
        let target_id = arena.actors[target].id;
        packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(304_201, start, target_pos, target_id, id, 0)?],
            ..Default::default()
        })?];
        let amount = power.mul(&dec("2.6"), &CTX)?;
        packets.extend(arena.restore_hp(target, &amount, now)?);
        packets.extend(arena.buff(i, 304_202, now, Some(target_id), None, None)?);
    } else {
        let generation = arena.actors[i].generation;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.aura = Some(Aura {
                token: state.serial,
                generation,
                end: now + 6000,
                power,
            });
            state.serial
        };
        packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(304_301, start, start, id, id, 0)?],
            ..Default::default()
        })?];
        for template in [304_301, 304_302, 304_303, 304_304] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        for offset in (500..=6000).step_by(500) {
            arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(ChopperEvent::HealAura { token })));
        }
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
