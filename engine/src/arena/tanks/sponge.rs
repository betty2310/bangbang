//! The skills of SpongeBob (`server/sponge_actions.py`): placed bubbles and one soap
//! pickup for each damaging cast.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{circle_contact, dist, point_at, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{fire_packet, id_bytes, scene, Stat};
use super::super::{dec, round_float, round_point, ActorEvent, Arena, ArenaError, Flight, FlightKind, Id, Ms, Out, CTX, R};
use super::{ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of SpongeBob.
pub(crate) const TANK: i64 = 10_000_045;

/// A soap on the ground (a value of `soaps`).
#[derive(Clone, Debug)]
pub(crate) struct Soap {
    pub id: u32,
    pub pos: Point,
    pub previous: Ms,
    pub end: Ms,
}

/// The state of a SpongeBob (`SpongeActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Sponge {
    /// `soaps`, in the order of the dictionary.
    pub soaps: Vec<Soap>,
}
tank_state!(Sponge, |state, shift| {
    for soap in &mut state.soaps {
        shift(&mut soap.previous);
        shift(&mut soap.end);
    }
});

/// The timed events of a SpongeBob.
#[derive(Clone, Debug)]
pub(crate) enum SpongeEvent {
    /// `sponge_pickup`: the check of a soap on the ground. The soap is the value of
    /// `soaps` with this ID (Python compares the identity of the dictionary).
    Pickup { soap: u32 },
}
tank_state!(SpongeEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    on_spawn,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(319_100),
        1 => Some(319_201),
        2 => Some(319_301),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Sponge::default()));
    actor.cooldowns = vec![(0, 0), (1, 0), (2, 0)];
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Sponge> {
    arena.actors[i].state::<Sponge>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Sponge> {
    arena.actors[i].state_mut::<Sponge>()
}

/// `self.soaps` of a SpongeBob (for the bot kit).
pub(crate) fn soaps(arena: &Arena, i: usize) -> R<&[Soap]> {
    Ok(&state(arena, i)?.soaps)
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
    arena.buff(i, 319_101, now, None, None, None)
}

/// `_lob(template, start, dest, now, power)`: a thrown projectile to a point.
fn lob(arena: &mut Arena, i: usize, template: i64, start: Point, dest: Point, now: Ms, power: Decimal) -> R<Vec<Out>> {
    let ident = arena.new_id(2);
    let dest = round_point(dest);
    // Soap is a thrown pickup, not a normal/skill projectile.
    let factor = if template != 319_102 && arena.has(i, 10_400_233, now) { 1.15 } else { 1.0 };
    let speed = round_float(dist(start, dest) * factor).max(1);
    let duration = round_float(1000.0 / factor);
    let mut flight = Flight::new(FlightKind::Bullet, ident, start, dest, now, duration, Decimal::zero(), arena.actors[i].generation);
    flight.template = template;
    flight.speed = speed;
    flight.power = power;
    arena.queue_flight(i, now + 20, flight, now);
    Ok(vec![fire_packet(ident, arena.actors[i].id, start, dest, speed, template)?])
}

/// `_passive(now, generation)`: a heal and a soap near the tank.
fn passive(arena: &mut Arena, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || arena.actors[i].generation != generation {
        return Ok(Vec::new());
    }
    let start = arena.position_at(i, now);
    // An open point 72..168 from the owner, inside the enclosure.
    let mut candidates = Vec::new();
    for radius in [72.0, 120.0, 168.0] {
        for index in 0..16 {
            let angle = std::f64::consts::TAU * index as f64 / 16.0;
            let pos = (
                round_float(start.0 + radius * angle.cos()) as f64,
                round_float(start.1 + radius * angle.sin()) as f64,
            );
            if pos == arena.map.clamp_tank_position(pos) && arena.map.wall_contact(pos, pos, 0.0, &[], false).is_none() {
                candidates.push(pos);
            }
        }
    }
    if candidates.is_empty() {
        return Err(ArenaError::Failure("No legal soap landing point on the supported map".into()));
    }
    let amount = arena.actors[i].max_hp.mul(&dec(".1"), &CTX)?;
    let mut packets = arena.restore_hp(i, &amount, now)?;
    let dest = *arena.rng.choice(&candidates)?;
    packets.extend(lob(arena, i, 319_102, start, dest, now, Decimal::zero())?);
    Ok(packets)
}

/// `_area(center, radius, raw, buff, now, generation)`.
#[allow(clippy::too_many_arguments)]
fn area(arena: &mut Arena, i: usize, center: Point, radius: f64, raw: &Decimal, buff: i64, now: Ms, generation: u32) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let mut lost = false;
    let camp = arena.actors[i].camp;
    let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for id in targets {
        let Some(target) = arena.find(id) else { continue };
        if !arena.actors[target].alive()
            || arena.actors[target].camp == camp
            || dist(center, arena.position_at(target, now)) > radius
        {
            continue;
        }
        let (hit, damage) = arena.damage(i, raw, now, target, School::Energy, false, None)?;
        packets.extend(hit);
        packets.extend(arena.buff(i, buff, now, Some(id), None, None)?);
        lost |= damage;
    }
    if lost {
        packets.extend(passive(arena, i, now, generation)?);
    }
    Ok(packets)
}

fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 319_100 {
        return arena.base_flight(i, flight, now);
    }
    // E and passive soap are point-targeted lobs, not contact detonations.
    if flight.template == 319_201 {
        let duration = (flight.finish - flight.begin) as f64;
        let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / duration);
        let fraction = (now - flight.begin) as f64 / duration;
        let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        let camp = arena.actors[i].camp;
        for target in 0..arena.actors.len() {
            if arena.actors[target].alive()
                && arena.actors[target].camp != camp
                && arena.projectile_blocked(i, target, now)?
                && arena.actor_contact(start, end, target, flight.previous, now, 36.0).is_some()
            {
                return Ok(vec![super::super::actor::expired_bullet(flight.id)?]);
            }
        }
    }
    if now < flight.finish {
        flight.previous = now;
        let due = (now + 20).min(flight.finish);
        arena.queue_flight(i, due, *flight, now);
        return Ok(Vec::new());
    }
    let mut packets = vec![blown(flight.id)?];
    if flight.template == 319_201 {
        let raw = flight.power.mul(&dec("1.7"), &CTX)?;
        packets.extend(area(arena, i, flight.end, 96.0, &raw, 319_211, now, flight.source_generation)?);
        return Ok(packets);
    }
    let (ident, packet) = arena.add_object(i, 319_102, flight.end)?;
    state_mut(arena, i)?.soaps.push(Soap {
        id: ident,
        pos: flight.end,
        previous: now,
        end: now + 8000,
    });
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(SpongeEvent::Pickup { soap: ident })));
    packets.push(packet);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(SpongeEvent::Pickup { soap: ident }) = event.as_any().downcast_ref::<SpongeEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not a SpongeBob event: {event:?}")));
    };
    let Some(soap) = state(arena, i)?.soaps.iter().find(|soap| soap.id == ident).cloned() else {
        return Ok(Vec::new());
    };
    let mut candidates: Vec<(f64, Id)> = Vec::new();
    for actor in 0..arena.actors.len() {
        if arena.actors[actor].alive() && !arena.is_untargetable(actor)? {
            let hit = circle_contact(
                arena.position_at(actor, soap.previous),
                arena.position_at(actor, now),
                soap.pos,
                soap.pos,
                36.0,
            );
            if let Some(hit) = hit {
                candidates.push((hit, arena.actors[actor].id));
            }
        }
    }
    if !candidates.is_empty() || now >= soap.end {
        state_mut(arena, i)?.soaps.retain(|other| other.id != ident);
        let mut packets = arena.remove_object(ident, !candidates.is_empty())?;
        // `min(candidates)`: the first contact, then the lowest ID.
        let first = candidates
            .iter()
            .copied()
            .reduce(|best, item| if item.0 < best.0 || (item.0 == best.0 && item.1 < best.1) { item } else { best });
        if let Some((_, id)) = first {
            let target = arena.must_find(id)?;
            if arena.actors[target].camp == arena.actors[i].camp {
                let amount = arena.actors[target].max_hp.mul(&dec(".1"), &CTX)?;
                packets.extend(arena.restore_hp(target, &amount, now)?);
            } else {
                packets.extend(arena.buff(i, 319_104, now, Some(id), None, None)?);
            }
        }
        return Ok(packets);
    }
    if let Some(stored) = state_mut(arena, i)?.soaps.iter_mut().find(|other| other.id == ident) {
        stored.previous = now;
    }
    let id = arena.actors[i].id;
    let due = (now + 50).min(soap.end);
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(SpongeEvent::Pickup { soap: ident })));
    Ok(Vec::new())
}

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
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let mut dest = dest;
    if slot == 1 && dist(start, dest) > 360.0 {
        dest = round_point(point_at(start, dest, 360.0 / dist(start, dest)));
    }
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        _ => 20000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let mut packets = match slot {
        0 => {
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            opts.power = Some(power.clone());
            arena.shoot_with(i, skill, start, dest, now, power, opts)?
        }
        1 => lob(arena, i, skill, start, dest, now, power)?,
        _ => {
            let id = arena.actors[i].id;
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(319_301, start, start, id, id, 0)?],
                ..Default::default()
            })?];
            let raw = power.mul(&dec("3.8"), &CTX)?;
            let generation = arena.actors[i].generation;
            packets.extend(area(arena, i, start, 288.0, &raw, 319_311, now, generation)?);
            packets
        }
    };
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
