//! The skills of the Mulan tank (Hoa Moc Lan, `server/mulan_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};

use super::super::actor::Stat;
use super::super::bots::observable;
use super::super::{dec, ActorEvent, Arena, ArenaError, Dict, Flight, Id, Ms, Out, CTX, R};
use super::batch05::{decimal_of, displace, end_skill, key_hits, move_packet, skill_packet};
use super::common::{aimed, enemies, in_strip, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Mulan.
pub(crate) const TANK: i64 = 10_000_099;

const MARKS: [i64; 4] = [374_111, 374_112, 374_113, 374_114];
const E_BUFFS: [i64; 5] = [374_204, 374_205, 374_206, 374_207, 374_211];
const CHARGE_BUFFS: [i64; 5] = [374_311, 374_312, 374_313, 374_314, 374_315];

/// `ready`: the charge of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub begin: Ms,
    pub dest: Point,
    pub power: Decimal,
}

/// `dash`: the sweeps of slot 1 or the thrust of slot 10.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub slot: u8,
    pub end: Ms,
    pub previous: Ms,
    pub hits: Vec<(Id, u32)>,
    pub swing_hits: [Vec<(Id, u32)>; 3],
    pub power: Decimal,
    pub generation: u32,
    pub direction: Point,
    pub target: Id,
    pub second: bool,
}

/// A sword field of the R (`fields[id]`).
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub generation: u32,
    pub end: Ms,
    pub next_stack_at: Ms,
}

/// The state of a Mulan (`MulanActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Mulan {
    pub ready: Option<Ready>,
    pub dash: Option<Dash>,
    pub fields: Dict<u32, Field>,
    /// `r_window['end']`: the end of the window of the second R.
    pub r_window: Ms,
    pub serial: u32,
}
tank_state!(Mulan, |state, shift| {
    shift(&mut state.r_window);
    if let Some(ready) = &mut state.ready {
        shift(&mut ready.begin);
    }
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.end);
        shift(&mut dash.previous);
    }
    for field in state.fields.values_mut() {
        shift(&mut field.end);
        shift(&mut field.next_stack_at);
    }
});

/// The timed events of a Mulan.
#[derive(Clone, Debug)]
pub(crate) enum MulanEvent {
    /// `mulan_release`.
    Release { token: u32 },
    /// `mulan_swing`.
    Swing { token: u32, index: usize },
    /// `mulan_dash`.
    Dash { token: u32 },
    /// `mulan_sword_land`: the field with this ID lands.
    SwordLand { field: u32 },
    /// `mulan_field`.
    Field { field: u32 },
}
tank_state!(MulanEvent);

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
    cc_immune,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(374_100),
        1 => Some(374_201),
        2 => Some(374_301),
        10 => Some(374_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Mulan::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Mulan> {
    arena.actors[i].state::<Mulan>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Mulan> {
    arena.actors[i].state_mut::<Mulan>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// The body of `_cooldown(slot)`: the release of the charge and the second R have
/// their own skills, with no cooldown.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let mut skill = skill;
    if slot == 2 && state.ready.is_some() {
        skill = 374_321;
    }
    if slot == 10 && state.r_window > arena.clock() {
        skill = 374_411;
    }
    let end = if skill == 374_321 || skill == 374_411 { 0 } else { end as u64 };
    Ok(crate::protocol::props(skill as u32, slot, -1, end, 0))
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let mut body = cooldown_body(arena, i, slot)?;
    body.extend_from_slice(&arena.actors[i].id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_cooldown(slot, True)`: packet 1579 only for object 1.
fn changed_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    if arena.actors[i].id == 1 {
        return Ok(Out::new(1579, cooldown_body(arena, i, slot)?));
    }
    cooldown_packet(arena, i, slot)
}

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(slot, True)` after
/// the packets of the slots 2 and 10.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if viewer && (slot == 2 || slot == 10) {
        packets.push(changed_packet(arena, i, slot)?);
    }
    Ok(packets)
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    Ok(vec![skill_packet(374_301, arena.position_at(i, now), ready.dest, 0, arena.actors[i].id, 1)?])
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.dash = None;
    state.r_window = 0;
    let mut packets = arena.buff(i, 374_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 374_102, now, None, None, None)?);
    packets.push(changed_packet(arena, i, 2)?);
    packets.push(changed_packet(arena, i, 10)?);
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.dash.is_some() || arena.base_blocked(i, action, now)?)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some()
        || state.dash.is_some()
        || arena.has(i, 374_125, now)
        || arena.has(i, 374_414, now)
        || arena.base_cc_immune(i, now, slow)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    let Ok(state) = state(arena, i) else { return false };
    match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    }
}

/// `_mark(target, now)`: four marks, then a burst.
fn mark(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let mut count = 0;
    for (index, template) in MARKS.iter().enumerate() {
        if arena.has(target, *template, now) && arena.buff_from(target, *template, id) {
            count = count.max(index + 1);
        }
    }
    let mut packets = Vec::new();
    for template in MARKS {
        packets.extend(arena.remove_buff(target, template, now)?);
    }
    let target_id = arena.actors[target].id;
    if count < 4 {
        packets.extend(arena.buff(i, MARKS[count], now, Some(target_id), None, None)?);
        return Ok(packets);
    }
    let raw = arena.actors[target].max_hp.mul(&dec(".08"), &CTX)?;
    packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
    packets.extend(arena.buff(i, 374_122, now, Some(target_id), None, None)?);
    for template in [374_123, 374_124] {
        packets.extend(arena.buff(i, template, now, Some(target_id), Some(2000), None)?);
    }
    packets.extend(arena.buff(i, 374_125, now, None, None, None)?);
    packets.extend(arena.buff(i, 374_126, now, None, None, None)?);
    Ok(packets)
}

/// `_hit(target, raw, generation, now, basic=, school=, periodic=)`.
#[allow(clippy::too_many_arguments)]
fn hit(
    arena: &mut Arena,
    i: usize,
    target: usize,
    raw: Decimal,
    generation: u32,
    now: Ms,
    basic: bool,
    school: School,
    periodic: bool,
) -> R<Vec<Out>> {
    let mut opts = DamageOpts::new(target, school).basic(basic);
    opts.periodic = periodic;
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    if lost && arena.actors[i].alive() && arena.actors[i].generation == generation {
        packets.extend(mark(arena, i, target, now)?);
    }
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    key_hits(&mut flight);
    piercing_step(arena, i, flight, now, false, 36.0, |arena, flight, target, now| {
        hit(arena, i, target, flight.raw.clone(), flight.source_generation, now, true, School::Physical, false)
    })
}

/// `_end_dash(now)`.
fn end_dash(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.dash = None;
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let mut packets = Vec::new();
    for template in E_BUFFS.into_iter().chain([374_431]) {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    Ok(packets)
}

/// `_clear_charge(now)`.
fn clear_charge(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in CHARGE_BUFFS {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.push(changed_packet(arena, i, 2)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.r_window = 0;
    let mut packets = end_dash(arena, i, now)?;
    packets.extend(clear_charge(arena, i, now)?);
    packets.push(changed_packet(arena, i, 10)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let window = state(arena, i)?.r_window;
    if window != 0 && now >= window {
        state_mut(arena, i)?.r_window = 0;
        packets.push(changed_packet(arena, i, 10)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_move_target(target, dest, speed, now)`.
fn move_target(arena: &mut Arena, target: usize, dest: Point, speed: i64, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let (start, mut packets) = displace(arena, target, now)?;
    let duration = arena.set_motion(target, start, dest, speed, now, 1)?;
    arena.actors[target].forced_until = now + duration;
    let to = arena.actors[target].motion.map_or(start, |motion| motion.dest);
    packets.push(move_packet(to, speed, 1, arena.actors[target].id)?);
    Ok(packets)
}

/// `_swing(target, cast, index, now)`: each of the three sweeps hits a target once.
fn swing(arena: &mut Arena, i: usize, cast: &mut Dash, target: usize, index: usize, now: Ms) -> R<Vec<Out>> {
    let key = (arena.actors[target].id, arena.actors[target].generation);
    if cast.swing_hits[index].contains(&key) {
        return Ok(Vec::new());
    }
    cast.swing_hits[index].push(key);
    save_dash(arena, i, cast)?;
    let ratio = [dec("1.27"), dec("1.59"), dec("1.98")][index].clone();
    let raw = cast.power.mul(&ratio, &CTX)?;
    let mut packets = hit(arena, i, target, raw, cast.generation, now, false, School::Physical, false)?;
    if arena.pk.finished {
        return Ok(packets);
    }
    packets.extend(arena.buff(i, 374_213, now, Some(key.0), None, None)?);
    if index == 2 {
        let raw = arena.actors[target].max_hp.mul(&dec(".03"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::True))?.0);
        packets.extend(arena.buff(i, 374_233, now, Some(key.0), None, None)?);
    }
    Ok(packets)
}

/// The changes of a local copy of the dash go back to the state while it is the same cast.
fn save_dash(arena: &mut Arena, i: usize, cast: &Dash) -> R<()> {
    if let Some(dash) = state_mut(arena, i)?.dash.as_mut().filter(|dash| dash.token == cast.token) {
        *dash = cast.clone();
    }
    Ok(())
}

/// `_release(cast, now)`: the charge hits a rectangle that grows with the charge time.
fn release(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let id = arena.actors[i].id;
    // `min(1, max(0, x))` is the int 0 or 1 at the ends.
    let x = (now - cast.begin) as f64 / 3000.0;
    let (fraction, whole) = if x <= 0.0 {
        (0.0, true)
    } else if x >= 1.0 {
        (1.0, true)
    } else {
        (x, false)
    };
    let length = 120.0 + 360.0 * fraction;
    let start = arena.position_at(i, now);
    let dest = cast.dest;
    let factor = Decimal::one().add(&decimal_of(fraction, whole)?, &CTX)?;
    let power = cast.power.mul(&dec("2.23"), &CTX)?.mul(&factor, &CTX)?;
    let mut packets = clear_charge(arena, i, now)?;
    packets.push(end_skill(id, 374_301));
    packets.push(skill_packet(374_301, start, dest, 0, id, 0)?);
    let generation = arena.actors[i].generation;
    for target in enemies(arena, i, true)? {
        if !in_strip(arena.position_at(target, now), start, dest, length, 300.0) {
            continue;
        }
        packets.extend(hit(arena, i, target, power.clone(), generation, now, false, School::Physical, false)?);
        if arena.pk.finished {
            return Ok(packets);
        }
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 374_213, now, Some(target_id), None, None)?);
        let origin = arena.position_at(target, now);
        let (dx, dy) = (dest.0 - start.0, dest.1 - start.1);
        let to = aimed(origin, (origin.0 + dx, origin.1 + dy), 120.0, true);
        packets.extend(move_target(arena, target, to, 360, now)?);
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<MulanEvent>() else {
        return Err(ArenaError::Failure(format!("not a Mulan event: {event:?}")));
    };
    match *event {
        MulanEvent::Release { token } => release(arena, i, token, now),
        MulanEvent::Swing { token, index } => swing_event(arena, i, now, token, index),
        MulanEvent::Dash { token } => dash_step(arena, i, now, token),
        MulanEvent::SwordLand { field } => sword_land(arena, i, now, field),
        MulanEvent::Field { field } => field_tick(arena, i, now, field),
    }
}

/// `mulan_swing`: a later sweep of the E around the tank.
fn swing_event(arena: &mut Arena, i: usize, now: Ms, token: u32, index: usize) -> R<Vec<Out>> {
    let Some(mut cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let mut packets = arena.buff(i, if index == 1 { 374_222 } else { 374_232 }, now, None, None, None)?;
    for target in enemies(arena, i, true)? {
        if dist(arena.position_at(i, now), arena.position_at(target, now)) > 144.0 {
            continue;
        }
        packets.extend(swing(arena, i, &mut cast, target, index, now)?);
        if arena.pk.finished {
            packets.extend(end_dash(arena, i, now)?);
            return Ok(packets);
        }
        let to = match arena.actors[i].motion {
            Some(motion) => motion.dest,
            None => arena.position_at(i, now),
        };
        packets.extend(move_target(arena, target, to, 240, now)?);
    }
    Ok(packets)
}

/// `mulan_dash`: one step of the E or of the R thrust.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let mut packets = Vec::new();
    for target in enemies(arena, i, false)? {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if cast.hits.contains(&key) || arena.actor_contact(start, end, target, cast.previous, now, 36.0).is_none() {
            continue;
        }
        cast.hits.push(key);
        save_dash(arena, i, &cast)?;
        if cast.slot == 1 {
            packets.extend(swing(arena, i, &mut cast, target, 0, now)?);
            if arena.pk.finished {
                packets.extend(end_dash(arena, i, now)?);
                return Ok(packets);
            }
            let to = arena.actors[i].motion.map_or(end, |motion| motion.dest);
            packets.extend(move_target(arena, target, to, 240, now)?);
        } else {
            let raw = cast.power.mul(&dec("1.62"), &CTX)?;
            packets.extend(hit(arena, i, target, raw, cast.generation, now, false, School::Physical, false)?);
            if arena.pk.finished {
                packets.extend(end_dash(arena, i, now)?);
                return Ok(packets);
            }
            let origin = arena.position_at(target, now);
            let (dx, dy) = cast.direction;
            let length = if key.0 == cast.target { 360.0 } else { 180.0 };
            let to = aimed(origin, (origin.0 + dx, origin.1 + dy), length, true);
            packets.extend(move_target(arena, target, to, 600, now)?);
            packets.extend(arena.buff(i, 374_434, now, Some(key.0), None, None)?);
            packets.extend(arena.buff(i, 374_435, now, Some(key.0), None, None)?);
        }
    }
    // The three swings keep their schedule even when travel is clipped.
    let mut done = if cast.slot == 1 {
        now >= cast.end
    } else {
        match arena.actors[i].motion {
            None => true,
            Some(motion) => now >= motion.end || now >= cast.end,
        }
    };
    if done && cast.slot == 10 && !cast.second {
        // Same hit set across the extra 168-unit thrust.
        cast.second = true;
        let (dx, dy) = cast.direction;
        let to = aimed(end, (end.0 + dx, end.1 + dy), 168.0, true);
        let duration = arena.set_motion(i, end, to, 720, now, 3)?;
        cast.end = now + duration;
        arena.actors[i].forced_until = cast.end;
        done = false;
        let to = arena.actors[i].motion.map_or(to, |motion| motion.dest);
        packets.push(move_packet(to, 720, 3, id)?);
    }
    if done {
        packets.extend(end_dash(arena, i, now)?);
    } else {
        cast.previous = now;
        save_dash(arena, i, &cast)?;
        arena.queue_actor(id, (now + 20).min(cast.end), ActorEvent::Kit(Box::new(MulanEvent::Dash { token })));
    }
    Ok(packets)
}

/// `mulan_sword_land`: the sword of the R lands and makes its field.
fn sword_land(arena: &mut Arena, i: usize, now: Ms, ident: u32) -> R<Vec<Out>> {
    let Some(mut field) = state_mut(arena, i)?.fields.remove(&ident) else {
        return Ok(Vec::new());
    };
    let mut packets = arena.remove_object(ident, true)?;
    let (object, packet) = arena.add_object(i, 374_402, field.pos)?;
    field.id = object;
    field.end = now + 4000;
    field.next_stack_at = now + 1000;
    state_mut(arena, i)?.fields.insert(object, field.clone());
    packets.push(packet);
    let mut landed = false;
    let raw = field.power.mul(&dec("1.34"), &CTX)?;
    for target in enemies(arena, i, true)? {
        if dist(field.pos, arena.position_at(target, now)) > 144.0 {
            continue;
        }
        landed = true;
        packets.extend(hit(arena, i, target, raw.clone(), field.generation, now, false, School::Physical, false)?);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 374_404, now, Some(target_id), Some(2000), None)?);
        packets.extend(arena.buff(i, 374_405, now, Some(target_id), None, None)?);
    }
    if landed && arena.actors[i].alive() && arena.actors[i].generation == field.generation {
        state_mut(arena, i)?.r_window = now + 2000;
        packets.extend(arena.buff(i, 374_406, now, None, None, None)?);
        packets.push(changed_packet(arena, i, 10)?);
    }
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 250, ActorEvent::Kit(Box::new(MulanEvent::Field { field: object })));
    Ok(packets)
}

/// `mulan_field`: the field slows the enemies in it and hurts them each second.
fn field_tick(arena: &mut Arena, i: usize, now: Ms, ident: u32) -> R<Vec<Out>> {
    let Some(mut field) = state(arena, i)?.fields.get(&ident).cloned() else {
        return Ok(Vec::new());
    };
    let id = arena.actors[i].id;
    let damage_tick = now >= field.next_stack_at;
    if damage_tick {
        field.next_stack_at += 1000;
        if let Some(stored) = state_mut(arena, i)?.fields.get_mut(&ident) {
            stored.next_stack_at = field.next_stack_at;
        }
    }
    let mut packets = Vec::new();
    let raw = field.power.mul(&dec(".67"), &CTX)?;
    for target in enemies(arena, i, true)? {
        if dist(field.pos, arena.position_at(target, now)) > 144.0 {
            continue;
        }
        if damage_tick {
            packets.extend(hit(arena, i, target, raw.clone(), field.generation, now, false, School::Physical, true)?);
        }
        if now < field.end {
            // Refresh continuity at 250 ms; only damage ticks add a slow tier.
            let count = if arena.has(target, 374_422, now) && arena.buff_from(target, 374_422, id) {
                arena.actors[target].buff_stacks.get(&374_422).copied().unwrap_or(0)
            } else {
                0
            };
            let stacks = 5.min(1.max(count + i64::from(damage_tick)));
            let duration = 550.min(field.end - now);
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 374_422, now, Some(target_id), Some(duration), Some(stacks))?);
        }
    }
    if now >= field.end {
        state_mut(arena, i)?.fields.remove(&ident);
        packets.extend(arena.remove_object(ident, true)?);
    } else {
        let due = (now + 250).min(field.end);
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(MulanEvent::Field { field: ident })));
    }
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot == 2 && arena.actors[i].alive() {
        if let Some(token) = state(arena, i)?.ready.as_ref().map(|ready| ready.token) {
            return release(arena, i, token, now);
        }
    }
    let second = slot == 10 && state(arena, i)?.r_window > now;
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || (!second && arena.actors[i].cooldown(slot).is_some_and(|end| end > now))
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 1 | 2) && start == dest {
        return Ok(Vec::new());
    }
    if slot == 10 && !second && (!arena.map.inside(dest) || dist(start, dest) > 480.0) {
        return Ok(Vec::new());
    }
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let mut dest = dest;
    let mut target = None;
    if second {
        // AI05: user-approved team visibility filter for both human and bot.
        let scouts: Vec<usize> = (0..arena.actors.len())
            .filter(|&a| {
                let actor = &arena.actors[a];
                actor.alive() && actor.camp == camp && !actor.is_npc()
            })
            .collect();
        let mut best: Option<(Decimal, Id, usize)> = None;
        for t in enemies(arena, i, false)? {
            if dist(start, arena.position_at(t, now)) > 600.0
                || !arena.has(t, 374_405, now)
                || !arena.buff_from(t, 374_405, id)
            {
                continue;
            }
            let mut seen = false;
            for &a in &scouts {
                if observable(arena, a, t, now)? {
                    seen = true;
                    break;
                }
            }
            if !seen {
                continue;
            }
            let (hp, tid) = (arena.actors[t].hp.clone(), arena.actors[t].id);
            if best.as_ref().is_none_or(|(bhp, bid, _)| hp < *bhp || (hp == *bhp && tid < *bid)) {
                best = Some((hp, tid, t));
            }
        }
        let Some((_, tid, t)) = best else {
            return Ok(Vec::new());
        };
        target = Some(tid);
        dest = arena.position_at(t, now);
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut packets = Vec::new();
    if !second {
        let interval = arena.fire_interval(i, now)?;
        let wait = match slot {
            0 => interval,
            1 => 8000,
            2 => 20000,
            _ => 6000,
        };
        let wait = arena.skill_cooldown(i, wait, slot)?;
        arena.actors[i].set_cooldown(slot, now + wait);
    }
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, 374_100, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 2 {
        let (body, handoff) = arena.prepare_displacement(i, now)?;
        let body = if handoff.is_empty() { start } else { body };
        arena.actors[i].position = body;
        arena.actors[i].motion = None;
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.ready = Some(Ready {
            token,
            begin: now,
            dest,
            power,
        });
        for template in CHARGE_BUFFS {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(MulanEvent::Release { token })));
        packets.push(changed_packet(arena, i, 2)?);
        packets.push(skill_packet(374_301, start, dest, 0, id, 1)?);
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(handoff);
        return Ok(packets);
    }
    if slot == 10 && !second {
        let (ident, packet) = arena.add_object(i, 374_401, dest)?;
        let generation = arena.actors[i].generation;
        state_mut(arena, i)?.fields.insert(
            ident,
            Field {
                id: ident,
                pos: dest,
                power,
                generation,
                end: 0,
                next_stack_at: 0,
            },
        );
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(MulanEvent::SwordLand { field: ident })));
        return Ok(vec![packet, cooldown_packet(arena, i, 10)?]);
    }
    let direction = (dest.0 - start.0, dest.1 - start.1);
    let speed = if slot == 1 { 240 } else { 720 };
    let end = if slot == 1 { aimed(start, dest, 360.0, true) } else { dest };
    let duration = arena.set_motion(i, start, end, speed, now, 3)?;
    arena.actors[i].forced_until = now + duration;
    let token = next_token(arena, i)?;
    let generation = arena.actors[i].generation;
    let mut dash = Dash {
        token,
        slot,
        end: now + duration,
        previous: now,
        hits: Vec::new(),
        swing_hits: [Vec::new(), Vec::new(), Vec::new()],
        power,
        generation,
        direction,
        target: target.unwrap_or(0),
        second: false,
    };
    if slot == 1 {
        dash.end = now + 1500;
        state_mut(arena, i)?.dash = Some(dash);
        packets.extend(arena.buff(i, 374_203, now, None, None, None)?);
        for template in E_BUFFS {
            packets.extend(arena.buff(i, template, now, None, Some(1500), None)?);
        }
        for index in [1usize, 2] {
            let due = now + 650 * index as i64;
            arena.queue_actor(id, due, ActorEvent::Kit(Box::new(MulanEvent::Swing { token, index })));
        }
    } else {
        state_mut(arena, i)?.dash = Some(dash);
        state_mut(arena, i)?.r_window = 0;
        packets.extend(arena.remove_buff(i, 374_406, now)?);
        packets.push(changed_packet(arena, i, 10)?);
        for template in [374_412, 374_413, 374_414, 374_431] {
            packets.extend(arena.buff(i, template, now, None, Some(2000), None)?);
        }
    }
    arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(MulanEvent::Dash { token })));
    let to = arena.actors[i].motion.map_or(end, |motion| motion.dest);
    packets.push(move_packet(to, speed, 3, id)?);
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// `actor.ready['begin']` and `actor.ready['dest']` (for the bot kit).
pub(crate) fn ready(arena: &Arena, i: usize) -> R<Option<(Ms, Point)>> {
    Ok(state(arena, i)?.ready.as_ref().map(|ready| (ready.begin, ready.dest)))
}

/// `actor.r_window['end']` (for the bot kit).
pub(crate) fn r_window(arena: &Arena, i: usize) -> R<Ms> {
    Ok(state(arena, i)?.r_window)
}
