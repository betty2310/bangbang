//! The skills of the Zhao Yun tank (`server/zhaoyun_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{point_at, Point};
use crate::protocol;

use super::super::actor::Stat;
use super::super::{dec, ActorEvent, Arena, ArenaError, Id, Ms, Out, CTX, R};
use super::batch05::{end_skill, floor_div, move_packet, skill_packet, stop_packet, stop_packets};
use super::common::{aimed, enemies, in_cone, in_strip};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Zhao Yun.
pub(crate) const TANK: i64 = 10_000_067;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the field of slot 2 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub start: Point,
    pub dest: Point,
}

/// `channel`: the five stabs of slot 10.
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub end: Ms,
    pub aim_pending: bool,
}

/// `dash`: the charge of slot 1.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub start: Point,
    pub previous: Ms,
    pub end: Ms,
    pub power: Decimal,
    pub hits: Vec<(Id, u32)>,
}

/// The state of a Zhao Yun (`ZhaoYunActions`).
#[derive(Clone, Debug)]
pub(crate) struct ZhaoYun {
    pub e_count: i64,
    pub r_count: i64,
    pub e_next_charge: Ms,
    pub r_next_charge: Ms,
    pub rage_damage: Decimal,
    pub ready: Option<Ready>,
    pub channel: Option<Channel>,
    pub dash: Option<Dash>,
    /// `r_visual`: the token of the channel whose looping visual is on.
    pub r_visual: Option<u32>,
    pub serial: u32,
}
tank_state!(ZhaoYun, |state, shift| {
    shift(&mut state.e_next_charge);
    shift(&mut state.r_next_charge);
    if let Some(channel) = &mut state.channel {
        shift(&mut channel.end);
    }
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.previous);
        shift(&mut dash.end);
    }
});

/// The timed events of a Zhao Yun.
#[derive(Clone, Debug)]
pub(crate) enum ZhaoEvent {
    /// `zhao_visual_end`.
    VisualEnd { token: u32 },
    /// `zhao_dash`.
    Dash { token: u32 },
    /// `zhao_stab`.
    Stab { token: u32, index: u8 },
    /// `zhao_field`.
    Field { token: u32 },
    /// `zhao_pull`: the cast of the field with its rooted targets.
    Pull { start: Point, dest: Point, targets: Vec<(Id, u32)> },
}
tank_state!(ZhaoEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    interrupt,
    update,
    on_spawn,
    handle,
    blocked,
    speed,
    attr_bonus,
    damage,
    on_damage,
    flag,
    channel_dest,
    charge_slots: &[1, 10],
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(342_100),
        1 => Some(342_201),
        2 => Some(342_301),
        10 => Some(342_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(ZhaoYun {
        e_count: 2,
        r_count: 2,
        e_next_charge: 0,
        r_next_charge: 0,
        rage_damage: Decimal::zero(),
        ready: None,
        channel: None,
        dash: None,
        r_visual: None,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&ZhaoYun> {
    arena.actors[i].state::<ZhaoYun>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut ZhaoYun> {
    arena.actors[i].state_mut::<ZhaoYun>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `_cooldown(slot)`: the E and the R have two charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next_charge) = match slot {
        1 => (state.e_count, state.e_next_charge),
        10 => (state.r_count, state.r_next_charge),
        _ => (-1, 0),
    };
    let mut body = protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.rage_damage = Decimal::zero();
    arena.buff(i, 342_101, now, None, None, None)
}

/// `attr_bonus(attributes, now)`: the rage gives armor.
fn attr_bonus(arena: &Arena, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
    let value = arena.base_attr_bonus(i, attributes, now)?;
    if attributes.contains(&2) && arena.has(i, 342_102, now) {
        let stacks = Decimal::from(arena.stacks(i, 342_102));
        return Ok(value.add(&dec(".05").mul(&stacks, &CTX)?, &CTX)?);
    }
    Ok(value)
}

/// `damage(raw, now, **kwargs)`: the lifesteal of the current life.
fn damage(arena: &mut Arena, i: usize, raw: Decimal, now: Ms, mut opts: DamageOpts) -> R<(Vec<Out>, bool)> {
    let actor = &arena.actors[i];
    let mut current = actor.alive();
    if let Some(flight) = &arena.current_flight {
        current = current && flight.source_generation == actor.generation;
    }
    if current {
        let count = if arena.has(i, 342_103, now) {
            actor.buff_stacks.get(&342_103).copied().unwrap_or(0)
        } else {
            0
        };
        let base = if opts.basic { dec(".25") } else { dec(".5") };
        opts.lifesteal = base.add(&dec(".15").mul(&Decimal::from(count), &CTX)?, &CTX)?;
    }
    arena.base_damage(i, raw, now, opts)
}

/// `on_damage(...)`: rage stacks, and each 5% of the HP that the tank loses shortens
/// the charges.
#[allow(clippy::too_many_arguments)]
fn on_damage(
    arena: &mut Arena,
    i: usize,
    _source: usize,
    hit: &HitResult,
    now: Ms,
    _school: School,
    _reflected: bool,
    _attacker_ap: &Decimal,
) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || hit.hp_loss <= Decimal::zero() {
        return Ok(Vec::new());
    }
    let stacks = if arena.has(i, 342_102, now) {
        arena.actors[i].buff_stacks.get(&342_102).copied().unwrap_or(0)
    } else {
        0
    };
    let count = 10.min(stacks + 1);
    let mut packets = arena.buff(i, 342_102, now, None, None, Some(count))?;
    packets.extend(arena.buff(i, 342_103, now, None, None, Some(count))?);
    let step = arena.actors[i].max_hp.mul(&dec(".05"), &CTX)?;
    let rage = state(arena, i)?.rage_damage.add(&hit.hp_loss, &CTX)?;
    let count = floor_div(&rage, &step)?;
    let spent = Decimal::from(count).mul(&arena.actors[i].max_hp, &CTX)?.mul(&dec(".05"), &CTX)?;
    state_mut(arena, i)?.rage_damage = rage.sub(&spent, &CTX)?;
    for slot in [1, 10] {
        let state = state_mut(arena, i)?;
        let field = if slot == 1 { &mut state.e_next_charge } else { &mut state.r_next_charge };
        if count != 0 && *field != 0 {
            *field = now.max(*field - 500 * count);
            packets.push(cooldown_packet(arena, i, slot)?);
        }
    }
    Ok(packets)
}

fn busy(arena: &Arena, i: usize) -> R<(bool, bool, bool)> {
    let state = state(arena, i)?;
    Ok((state.ready.is_some(), state.channel.is_some(), state.dash.is_some()))
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let (ready, channel, _) = busy(arena, i)?;
    if ready || channel {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let (ready, channel, dash) = busy(arena, i)?;
    Ok(ready || channel || dash || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    let Ok(state) = state(arena, i) else { return false };
    match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Channel => state.channel.is_some(),
        Flag::Dash => state.dash.is_some(),
        Flag::Roll => false,
    }
}

/// `actor.channel['dest'] = dest` of a bot.
fn channel_dest(arena: &mut Arena, i: usize, dest: Point) -> R<()> {
    if let Some(channel) = &mut state_mut(arena, i)?.channel {
        channel.dest = dest;
    }
    Ok(())
}

/// The presentations of `resume_packets`: the aim request of the channel for the
/// viewer, and the prepared field.
fn resume_actor(arena: &Arena, i: usize, viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let state = state(arena, i)?;
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    if let Some(channel) = &state.channel {
        if i == viewer && channel.aim_pending {
            packets.push(Out::new(1590, Vec::new()).private(id));
        }
    }
    if let Some(ready) = &state.ready {
        packets.push(skill_packet(342_301, arena.position_at(i, now), ready.dest, 0, id, 1)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    let (ready, channel, dash) = busy(arena, i)?;
    if ready || channel || dash {
        let mut pos = arena.position_at(i, now);
        if dash {
            let origin = match arena.actors[i].motion {
                Some(motion) => motion.start,
                None => state(arena, i)?.dash.as_ref().map_or(pos, |dash| dash.start),
            };
            pos = arena.move_destination(i, origin, pos)?;
        }
        arena.actors[i].position = pos;
        arena.actors[i].motion = None;
        packets.push(stop_packet(arena, id, pos)?);
    }
    if ready {
        packets.push(end_skill(id, 342_301));
    }
    if channel || state(arena, i)?.r_visual.is_some() {
        packets.push(end_skill(id, 342_401));
    }
    let controlled = channel || dash;
    let state = state_mut(arena, i)?;
    state.r_visual = None;
    state.ready = None;
    state.channel = None;
    state.dash = None;
    arena.actors[i].forced_until = now;
    if controlled {
        for template in [342_211, 342_402, 342_403, 50_353] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for slot in [1u8, 10] {
        loop {
            let state = state(arena, i)?;
            let (count, next_charge) = if slot == 1 {
                (state.e_count, state.e_next_charge)
            } else {
                (state.r_count, state.r_next_charge)
            };
            if next_charge == 0 || next_charge > now {
                break;
            }
            let count = 2.min(count + 1);
            let next_charge = if count < 2 { next_charge + arena.skill_cooldown(i, 8000, NO_SLOT)? } else { 0 };
            let state = state_mut(arena, i)?;
            if slot == 1 {
                state.e_count = count;
                state.e_next_charge = next_charge;
            } else {
                state.r_count = count;
                state.r_next_charge = next_charge;
            }
            packets.push(cooldown_packet(arena, i, slot)?);
        }
    }
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 2, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ZhaoEvent>() else {
        return Err(ArenaError::Failure(format!("not a Zhao Yun event: {event:?}")));
    };
    match event.clone() {
        ZhaoEvent::VisualEnd { token } => {
            if state(arena, i)?.r_visual != Some(token) {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.r_visual = None;
            Ok(vec![end_skill(arena.actors[i].id, 342_401)])
        }
        ZhaoEvent::Dash { token } => dash_step(arena, i, now, token),
        ZhaoEvent::Stab { token, index } => stab(arena, i, now, token, index),
        ZhaoEvent::Field { token } => field(arena, i, now, token),
        ZhaoEvent::Pull { start, dest, targets } => pull(arena, i, now, start, dest, &targets),
    }
}

/// `zhao_dash`: the charge hits each enemy once and carries it.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let mut packets = Vec::new();
    let raw = cast.power.mul(&dec("2.06"), &CTX)?;
    // `cast['hits']`: the set of the cast, also when the dash ends in the loop.
    let mut hits = cast.hits.clone();
    for target in enemies(arena, i, false)? {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if hits.contains(&key) || arena.actor_contact(start, end, target, cast.previous, now, 36.0).is_none() {
            continue;
        }
        hits.push(key);
        if let Some(dash) = state_mut(arena, i)?.dash.as_mut().filter(|dash| dash.token == token) {
            dash.hits.push(key);
        }
        packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        for template in [342_205, 342_206, 342_208] {
            packets.extend(arena.buff(i, template, now, Some(key.0), None, None)?);
        }
        packets.extend(arena.buff(i, 342_207, now, None, Some(3000), None)?);
        if let Some(motion) = arena.actors[i].motion {
            if arena.actors[target].alive() && !arena.cc_immune(target, now, false)? {
                packets.extend(arena.interrupt(target, now)?);
                let from = arena.position_at(target, now);
                let duration = arena.set_motion(target, from, motion.dest, 600, now, 1)?;
                arena.actors[target].forced_until = now + duration;
                let to = arena.actors[target].motion.map_or(from, |motion| motion.dest);
                packets.push(move_packet(to, 600, 1, key.0)?);
            }
        }
    }
    let end_at = match arena.actors[i].motion {
        Some(motion) => cast.end.min(motion.end),
        None => now,
    };
    if arena.actors[i].motion.is_none() || now >= end_at {
        arena.actors[i].position = end;
        arena.actors[i].motion = None;
        packets.push(stop_packet(arena, id, end)?);
        state_mut(arena, i)?.dash = None;
        arena.actors[i].forced_until = now;
        packets.extend(arena.remove_buff(i, 342_211, now)?);
        packets.extend(arena.remove_buff(i, 50_353, now)?);
        return Ok(packets);
    }
    if let Some(dash) = &mut state_mut(arena, i)?.dash {
        dash.previous = now;
    }
    let due = (now + 20).min(arena.actors[i].motion.map_or(now, |motion| motion.end));
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(ZhaoEvent::Dash { token })));
    Ok(packets)
}

/// `zhao_stab`: one of the five stabs of the channel.
fn stab(arena: &mut Arena, i: usize, now: Ms, token: u32, index: u8) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.channel.clone().filter(|channel| channel.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let start = arena.position_at(i, now);
    // iMultiType=5 loops until S1583. Reusing its key without stopping
    // first strands the previous MovieClip in EffectLayer forever.
    let mut packets = Vec::new();
    if state(arena, i)?.r_visual.is_some() {
        packets.push(end_skill(id, 342_401));
    }
    state_mut(arena, i)?.r_visual = Some(token);
    packets.push(skill_packet(342_401, start, cast.dest, 0, id, 0)?);
    for target in enemies(arena, i, true)? {
        if !in_cone(arena.position_at(target, now), start, cast.dest, 240.0, 90.0) {
            continue;
        }
        let mut raw = cast.power.mul(&dec(".5"), &CTX)?;
        if arena.has(target, 342_208, now) && arena.buff_from(target, 342_208, id) {
            raw = raw.mul(&dec("1.25"), &CTX)?;
        }
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
    }
    if index == 5 {
        state_mut(arena, i)?.channel = None;
        arena.queue_actor(id, now + 200, ActorEvent::Kit(Box::new(ZhaoEvent::VisualEnd { token })));
        packets.push(stop_packet(arena, id, start)?);
        for template in [342_402, 342_403, 50_353] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.extend(arena.sync_speed(i, now)?);
    } else if arena.actors[i].human() {
        let state = state_mut(arena, i)?;
        if let Some(channel) = state.channel.as_mut().filter(|channel| channel.token == token) {
            if !channel.aim_pending {
                channel.aim_pending = true;
                packets.push(Out::new(1590, Vec::new()).private(id));
            }
        }
    }
    Ok(packets)
}

/// `zhao_field`: the prepared field roots the enemies in its strip.
fn field(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    let mut targets = Vec::new();
    for target in enemies(arena, i, true)? {
        if !in_strip(arena.position_at(target, now), cast.start, cast.dest, 480.0, 192.0) {
            continue;
        }
        let version = arena.actors[target].buff_versions.get(&342_304).copied().unwrap_or(0);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 342_304, now, Some(target_id), None, None)?);
        // Capture only a successfully rooted life. A rejected first
        // root must not become a delayed pull after immunity ends.
        if arena.actors[target].buff_versions.get(&342_304).copied().unwrap_or(0) != version {
            targets.push((target_id, arena.actors[target].generation));
        }
    }
    arena.queue_actor(
        id,
        now + 1000,
        ActorEvent::Kit(Box::new(ZhaoEvent::Pull {
            start: cast.start,
            dest: cast.dest,
            targets,
        })),
    );
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `zhao_pull`: the rooted enemies go to the center of the field.
fn pull(arena: &mut Arena, i: usize, now: Ms, start: Point, dest: Point, targets: &[(Id, u32)]) -> R<Vec<Out>> {
    let center = point_at(start, dest, 0.5);
    let mut packets = Vec::new();
    for &(ident, generation) in targets {
        let Some(target) = arena.find(ident) else { continue };
        let valid = |arena: &Arena| -> R<bool> {
            let actor = &arena.actors[target];
            Ok(actor.alive()
                && actor.generation == generation
                && arena.is_area_targetable(target)?
                && !arena.cc_immune(target, now, false)?)
        };
        if !valid(arena)? {
            continue;
        }
        let version = arena.actors[target].buff_versions.get(&342_304).copied().unwrap_or(0);
        // Revalidate the native protection/rejection rules at impact.
        packets.extend(arena.buff(i, 342_304, now, Some(ident), None, None)?);
        let actor = &arena.actors[target];
        if actor.buff_versions.get(&342_304).copied().unwrap_or(0) == version
            || !actor.alive()
            || !arena.is_area_targetable(target)?
            || arena.cc_immune(target, now, false)?
        {
            continue;
        }
        packets.extend(arena.interrupt(target, now)?);
        let pos = arena.stop_position(target, now);
        let position = arena.move_destination(target, pos, center)?;
        arena.actors[target].position = position;
        arena.actors[target].motion = None;
        packets.push(stop_packet(arena, ident, position)?);
    }
    Ok(packets)
}

/// `handle(message, payload)`: 510 answers the aim request of the channel (it is
/// never a basic attack), and 514 aims the channel.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    let scene_id = |payload: &[u8]| u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
    let i16_at = |payload: &[u8], at: usize| f64::from(i16::from_le_bytes([payload[at], payload[at + 1]]));
    if message == 510 {
        let matches = scene_id(payload.get(..4).unwrap_or(&[0, 0, 0, 0])) == arena.scene_id;
        let state = state_mut(arena, i)?;
        if let Some(channel) = &mut state.channel {
            if channel.aim_pending && payload.len() >= 12 && matches {
                channel.dest = (i16_at(payload, 8), i16_at(payload, 10));
                channel.aim_pending = false;
            }
        }
        return Ok(Vec::new());
    }
    if message == 514 {
        if payload.len() == 8 && scene_id(payload) == arena.scene_id {
            let dest = (i16_at(payload, 4), i16_at(payload, 6));
            if let Some(channel) = &mut state_mut(arena, i)?.channel {
                channel.dest = dest;
            }
        }
        return Ok(Vec::new());
    }
    arena.base_handle(i, message, payload, now)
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
    let (e_count, r_count) = {
        let state = state(arena, i)?;
        (state.e_count, state.r_count)
    };
    if start == dest || !arena.map.inside(dest) || (slot == 1 && e_count == 0) || (slot == 10 && r_count == 0) {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 1500,
        2 => 25000,
        _ => 1500,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 1 || slot == 10 {
        let recharge = arena.skill_cooldown(i, 8000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        let (count, next_charge) = if slot == 1 {
            (&mut state.e_count, &mut state.e_next_charge)
        } else {
            (&mut state.r_count, &mut state.r_next_charge)
        };
        *count -= 1;
        if *next_charge == 0 {
            *next_charge = now + recharge;
        }
    }
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        packets.extend(arena.shoot_with(i, 342_100, start, dest, now, power, opts)?);
        return Ok(packets);
    }
    if slot == 1 {
        let intended = aimed(start, dest, 360.0, true);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        let duration = arena.set_motion(i, body, intended, 600, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.dash = Some(Dash {
            token,
            start,
            previous: now,
            end: now + duration,
            power,
            hits: Vec::new(),
        });
        arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(ZhaoEvent::Dash { token })));
        packets.extend(arena.buff(i, 50_353, now, None, None, None)?);
        packets.extend(arena.buff(i, 342_211, now, None, Some(duration), None)?);
        let to = arena.actors[i].motion.map_or(intended, |motion| motion.dest);
        let movement = vec![move_packet(to, 600, 3, id)?];
        return stop_packets(arena, id, packets, body, movement);
    }
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    let body = if stopped.is_empty() { start } else { body };
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    let token = next_token(arena, i)?;
    if slot == 10 {
        let human = arena.actors[i].human();
        state_mut(arena, i)?.channel = Some(Channel {
            token,
            dest,
            power,
            end: now + 1000,
            aim_pending: human,
        });
        for index in 1..=5u8 {
            arena.queue_actor(
                id,
                now + i64::from(index) * 200,
                ActorEvent::Kit(Box::new(ZhaoEvent::Stab { token, index })),
            );
        }
        packets.extend(arena.buff(i, 50_353, now, None, None, None)?);
        packets.extend(arena.buff(i, 342_402, now, None, Some(1000), None)?);
        packets.extend(arena.buff(i, 342_403, now, None, Some(1000), None)?);
        if human {
            packets.push(Out::new(1590, Vec::new()).private(id));
        }
        packets.extend(arena.sync_speed(i, now)?);
        return stop_packets(arena, id, packets, body, Vec::new());
    }
    let aim = aimed(start, dest, 480.0, true);
    state_mut(arena, i)?.ready = Some(Ready { token, start, dest: aim });
    arena.queue_actor(id, now + 100, ActorEvent::Kit(Box::new(ZhaoEvent::Field { token })));
    packets.push(skill_packet(342_301, start, aim, 0, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    stop_packets(arena, id, packets, body, Vec::new())
}
