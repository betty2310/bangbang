//! The skills of the Mermaid tank (`server/mermaid_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of the Mermaid.
pub(crate) const TANK: i64 = 10_000_065;

/// `ready`: the wave of slot 2 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The state of a Mermaid (`MermaidActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Mermaid {
    pub ready: Option<Ready>,
    pub serial: u32,
}
tank_state!(Mermaid);

/// The timed events of a Mermaid.
#[derive(Clone, Debug)]
pub(crate) enum MermaidEvent {
    /// `mermaid_geyser`: the geyser of slot 1 bursts.
    Geyser { pos: Point, power: Decimal, object: u32 },
    /// `mermaid_wave`: the prepared wave of slot 2 starts.
    Wave { token: u32 },
}
tank_state!(MermaidEvent);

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
    speed,
    flag,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(340_100),
        1 => Some(340_201),
        2 => Some(340_301),
        10 => Some(340_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Mermaid::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Mermaid> {
    arena.actors[i].state::<Mermaid>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Mermaid> {
    arena.actors[i].state_mut::<Mermaid>()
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

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    arena.buff(i, 340_101, now, None, None, None)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

/// `_speed(now)`: the tank does not move while it prepares the wave.
fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 2, now)? {
        arena.interrupt(i, now)?
    } else {
        Vec::new()
    };
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `interrupt(now)`: the prepared wave stops. The speed is sent again each time.
fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(340_301);
        packets.push(Out::new(1583, writer.finish()));
    }
    packets.extend(arena.sync_speed(i, now)?);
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
        skills: vec![protocol::skill_event(340_301, start, ready.dest, 0, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `_enemies(center, radius, now)`.
fn enemies(arena: &Arena, i: usize, center: Point, radius: f64, now: Ms) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if actor.alive()
            && actor.camp != camp
            && arena.is_area_targetable(j)?
            && dist(center, arena.position_at(j, now)) <= radius
        {
            found.push(j);
        }
    }
    Ok(found)
}

/// `_hit(target, raw, now)`: a skill hit, the mark proc and the new marks.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: &Decimal, now: Ms) -> R<Vec<Out>> {
    let id = arena.actors[i].id;
    let marked = arena.has(target, 340_103, now) && arena.buff_from(target, 340_103, id);
    let (mut packets, lost) = arena.damage(i, raw, now, target, School::Energy, false, None)?;
    if !lost {
        return Ok(packets);
    }
    if marked && arena.actors[target].alive() {
        let raw = arena.actors[target].max_hp.mul(&dec(".1"), &CTX)?;
        packets.extend(arena.damage(i, &raw, now, target, School::True, false, None)?.0);
    }
    let target_id = arena.actors[target].id;
    for buff in [340_102, 340_103, 340_104] {
        packets.extend(arena.buff(i, buff, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `_burst(flight, center, now)`: the projectile of slot 10 bursts.
fn burst(arena: &mut Arena, i: usize, flight: &Flight, center: Point, now: Ms) -> R<Vec<Out>> {
    let targets = enemies(arena, i, center, 120.0, now)?;
    let mut packets = Vec::new();
    for &target in &targets {
        packets.extend(hit(arena, i, target, &flight.raw, now)?);
    }
    // One refund and one shield for each cast.
    if !targets.is_empty() && arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation {
        let end = arena.actors[i].cooldown(10).unwrap_or(0);
        arena.actors[i].set_cooldown(10, now.max(end - 3000));
        let amount = flight.power.mul(&dec("1.5"), &CTX)?;
        packets.extend(arena.add_shield(i, 340_403, amount, now, None, None)?);
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    Ok(packets)
}

fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// `_flight(flight, now)`: the projectiles of slot 10 and of slot 2.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 340_100 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let wave = flight.template == 340_301;
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for j in 0..arena.actors.len() {
        let target = &arena.actors[j];
        if !target.alive() || target.camp == camp || arena.is_untargetable(j)? {
            continue;
        }
        let key = (target.id, target.generation);
        if hit_keys(&flight).contains(&key) {
            continue;
        }
        if let Some(contact) = arena.actor_contact(start, end, j, previous, now, if wave { 156.0 } else { 84.0 }) {
            contacts.push((contact, target.id));
        }
    }
    // `sorted(contacts)`: the first contact, then the lowest ID.
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    for (contact, ident) in contacts {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        if !wave {
            let center = round_point(point_at(start, end, contact));
            let mut packets = burst(arena, i, &flight, center, now)?;
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
        let key = (arena.actors[target].id, arena.actors[target].generation);
        add_hit(&mut flight, key);
        packets.extend(hit(arena, i, target, &flight.raw, now)?);
        packets.extend(arena.buff(i, 340_302, now, Some(ident), None, None)?);
    }
    if now >= finish {
        if !wave {
            let end = flight.end;
            packets.extend(burst(arena, i, &flight, end, now)?);
            packets.push(blown(flight.id)?);
        } else {
            packets.push(expired_bullet(flight.id)?);
        }
        return Ok(packets);
    }
    flight.previous = now;
    let id = arena.actors[i].id;
    arena.queue_actor(id, (now + 20).min(finish), ActorEvent::Flight(flight));
    Ok(packets)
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

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<MermaidEvent>() else {
        return Err(ArenaError::Failure(format!("not a Mermaid event: {event:?}")));
    };
    match event.clone() {
        MermaidEvent::Geyser { pos, power, object } => {
            let mut packets = arena.remove_object(object, false)?;
            let (ident, packet) = arena.add_object(i, 340_202, pos)?;
            packets.push(packet);
            packets.extend(arena.remove_object(ident, true)?);
            // A geyser that is in place bursts after the death of the caster.
            let raw = power.mul(&dec("2.16"), &CTX)?;
            for target in enemies(arena, i, pos, 120.0, now)? {
                packets.extend(hit(arena, i, target, &raw, now)?);
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 340_212, now, Some(target_id), None, None)?);
            }
            Ok(packets)
        }
        MermaidEvent::Wave { token } => {
            let Some(ready) = state(arena, i)?.ready.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if ready.token != token || !actor.alive() || actor.generation != ready.generation {
                return Ok(Vec::new());
            }
            if arena.skill_sealed(i, 2, now)? {
                return arena.interrupt(i, now);
            }
            state_mut(arena, i)?.ready = None;
            let mut packets = arena.sync_speed(i, now)?;
            let raw = ready.power.mul(&dec("4.44"), &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.power = Some(ready.power.clone());
            opts.through_walls = true;
            let start = arena.position_at(i, now);
            packets.extend(arena.shoot_with(i, 340_301, start, ready.dest, now, raw, opts)?);
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
        || !arena.map.inside(dest)
        || start == dest
    {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    // The dictionary of the cooldowns has the fire interval in each case.
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 8000,
        2 => 25000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    let mut packets;
    if slot == 0 || slot == 10 {
        let raw = power.mul(&if slot == 10 { dec("2.05") } else { Decimal::one() }, &CTX)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = slot == 0;
        opts.power = Some(power);
        opts.through_walls = slot == 10;
        packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
    } else if slot == 1 {
        let mut dest = dest;
        let distance = dist(start, dest);
        if distance > 600.0 {
            dest = round_point(point_at(start, dest, 600.0 / distance));
        }
        let (ident, packet) = arena.add_object(i, 340_201, dest)?;
        let event = MermaidEvent::Geyser {
            pos: dest,
            power,
            object: ident,
        };
        arena.queue_actor(id, now + 800, ActorEvent::Kit(Box::new(event)));
        packets = vec![
            packet,
            scene(Scene {
                skills: vec![protocol::skill_event(340_201, start, dest, 0, id, 0)?],
                ..Default::default()
            })?,
        ];
    } else {
        let generation = arena.actors[i].generation;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Ready {
                token: state.serial,
                dest,
                power,
                generation,
            });
            state.serial
        };
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(MermaidEvent::Wave { token })));
        packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(340_301, start, dest, 0, id, 1)?],
            ..Default::default()
        })?];
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(stopped);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
