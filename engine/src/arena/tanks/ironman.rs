//! The skills of the Iron Man tank (`server/ironman_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, hypot, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{id_bytes, scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Iron Man.
pub(crate) const TANK: i64 = 10_000_001;

/// `CHANNEL_BUFFS`: the silence and the root come before the control immunity.
const CHANNEL_BUFFS: [i64; 6] = [363_301, 363_303, 363_304, 363_302, 363_308, 363_309];

/// A cast that the tank prepares (`ready`), and then the beam that it channels
/// (`channel`, the same dictionary).
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    pub began: Ms,
    pub beam_angle: Option<f64>,
    pub beam_goal: Option<f64>,
    pub beam_aim_at: Option<Ms>,
}

/// The state of an Iron Man (`IronManActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct IronMan {
    pub ready: Option<Cast>,
    pub channel: Option<Cast>,
    pub shield_epoch: i64,
    pub cancel_available: bool,
    pub serial: u32,
}
tank_state!(IronMan, |state, shift| {
    if let Some(cast) = &mut state.channel {
        shift(&mut cast.began);
        if let Some(at) = &mut cast.beam_aim_at {
            shift(at);
        }
    }
});

/// The timed events of an Iron Man.
#[derive(Clone, Debug)]
pub(crate) enum IronManEvent {
    /// `shield_return`: the passive shield comes back.
    ShieldReturn { generation: u32, epoch: i64 },
    /// `prepared`: the prepared skill of slot 1, 2 or 10 starts.
    Prepared { token: u32 },
    /// `area_start`: the area of slot 1 starts.
    AreaStart { old: u32, dest: Point, power: Decimal },
    /// `area_end`: the area of slot 1 ends.
    AreaEnd { ident: u32 },
    /// `area_tick`: one hit of the area of slot 1.
    AreaTick { dest: Point, power: Decimal },
    /// `beam_tick`: one hit of the beam of slot 2.
    BeamTick { token: u32 },
    /// `enable_cancel`: the beam can stop with slot 2.
    EnableCancel { token: u32 },
    /// `channel_end`: the beam ends.
    ChannelEnd { token: u32 },
}
tank_state!(IronManEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    on_bullet_hit,
    interrupt,
    on_death,
    on_spawn,
    handle,
    blocked,
    speed,
    on_shield_break,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(363_100),
        1 => Some(363_201),
        2 => Some(363_301),
        10 => Some(363_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(IronMan::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&IronMan> {
    arena.actors[i].state::<IronMan>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut IronMan> {
    arena.actors[i].state_mut::<IronMan>()
}

/// `_cooldown(slot, changed)`: packet 1579 for object 1 when `changed`, else 1572.
fn cooldown(arena: &Arena, i: usize, slot: u8, changed: bool) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let cancel = slot == 2 && state(arena, i)?.cancel_available;
    let (skill, end) = if cancel { (363_601, 0) } else { (skill, end) };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    if changed && actor.id == 1 {
        return Ok(Out::new(1579, body));
    }
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    cooldown(arena, i, slot, false)
}

/// `resume_packets` sends `_cooldown(slot, True)` first for slots 1 and 2 of the viewer.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && (slot == 1 || slot == 2) {
        packets.push(cooldown(arena, i, slot, true)?);
    }
    packets.push(cooldown(arena, i, slot, false)?);
    Ok(packets)
}

/// The passive shield: 30 % of the maximum HP.
fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.shield_epoch += 1;
    let amount = arena.actors[i].max_hp.mul(&dec(".3"), &CTX)?;
    arena.add_shield(i, 363_102, amount, now, None, None)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(arena.base_blocked(i, action, now)? || state.ready.is_some() || state.channel.is_some())
}

/// `_speed(now)`: the client checks the speed before a move, so the speed is 0 in
/// the channel.
fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.channel.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

/// `on_shield_break(template, now)`: the broken passive shield explodes.
fn on_shield_break(arena: &mut Arena, i: usize, template: i64, now: Ms) -> R<Vec<Out>> {
    if template != 363_102 {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.shield_epoch += 1;
    let mut packets = arena.buff(i, 363_104, now, None, None, None)?;
    if arena.actors[i].alive() {
        packets.extend(arena.buff(i, 363_103, now, None, None, None)?);
        let (id, generation, epoch) = (arena.actors[i].id, arena.actors[i].generation, state(arena, i)?.shield_epoch);
        arena.queue_actor(id, now + 15000, ActorEvent::Kit(Box::new(IronManEvent::ShieldReturn { generation, epoch })));
    }
    let camp = arena.actors[i].camp;
    for target in 0..arena.actors.len() {
        let victim = &arena.actors[target];
        if victim.alive()
            && victim.camp != camp
            && arena.is_area_targetable(target)?
            && dist(arena.position_at(i, now), arena.position_at(target, now)) <= 300.0
        {
            let raw = arena.combat_stat(i, Stat::Attack, now)?.mul(&dec("2.36"), &CTX)?;
            packets.extend(arena.damage(i, &raw, now, target, School::Physical, false, None)?.0);
        }
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if let Some(ready) = state_mut(arena, i)?.ready.take() {
        let mut writer = Writer::new();
        writer.u32(id).u32(slot_skill(ready.slot).unwrap_or(0) as u32);
        packets.push(Out::new(1583, writer.finish()));
    }
    if state(arena, i)?.channel.is_some() {
        let state = state_mut(arena, i)?;
        state.channel = None;
        state.cancel_available = false;
        for template in CHANNEL_BUFFS.into_iter().chain([363_601]) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.push(cooldown(arena, i, 2, true)?);
        packets.push(cooldown(arena, i, 2, false)?);
    }
    Ok(packets)
}

fn on_death(arena: &mut Arena, i: usize) -> R<()> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.channel = None;
    state.cancel_available = false;
    state.shield_epoch += 1;
    Ok(())
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.template != 363_401 {
        return Ok(Vec::new());
    }
    let mut packets = Vec::new();
    let target_id = arena.actors[target].id;
    if arena.has(target, 363_206, now) {
        packets.extend(arena.buff(i, 363_203, now, Some(target_id), None, None)?);
    }
    packets.extend(arena.buff(i, 363_402, now, Some(target_id), None, None)?);
    packets.extend(arena.buff(i, 363_403, now, Some(target_id), None, None)?);
    Ok(packets)
}

/// `handle(message, payload)`: message 514 aims the beam of a player.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    if message != 514 {
        return arena.base_handle(i, message, payload, now);
    }
    if payload.len() == 8 && state(arena, i)?.channel.is_some() && arena.actors[i].alive() {
        let scene_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
        let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
        // The client aims 2000 units away, often outside the map: this is no move.
        if scene_id == arena.scene_id && (x, y) != arena.position_at(i, now) {
            if let Some(channel) = &mut state_mut(arena, i)?.channel {
                channel.dest = (x, y);
            }
        }
    }
    Ok(Vec::new())
}

/// `a % b` of two Python floats.
fn py_mod(a: f64, b: f64) -> f64 {
    let mut result = a % b;
    if result != 0.0 {
        if (b < 0.0) != (result < 0.0) {
            result += b;
        }
    } else {
        result = 0.0_f64.copysign(b);
    }
    result
}

/// `bot_beam_dest(now)`: the beam of a bot turns to its goal at the speed of buff 363301.
fn bot_beam_dest(arena: &mut Arena, i: usize, now: Ms) -> R<Point> {
    let start = arena.position_at(i, now);
    let degrees = arena.buff_row(363_301)?.int("fEffectValB")?;
    let Some(cast) = &mut state_mut(arena, i)?.channel else {
        return Err(ArenaError::Failure("bot_beam_dest without a channel".into()));
    };
    let mut angle = cast
        .beam_angle
        .unwrap_or_else(|| (cast.dest.1 - start.1).atan2(cast.dest.0 - start.0));
    let goal = cast.beam_goal.unwrap_or(angle);
    let pi = std::f64::consts::PI;
    let delta = py_mod(goal - angle + pi, 2.0 * pi) - pi;
    // CTank.addTimmingSkillBuff -> UniformRotater: fEffectValB degrees each second.
    let speed = (degrees as f64).to_radians();
    let waited = now - cast.beam_aim_at.unwrap_or(cast.began);
    let step = speed * waited.max(0) as f64 / 1000.0;
    // `max(-step, min(step, delta))`.
    let low = if delta < step { delta } else { step };
    angle += if low > -step { low } else { -step };
    cast.beam_angle = Some(angle);
    cast.beam_goal = Some(goal);
    cast.beam_aim_at = Some(now);
    Ok((
        round_float(start.0 + 2000.0 * angle.cos()) as f64,
        round_float(start.1 + 2000.0 * angle.sin()) as f64,
    ))
}

/// Packet 1603: the beam of the tank turns to a point.
fn aim_packet(id: Id, point: Point) -> R<Out> {
    let mut writer = Writer::new();
    writer.u32(id).position(point)?;
    Ok(Out::new(1603, writer.finish()))
}

/// `aim_bot_channel(dest, now)`: a bot turns its beam to `dest`.
pub(crate) fn aim_bot_channel(arena: &mut Arena, i: usize, dest: Point, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.channel.is_none() {
        return Ok(Vec::new());
    }
    bot_beam_dest(arena, i, now)?;
    let start = arena.position_at(i, now);
    if let Some(channel) = &mut state_mut(arena, i)?.channel {
        channel.beam_goal = Some((dest.1 - start.1).atan2(dest.0 - start.0));
    }
    // The packet turns the beam of the other clients with the same limit.
    Ok(vec![aim_packet(arena.actors[i].id, dest)?])
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    let Ok(state) = state(arena, i) else {
        return false;
    };
    match flag {
        Flag::Channel => state.channel.is_some(),
        Flag::Ready => state.ready.is_some(),
        _ => false,
    }
}

/// The beam of a bot and the prepared skill in `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let state = state(arena, i)?;
    let actor = &arena.actors[i];
    let start = arena.position_at(i, now);
    if stage == Resume::Presentation {
        let Some(ready) = &state.ready else {
            return Ok(Vec::new());
        };
        let skill = slot_skill(ready.slot).unwrap_or(0) as u32;
        return Ok(vec![scene(Scene {
            skills: vec![protocol::skill_event(skill, start, ready.dest, 0, actor.id, 1)?],
            ..Default::default()
        })?]);
    }
    if !matches!(stage, Resume::BeforeBuffs | Resume::AfterBuffs) {
        return Ok(Vec::new());
    }
    let Some(beam) = state.channel.as_ref().filter(|_| !actor.human()) else {
        return Ok(Vec::new());
    };
    // The saved bearing comes before buff 363301, which turns the beam slowly; then
    // the beam turns to its goal again.
    let angle = beam
        .beam_angle
        .unwrap_or_else(|| (beam.dest.1 - start.1).atan2(beam.dest.0 - start.0));
    let angle = if stage == Resume::AfterBuffs { beam.beam_goal.unwrap_or(angle) } else { angle };
    let point = (
        round_float(start.0 + 2000.0 * angle.cos()) as f64,
        round_float(start.1 + 2000.0 * angle.sin()) as f64,
    );
    Ok(vec![aim_packet(actor.id, point)?])
}

fn removed(ident: u32) -> R<Out> {
    scene(Scene {
        removed: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// The cast of the event when it is the channel of the tank now.
fn current_channel(arena: &Arena, i: usize, token: u32) -> R<Option<Cast>> {
    let channel = state(arena, i)?.channel.clone();
    Ok(channel.filter(|cast| cast.token == token && arena.actors[i].alive()))
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<IronManEvent>() else {
        return Err(ArenaError::Failure(format!("not an Iron Man event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        IronManEvent::ShieldReturn { generation, epoch } => {
            let actor = &arena.actors[i];
            if actor.alive() && actor.generation == generation && state(arena, i)?.shield_epoch == epoch {
                return on_spawn(arena, i, now);
            }
            Ok(Vec::new())
        }
        IronManEvent::Prepared { token } => {
            let Some(cast) = state(arena, i)?.ready.clone() else {
                return Ok(Vec::new());
            };
            if cast.token != token || !arena.actors[i].alive() || cast.generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let skill = slot_skill(cast.slot).unwrap_or(0);
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(skill as u32, cast.start, cast.dest, 0, id, 0)?],
                ..Default::default()
            })?];
            if cast.slot == 1 {
                let (ident, packet) = arena.add_object(i, 363_201, cast.dest)?;
                packets.push(packet);
                let event = IronManEvent::AreaStart {
                    old: ident,
                    dest: cast.dest,
                    power: cast.power.clone(),
                };
                arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(event)));
            } else if cast.slot == 10 {
                let raw = cast.power.mul(&dec("2.67"), &CTX)?;
                let opts = ShootOpts::new(School::Physical);
                packets.extend(arena.shoot_with(i, 363_401, cast.start, cast.dest, now, raw, opts)?);
            } else {
                let mut channel = cast.clone();
                channel.began = now;
                state_mut(arena, i)?.channel = Some(channel);
                if !arena.actors[i].human() {
                    bot_beam_dest(arena, i, now)?;
                    packets.push(aim_packet(id, cast.dest)?);
                }
                // The beam gives the one passive shield again.
                state_mut(arena, i)?.shield_epoch += 1;
                packets.extend(arena.remove_buff(i, 363_103, now)?);
                let amount = arena.actors[i].max_hp.mul(&dec(".3"), &CTX)?;
                packets.extend(arena.add_shield(i, 363_102, amount, now, None, None)?);
                for buff in CHANNEL_BUFFS {
                    packets.extend(arena.buff(i, buff, now, None, None, None)?);
                }
                for offset in (200..=4000).step_by(200) {
                    arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(IronManEvent::BeamTick { token })));
                }
                arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(IronManEvent::EnableCancel { token })));
                arena.queue_actor(id, now + 4000, ActorEvent::Kit(Box::new(IronManEvent::ChannelEnd { token })));
            }
            Ok(packets)
        }
        IronManEvent::AreaStart { old, dest, power } => {
            arena.objects.remove(&old);
            let (ident, packet) = arena.add_object(i, 363_204, dest)?;
            for offset in (500..=3000).step_by(500) {
                let event = IronManEvent::AreaTick {
                    dest,
                    power: power.clone(),
                };
                arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(event)));
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(IronManEvent::AreaEnd { ident })));
            Ok(vec![removed(old)?, packet])
        }
        IronManEvent::AreaEnd { ident } => {
            arena.objects.remove(&ident);
            Ok(vec![removed(ident)?])
        }
        IronManEvent::AreaTick { dest, power } => {
            let mut packets = Vec::new();
            let camp = arena.actors[i].camp;
            let raw = power.mul(&dec(".75"), &CTX)?;
            for target in 0..arena.actors.len() {
                let victim = &arena.actors[target];
                if !victim.alive()
                    || victim.camp == camp
                    || !arena.is_area_targetable(target)?
                    || dist(dest, arena.position_at(target, now)) > 144.0
                {
                    continue;
                }
                packets.extend(arena.damage(i, &raw, now, target, School::Physical, false, None)?.0);
                let target_id = arena.actors[target].id;
                if arena.has(target, 363_402, now) {
                    packets.extend(arena.buff(i, 363_203, now, Some(target_id), None, None)?);
                }
                packets.extend(arena.buff(i, 363_206, now, Some(target_id), None, None)?);
            }
            Ok(packets)
        }
        IronManEvent::ChannelEnd { token } => {
            if current_channel(arena, i, token)?.is_none() {
                return Ok(Vec::new());
            }
            arena.interrupt(i, now)
        }
        IronManEvent::EnableCancel { token } => {
            if current_channel(arena, i, token)?.is_none() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.cancel_available = true;
            Ok(vec![cooldown(arena, i, 2, true)?, cooldown(arena, i, 2, false)?])
        }
        IronManEvent::BeamTick { token } => {
            let Some(cast) = current_channel(arena, i, token)? else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            let dest = if arena.actors[i].human() { cast.dest } else { bot_beam_dest(arena, i, now)? };
            let (dx, dy) = (dest.0 - start.0, dest.1 - start.1);
            let length = hypot(dx, dy);
            if length == 0.0 {
                return Ok(Vec::new());
            }
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(363_501, start, dest, 0, id, 0)?],
                ..Default::default()
            })?];
            let camp = arena.actors[i].camp;
            for target in 0..arena.actors.len() {
                let victim = &arena.actors[target];
                if !victim.alive() || victim.camp == camp || !arena.is_area_targetable(target)? {
                    continue;
                }
                let (tx, ty) = arena.position_at(target, now);
                let (ax, ay) = (tx - start.0, ty - start.1);
                let (along, side) = ((ax * dx + ay * dy) / length, (-ax * dy + ay * dx) / length);
                let outside_x = py_max3(0.0, -along, along - 600.0);
                let outside_y = py_max3(0.0, side.abs() - 24.0, f64::NEG_INFINITY);
                if hypot(outside_x, outside_y) <= TANK_CONTACT_RADIUS {
                    let raw = cast.power.mul(&dec("1.25"), &CTX)?;
                    let mut opts = DamageOpts::new(target, School::Physical);
                    opts.lifesteal = dec(".25");
                    packets.extend(arena.damage_with(i, raw, now, opts)?.0);
                }
            }
            Ok(packets)
        }
    }
}

/// The builtin `max(a, b, c)` of Python: the first of the largest values.
fn py_max3(a: f64, b: f64, c: f64) -> f64 {
    let mut largest = a;
    for value in [b, c] {
        if value > largest {
            largest = value;
        }
    }
    largest
}

/// `cast(slot, start, dest, target, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    {
        let state = state(arena, i)?;
        if slot == 2 && state.channel.is_some() && state.cancel_available && arena.actors[i].alive() {
            return arena.interrupt(i, now);
        }
    }
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)? || arena.actors[i].cooldown(slot).is_some_and(|end| end > now) {
        return Ok(Vec::new());
    }
    if !arena.map.inside(dest) || (start == dest && slot != 1) {
        return Ok(Vec::new());
    }
    let row = arena.skill_row(skill)?;
    if slot == 1 && dist(start, dest) > row.int("iRange")? as f64 {
        return Ok(Vec::new());
    }
    let wait = if slot == 0 { arena.fire_interval(i, now)? } else { row.int("iCoolTime")? };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let id = arena.actors[i].id;
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, 363_100, start, dest, now, power, opts)?;
        packets.push(cooldown(arena, i, 0, false)?);
        return Ok(packets);
    }
    let ready_time = arena.skill_row(skill)?.int("iReadyTime")?;
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { body };
    arena.actors[i].motion = None;
    let generation = arena.actors[i].generation;
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.ready = Some(Cast {
            token: state.serial,
            slot,
            start,
            dest,
            power,
            generation,
            began: 0,
            beam_angle: None,
            beam_goal: None,
            beam_aim_at: None,
        });
        state.serial
    };
    arena.queue_actor(id, now + ready_time, ActorEvent::Kit(Box::new(IronManEvent::Prepared { token })));
    let mut packets = vec![
        scene(Scene {
            moves: vec![protocol::move_event(start, 0, 5, id)?],
            skills: vec![protocol::skill_event(skill as u32, start, dest, 0, id, 1)?],
            ..Default::default()
        })?,
        cooldown(arena, i, slot, false)?,
    ];
    packets.extend(stopped);
    Ok(packets)
}
