//! The skills of the Hulk tank (`server/hulk_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{pack_i16, scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Hulk.
pub(crate) const TANK: i64 = 10_000_034;

/// The cast dictionary of the leap (slot 1): `ready`, then `jump`.
#[derive(Clone, Debug)]
pub(crate) struct Leap {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    /// The scene object of the warning.
    pub warning: u32,
}

/// The state of a Hulk (`HulkActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Hulk {
    pub ready: Option<Leap>,
    pub jump: Option<Leap>,
    pub serial: u32,
}
tank_state!(Hulk);

/// The timed events of a Hulk.
#[derive(Clone, Debug)]
pub(crate) enum HulkEvent {
    /// `hulk_regen`: the passive heal each 3 s.
    Regen { generation: u32 },
    /// `hulk_rage_heal`: one heal of the rage of slot 2.
    RageHeal { generation: u32, version: u32 },
    /// `hulk_jump`: the prepared leap starts.
    Jump { token: u32 },
    /// `hulk_land`: the leap ends.
    Land { token: u32 },
}
tank_state!(HulkEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    interrupt,
    update,
    on_spawn,
    blocked,
    speed,
    attr_bonus,
    on_basic_damage,
    flag,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(308_100),
        1 => Some(308_501),
        2 => Some(308_601),
        10 => Some(308_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Hulk::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Hulk> {
    arena.actors[i].state::<Hulk>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Hulk> {
    arena.actors[i].state_mut::<Hulk>()
}

/// `self.ready or self.jump`.
fn busy(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.jump.is_some())
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(HulkEvent::Regen { generation })));
    let mut packets = arena.buff(i, 308_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 308_102, now, None, None, None)?);
    Ok(packets)
}

/// `attr_bonus(attributes, now)`: more healing with fewer HP.
fn attr_bonus(arena: &Arena, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
    let value = arena.base_attr_bonus(i, attributes, now)?;
    if attributes.contains(&21) && arena.has(i, 308_102, now) {
        let actor = &arena.actors[i];
        let missing = Decimal::one().sub(&actor.hp.div(&actor.max_hp, &CTX)?, &CTX)?;
        return Ok(value.add(&dec(".5").mul(&missing, &CTX)?, &CTX)?);
    }
    Ok(value)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if busy(arena, i)? {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(busy(arena, i)? || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(308_501, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if !busy(arena, i)? {
        return Ok(Vec::new());
    }
    let cast = {
        let state = state_mut(arena, i)?;
        let cast = state.ready.take().or(state.jump.take());
        state.ready = None;
        state.jump = None;
        cast
    };
    let warning = cast.map_or(0, |cast| cast.warning);
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let id = actor.id;
    let mut writer = Writer::new();
    writer.u32(id).u32(308_501);
    let mut packets = vec![Out::new(1583, writer.finish())];
    packets.extend(arena.remove_object(warning, false)?);
    packets.extend(arena.remove_buff(i, 308_502, now)?);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(position, 0, 5, id)?],
        ..Default::default()
    })?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 1, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `on_basic_damage(source, hit, now)`: the rage heals and shortens the cooldowns.
fn on_basic_damage(arena: &mut Arena, i: usize, _source: usize, _hit: &HitResult, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || !arena.has(i, 308_601, now) {
        return Ok(Vec::new());
    }
    let actor = &arena.actors[i];
    let amount = actor.max_hp.sub(&actor.hp, &CTX)?.mul(&dec(".03"), &CTX)?;
    let mut packets = arena.restore_hp(i, &amount, now)?;
    for slot in [1, 10] {
        let end = arena.actors[i].cooldown(slot).unwrap_or(0);
        let left = (end - now).max(0);
        arena.actors[i].set_cooldown(slot, now + round_float(left as f64 * 0.9));
        packets.push(cooldown_packet(arena, i, slot)?);
    }
    packets.extend(arena.buff(i, 308_631, now, None, None, None)?);
    packets.extend(arena.buff(i, 308_641, now, None, None, None)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<HulkEvent>() else {
        return Err(ArenaError::Failure(format!("not a Hulk event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    match *event {
        HulkEvent::Regen { generation } => {
            let actor = &arena.actors[i];
            if !actor.alive() || actor.generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(HulkEvent::Regen { generation })));
            let amount = arena.actors[i].max_hp.mul(&dec(".06"), &CTX)?;
            arena.restore_hp(i, &amount, now)
        }
        HulkEvent::RageHeal { generation, version } => {
            let actor = &arena.actors[i];
            if !actor.alive() || actor.generation != generation || actor.buff_versions.get(&308_601) != Some(&version) {
                return Ok(Vec::new());
            }
            let amount = actor.max_hp.mul(&dec(".03"), &CTX)?;
            arena.restore_hp(i, &amount, now)
        }
        HulkEvent::Jump { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            {
                let state = state_mut(arena, i)?;
                state.ready = None;
                state.jump = Some(cast.clone());
            }
            let start = arena.position_at(i, now);
            let dest = arena.move_destination(i, start, cast.dest)?;
            let speed = round_float(dist(start, dest) * 2.0).max(1);
            let duration = arena.set_motion(i, start, dest, speed, now, 4)?;
            arena.actors[i].forced_until = now + duration;
            arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(HulkEvent::Land { token })));
            let end = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(308_501, start, end, 0, id, 0)?],
                moves: vec![protocol::move_event(end, pack_i16(speed)?, 4, id)?],
                ..Default::default()
            })?];
            packets.extend(arena.buff(i, 308_502, now, None, Some(duration), None)?);
            Ok(packets)
        }
        HulkEvent::Land { token } => {
            let Some(cast) = state(arena, i)?.jump.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            state_mut(arena, i)?.jump = None;
            let actor = &mut arena.actors[i];
            actor.position = pos;
            actor.motion = None;
            actor.forced_until = now;
            let mut packets = arena.remove_object(cast.warning, false)?;
            let (ident, packet) = arena.add_object(i, 308_522, pos)?;
            packets.push(packet);
            arena.queue_actor(id, now + 416, ActorEvent::ObjectExpire(ident));
            let raw = cast.power.mul(&dec("1.55"), &CTX)?;
            for target in 0..arena.actors.len() {
                let victim = &arena.actors[target];
                if victim.alive() && victim.camp != camp && dist(pos, arena.position_at(target, now)) <= 168.0 {
                    let victim_id = victim.id;
                    packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                    packets.extend(arena.buff(i, 308_512, now, Some(victim_id), None, None)?);
                }
            }
            packets.extend(arena.remove_buff(i, 308_502, now)?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 1) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let (id, camp, generation) = (arena.actors[i].id, arena.actors[i].camp, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 10000,
        2 => 25000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 1 {
        let distance = dist(start, dest);
        let fraction = 408.0 / distance;
        let dest = arena.move_destination(i, start, point_at(start, dest, if fraction < 1.0 { fraction } else { 1.0 }))?;
        let (ident, packet) = arena.add_object(i, 308_521, dest)?;
        let (body, handoff) = arena.prepare_displacement(i, now)?;
        let body = if handoff.is_empty() { start } else { body };
        arena.actors[i].position = body;
        arena.actors[i].motion = None;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Leap {
                token: state.serial,
                dest,
                power,
                generation,
                warning: ident,
            });
            state.serial
        };
        arena.queue_actor(id, now + 100, ActorEvent::Kit(Box::new(HulkEvent::Jump { token })));
        packets.push(packet);
        packets.push(skill_packet(308_501, start, dest, 0, id, 1)?);
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(handoff);
        return Ok(packets);
    }
    packets.push(skill_packet(skill, start, start, id, id, 0)?);
    if slot == 2 {
        let version = arena.actors[i].buff_versions.get(&308_601).copied().unwrap_or(0) + 1;
        // Natural expiry must not swallow the eighth approved heal.
        for offset in (1000..=8000).step_by(1000) {
            arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(HulkEvent::RageHeal { generation, version })));
        }
        for template in [308_601, 308_602, 308_603, 308_604] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
    } else {
        let raw = power.mul(&dec("1.63"), &CTX)?;
        for target in 0..arena.actors.len() {
            let victim = &arena.actors[target];
            if victim.alive() && victim.camp != camp && dist(start, arena.position_at(target, now)) <= 192.0 {
                let victim_id = victim.id;
                packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                packets.extend(arena.buff(i, 308_402, now, Some(victim_id), None, None)?);
                packets.extend(arena.buff(i, 308_403, now, Some(victim_id), None, None)?);
            }
        }
    }
    Ok(packets)
}
