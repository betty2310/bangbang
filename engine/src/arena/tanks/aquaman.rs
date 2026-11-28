//! The skills of Aquaman (`server/aquaman_actions.py`): a third-shot current, a leap
//! with a whirlpool, a charged shield burst and a three-phase R.

use crate::combat_math::{quantize, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{scene, Stat};
use super::super::{dec, round_decimal, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{decimal_of, key_hits, move_packet, skill_packet};
use super::common::{aimed, enemies, in_cone, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Aquaman.
pub(crate) const TANK: i64 = 10_000_110;

const CHARGE: [i64; 5] = [385_311, 385_312, 385_313, 385_314, 385_316];

/// `ready`: the charged Space.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub begin: Ms,
    pub power: Decimal,
    pub dest: Point,
    pub generation: u32,
}

/// `dash`: the leap of the E.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub generation: u32,
    pub power: Decimal,
    pub end: Ms,
    pub begin: Ms,
}

/// `r_window`: the window of the next phase of the R.
#[derive(Clone, Debug)]
pub(crate) struct Window {
    pub token: u32,
    pub phase: i64,
    pub end: Ms,
}

/// The state of an Aquaman (`AquamanActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Aquaman {
    pub shots: i64,
    pub ready: Option<Ready>,
    pub dash: Option<Dash>,
    pub r_window: Option<Window>,
    pub serial: u32,
}
tank_state!(Aquaman, |state, shift| {
    if let Some(ready) = &mut state.ready {
        shift(&mut ready.begin);
    }
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.end);
        shift(&mut dash.begin);
    }
    if let Some(window) = &mut state.r_window {
        shift(&mut window.end);
    }
});

/// The timed events of an Aquaman.
#[derive(Clone, Debug)]
pub(crate) enum AquamanEvent {
    /// `aqua_energy`.
    Energy { generation: u32 },
    /// `aqua_land`.
    Land { token: u32 },
    /// `aqua_whirl`.
    Whirl { pos: Point, id: u32, power: Decimal, generation: u32 },
    /// `aqua_r_end`.
    REnd { token: u32 },
    /// `aqua_release`.
    Release { token: u32 },
    /// `aqua_decay`.
    Decay { generation: u32, version: u32, amount: Decimal },
}
tank_state!(AquamanEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    blocked,
    speed,
    on_control,
    flag,
    mp: true,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(385_100),
        1 => Some(385_201),
        2 => Some(385_301),
        10 => Some(385_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = 100;
    actor.kit = super::super::Kit::Tank(Box::new(Aquaman::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Aquaman> {
    arena.actors[i].state::<Aquaman>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Aquaman> {
    arena.actors[i].state_mut::<Aquaman>()
}

fn next_serial(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: AquamanEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// `_skill(slot)`.
fn skill(arena: &Arena, i: usize, slot: u8) -> R<i64> {
    let state = state(arena, i)?;
    if slot == 0 && state.shots == 2 {
        return Ok(385_111);
    }
    if slot == 2 && state.ready.is_some() {
        return Ok(385_321);
    }
    if slot == 10 {
        if let Some(window) = &state.r_window {
            return Ok(385_401 + 10 * window.phase);
        }
    }
    slot_skill(slot).ok_or_else(|| ArenaError::Failure(format!("no skill slot {slot}")))
}

fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let Some(end) = arena.actors[i].cooldown(slot) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    Ok(protocol::props(skill(arena, i, slot)? as u32, slot, -1, end as u64, 0))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(slot, True)` after each slot.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if viewer {
        packets.push(changed_packet(arena, i, slot)?);
    }
    Ok(packets)
}

/// The resource after the speed, and the charged Space in the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![skill_packet(385_301, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(100.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    arena.actors[i].ext.mp = 100;
    let state = state_mut(arena, i)?;
    state.shots = 0;
    state.ready = None;
    state.dash = None;
    state.r_window = None;
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    queue(arena, i, now + 3000, AquamanEvent::Energy { generation });
    let mut packets = vec![mp_packet(id, 100)?];
    for slot in [0, 1, 2, 10] {
        packets.push(changed_packet(arena, i, slot)?);
    }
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
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    })
}

/// `_basic_hit(flight, target, now)`.
fn basic_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let opts = DamageOpts::new(target, School::Physical).basic(true);
    let mut packets = arena.damage_with(i, flight.raw.clone(), now, opts)?.0;
    let current = arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation;
    if flight.template == 385_111 {
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 385_112, now, Some(target_id), None, None)?);
        if current {
            let heal = arena.actors[i].max_hp.mul(&dec(".03"), &CTX)?;
            packets.extend(arena.restore_hp(i, &heal, now)?);
        }
    }
    if current {
        packets.extend(resource(arena, i, 5)?);
    }
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    key_hits(&mut flight);
    let pierce = flight.template == 385_111;
    piercing_step(arena, i, flight, now, pierce, 36.0, |arena, flight, target, now| {
        basic_hit(arena, i, flight, target, now)
    })
}

/// `_end_r(now)`.
fn end_r(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.r_window = None;
    let wait = arena.skill_cooldown(i, 8000, 10)?;
    arena.actors[i].set_cooldown(10, now + wait);
    let mut packets = arena.remove_buff(i, 385_402, now)?;
    packets.extend(arena.remove_buff(i, 385_412, now)?);
    packets.push(changed_packet(arena, i, 10)?);
    packets.push(cooldown_packet(arena, i, 10)?);
    Ok(packets)
}

/// `_release(now)`: the charged Space bursts.
fn release(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.ready.take() else {
        return Ok(Vec::new());
    };
    let mut packets = Vec::new();
    for template in CHARGE {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    let part = Decimal::from(now - cast.begin).div(&Decimal::from(3000), &CTX)?;
    let one = Decimal::one();
    let ratio = if part < one { part } else { one };
    let radius = Decimal::from(120).add(&Decimal::from(240).mul(&ratio, &CTX)?, &CTX)?;
    let pos = arena.position_at(i, now);
    let id = arena.actors[i].id;
    packets.push(skill_packet(385_301, pos, pos, 0, id, 0)?);
    let raw = cast
        .power
        .mul(&dec("1.145"), &CTX)?
        .mul(&Decimal::one().add(&ratio, &CTX)?, &CTX)?;
    for target in enemies(arena, i, true)? {
        if matches!(arena.actors[target].info.npc_template, Some(20006 | 20017 | 353201)) {
            continue;
        }
        if decimal_of(dist(pos, arena.position_at(target, now)), false)? > radius {
            continue;
        }
        packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 385_302, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 385_303, now, Some(target_id), None, None)?);
    }
    packets.push(changed_packet(arena, i, 2)?);
    packets.push(cooldown_packet(arena, i, 2)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let alive = arena.actors[i].alive();
    if state(arena, i)?.ready.is_some() && !alive {
        state_mut(arena, i)?.ready = None;
        for template in CHARGE {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.push(changed_packet(arena, i, 2)?);
    }
    if state_mut(arena, i)?.dash.take().is_some() {
        arena.actors[i].forced_until = now;
        // A seal may stop a wall-crossing leap before its safe endpoint.
        let position = arena.stop_position(i, now);
        arena.actors[i].position = position;
        arena.actors[i].motion = None;
        packets.extend(arena.remove_buff(i, 385_202, now)?);
        let id = arena.actors[i].id;
        packets.push(move_packet(position, 0, 5, id)?);
    }
    if !arena.actors[i].alive() && state(arena, i)?.r_window.is_some() {
        packets.extend(end_r(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn on_control(arena: &mut Arena, i: usize, _source: usize, template: i64, now: Ms) -> R<Vec<Out>> {
    let effect = arena.buff_row(template)?.get("nEffectType").unwrap_or("").to_string();
    if matches!(effect.as_str(), "30" | "35" | "66") {
        return arena.interrupt(i, now);
    }
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<AquamanEvent>() else {
        return Err(ArenaError::Failure(format!("not an Aquaman event: {event:?}")));
    };
    match event.clone() {
        AquamanEvent::Energy { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            queue(arena, i, now + 3000, AquamanEvent::Energy { generation });
            resource(arena, i, 5)
        }
        AquamanEvent::Land { token } => land(arena, i, now, token),
        AquamanEvent::Whirl { pos, id, power, .. } => whirl(arena, i, now, pos, id, &power),
        AquamanEvent::REnd { token } => {
            if state(arena, i)?.r_window.as_ref().is_some_and(|window| window.token == token) {
                return end_r(arena, i, now);
            }
            Ok(Vec::new())
        }
        AquamanEvent::Release { token } => {
            if state(arena, i)?.ready.as_ref().is_some_and(|ready| ready.token == token) && arena.actors[i].alive() {
                return release(arena, i, now);
            }
            Ok(Vec::new())
        }
        AquamanEvent::Decay {
            generation,
            version,
            amount,
        } => {
            let actor = &arena.actors[i];
            if actor.generation != generation || !actor.alive() || actor.buff_versions.get(&385_315) != Some(&version) {
                return Ok(Vec::new());
            }
            let Some(position) = actor.shields.iter().position(|shield| shield.id == "385315") else {
                return Ok(Vec::new());
            };
            let rest = actor.shields[position].remaining.sub(&amount, &CTX)?;
            let zero = Decimal::zero();
            let value = quantize(if zero < rest { &rest } else { &zero })?;
            if value.is_zero() {
                let mut packets = arena.remove_buff(i, 385_315, now)?;
                packets.push(arena.shield_packet(i, now)?);
                return Ok(packets);
            }
            arena.actors[i].shields[position].remaining = value;
            Ok(vec![arena.shield_packet(i, now)?])
        }
    }
}

/// `aqua_land`: the leap lands and makes a whirlpool.
fn land(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
        return Ok(Vec::new());
    }
    // A new water wall can shorten the dash after it has started.
    let pos = arena.position_at(i, now);
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    state_mut(arena, i)?.dash = None;
    arena.actors[i].forced_until = now;
    let mut packets = arena.remove_buff(i, 385_202, now)?;
    packets.extend(stopped);
    let id = arena.actors[i].id;
    packets.push(skill_packet(385_211, pos, pos, 0, id, 0)?);
    let raw = cast.power.mul(&dec("1.35"), &CTX)?;
    for target in enemies(arena, i, true)? {
        if dist(pos, arena.position_at(target, now)) <= 168.0 {
            packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        }
    }
    let (ident, packet) = arena.add_object(i, 385_212, pos)?;
    packets.push(packet);
    packets.extend(arena.buff(i, 385_213, now, None, None, None)?);
    let whirl = AquamanEvent::Whirl {
        pos,
        id: ident,
        power: cast.power,
        generation: cast.generation,
    };
    queue(arena, i, now + 1000, whirl);
    Ok(packets)
}

/// `aqua_whirl`: the whirlpool pulls the enemies to its center.
fn whirl(arena: &mut Arena, i: usize, now: Ms, center: Point, ident: u32, power: &Decimal) -> R<Vec<Out>> {
    let mut packets = arena.remove_object(ident, true)?;
    let raw = power.mul(&dec("1.87"), &CTX)?;
    for target in enemies(arena, i, true)? {
        if dist(center, arena.position_at(target, now)) > 168.0 {
            continue;
        }
        packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        if arena.actors[target].alive() && !arena.cc_immune(target, now, false)? && !arena.effect_blocked(target) {
            let origin = arena.position_at(target, now);
            let (body, stopped) = arena.prepare_displacement(target, now)?;
            let from = if stopped.is_empty() { origin } else { body };
            packets.extend(stopped);
            let position = arena.move_destination(target, from, center)?;
            arena.actors[target].position = position;
            arena.actors[target].motion = None;
            let target_id = arena.actors[target].id;
            packets.push(move_packet(position, 0, 5, target_id)?);
        }
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 385_223, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    let charged = state(arena, i)?.ready.as_ref().map(|ready| ready.begin);
    if let Some(begin) = charged {
        if slot == 2 && arena.actors[i].alive() && now - begin >= 750 {
            return release(arena, i, now);
        }
    }
    if slot_skill(slot).is_none()
        || arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| now < end)
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 1 | 10) && start == dest {
        return Ok(Vec::new());
    }
    let follow = if slot == 10 { state(arena, i)?.r_window.clone() } else { None };
    let cost = match slot {
        0 => 0,
        1 => 20,
        2 => 60,
        _ => {
            if follow.is_some() {
                0
            } else {
                30
            }
        }
    };
    if arena.actors[i].ext.mp < cost {
        return Ok(Vec::new());
    }
    let mut packets = resource(arena, i, -cost)?;
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut correction = Vec::new();
    let id = arena.actors[i].id;
    let generation = arena.actors[i].generation;
    if slot == 0 {
        let template = skill(arena, i, 0)?;
        {
            let state = state_mut(arena, i)?;
            state.shots = (state.shots + 1) % 3;
        }
        let interval = arena.fire_interval(i, now)?;
        arena.actors[i].set_cooldown(0, now + interval);
        let current = template == 385_111;
        if current {
            packets.extend(arena.remove_buff(i, 385_121, now)?);
            packets.extend(arena.remove_buff(i, 385_122, now)?);
        }
        let raw = if current { power.mul(&dec("1.5"), &CTX)? } else { power.mul(&Decimal::one(), &CTX)? };
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.through_walls = current;
        packets.extend(arena.shoot_with(i, template, start, dest, now, raw, opts)?);
        if state(arena, i)?.shots == 2 {
            packets.extend(arena.buff(i, 385_121, now, None, Some(-1), None)?);
        }
        packets.push(changed_packet(arena, i, 0)?);
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 1 {
        let wait = arena.skill_cooldown(i, 8000, 1)?;
        arena.actors[i].set_cooldown(1, now + wait);
        let intended = aimed(start, dest, 480.0, true);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        let duration = arena.set_motion(i, body, intended, 960, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.dash = Some(Dash {
            token,
            generation,
            power,
            end: now + duration,
            begin: now,
        });
        packets.extend(arena.buff(i, 385_202, now, None, Some(duration), None)?);
        packets.extend(stopped);
        let moved = arena.actors[i].motion.map_or(intended, |motion| motion.dest);
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(moved, 960, 3, id)?],
            skills: vec![protocol::skill_event(385_201, start, moved, 0, id, 0)?],
            ..Default::default()
        })?);
        queue(arena, i, now + duration, AquamanEvent::Land { token });
    } else if slot == 10 {
        let phase = follow.as_ref().map_or(0, |window| window.phase);
        if follow.is_some() {
            for template in [385_402, 385_412] {
                packets.extend(arena.remove_buff(i, template, now)?);
            }
        }
        packets.push(skill_packet(385_401 + phase * 10, start, dest, 0, id, 0)?);
        let mut hit = false;
        let growth = match phase {
            0 => Decimal::one(),
            1 => dec("1.25"),
            _ => dec("1.5625"),
        };
        let raw = power.mul(&dec("1.01"), &CTX)?.mul(&growth, &CTX)?;
        for target in enemies(arena, i, true)? {
            let pos = arena.position_at(target, now);
            if !in_cone(pos, start, dest, if phase == 2 { 192.0 } else { 168.0 }, 180.0) {
                continue;
            }
            let (result, lost) = arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?;
            packets.extend(result);
            if arena.pk.finished {
                return Ok(packets);
            }
            if lost {
                hit = true;
                let actor = &arena.actors[i];
                let missing = actor.max_hp.sub(&actor.hp, &CTX)?;
                let heal = missing.mul(&dec(if phase == 2 { ".1" } else { ".05" }), &CTX)?;
                packets.extend(arena.restore_hp(i, &heal, now)?);
                packets.extend(resource(arena, i, if phase == 2 { 20 } else { 10 })?);
                for s in [1u8, 2] {
                    let end = arena.actors[i].cooldown(s).unwrap_or(0);
                    let left = Decimal::from(0.max(end - now)).mul(&dec(".9"), &CTX)?;
                    arena.actors[i].set_cooldown(s, now + round_decimal(&left)?);
                    packets.push(cooldown_packet(arena, i, s)?);
                }
            }
            let target_id = arena.actors[target].id;
            if phase == 2 {
                packets.extend(arena.buff(i, 385_423, now, Some(target_id), None, None)?);
            } else if arena.actors[target].alive() && !arena.cc_immune(target, now, false)? {
                let (pos, stopped) = arena.prepare_displacement(target, now)?;
                packets.extend(stopped);
                let end = (pos.0 + dest.0 - start.0, pos.1 + dest.1 - start.1);
                let duration = arena.set_motion(target, pos, aimed(pos, end, 36.0, true), 240, now, 1)?;
                arena.actors[target].forced_until = now + duration;
                let moved = arena.actors[target].motion.map_or(pos, |motion| motion.dest);
                packets.push(move_packet(moved, 240, 1, target_id)?);
            }
        }
        let intended = aimed(start, dest, 36.0, true);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        let duration = arena.set_motion(i, body, intended, 240, now, 3)?;
        packets.extend(stopped);
        arena.actors[i].forced_until = now + duration;
        let moved = arena.actors[i].motion.map_or(intended, |motion| motion.dest);
        packets.push(move_packet(moved, 240, 3, id)?);
        if hit && phase < 2 {
            let token = next_serial(arena, i)?;
            state_mut(arena, i)?.r_window = Some(Window {
                token,
                phase: phase + 1,
                end: now + 3000,
            });
            arena.actors[i].set_cooldown(10, now + 500);
            let template = if phase == 0 { 385_402 } else { 385_412 };
            packets.extend(arena.buff(i, template, now, None, None, None)?);
            packets.extend(arena.buff(i, 385_408, now, None, None, None)?);
            queue(arena, i, now + 3000, AquamanEvent::REnd { token });
            packets.push(changed_packet(arena, i, 10)?);
        } else {
            packets.extend(end_r(arena, i, now)?);
        }
    } else {
        let wait = arena.skill_cooldown(i, 15000, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        correction = stopped;
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.ready = Some(Ready {
            token,
            begin: now,
            power,
            dest: start,
            generation,
        });
        for template in CHARGE {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        let previous = arena.actors[i].buff_versions.get(&385_315).copied();
        let max_hp = arena.actors[i].max_hp.clone();
        packets.extend(arena.add_shield(i, 385_315, max_hp.clone(), now, None, None)?);
        let version = arena.actors[i].buff_versions.get(&385_315).copied();
        if arena.has(i, 385_315, now) && version != previous {
            let amount = max_hp.mul(&dec(".05"), &CTX)?;
            for delay in (250..=5000).step_by(250) {
                let decay = AquamanEvent::Decay {
                    generation,
                    version: version.unwrap_or(0),
                    amount: amount.clone(),
                };
                queue(arena, i, now + delay, decay);
            }
        }
        queue(arena, i, now + 3000, AquamanEvent::Release { token });
        packets.push(skill_packet(385_301, start, start, 0, id, 1)?);
        packets.push(changed_packet(arena, i, 2)?);
        packets.extend(arena.sync_speed(i, now)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(correction);
    Ok(packets)
}

/// The fields of the kit that the bot kit reads.
pub(crate) struct View {
    /// `ready['begin']`.
    pub ready: Option<Ms>,
    pub dash: bool,
    /// `r_window['phase']`.
    pub r_window: Option<i64>,
}

pub(crate) fn view(arena: &Arena, i: usize) -> R<View> {
    let state = state(arena, i)?;
    Ok(View {
        ready: state.ready.as_ref().map(|ready| ready.begin),
        dash: state.dash.is_some(),
        r_window: state.r_window.as_ref().map(|window| window.phase),
    })
}
