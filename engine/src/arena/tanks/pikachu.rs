//! The skills of the Pikachu tank (`server/pikachu_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, pack_i16, scene, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Pikachu.
pub(crate) const TANK: i64 = 10_000_047;

/// `MARKS`: the four stages of the mark.
pub(crate) const MARKS: [i64; 4] = [321_121, 321_122, 321_123, 321_124];

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the dash of slot 1 or the shot of slot 10 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// `contact`: the electric dash of slot 1 that hits the enemies on its path.
#[derive(Clone, Debug)]
pub(crate) struct Contact {
    pub token: u32,
    pub power: Decimal,
    pub previous: Ms,
    pub end: Ms,
    pub hits: Vec<(Id, u32)>,
}

/// `discharge`: the aura of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Discharge {
    pub token: u32,
    pub power: Decimal,
    pub end: Ms,
}

/// The state of a Pikachu (`PikachuActions`).
#[derive(Clone, Debug)]
pub(crate) struct Pikachu {
    pub r_count: i64,
    pub r_next_charge: Ms,
    pub ready: Option<Ready>,
    pub contact: Option<Contact>,
    pub discharge: Option<Discharge>,
    pub serial: u32,
}
tank_state!(Pikachu, |state, shift| {
    shift(&mut state.r_next_charge);
    if let Some(contact) = &mut state.contact {
        shift(&mut contact.previous);
        shift(&mut contact.end);
    }
    if let Some(discharge) = &mut state.discharge {
        shift(&mut discharge.end);
    }
});

/// The timed events of a Pikachu.
#[derive(Clone, Debug)]
pub(crate) enum PikachuEvent {
    /// `electric_ready`: the prepared skill starts.
    Ready { token: u32 },
    /// `electric_contact`: a step of the dash.
    Contact { token: u32 },
    /// `electric_discharge`: a tick of the aura.
    Discharge { token: u32 },
}
tank_state!(PikachuEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    on_bullet_hit,
    interrupt,
    update,
    blocked,
    flag,
    resume_actor,
    charge_slots: &[10],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(321_100),
        1 => Some(321_201),
        2 => Some(321_301),
        10 => Some(321_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Pikachu {
        r_count: 2,
        r_next_charge: 0,
        ready: None,
        contact: None,
        discharge: None,
        serial: 0,
    }));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Pikachu> {
    arena.actors[i].state::<Pikachu>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Pikachu> {
    arena.actors[i].state_mut::<Pikachu>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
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

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.r_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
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

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, _now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(ready) = state_mut(arena, i)?.ready.take() {
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(slot_skill(ready.slot).unwrap_or(0) as u32);
        packets.push(Out::new(1583, writer.finish()));
    }
    if !arena.actors[i].alive() {
        let state = state_mut(arena, i)?;
        state.contact = None;
        state.discharge = None;
    }
    Ok(packets)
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

/// `_mark(target, count, now, periodic=)`: the fourth mark explodes.
fn mark(arena: &mut Arena, i: usize, target: usize, count: usize, now: Ms, periodic: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for _ in 0..count {
        if !arena.actors[target].alive() {
            break;
        }
        let stage = MARKS
            .iter()
            .enumerate()
            .filter(|(_, template)| arena.has(target, **template, now))
            .map(|(index, _)| index + 1)
            .max()
            .unwrap_or(0);
        for template in MARKS {
            if arena.has(target, template, now) {
                packets.extend(arena.remove_buff(target, template, now)?);
            }
        }
        let target_id = arena.actors[target].id;
        if stage < 4 {
            packets.extend(arena.buff(i, MARKS[stage], now, Some(target_id), None, None)?);
        } else {
            packets.extend(arena.buff(i, 321_111, now, Some(target_id), None, None)?);
            let raw = arena.actors[target].max_hp.mul(&dec(".1"), &CTX)?;
            let mut opts = DamageOpts::new(target, School::Energy);
            opts.periodic = periodic;
            packets.extend(arena.damage_with(i, raw, now, opts)?.0);
            for template in [321_113, 321_114, 321_115] {
                packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
            }
        }
        packets.extend(arena.buff(i, 321_102, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.source_generation != arena.actors[i].generation || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    if flight.template == 321_100 {
        return mark(arena, i, target, 1, now, false);
    }
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<PikachuEvent>() else {
        return Err(ArenaError::Failure(format!("not a Pikachu event: {event:?}")));
    };
    match *event {
        PikachuEvent::Ready { token } => electric_ready(arena, i, now, token),
        PikachuEvent::Contact { token } => electric_contact(arena, i, now, token),
        PikachuEvent::Discharge { token } => electric_discharge(arena, i, now, token),
    }
}

/// The event `electric_ready`: slot 10 shoots, slot 1 dashes.
fn electric_ready(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != token || !actor.alive() || cast.generation != actor.generation {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let start = arena.position_at(i, now);
    if cast.slot == 10 {
        let raw = cast.power.mul(&dec("1.55"), &CTX)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.power = Some(cast.power);
        return arena.shoot_with(i, 321_401, start, cast.dest, now, raw, opts);
    }
    let distance = dist(start, cast.dest);
    if distance == 0.0 {
        return Ok(Vec::new());
    }
    let end = point_at(start, cast.dest, 360.0 / distance);
    // DASH3 is a timed forced move for both self and remote clients.
    let duration = arena.set_motion(i, start, end, 720, now, 3)?;
    let end = arena.actors[i].motion.map_or(end, |motion| motion.dest);
    arena.actors[i].forced_until = now + duration;
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.contact = Some(Contact {
        token,
        power: cast.power,
        previous: now,
        end: now + 4000,
        hits: Vec::new(),
    });
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 20, ActorEvent::Kit(Box::new(PikachuEvent::Contact { token })));
    let mut packets = vec![scene(Scene {
        moves: vec![protocol::move_event(end, pack_i16(720)?, 3, id)?],
        skills: vec![protocol::skill_event(321_201, start, end, 0, id, 0)?],
        ..Default::default()
    })?];
    for template in [321_202, 321_203, 321_204, 321_205, 321_221] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    Ok(packets)
}

/// The event `electric_contact`: the dash hits each enemy on its path once.
fn electric_contact(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut contact) = state(arena, i)?.contact.clone() else {
        return Ok(Vec::new());
    };
    if contact.token != token || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    if now > contact.end {
        state_mut(arena, i)?.contact = None;
        return Ok(Vec::new());
    }
    let (start, end) = (arena.position_at(i, contact.previous), arena.position_at(i, now));
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    let count = arena.actors.len();
    for target in 0..count {
        let actor = &arena.actors[target];
        let key = (actor.id, actor.generation);
        if !actor.alive() || actor.camp == camp || contact.hits.contains(&key) {
            continue;
        }
        if arena.actor_contact(start, end, target, contact.previous, now, 73.0).is_none() {
            continue;
        }
        contact.hits.push(key);
        if let Some(live) = state_mut(arena, i)?.contact.as_mut().filter(|live| live.token == token) {
            live.hits.push(key);
        }
        let raw = contact.power.mul(&dec("1.85"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Energy))?.0);
        packets.extend(mark(arena, i, target, 2, now, false)?);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 321_213, now, Some(target_id), None, None)?);
    }
    if let Some(live) = state_mut(arena, i)?.contact.as_mut().filter(|live| live.token == token) {
        live.previous = now;
    }
    let id = arena.actors[i].id;
    if now < contact.end {
        let due = (now + 20).min(contact.end);
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(PikachuEvent::Contact { token })));
    } else {
        state_mut(arena, i)?.contact = None;
    }
    Ok(packets)
}

/// The event `electric_discharge`: the aura hits the enemies near the tank.
fn electric_discharge(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.discharge.clone() else {
        return Ok(Vec::new());
    };
    if cast.token != token || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let mut packets = Vec::new();
    let count = arena.actors.len();
    for target in 0..count {
        let actor = &arena.actors[target];
        if actor.alive()
            && actor.camp != arena.actors[i].camp
            && dist(arena.position_at(i, now), arena.position_at(target, now)) <= 240.0
        {
            let raw = cast.power.mul(&dec(".75"), &CTX)?;
            let mut opts = DamageOpts::new(target, School::Energy);
            opts.lifesteal = dec(".3");
            opts.periodic = true;
            packets.extend(arena.damage_with(i, raw, now, opts)?.0);
            packets.extend(mark(arena, i, target, 1, now, true)?);
        }
    }
    if now < cast.end {
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(PikachuEvent::Discharge { token })));
    } else {
        state_mut(arena, i)?.discharge = None;
    }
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

/// `_flight` of the piercing shot of slot 10 (through walls); a hit makes the next
/// charge come one second sooner.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 321_401 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        let key = (actor.id, actor.generation);
        if actor.alive() && actor.camp != camp && !hit_keys(&flight).contains(&key) {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, 36.0 + 48.0) {
                contacts.push((hit, actor.id));
            }
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    for (_, ident) in contacts {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        add_hit(&mut flight, (arena.actors[target].id, arena.actors[target].generation));
        packets.extend(arena.damage_with(i, flight.raw.clone(), now, DamageOpts::new(target, School::Energy))?.0);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 321_402, now, Some(target_id), None, None)?);
        if arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation {
            let next = state(arena, i)?.r_next_charge;
            if next != 0 {
                state_mut(arena, i)?.r_next_charge = now.max(next - 1000);
                packets.extend(arena.update(i, now)?);
                packets.push(cooldown_packet(arena, i, 10)?);
            }
            packets.extend(mark(arena, i, target, 1, now, false)?);
        }
    }
    if now >= finish {
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(packets)
}

/// `PikachuActions.cast(slot, start, dest, target_id, now)`.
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
    if (slot != 2 && (!arena.map.inside(dest) || start == dest)) || (slot == 10 && state(arena, i)?.r_count == 0) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        2 => 25000,
        _ => 1000,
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
        1 | 10 => {
            if slot == 10 {
                let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
                let state = state_mut(arena, i)?;
                state.r_count -= 1;
                if state.r_next_charge == 0 {
                    state.r_next_charge = now + recharge;
                }
            }
            let generation = arena.actors[i].generation;
            let token = next_token(arena, i)?;
            state_mut(arena, i)?.ready = Some(Ready {
                token,
                slot,
                dest,
                power,
                generation,
            });
            arena.queue_actor(id, now + 150, ActorEvent::Kit(Box::new(PikachuEvent::Ready { token })));
            vec![scene(Scene {
                skills: vec![protocol::skill_event(skill as u32, start, dest, 0, id, 1)?],
                ..Default::default()
            })?]
        }
        _ => {
            let token = next_token(arena, i)?;
            state_mut(arena, i)?.discharge = Some(Discharge {
                token,
                power,
                end: now + 5000,
            });
            arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(PikachuEvent::Discharge { token })));
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(321_301, start, start, id, id, 0)?],
                ..Default::default()
            })?];
            for template in [321_301, 321_302, 321_303, 321_304] {
                packets.extend(arena.buff(i, template, now, None, Some(5000), None)?);
            }
            packets
        }
    };
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
