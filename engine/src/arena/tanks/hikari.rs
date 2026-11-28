//! The skills of Hikari (`server/hikari_actions.py`): wards against projectiles, wind
//! marks and three Space pulses that move with the tank.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Hikari.
pub(crate) const TANK: i64 = 10_000_107;

const NO_SLOT: u8 = u8::MAX;
const TEMPLE_BUFFS: [i64; 4] = [382_301, 382_302, 382_303, 382_304];

/// The Space that the tank prepares (`ready`) and then holds (`temple`): the same cast.
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub generation: u32,
    pub max_hp: Decimal,
}

/// The state of a Hikari (`HikariActions`).
#[derive(Clone, Debug)]
pub(crate) struct Hikari {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Cast>,
    pub temple: Option<Cast>,
    pub serial: u32,
}
tank_state!(Hikari, |state, shift| shift(&mut state.e_next_charge));

/// The timed events of a Hikari.
#[derive(Clone, Debug)]
pub(crate) enum HikariEvent {
    /// `hikari_eye`: the eye of the R opens.
    Eye { pos: Point, power: Decimal },
    /// `hikari_eye_tick`: one tick of the mark of the eye.
    EyeTick { target: Id, target_generation: u32, version: u32 },
    /// `hikari_ready`: the prepared Space starts.
    Ready { token: u32 },
    /// `hikari_pulse`: the pulses 2 and 3 of the Space.
    Pulse { token: u32, index: i64 },
}
tank_state!(HikariEvent);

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
    charge_slots: &[1],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(382_100),
        1 => Some(382_201),
        2 => Some(382_301),
        10 => Some(382_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Hikari {
        e_count: 2,
        e_next_charge: 0,
        ready: None,
        temple: None,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Hikari> {
    arena.actors[i].state::<Hikari>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Hikari> {
    arena.actors[i].state_mut::<Hikari>()
}

/// `actor.temple` (for the bot kit).
pub(crate) fn temple(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.temple.is_some())
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let end = if slot == 2 && state.temple.is_some() { 0 } else { end };
    let (count, next) = if slot == 1 { (state.e_count as i8, state.e_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(382_301, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 382_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 382_102, now, None, None, None)?);
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// `_near(center, radius, now, allied=)`: the living actors of the camp, or the
/// enemies that an area can hit.
fn near(arena: &Arena, i: usize, center: Point, radius: f64, now: Ms, allied: bool) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for a in 0..arena.actors.len() {
        let actor = &arena.actors[a];
        if actor.alive()
            && (actor.camp == camp) == allied
            && (allied || arena.is_area_targetable(a)?)
            && dist(center, arena.position_at(a, now)) <= radius
        {
            found.push(a);
        }
    }
    Ok(found)
}

/// `_inspire(now)`.
fn inspire(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 382_122, now, None, None, None)?;
    packets.extend(arena.buff(i, 382_123, now, None, None, None)?);
    let pos = arena.position_at(i, now);
    for target in near(arena, i, pos, 432.0, now, true)? {
        let id = arena.actors[target].id;
        packets.extend(arena.buff(i, 382_121, now, Some(id), None, None)?);
    }
    Ok(packets)
}

/// `_mark(target, now)`.
fn mark(arena: &mut Arena, i: usize, target: Id, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in [382_111, 382_112, 382_113] {
        packets.extend(arena.buff(i, template, now, Some(target), None, None)?);
    }
    Ok(packets)
}

/// `_impact(target, power, ratio, now)`.
fn impact(arena: &mut Arena, i: usize, target: usize, power: &Decimal, ratio: &Decimal, now: Ms) -> R<Vec<Out>> {
    let missing = arena.actors[target].max_hp.sub(&arena.actors[target].hp, &CTX)?;
    let (mut packets, mut lost) = arena.damage(i, power, now, target, School::Energy, false, None)?;
    if arena.actors[target].alive() && !ratio.is_zero() {
        let raw = missing.mul(ratio, &CTX)?;
        let (more, extra) = arena.damage(i, &raw, now, target, School::True, false, None)?;
        packets.extend(more);
        lost = lost || extra;
    }
    if lost {
        let id = arena.actors[target].id;
        packets.extend(mark(arena, i, id, now)?);
    }
    Ok(packets)
}

/// `_object(template, pos, lifetime, now)`.
fn object(arena: &mut Arena, i: usize, template: i64, pos: Point, lifetime: Ms, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, template, pos)?;
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + lifetime, ActorEvent::ObjectExpire(ident));
    Ok(vec![packet])
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        let wait = arena.skill_cooldown(i, 8000, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(382_301);
        packets.push(Out::new(1583, writer.finish()));
        packets.push(cooldown_packet(arena, i, 2)?);
        packets.extend(arena.remove_buff(i, 382_322, now)?);
    }
    if !arena.actors[i].alive() && state(arena, i)?.temple.is_some() {
        packets.extend(end_temple(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 2, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    loop {
        let next = state(arena, i)?.e_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.e_count + 1).min(2);
        state_mut(arena, i)?.e_count = count;
        let next = if count < 2 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
        state_mut(arena, i)?.e_next_charge = next;
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_end_temple(now)`.
fn end_temple(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state_mut(arena, i)?.temple.take().is_none() {
        return Ok(Vec::new());
    }
    let wait = arena.skill_cooldown(i, 30000, 2)?;
    arena.actors[i].set_cooldown(2, now + wait);
    let mut packets = Vec::new();
    for template in TEMPLE_BUFFS {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.extend(arena.buff(i, 382_331, now, None, None, None)?);
    packets.push(cooldown_packet(arena, i, 2)?);
    Ok(packets)
}

/// `_pull(target, center, now)`.
fn pull(arena: &mut Arena, target: usize, center: Point, now: Ms) -> R<Vec<Out>> {
    let current = arena.position_at(target, now);
    if current == center || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    // A pulse can catch a wall-crossing dash before its legal endpoint.
    let start = arena.stop_position(target, now);
    let distance = dist(start, center);
    let dest = if distance != 0.0 {
        let fraction = 120.0 / distance;
        point_at(start, center, if fraction < 1.0 { fraction } else { 1.0 })
    } else {
        start
    };
    if start != current {
        arena.actors[target].position = start;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    let target_id = arena.actors[target].id;
    if start != current {
        packets.push(protocol::stop_move(arena.scene_id, target_id, start)?.into());
    }
    let duration = arena.set_motion(target, start, dest, 360, now, 1)?;
    arena.actors[target].forced_until = now + duration;
    let end = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(end, 360, 1, target_id)?],
        ..Default::default()
    })?);
    Ok(packets)
}

/// `_pulse(cast, index, now)`.
fn pulse(arena: &mut Arena, i: usize, cast: &Cast, index: i64, now: Ms) -> R<Vec<Out>> {
    let center = arena.position_at(i, now);
    let part = dec(if index == 1 { ".1" } else { ".05" });
    let mut packets = Vec::new();
    for target in near(arena, i, center, 432.0, now, true)? {
        packets.extend(arena.cleanse(target, now)?);
        let id = arena.actors[target].id;
        packets.extend(arena.buff(i, 382_121, now, Some(id), None, None)?);
        let amount = cast.max_hp.mul(&part, &CTX)?;
        packets.extend(arena.restore_hp(target, &amount, now)?);
    }
    for target in near(arena, i, center, 432.0, now, false)? {
        let missing = arena.actors[target].max_hp.sub(&arena.actors[target].hp, &CTX)?;
        let raw = missing.mul(&part, &CTX)?;
        let (more, lost) = arena.damage(i, &raw, now, target, School::True, false, None)?;
        packets.extend(more);
        if arena.pk.finished {
            return Ok(packets);
        }
        let id = arena.actors[target].id;
        if lost {
            packets.extend(mark(arena, i, id, now)?);
        }
        for template in [382_605, 382_606, 382_607, 382_608] {
            packets.extend(arena.buff(i, template, now, Some(id), None, None)?);
        }
        if arena.actors[target].alive() {
            packets.extend(pull(arena, target, center, now)?);
        }
    }
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 382_100 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    // `min(contacts)`: the first contact, then the lowest ID.
    let mut first: Option<(f64, Id)> = None;
    for target in 0..arena.actors.len() {
        if arena.actors[target].alive() && arena.actors[target].camp != camp && !arena.is_untargetable(target)? {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, 72.0) {
                let id = arena.actors[target].id;
                if first.is_none_or(|(least, ident)| hit < least || (hit == least && id < ident)) {
                    first = Some((hit, id));
                }
            }
        }
    }
    if let Some((hit, ident)) = first {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        let center = round_point(point_at(start, end, hit));
        let mut packets = object(arena, i, 382_201, center, 380, now)?;
        let ratio = dec(".05");
        for target in near(arena, i, center, 168.0, now, false)? {
            packets.extend(impact(arena, i, target, &flight.power, &ratio, now)?);
            let id = arena.actors[target].id;
            packets.extend(arena.buff(i, 382_213, now, Some(id), None, None)?);
            packets.extend(arena.buff(i, 382_214, now, Some(id), None, None)?);
        }
        packets.push(scene(Scene {
            blown_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?);
        return Ok(packets);
    }
    if now >= finish {
        return Ok(vec![expired_bullet(flight.id)?]);
    }
    flight.previous = now;
    let due = (now + 20).min(finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<HikariEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not a Hikari event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event {
        HikariEvent::Eye { pos, power } => {
            let mut packets = object(arena, i, 382_402, pos, 550, now)?;
            for target in near(arena, i, pos, 168.0, now, false)? {
                packets.extend(impact(arena, i, target, &power, &Decimal::zero(), now)?);
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 382_412, now, Some(target_id), None, None)?);
                if arena.actors[target].alive() && arena.has(target, 382_412, now) {
                    let event = HikariEvent::EyeTick {
                        target: target_id,
                        target_generation: arena.actors[target].generation,
                        version: arena.actors[target].buff_versions.get(&382_412).copied().unwrap_or(0),
                    };
                    for index in 1..=3 {
                        arena.queue_actor(id, now + 1500 * index, ActorEvent::Kit(Box::new(event.clone())));
                    }
                }
            }
            Ok(packets)
        }
        HikariEvent::EyeTick {
            target,
            target_generation,
            version,
        } => {
            let target = arena.must_find(target)?;
            let victim = &arena.actors[target];
            if !victim.alive()
                || victim.generation != target_generation
                || !arena.has(target, 382_412, now)
                || victim.buff_versions.get(&382_412) != Some(&version)
            {
                return Ok(Vec::new());
            }
            let raw = victim.max_hp.sub(&victim.hp, &CTX)?.mul(&dec(".05"), &CTX)?;
            let mut opts = DamageOpts::new(target, School::True);
            opts.periodic = true;
            let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
            let target_id = arena.actors[target].id;
            if lost {
                packets.extend(mark(arena, i, target_id, now)?);
            }
            packets.extend(arena.buff(i, 382_422, now, Some(target_id), None, None)?);
            Ok(packets)
        }
        HikariEvent::Ready { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            if arena.skill_sealed(i, 2, now)? {
                return arena.interrupt(i, now);
            }
            let state = state_mut(arena, i)?;
            state.ready = None;
            state.temple = Some(cast.clone());
            let mut packets = arena.sync_speed(i, now)?;
            let pos = arena.position_at(i, now);
            packets.push(skill_packet(382_301, pos, pos, id, id, 0)?);
            for template in TEMPLE_BUFFS {
                packets.extend(arena.buff(i, template, now, None, None, None)?);
            }
            packets.extend(pulse(arena, i, &cast, 1, now)?);
            if arena.pk.finished {
                return Ok(packets);
            }
            arena.queue_actor(id, now + 1500, ActorEvent::Kit(Box::new(HikariEvent::Pulse { token, index: 2 })));
            Ok(packets)
        }
        HikariEvent::Pulse { token, index } => {
            let Some(cast) = state(arena, i)?.temple.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            let mut packets = pulse(arena, i, &cast, index, now)?;
            if arena.pk.finished {
                return Ok(packets);
            }
            if index == 3 {
                packets.extend(end_temple(arena, i, now)?);
                return Ok(packets);
            }
            let event = HikariEvent::Pulse { token, index: index + 1 };
            arena.queue_actor(id, now + 1500, ActorEvent::Kit(Box::new(event)));
            Ok(packets)
        }
    }
}

fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
        || (slot == 1 && state(arena, i)?.e_count == 0)
        || (slot == 2 && state(arena, i)?.temple.is_some())
    {
        return Ok(Vec::new());
    }
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 3000,
        2 => 30000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = if slot != 0 { inspire(arena, i, now)? } else { Vec::new() };
    let mut handoff = Vec::new();
    let id = arena.actors[i].id;
    match slot {
        0 | 1 => {
            if slot == 1 {
                state_mut(arena, i)?.e_count -= 1;
                if state(arena, i)?.e_next_charge == 0 {
                    let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
                    state_mut(arena, i)?.e_next_charge = next;
                }
            }
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = slot == 0;
            opts.power = Some(power.clone());
            opts.through_walls = slot == 1;
            packets.extend(arena.shoot_with(i, skill, start, dest, now, power, opts)?);
        }
        10 => {
            let mut dest = dest;
            if dist(start, dest) > 600.0 {
                dest = round_point(point_at(start, dest, 600.0 / dist(start, dest)));
            }
            packets.extend(object(arena, i, 382_401, dest, 750, now)?);
            arena.queue_actor(id, now + 750, ActorEvent::Kit(Box::new(HikariEvent::Eye { pos: dest, power })));
        }
        _ => {
            let (body, stopped) = arena.prepare_displacement(i, now)?;
            let body = if stopped.is_empty() { start } else { body };
            handoff = stopped;
            let token = {
                let state = state_mut(arena, i)?;
                state.serial += 1;
                state.serial
            };
            let (generation, max_hp) = (arena.actors[i].generation, arena.actors[i].max_hp.clone());
            state_mut(arena, i)?.ready = Some(Cast {
                token,
                dest: start,
                generation,
                max_hp,
            });
            arena.actors[i].position = body;
            arena.actors[i].motion = None;
            for target in near(arena, i, start, 432.0, now, false)? {
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 382_321, now, Some(target_id), None, None)?);
            }
            packets.extend(arena.buff(i, 382_322, now, None, None, None)?);
            packets.push(skill_packet(382_301, start, start, id, id, 1)?);
            packets.extend(arena.sync_speed(i, now)?);
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(HikariEvent::Ready { token })));
        }
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(handoff);
    Ok(packets)
}
