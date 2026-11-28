//! The skills of the Zoro tank (`server/zoro_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Dict, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::batch05::{end_skill, key_hits, skill_packet};
use super::common::{aimed, enemies, in_strip, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Zoro.
pub(crate) const TANK: i64 = 10_000_077;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the blink of slot 1.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// A mark of Zoro on a target (`marks[target.id]`).
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub generation: u32,
    pub target_generation: u32,
    pub end: Ms,
    pub version: u32,
}

/// A reflection request (`zoro_reflect`, an item of `reflections`).
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub generation: u32,
    pub power: Decimal,
    pub end: Ms,
}

/// The context of a scatter shot: the number of the hit set of its three shots.
#[derive(Clone, Debug)]
pub(crate) struct Scatter(pub u32);
tank_state!(Scatter);

/// The state of a Zoro (`ZoroActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Zoro {
    pub ready: Option<Ready>,
    pub space_count: i64,
    pub space_next_charge: Ms,
    pub scatter_count: i64,
    pub marks: Dict<Id, Mark>,
    pub reflections: Vec<Request>,
    pub serial: u32,
    /// The shared `hits` sets of the scatter shots, by the number of the cast. Python
    /// drops a set with its shots; this map keeps it for the match.
    pub scatter_hits: Dict<u32, Vec<(Id, u32)>>,
}
tank_state!(Zoro, |state, shift| {
    shift(&mut state.space_next_charge);
    for mark in state.marks.values_mut() {
        shift(&mut mark.end);
    }
    for request in &mut state.reflections {
        shift(&mut request.end);
    }
});

/// The timed events of a Zoro.
#[derive(Clone, Debug)]
pub(crate) enum ZoroEvent {
    /// `zoro_reflect`.
    Reflect(Request),
    /// `zoro_blink`.
    Blink { token: u32 },
}
tank_state!(ZoroEvent, |event, shift| {
    if let ZoroEvent::Reflect(request) = event {
        shift(&mut request.end);
    }
});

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
    handle,
    blocked,
    speed,
    on_target_death,
    reflect_projectile,
    flag,
    charge_slots: &[2],
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(351_100),
        1 => Some(351_201),
        2 => Some(351_301),
        10 => Some(351_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Zoro {
        space_count: 3,
        ..Default::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Zoro> {
    arena.actors[i].state::<Zoro>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Zoro> {
    arena.actors[i].state_mut::<Zoro>()
}

fn next_serial(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `_cooldown(slot)`: the Space has three charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next_charge) = if slot == 2 { (state.space_count, state.space_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.reflections.clear();
    arena.buff(i, 351_101, now, None, None, None)
}

/// `_mark(target, now, generation)`.
fn mark(arena: &mut Arena, i: usize, target: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let target_id = arena.actors[target].id;
    for template in [351_111, 351_112, 351_113] {
        packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    }
    let id = arena.actors[i].id;
    if arena.has(target, 351_112, now) && arena.buff_from(target, 351_112, id) {
        let target_generation = arena.actors[target].generation;
        let version = arena.actors[target].buff_versions.get(&351_112).copied().unwrap_or(0);
        state_mut(arena, i)?.marks.insert(
            target_id,
            Mark {
                generation,
                target_generation,
                end: now + 3000,
                version,
            },
        );
    }
    Ok(packets)
}

/// `on_target_death(target, now)`: a marked kill resets the E.
fn on_target_death(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    let Some(mark) = state_mut(arena, i)?.marks.remove(&target_id) else {
        return Ok(Vec::new());
    };
    let (actor, victim) = (&arena.actors[i], &arena.actors[target]);
    if !(mark.end > now
        && mark.generation == actor.generation
        && actor.alive()
        && mark.target_generation == victim.generation
        && victim.buff_versions.get(&351_112) == Some(&mark.version)
        && victim.buff_sources.get(&351_112) == Some(&actor.id))
    {
        return Ok(Vec::new());
    }
    arena.actors[i].set_cooldown(1, now);
    let pos = arena.position_at(i, now);
    Ok(vec![
        cooldown_packet(arena, i, 1)?,
        skill_packet(351_121, pos, pos, 0, arena.actors[i].id, 0)?,
    ])
}

/// `_basic_hit(flight, target, now)`.
fn basic_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    let id = arena.actors[i].id;
    let mark = state(arena, i)?.marks.get(&target_id).cloned();
    let marked = mark.as_ref().is_some_and(|mark| {
        mark.end > now
            && mark.target_generation == arena.actors[target].generation
            && arena.has(target, 351_112, now)
            && arena.buff_from(target, 351_112, id)
    });
    let opts = DamageOpts::new(target, School::Physical).basic(true);
    let mut packets = arena.damage_with(i, flight.raw.clone(), now, opts)?.0;
    let Some(mark) = mark else { return Ok(packets) };
    let actor = &arena.actors[i];
    if marked && actor.alive() && actor.generation == flight.source_generation && flight.source_generation == mark.generation {
        packets.extend(self::mark(arena, i, target, now, mark.generation)?);
        let ap = flight.attacker_ap.clone().unwrap_or_else(Decimal::zero);
        packets.extend(arena.restore_hp(i, &ap.mul(&dec(".25"), &CTX)?, now)?);
        for slot in [1, 10] {
            let end = arena.actors[i].cooldown(slot).unwrap_or(0);
            arena.actors[i].set_cooldown(slot, now.max(end - 500));
            packets.push(cooldown_packet(arena, i, slot)?);
        }
        let next_charge = state(arena, i)?.space_next_charge;
        if next_charge != 0 {
            state_mut(arena, i)?.space_next_charge = now.max(next_charge - 500);
            packets.push(cooldown_packet(arena, i, 2)?);
        }
    }
    Ok(packets)
}

/// `_skill_hit(flight, target, now)`.
fn skill_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let victim = &arena.actors[target];
    let missing = victim.max_hp.sub(&victim.hp, &CTX)?;
    // Attach before damage so a lethal skill hit can award this same life.
    let mut packets = mark(arena, i, target, now, flight.source_generation)?;
    let mut opts = DamageOpts::new(target, School::Physical);
    opts.reflected = flight.reflected;
    packets.extend(arena.damage_with(i, flight.raw.clone(), now, opts)?.0);
    if flight.template == 351_301 {
        let raw = missing.mul(&dec(".05"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::True))?.0);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 351_303, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `_flight(flight, now)`: the basic shots stop at the first enemy; the skill shots pierce.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let shared = flight
        .context
        .as_ref()
        .and_then(|context| context.as_any().downcast_ref::<Scatter>())
        .map(|scatter| scatter.0);
    if let Some(set) = shared {
        let keys = state(arena, i)?.scatter_hits.get(&set).cloned().unwrap_or_default();
        flight.hits = HitSet::Keys(keys);
    } else {
        key_hits(&mut flight);
    }
    if flight.template == 351_100 {
        return piercing_step(arena, i, flight, now, false, 36.0, |arena, flight, target, now| {
            if let Some(set) = shared {
                let key = (arena.actors[target].id, arena.actors[target].generation);
                if let Some(keys) = state_mut(arena, i)?.scatter_hits.get_mut(&set) {
                    keys.push(key);
                }
            }
            basic_hit(arena, i, flight, target, now)
        });
    }
    piercing_step(arena, i, flight, now, true, 36.0, |arena, flight, target, now| {
        skill_hit(arena, i, flight, target, now)
    })
}

/// `reflect_projectile(flight, now)`: the guard of the R sends a shot back.
fn reflect_projectile(arena: &mut Arena, i: usize, flight: &Flight, now: Ms) -> R<bool> {
    if flight.reflected {
        return Ok(false);
    }
    let request = Request {
        generation: arena.actors[i].generation,
        power: arena.combat_stat(i, Stat::Attack, now)?,
        end: now + 2000,
    };
    let id = arena.actors[i].id;
    arena.queue_actor(id, now, ActorEvent::Kit(Box::new(ZoroEvent::Reflect(request))));
    Ok(false)
}

/// `_reflect_reply(dest, now)`.
fn reflect_reply(arena: &mut Arena, i: usize, dest: Point, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.reflections.is_empty() {
        return Ok(Vec::new());
    }
    let request = state_mut(arena, i)?.reflections.remove(0);
    let start = arena.position_at(i, now);
    let actor = &arena.actors[i];
    if !actor.alive() || actor.generation != request.generation || request.end < now || start == dest {
        return Ok(Vec::new());
    }
    let mut opts = ShootOpts::new(School::Physical);
    opts.reflected = true;
    opts.through_walls = true;
    let raw = request.power.mul(&dec("1.5"), &CTX)?;
    arena.shoot_with(i, 351_411, start, dest, now, raw, opts)
}

/// `handle(message, payload)`: 510 answers a reflection request (never a basic attack).
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    if message != 510 {
        return arena.base_handle(i, message, payload, now);
    }
    if payload.len() >= 12 && u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) == arena.scene_id {
        let x = f64::from(i16::from_le_bytes([payload[8], payload[9]]));
        let y = f64::from(i16::from_le_bytes([payload[10], payload[11]]));
        let clock = arena.clock();
        return reflect_reply(arena, i, (x, y), clock);
    }
    Ok(Vec::new())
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

/// The presentations of `resume_packets`: an aim request for each reflection of the
/// viewer, and the prepared blink.
fn resume_actor(arena: &Arena, i: usize, viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let state = state(arena, i)?;
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    if i == viewer {
        for _ in &state.reflections {
            packets.push(Out::new(1590, Vec::new()).private(id));
        }
    }
    if let Some(ready) = &state.ready {
        packets.push(skill_packet(351_201, arena.position_at(i, now), ready.dest, 0, id, 1)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state_mut(arena, i)?.ready.take().is_some() {
        packets.push(end_skill(arena.actors[i].id, 351_201));
    }
    for template in [351_401, 351_402] {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    loop {
        let next_charge = state(arena, i)?.space_next_charge;
        if next_charge == 0 || next_charge > now {
            break;
        }
        let recharge = arena.skill_cooldown(i, 10000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        state.space_count = 3.min(state.space_count + 1);
        state.space_next_charge = if state.space_count < 3 { next_charge + recharge } else { 0 };
        packets.push(cooldown_packet(arena, i, 2)?);
    }
    let ready = state(arena, i)?.ready.is_some();
    if (ready && arena.skill_sealed(i, 1, now)?) || (arena.has(i, 351_401, now) && arena.skill_sealed(i, 10, now)?) {
        packets.extend(arena.interrupt(i, now)?);
    }
    let state = state_mut(arena, i)?;
    let kept: Vec<(Id, Mark)> = state.marks.iter().filter(|(_, mark)| mark.end > now).map(|(k, v)| (*k, v.clone())).collect();
    state.marks.clear();
    for (key, mark) in kept {
        state.marks.insert(key, mark);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ZoroEvent>() else {
        return Err(ArenaError::Failure(format!("not a Zoro event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        ZoroEvent::Reflect(request) => {
            if !arena.actors[i].alive() || arena.actors[i].generation != request.generation {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.reflections.push(request);
            if arena.actors[i].human() {
                return Ok(vec![Out::new(1590, Vec::new()).private(id)]);
            }
            // Bot mouse direction was chosen from delayed observations, not self.enemy.
            let dest = match arena.bot_brains.get(&id).and_then(|brain| brain.aim) {
                Some(aim) => aim,
                None => arena.position_at(i, now),
            };
            reflect_reply(arena, i, dest, now)
        }
        ZoroEvent::Blink { token } => blink(arena, i, now, token),
    }
}

/// `zoro_blink`: the blink of the E lands and cuts the enemies on its line.
fn blink(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let id = arena.actors[i].id;
    let position = arena.blink_destination(i, cast.start, cast.dest);
    arena.actors[i].position = position;
    arena.actors[i].motion = None;
    let mut packets = vec![scene(Scene {
        moves: vec![protocol::move_event(position, 0, 5, id)?],
        skills: vec![protocol::skill_event(351_201, cast.start, position, 0, id, 0)?],
        ..Default::default()
    })?];
    let length = dist(cast.start, position);
    let length = if 432.0 < length { 432.0 } else { length };
    let raw = cast.power.mul(&dec("2.07"), &CTX)?;
    for target in enemies(arena, i, true)? {
        if !in_strip(arena.position_at(target, now), cast.start, position, length, 96.0) {
            continue;
        }
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 351_202, now, Some(target_id), None, None)?);
        packets.extend(mark(arena, i, target, now, cast.generation)?);
        packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
    }
    state_mut(arena, i)?.scatter_count = 3;
    for template in [351_204, 351_205, 351_206] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if (slot != 10 && (start == dest || !arena.map.inside(dest))) || (slot == 2 && state(arena, i)?.space_count == 0) {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 10000,
        2 => 1500,
        _ => 10000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 2 {
        let recharge = arena.skill_cooldown(i, 10000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        state.space_count -= 1;
        if state.space_next_charge == 0 {
            state.space_next_charge = now + recharge;
        }
    }
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 0 {
        let scatter = arena.has(i, 351_204, now) && state(arena, i)?.scatter_count > 0;
        if scatter {
            let state = state_mut(arena, i)?;
            state.scatter_count -= 1;
            if state.scatter_count == 0 {
                packets.extend(arena.remove_buff(i, 351_204, now)?);
            }
        }
        let angle = (dest.1 - start.1).atan2(dest.0 - start.0);
        let set = if scatter {
            let set = next_serial(arena, i)?;
            state_mut(arena, i)?.scatter_hits.insert(set, Vec::new());
            Some(set)
        } else {
            None
        };
        let offsets: &[f64] = if scatter { &[-15.0, 0.0, 15.0] } else { &[0.0] };
        for offset in offsets {
            let direction = angle + offset.to_radians();
            let aim = (
                round_float(start.0 + 336.0 * direction.cos()) as f64,
                round_float(start.1 + 336.0 * direction.sin()) as f64,
            );
            let mut opts = ShootOpts::new(School::Physical);
            opts.basic = true;
            if let Some(set) = set {
                opts.shared_hits = Some(set);
                opts.context = Some(Box::new(Scatter(set)));
            }
            packets.extend(arena.shoot_with(i, 351_100, start, aim, now, power.clone(), opts)?);
        }
        return Ok(packets);
    }
    if slot == 10 {
        packets.extend(arena.buff(i, 351_401, now, None, None, None)?);
        packets.extend(arena.buff(i, 351_402, now, None, None, None)?);
        return Ok(packets);
    }
    if slot == 2 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.through_walls = true;
        let raw = power.mul(&dec("3.22"), &CTX)?;
        packets.extend(arena.shoot_with(i, 351_301, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { body };
    arena.actors[i].motion = None;
    let token = next_serial(arena, i)?;
    let aim = aimed(start, dest, 456.0, true);
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?.ready = Some(Ready {
        token,
        start,
        dest: aim,
        power,
        generation,
    });
    arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(ZoroEvent::Blink { token })));
    packets.push(skill_packet(351_201, start, aim, 0, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(stopped);
    Ok(packets)
}

/// `actor.scatter_count` (for the bot kit).
pub(crate) fn scatter_count(arena: &Arena, i: usize) -> R<i64> {
    Ok(state(arena, i)?.scatter_count)
}
