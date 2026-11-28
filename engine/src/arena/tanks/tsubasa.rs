//! The skills of Tsubasa (`server/tsubasa_actions.py`): bounced basic shots, a dash
//! that bounces off a body, a one-shot reflection and a ball that comes back.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{circle_contact, dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, scene, Stat};
use super::super::bots::team_visible;
use super::super::{dec, round_decimal, round_point, ActorEvent, Arena, ArenaError, Dict, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{blown, end_skill, key_hits, move_packet, skill_packet, stop_packet};
use super::common::{aimed, enemies, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Tsubasa.
pub(crate) const TANK: i64 = 10_000_111;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// A cast of slot 1 or 2 (`ready` or `dash`).
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub begin: Ms,
    pub generation: u32,
    pub dest: Point,
    pub power: Decimal,
    pub finish: Ms,
    pub previous: Ms,
    pub bounced: bool,
}

/// A reflection request (`tsubasa_reflect`, an item of `reflections`).
#[derive(Clone, Debug)]
pub(crate) struct Request {
    pub generation: u32,
    pub power: Decimal,
    pub end: Ms,
    pub reflected: bool,
    pub version: u32,
}

/// The shared context of a basic shot and its bounces (`dict(count, visited, generation)`).
#[derive(Clone, Debug)]
pub(crate) struct Chain {
    pub count: i64,
    pub visited: Vec<(Id, u32)>,
    pub generation: u32,
}

/// The state of a Tsubasa (`TsubasaActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Tsubasa {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Cast>,
    pub dash: Option<Cast>,
    pub reflections: Vec<Request>,
    pub reflect_used: u32,
    pub serial: u32,
    /// The contexts of the basic shots by number. Python drops a context with its
    /// shots; this map keeps it for the match.
    pub chains: Dict<u32, Chain>,
}
tank_state!(Tsubasa, |state, shift| {
    shift(&mut state.e_next_charge);
    for cast in [&mut state.ready, &mut state.dash].into_iter().flatten() {
        shift(&mut cast.begin);
        shift(&mut cast.finish);
        shift(&mut cast.previous);
    }
    for request in &mut state.reflections {
        shift(&mut request.end);
    }
});

/// The context of a projectile of a Tsubasa.
#[derive(Clone, Debug)]
pub(crate) enum Context {
    /// A basic shot or a bounce: the number of its chain.
    Chain(u32),
    /// The returning ball of the R: `caught`.
    Ball(bool),
}
tank_state!(Context);

/// The timed events of a Tsubasa.
#[derive(Clone, Debug)]
pub(crate) enum TsubasaEvent {
    /// `tsubasa_reflect`.
    Reflect(Request),
    /// `tsubasa_space`.
    Space { token: u32 },
    /// `tsubasa_dash`.
    Dash { token: u32 },
}
tank_state!(TsubasaEvent, |event, shift| {
    if let TsubasaEvent::Reflect(request) = event {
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
    on_control,
    reflect_projectile,
    flag,
    charge_slots: &[1],
    mp: true,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(386_100),
        1 => Some(386_201),
        2 => Some(386_301),
        10 => Some(386_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = 150;
    actor.kit = super::super::Kit::Tank(Box::new(Tsubasa {
        e_count: 2,
        ..Default::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Tsubasa> {
    arena.actors[i].state::<Tsubasa>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Tsubasa> {
    arena.actors[i].state_mut::<Tsubasa>()
}

fn next_serial(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: TsubasaEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(150.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

/// `_cooldown(slot)`: the E has two charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next_charge) = if slot == 1 { (state.e_count, state.e_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// The resource after the speed; the aim request of each reflection of the viewer and
/// the prepared Space in the presentations.
fn resume_actor(arena: &Arena, i: usize, viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let state = state(arena, i)?;
            let mut packets = Vec::new();
            if i == viewer {
                for _ in &state.reflections {
                    packets.push(Out::new(1590, Vec::new()).private(actor.id));
                }
            }
            if let Some(ready) = &state.ready {
                packets.push(skill_packet(386_301, arena.position_at(i, now), ready.dest, 0, actor.id, 1)?);
            }
            Ok(packets)
        }
        _ => Ok(Vec::new()),
    }
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.dash = None;
    state.reflections.clear();
    state.reflect_used = 0;
    arena.actors[i].ext.mp = 150;
    let id = arena.actors[i].id;
    let mut packets = vec![mp_packet(id, 150)?];
    packets.extend(arena.buff(i, 386_101, now, None, None, None)?);
    Ok(packets)
}

fn busy(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.dash.is_some())
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(busy(arena, i)? || arena.base_blocked(i, action, now)?)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if busy(arena, i)? {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    })
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if state(arena, i)?.ready.is_some() {
        packets.push(end_skill(id, 386_301));
        state_mut(arena, i)?.ready = None;
        packets.extend(arena.remove_buff(i, 386_311, now)?);
        packets.extend(arena.remove_buff(i, 386_312, now)?);
    }
    if state(arena, i)?.dash.is_some() {
        let position = arena.stop_position(i, now);
        let actor = &mut arena.actors[i];
        actor.position = position;
        actor.motion = None;
        actor.forced_until = now;
        state_mut(arena, i)?.dash = None;
        packets.push(move_packet(position, 0, 5, id)?);
        for template in [386_202, 386_221, 386_231] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn on_control(arena: &mut Arena, i: usize, _source: usize, template: i64, now: Ms) -> R<Vec<Out>> {
    let row = arena.buff_row(template)?;
    let effect = row.get("nEffectType").unwrap_or("").to_string();
    let mask = row
        .int_or("fEffectValB", 0)
        .map_err(|_| ArenaError::Failure(format!("int(fEffectValB) of the buff {template}")))?;
    let state = state(arena, i)?;
    let sealed = (state.ready.is_some() && (mask == 0 || mask & 4 != 0)) || (state.dash.is_some() && (mask == 0 || mask & 2 != 0));
    if effect == "30" || (matches!(effect.as_str(), "35" | "66") && sealed) {
        return arena.interrupt(i, now);
    }
    Ok(Vec::new())
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    loop {
        let next = state(arena, i)?.e_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = 2.min(state(arena, i)?.e_count + 1);
        let next = if count < 2 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.e_count = count;
        state.e_next_charge = next;
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?
        .reflections
        .retain(|request| request.end > now && request.generation == generation);
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `reflect_projectile(flight, now)`: the guard of the E reflects one projectile.
fn reflect_projectile(arena: &mut Arena, i: usize, flight: &Flight, now: Ms) -> R<bool> {
    let version = arena.actors[i].buff_versions.get(&386_111).copied().unwrap_or(0);
    if !arena.has(i, 386_111, now) || state(arena, i)?.reflect_used == version {
        return Ok(false);
    }
    state_mut(arena, i)?.reflect_used = version;
    let request = Request {
        generation: arena.actors[i].generation,
        power: flight.attacker_ap.clone().unwrap_or_else(Decimal::zero),
        end: now + 2000,
        reflected: flight.reflected,
        version,
    };
    queue(arena, i, now, TsubasaEvent::Reflect(request));
    Ok(true)
}

/// `_reflect_reply(dest, now)`.
fn reflect_reply(arena: &mut Arena, i: usize, dest: Point, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.reflections.is_empty() {
        return Ok(Vec::new());
    }
    let request = state_mut(arena, i)?.reflections.remove(0);
    let start = arena.position_at(i, now);
    let actor = &arena.actors[i];
    if !actor.alive() || request.generation != actor.generation || request.end < now || start == dest {
        return Ok(Vec::new());
    }
    let mut opts = ShootOpts::new(School::Physical);
    opts.reflected = true;
    opts.through_walls = true;
    arena.shoot_with(i, 386_121, start, dest, now, request.power, opts)
}

/// `handle(message, payload)`: 510 answers a reflection; 514 steers the dash.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    let scene_id = |payload: &[u8]| u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    if message == 510 {
        if payload.len() >= 12 && scene_id(payload) == arena.scene_id {
            let x = f64::from(i16::from_le_bytes([payload[8], payload[9]]));
            let y = f64::from(i16::from_le_bytes([payload[10], payload[11]]));
            let clock = arena.clock();
            return reflect_reply(arena, i, (x, y), clock);
        }
        return Ok(Vec::new());
    }
    if message == 514 && payload.len() >= 8 && state(arena, i)?.dash.is_some() {
        if scene_id(payload) == arena.scene_id {
            let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
            let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
            if let Some(dash) = state_mut(arena, i)?.dash.as_mut() {
                dash.dest = (x, y);
            }
        }
        return Ok(Vec::new());
    }
    arena.base_handle(i, message, payload, now)
}

/// `_push(target, origin, distance, speed, now)`.
fn push(arena: &mut Arena, target: usize, origin: Point, distance: f64, speed: i64, now: Ms) -> R<Vec<Out>> {
    if arena.pk.finished {
        return Ok(Vec::new());
    }
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let current = arena.position_at(target, now);
    let pos = arena.stop_position(target, now);
    let end = aimed(origin, pos, dist(origin, pos) + distance, true);
    let mut packets = Vec::new();
    let target_id = arena.actors[target].id;
    if pos != current {
        arena.actors[target].position = pos;
        arena.actors[target].motion = None;
        packets.extend(arena.interrupt(target, now)?);
        packets.push(stop_packet(arena, target_id, pos)?);
    }
    arena.set_motion(target, pos, end, speed, now, 1)?;
    let motion = arena.actors[target].motion;
    if let Some(motion) = motion {
        arena.actors[target].forced_until = motion.end;
    }
    packets.push(move_packet(motion.map_or(pos, |motion| motion.dest), speed, 1, target_id)?);
    Ok(packets)
}

fn chain_of(flight: &Flight) -> Option<u32> {
    match flight.context.as_ref().and_then(|context| context.as_any().downcast_ref::<Context>()) {
        Some(Context::Chain(token)) => Some(*token),
        _ => None,
    }
}

/// `_hit(flight, target, now)`.
fn hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let chain = chain_of(flight);
    let context_generation = match chain {
        Some(token) => state(arena, i)?.chains.get(&token).map(|chain| chain.generation),
        None => None,
    };
    let current = arena.actors[i].alive() && arena.actors[i].generation == context_generation.unwrap_or(flight.source_generation);
    let mut opts = DamageOpts::new(target, School::Physical).basic(flight.basic);
    opts.reflected = flight.reflected;
    let (mut packets, lost) = arena.damage_with(i, flight.raw.clone(), now, opts)?;
    let template = flight.template;
    if flight.basic {
        if current {
            packets.extend(resource(arena, i, 5)?);
        }
        let Some(token) = chain else { return Ok(packets) };
        let key = (arena.actors[target].id, arena.actors[target].generation);
        let Some(entry) = state_mut(arena, i)?.chains.get_mut(&token) else {
            return Ok(packets);
        };
        entry.visited.push(key);
        let (count, visited) = (entry.count, entry.visited.clone());
        if count < 3 {
            let pos = arena.position_at(target, now);
            let mut best: Option<(f64, Id, usize)> = None;
            for other in enemies(arena, i, false)? {
                let other_key = (arena.actors[other].id, arena.actors[other].generation);
                if visited.contains(&other_key) {
                    continue;
                }
                let distance = dist(pos, arena.position_at(other, now));
                if distance > 300.0 || !team_visible(arena, i, other, now)? {
                    continue;
                }
                if best.is_none_or(|(d, id, _)| distance < d || (distance == d && other_key.0 < id)) {
                    best = Some((distance, other_key.0, other));
                }
            }
            if let Some((_, _, other)) = best {
                if let Some(entry) = state_mut(arena, i)?.chains.get_mut(&token) {
                    entry.count += 1;
                }
                let dest = arena.position_at(other, now);
                let mut opts = ShootOpts::new(School::Physical);
                opts.basic = true;
                opts.speed_multiplier = 1.5;
                opts.target = Some(other);
                opts.context = Some(Box::new(Context::Chain(token)));
                opts.attack_key = flight.attack_key.clone();
                let raw = flight.raw.mul(&dec(".5"), &CTX)?;
                packets.extend(arena.shoot_with(i, 386_110, pos, dest, now, raw, opts)?);
            }
        }
        return Ok(packets);
    }
    if template == 386_121 {
        packets.extend(push(arena, target, flight.start, 72.0, 240, now)?);
        return Ok(packets);
    }
    if template == 386_301 {
        if current {
            packets.extend(resource(arena, i, 25)?);
        }
        packets.extend(push(arena, target, flight.start, 240.0, 720, now)?);
        return Ok(packets);
    }
    if template == 386_401 {
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 386_402, now, Some(target_id), None, None)?);
        packets.extend(push(arena, target, flight.start, 120.0, 480, now)?);
        if current {
            if lost {
                packets.extend(arena.buff(i, 386_403, now, None, None, None)?);
            }
            let pos = arena.position_at(target, now);
            let home = arena.position_at(i, now);
            let mut opts = ShootOpts::new(School::Physical);
            opts.target = Some(i);
            opts.power = flight.attacker_ap.clone();
            opts.through_walls = true;
            opts.context = Some(Box::new(Context::Ball(false)));
            packets.extend(arena.shoot_with(i, 386_411, pos, home, now, Decimal::zero(), opts)?);
        }
    }
    Ok(packets)
}

/// The step of a projectile that follows a point: the 1562 when the point moved.
fn follow(flight: &mut Flight, dest: Point, now: Ms, packets: &mut Vec<Out>) -> R<(Point, Point)> {
    let start = flight.pos;
    let length = dist(start, dest);
    let reach = flight.speed as f64 * (now - flight.previous) as f64 / 1000.0 / if length > 1.0 { length } else { 1.0 };
    let end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
    if dest != flight.end {
        let mut writer = Writer::new();
        writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
        packets.push(Out::new(1562, writer.finish()));
    }
    flight.pos = end;
    flight.end = dest;
    Ok((start, end))
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 386_411 {
        if !arena.actors[i].alive() || arena.actors[i].generation != flight.source_generation {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        let dest = arena.position_at(i, now);
        let mut packets = Vec::new();
        let (start, end) = follow(&mut flight, dest, now, &mut packets)?;
        let before = arena.position_at(i, flight.previous);
        let caught = circle_contact(start, end, before, dest, 48.0).is_some();
        if caught || now >= flight.finish {
            packets.push(expired_bullet(flight.id)?);
            let first = matches!(
                flight.context.as_ref().and_then(|context| context.as_any().downcast_ref::<Context>()),
                Some(Context::Ball(false))
            );
            if caught && first {
                flight.context = Some(Box::new(Context::Ball(true)));
                let end = arena.actors[i].cooldown(10).unwrap_or(0);
                let left = Decimal::from(0.max(end - now)).mul(&dec(".75"), &CTX)?;
                arena.actors[i].set_cooldown(10, now + round_decimal(&left)?);
                let amount = flight.power.mul(&dec("1.5"), &CTX)?;
                packets.extend(arena.add_shield(i, 386_413, amount, now, None, None)?);
                packets.extend(resource(arena, i, 50)?);
                packets.extend(arena.buff(i, 386_111, now, None, None, None)?);
                packets.push(cooldown_packet(arena, i, 10)?);
            }
            return Ok(packets);
        }
        flight.previous = now;
        let due = (now + 20).min(flight.finish);
        arena.queue_flight(i, due, *flight, now);
        return Ok(packets);
    }
    if flight.template == 386_110 {
        // Native bounce follows a selected target; still allow interception.
        let target = flight.target.and_then(|id| arena.find(id));
        let Some(target) = target.filter(|&target| {
            arena.actors[target].alive() && Some(arena.actors[target].generation) == flight.target_generation
        }) else {
            return Ok(vec![expired_bullet(flight.id)?]);
        };
        let dest = arena.position_at(target, now);
        let mut packets = Vec::new();
        let (start, end) = follow(&mut flight, dest, now, &mut packets)?;
        let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
        let visited = chain_of(&flight)
            .and_then(|token| state(arena, i).ok()?.chains.get(&token).map(|chain| chain.visited.clone()))
            .unwrap_or_default();
        let mut best: Option<(f64, Id, usize)> = None;
        for other in enemies(arena, i, false)? {
            let key = (arena.actors[other].id, arena.actors[other].generation);
            if visited.contains(&key) {
                continue;
            }
            let Some(h) = arena.actor_contact(start, end, other, flight.previous, now, TANK_CONTACT_RADIUS) else {
                continue;
            };
            if wall.is_some_and(|wall| h >= wall) {
                continue;
            }
            if best.is_none_or(|(least, id, _)| h < least || (h == least && key.0 < id)) {
                best = Some((h, key.0, other));
            }
        }
        if let Some((_, _, other)) = best {
            let blocked = arena.projectile_blocked(i, other, now)?;
            if !blocked {
                packets.extend(hit(arena, i, &flight, other, now)?);
            }
            packets.push(if blocked { expired_bullet(flight.id)? } else { blown(flight.id)? });
            return Ok(packets);
        }
        if wall.is_some() || now >= flight.finish {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        flight.previous = now;
        let due = (now + 20).min(flight.finish);
        arena.queue_flight(i, due, *flight, now);
        return Ok(packets);
    }
    key_hits(&mut flight);
    let space = flight.template == 386_301;
    piercing_step(arena, i, flight, now, space, if space { 132.0 } else { 36.0 }, |arena, flight, target, now| {
        hit(arena, i, flight, target, now)
    })
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<TsubasaEvent>() else {
        return Err(ArenaError::Failure(format!("not a Tsubasa event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        TsubasaEvent::Reflect(request) => {
            let mut packets = Vec::new();
            if arena.actors[i].buff_versions.get(&386_111) == Some(&request.version) {
                packets.extend(arena.remove_buff(i, 386_111, now)?);
            }
            if request.reflected || !arena.actors[i].alive() || arena.actors[i].generation != request.generation {
                return Ok(packets);
            }
            state_mut(arena, i)?.reflections.push(request);
            if arena.actors[i].human() {
                packets.push(Out::new(1590, Vec::new()).private(id));
                return Ok(packets);
            }
            let dest = match arena.bot_brains.get(&id).and_then(|brain| brain.aim) {
                Some(aim) => aim,
                None => arena.position_at(i, now),
            };
            packets.extend(reflect_reply(arena, i, dest, now)?);
            Ok(packets)
        }
        TsubasaEvent::Space { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let mut packets = arena.remove_buff(i, 386_311, now)?;
            packets.extend(arena.remove_buff(i, 386_312, now)?);
            packets.extend(arena.sync_speed(i, now)?);
            let start = arena.position_at(i, now);
            let mut opts = ShootOpts::new(School::Physical);
            opts.through_walls = true;
            let raw = cast.power.mul(&dec("2.94"), &CTX)?;
            packets.extend(arena.shoot_with(i, 386_301, start, cast.dest, now, raw, opts)?);
            Ok(packets)
        }
        TsubasaEvent::Dash { token } => dash_step(arena, i, now, token),
    }
}

/// `tsubasa_dash`: the dash bounces once off the first body.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
        return Ok(Vec::new());
    }
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    let mut finish = cast.finish;
    if !cast.bounced {
        let mut best: Option<(f64, Id, usize)> = None;
        for other in 0..arena.actors.len() {
            let actor = &arena.actors[other];
            if actor.id == id || !actor.alive() || actor.info.npc_template.is_some() || arena.is_untargetable(other)? {
                continue;
            }
            let Some(h) = arena.actor_contact(start, end, other, cast.previous, now, TANK_CONTACT_RADIUS) else {
                continue;
            };
            let other_id = arena.actors[other].id;
            if best.is_none_or(|(least, ident, _)| h < least || (h == least && other_id < ident)) {
                best = Some((h, other_id, other));
            }
        }
        if let Some((_, target_id, target)) = best {
            if let Some(live) = state_mut(arena, i)?.dash.as_mut() {
                live.bounced = true;
            }
            if arena.actors[target].camp != arena.actors[i].camp {
                packets.extend(arena.buff(i, 386_211, now, Some(target_id), None, None)?);
            }
            packets.extend(arena.remove_buff(i, 386_202, now)?);
            packets.extend(arena.buff(i, 386_231, now, None, None, None)?);
            // A redirected bounce can begin before the body has cleared a wall.
            let bounce = arena.stop_position_at(i, now, end);
            if bounce != end {
                packets.push(stop_packet(arena, id, bounce)?);
            }
            let dest = state(arena, i)?.dash.as_ref().map_or(cast.dest, |dash| dash.dest);
            let duration = arena.set_motion(i, bounce, aimed(bounce, dest, 300.0, true), 720, now, 3)?;
            finish = now + duration;
            if let Some(live) = state_mut(arena, i)?.dash.as_mut() {
                live.finish = finish;
            }
            let moved = arena.actors[i].motion.map_or(bounce, |motion| motion.dest);
            packets.push(move_packet(moved, 720, 3, id)?);
        }
    }
    if now >= finish {
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let actor = &mut arena.actors[i];
        actor.position = if stopped.is_empty() { end } else { body };
        actor.motion = None;
        actor.forced_until = now;
        state_mut(arena, i)?.dash = None;
        packets.extend(stopped);
        for template in [386_202, 386_221, 386_231] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.extend(arena.sync_speed(i, now)?);
        return Ok(packets);
    }
    if let Some(live) = state_mut(arena, i)?.dash.as_mut() {
        live.previous = now;
    }
    queue(arena, i, (now + 20).min(finish), TsubasaEvent::Dash { token });
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| now < end)
        || start == dest
    {
        return Ok(Vec::new());
    }
    let cost = match slot {
        0 => 0,
        1 | 2 => 50,
        _ => 25,
    };
    if arena.actors[i].ext.mp < cost || (slot == 1 && state(arena, i)?.e_count == 0) {
        return Ok(Vec::new());
    }
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 3000,
        2 => 30000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut packets = resource(arena, i, -cost)?;
    packets.push(cooldown_packet(arena, i, slot)?);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    if slot == 0 {
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.chains.insert(
            token,
            Chain {
                count: 0,
                visited: Vec::new(),
                generation,
            },
        );
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.speed_multiplier = 1.5;
        opts.context = Some(Box::new(Context::Chain(token)));
        let raw = power.mul(&dec("1.5"), &CTX)?;
        packets.extend(arena.shoot_with(i, 386_100, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    if slot == 10 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.through_walls = true;
        let raw = power.mul(&dec("1.58"), &CTX)?;
        packets.extend(arena.shoot_with(i, 386_401, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    let token = next_serial(arena, i)?;
    let mut cast = Cast {
        token,
        begin: now,
        generation,
        dest,
        power,
        finish: 0,
        previous: 0,
        bounced: false,
    };
    let mut stopped = Vec::new();
    if slot == 2 {
        let (body, handoff) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if handoff.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        stopped = handoff;
        state_mut(arena, i)?.ready = Some(cast);
        packets.extend(arena.buff(i, 386_311, now, None, Some(500), None)?);
        packets.extend(arena.buff(i, 386_312, now, None, Some(500), None)?);
        packets.push(skill_packet(386_301, start, dest, 0, id, 1)?);
        queue(arena, i, now + 500, TsubasaEvent::Space { token });
    } else {
        state_mut(arena, i)?.e_count -= 1;
        if state(arena, i)?.e_next_charge == 0 {
            let wait = arena.skill_cooldown(i, 6000, NO_SLOT)?;
            state_mut(arena, i)?.e_next_charge = now + wait;
        }
        let intended = aimed(start, dest, 300.0, true);
        let (body, correction) = arena.prepare_displacement(i, now)?;
        let body = if correction.is_empty() { start } else { body };
        let duration = arena.set_motion(i, body, intended, 720, now, 3)?;
        cast.finish = now + duration;
        cast.previous = now;
        arena.actors[i].forced_until = cast.finish;
        state_mut(arena, i)?.dash = Some(cast);
        packets.extend(arena.buff(i, 386_111, now, None, None, None)?);
        packets.extend(arena.buff(i, 386_232, now, None, None, None)?);
        packets.extend(arena.buff(i, 386_202, now, None, None, None)?);
        packets.extend(arena.buff(i, 386_221, now, None, Some(duration + 500), None)?);
        packets.extend(correction);
        let moved = arena.actors[i].motion.map_or(intended, |motion| motion.dest);
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(moved, 720, 3, id)?],
            skills: vec![protocol::skill_event(386_201, start, dest, 0, id, 0)?],
            ..Default::default()
        })?);
        packets.push(cooldown_packet(arena, i, 1)?);
        queue(arena, i, now + duration.min(20), TsubasaEvent::Dash { token });
    }
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(stopped);
    Ok(packets)
}

/// The fields of the kit that the bot kit reads.
pub(crate) struct View {
    pub ready: bool,
    /// `dash['bounced']`.
    pub dash: Option<bool>,
}

pub(crate) fn view(arena: &Arena, i: usize) -> R<View> {
    let state = state(arena, i)?;
    Ok(View {
        ready: state.ready.is_some(),
        dash: state.dash.as_ref().map(|dash| dash.bounced),
    })
}

/// `actor.dash['dest'] = point` of a bot (`bot_ai08.steer`).
pub(crate) fn steer_dash(arena: &mut Arena, i: usize, point: Point) -> R<()> {
    if let Some(dash) = state_mut(arena, i)?.dash.as_mut() {
        dash.dest = point;
    }
    Ok(())
}
