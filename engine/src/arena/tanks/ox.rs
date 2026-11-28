//! The skills of the Ox King tank (`server/ox_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, hypot, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::{dec, sum_floats, ActorEvent, Arena, ArenaError, Id, Motion, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Ox King.
pub(crate) const TANK: i64 = 10_000_103;

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// The cast dictionary of slot 1, 2 or 10 (`ready`).
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// A tank that the dash carries (`cast['held'][id]`).
#[derive(Clone, Debug)]
pub(crate) struct Held {
    pub id: Id,
    pub generation: u32,
    pub motion: Option<Motion>,
}

/// The dash of slot 1 (`dash`).
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub power: Decimal,
    pub previous: Ms,
    pub hits: Vec<(Id, u32)>,
    pub held: Vec<Held>,
}

/// The shield conversion of slot 1: the five events share this dictionary.
#[derive(Clone, Debug)]
pub(crate) struct Convert {
    pub serial: u32,
    pub generation: u32,
    pub version: Option<u32>,
    pub amount: Decimal,
}

/// The state of an Ox King (`OxActions`).
#[derive(Clone, Debug)]
pub(crate) struct Ox {
    pub ready: Option<Cast>,
    pub dash: Option<Dash>,
    pub r_count: i64,
    pub r_next_charge: Ms,
    pub received: Decimal,
    pub serial: u32,
    /// The conversion dictionaries by serial (Python keeps each while its events wait).
    pub converts: Vec<Convert>,
}
tank_state!(Ox, |state, shift| {
    shift(&mut state.r_next_charge);
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.previous);
        for held in &mut dash.held {
            if let Some(motion) = &mut held.motion {
                shift(&mut motion.begin);
                shift(&mut motion.end);
            }
        }
    }
});

/// The timed events of an Ox King.
#[derive(Clone, Debug)]
pub(crate) enum OxEvent {
    /// `ox_periodic`: the cry each 3 s.
    Periodic { generation: u32 },
    /// `ox_convert`: a part of the shield of slot 1 becomes HP.
    Convert { serial: u32 },
    /// `ox_dash`: one step of the dash.
    Dash { token: u32 },
    /// `ox_after_cc`: the buffs after the control of slot 2 or 10.
    AfterCc {
        target: Id,
        generation: u32,
        buff: i64,
        version: u32,
        slot: u8,
    },
    /// `ox_ready`: the prepared skill starts.
    Ready { token: u32 },
}
tank_state!(OxEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    interrupt,
    update,
    on_spawn,
    blocked,
    speed,
    attr_bonus,
    on_damage,
    flag,
    resume_actor,
    charge_slots: &[10],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(378_100),
        1 => Some(378_201),
        2 => Some(378_301),
        10 => Some(378_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Ox {
        ready: None,
        dash: None,
        r_count: 2,
        r_next_charge: 0,
        received: Decimal::zero(),
        serial: 0,
        converts: Vec::new(),
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Ox> {
    arena.actors[i].state::<Ox>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Ox> {
    arena.actors[i].state_mut::<Ox>()
}

/// `self.ready or self.dash`.
fn busy(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.dash.is_some())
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

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn move_packet(position: Point, speed: i16, kind: u8, owner: Id) -> R<Out> {
    scene(Scene {
        moves: vec![protocol::move_event(position, speed, kind, owner)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.received = Decimal::zero();
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(OxEvent::Periodic { generation })));
    let mut packets = Vec::new();
    for template in [378_111, 378_112, 378_113] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    Ok(packets)
}

/// `attr_bonus(attributes, now)`: each stack of the cry changes the armors.
fn attr_bonus(arena: &Arena, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
    let mut value = arena.base_attr_bonus(i, attributes, now)?;
    if arena.has(i, 378_131, now) {
        let stacks = Decimal::from(arena.actors[i].buff_stacks.get(&378_131).copied().unwrap_or(0));
        // User selected V1: +10% energy armor, not native +5% physical.
        if attributes.contains(&6) {
            value = value.sub(&dec(".05").mul(&stacks, &CTX)?, &CTX)?;
        }
        if attributes.contains(&7) {
            value = value.add(&dec(".1").mul(&stacks, &CTX)?, &CTX)?;
        }
    }
    Ok(value)
}

/// `_enemies(center, radius, now)`.
fn enemies(arena: &Arena, i: usize, center: Point, radius: f64, now: Ms) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if actor.alive() && actor.camp != camp && arena.is_area_targetable(j)? && dist(center, arena.position_at(j, now)) <= radius {
            found.push(j);
        }
    }
    Ok(found)
}

/// `_cry(now)`: the passive cry around the tank.
fn cry(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || arena.pk.finished {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let center = arena.position_at(i, now);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut packets = vec![skill_packet(378_501, center, center, id, id, 0)?];
    packets.extend(arena.buff(i, 378_131, now, None, None, None)?);
    packets.extend(arena.buff(i, 378_502, now, None, None, None)?);
    let half = power.mul(&dec(".5"), &CTX)?;
    for target in enemies(arena, i, center, 240.0, now)? {
        let victim = &arena.actors[target];
        let target_id = victim.id;
        let stacks = if arena.has(target, 378_503, now) && victim.buff_sources.get(&378_503) == Some(&id) {
            victim.buff_stacks.get(&378_503).copied().unwrap_or(0)
        } else {
            0
        };
        let factor = Decimal::one().add(&dec(".15").mul(&Decimal::from(stacks), &CTX)?, &CTX)?;
        let raw = half.mul(&factor, &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        packets.extend(arena.buff(i, 378_503, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 378_505, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `on_damage(...)`: each 10% of the HP that the tank loses makes a cry.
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
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    // User excludes damage absorbed by shields.
    let received = state(arena, i)?.received.add(&hit.hp_loss, &CTX)?;
    state_mut(arena, i)?.received = received;
    let mut packets = Vec::new();
    let threshold = arena.actors[i].max_hp.mul(&dec(".1"), &CTX)?;
    while state(arena, i)?.received >= threshold && arena.actors[i].alive() {
        let rest = state(arena, i)?.received.sub(&threshold, &CTX)?;
        state_mut(arena, i)?.received = rest;
        packets.extend(cry(arena, i, now)?);
    }
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if busy(arena, i)? {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(busy(arena, i)? || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    })
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let Some(skill) = slot_skill(ready.slot) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(skill, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

/// `_finish_dash(now)`: the dash stops, and the carried tanks with it.
fn finish_dash(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.dash.take() else {
        return Ok(Vec::new());
    };
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let id = actor.id;
    let mut packets = vec![move_packet(position, 0, 5, id)?];
    let finished = arena.pk.finished;
    for held in &cast.held {
        let target = arena.must_find(held.id)?;
        let actor = &arena.actors[target];
        if actor.generation == held.generation && (actor.motion == held.motion || (finished && actor.motion.is_none())) {
            let position = arena.position_at(target, now);
            let actor = &mut arena.actors[target];
            actor.position = position;
            actor.motion = None;
            actor.forced_until = now;
            packets.push(move_packet(position, 0, 5, held.id)?);
        }
    }
    if !finished {
        packets.extend(arena.sync_speed(i, now)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(ready) = state_mut(arena, i)?.ready.take() {
        let slot = ready.slot;
        if slot == 2 {
            let wait = arena.skill_cooldown(i, 5000, slot)?;
            arena.actors[i].set_cooldown(slot, now + wait);
            packets.push(cooldown_packet(arena, i, slot)?);
        }
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(slot_skill(slot).unwrap_or(0) as u32);
        packets.push(Out::new(1583, writer.finish()));
    }
    packets.extend(finish_dash(arena, i, now)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(slot) = state(arena, i)?.ready.as_ref().map(|ready| ready.slot) {
        if arena.skill_sealed(i, slot, now)? {
            packets.extend(arena.interrupt(i, now)?);
        }
    }
    loop {
        let next = state(arena, i)?.r_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.r_count + 1).min(2);
        let next = if count < 2 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.r_count = count;
        state.r_next_charge = next;
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_shield(now)`: the shield of the dash, a part of which becomes HP each 800 ms.
fn shield(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let amount = arena.actors[i].max_hp.mul(&dec(".05"), &CTX)?;
    let serial = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.converts.push(Convert {
            serial: state.serial,
            generation,
            version: Some(0),
            amount,
        });
        state.serial
    };
    // Queue the fifth conversion before the native shield expiry at 4000.
    for index in 1..=5 {
        arena.queue_actor(id, now + 800 * index, ActorEvent::Kit(Box::new(OxEvent::Convert { serial })));
    }
    let amount = arena.actors[i].max_hp.mul(&dec(".25"), &CTX)?;
    let mut packets = arena.add_shield(i, 378_202, amount, now, None, None)?;
    packets.extend(arena.buff(i, 378_203, now, None, None, None)?);
    let version = arena.actors[i].buff_versions.get(&378_202).copied().unwrap_or(0);
    if let Some(convert) = state_mut(arena, i)?.converts.iter_mut().find(|c| c.serial == serial) {
        convert.version = Some(version);
    }
    Ok(packets)
}

fn current_dash(arena: &Arena, i: usize, token: u32) -> R<bool> {
    Ok(state(arena, i)?.dash.as_ref().is_some_and(|dash| dash.token == token))
}

/// `_dash_tick(cast, now)`: one step of the dash of slot 1.
fn dash_tick(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    if !current_dash(arena, i, token)? || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    if arena.actors[i].motion.is_none() {
        return finish_dash(arena, i, now);
    }
    let (power, previous) = {
        let dash = state(arena, i)?.dash.as_ref().ok_or_else(|| ArenaError::Failure("no dash".into()))?;
        (dash.power.clone(), dash.previous)
    };
    let (start, end) = (arena.position_at(i, previous), arena.position_at(i, now));
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    // A hit can create a rescue summon. Only actors present at the start
    // of this dash slice participate; a later slice may contact newborns.
    let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for target_id in ids {
        let Some(target) = arena.find(target_id) else { continue };
        let key = (target_id, arena.actors[target].generation);
        let hit_before = state(arena, i)?.dash.as_ref().is_some_and(|dash| dash.hits.contains(&key));
        if !arena.actors[target].alive() || arena.actors[target].camp == camp || arena.is_untargetable(target)? || hit_before {
            continue;
        }
        if arena.actor_contact(start, end, target, previous, now, TANK_CONTACT_RADIUS).is_none() {
            continue;
        }
        if let Some(dash) = state_mut(arena, i)?.dash.as_mut() {
            dash.hits.push(key);
        }
        if !arena.cc_immune(target, now, false)? {
            packets.extend(arena.interrupt(target, now)?);
            if !current_dash(arena, i, token)? {
                return Ok(packets);
            }
            let Some(motion) = arena.actors[i].motion else {
                packets.extend(finish_dash(arena, i, now)?);
                return Ok(packets);
            };
            let from = arena.position_at(target, now);
            arena.set_motion(target, from, motion.dest, 360, now, 1)?;
            let carried = arena.actors[target].motion;
            arena.actors[target].forced_until = carried.map_or(0, |motion| motion.end);
            let held = Held {
                id: target_id,
                generation: key.1,
                motion: carried,
            };
            if let Some(dash) = state_mut(arena, i)?.dash.as_mut() {
                match dash.held.iter_mut().find(|item| item.id == target_id) {
                    Some(item) => *item = held,
                    None => dash.held.push(held),
                }
            }
            let dest = carried.map_or(motion.dest, |motion| motion.dest);
            packets.push(move_packet(dest, 360, 1, target_id)?);
        }
        let raw = power.mul(&dec("1.62"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
        // A winning hit freezes all motion synchronously inside damage().
        // Release this cast/its carried actors, without scheduling another
        // dash slice or applying follow-up effects to a finished match.
        if arena.pk.finished {
            packets.extend(finish_dash(arena, i, now)?);
            return Ok(packets);
        }
        packets.extend(arena.buff(i, 378_213, now, Some(target_id), None, None)?);
        if !current_dash(arena, i, token)? {
            return Ok(packets);
        }
        if arena.actors[i].motion.is_none() {
            packets.extend(finish_dash(arena, i, now)?);
            return Ok(packets);
        }
    }
    let Some(motion) = arena.actors[i].motion else {
        return Err(ArenaError::Failure("the dash has no motion".into()));
    };
    if now >= motion.end {
        packets.extend(finish_dash(arena, i, now)?);
        return Ok(packets);
    }
    if let Some(dash) = state_mut(arena, i)?.dash.as_mut() {
        dash.previous = now;
    }
    let id = arena.actors[i].id;
    arena.queue_actor(id, (now + 20).min(motion.end), ActorEvent::Kit(Box::new(OxEvent::Dash { token })));
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<OxEvent>() else {
        return Err(ArenaError::Failure(format!("not an Ox event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match *event {
        OxEvent::Periodic { generation } => {
            if !arena.actors[i].alive() || generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(OxEvent::Periodic { generation })));
            cry(arena, i, now)
        }
        OxEvent::Convert { serial } => {
            let Some(cast) = state(arena, i)?.converts.iter().find(|c| c.serial == serial).cloned() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if !actor.alive() || cast.generation != actor.generation || actor.buff_versions.get(&378_202).copied() != cast.version {
                return Ok(Vec::new());
            }
            let Some(at) = actor.shields.iter().position(|s| s.id == "378202" && s.expires_ms >= now) else {
                return Ok(Vec::new());
            };
            let shield = &actor.shields[at];
            let amount = Decimal::py_min(&shield.remaining, &cast.amount).clone();
            let remaining = shield.remaining.sub(&amount, &CTX)?;
            arena.actors[i].shields[at].remaining = remaining.clone();
            let mut packets = vec![arena.shield_packet(i, now)?];
            packets.extend(arena.restore_hp(i, &amount, now)?);
            if remaining.is_zero() {
                packets.extend(arena.remove_buff(i, 378_202, now)?);
                packets.extend(arena.remove_buff(i, 378_203, now)?);
            }
            Ok(packets)
        }
        OxEvent::Dash { token } => dash_tick(arena, i, token, now),
        OxEvent::AfterCc {
            target,
            generation,
            buff,
            version,
            slot,
        } => {
            let position = arena.must_find(target)?;
            let actor = &arena.actors[position];
            if !actor.alive() || actor.generation != generation || actor.buff_versions.get(&buff) != Some(&version) {
                return Ok(Vec::new());
            }
            let (templates, duration): (&[i64], i64) =
                if slot == 2 { (&[378_302, 378_303], 2500) } else { (&[378_411, 378_412, 378_413], 2000) };
            let mut packets = Vec::new();
            for &template in templates {
                packets.extend(arena.buff(i, template, now, Some(target), Some(duration), None)?);
            }
            Ok(packets)
        }
        OxEvent::Ready { token } => ready_event(arena, i, token, now),
    }
}

/// The event `ox_ready`: the prepared skill starts.
fn ready_event(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() || cast.generation != arena.actors[i].generation {
        return Ok(Vec::new());
    }
    if arena.skill_sealed(i, cast.slot, now)? {
        return arena.interrupt(i, now);
    }
    state_mut(arena, i)?.ready = None;
    let slot = cast.slot;
    let id = arena.actors[i].id;
    let start = arena.position_at(i, now);
    let mut packets = arena.sync_speed(i, now)?;
    if slot == 1 {
        let distance = dist(start, cast.dest);
        let fraction = 408.0 / if distance > 1.0 { distance } else { 1.0 };
        let dest = point_at(start, cast.dest, if fraction < 1.0 { fraction } else { 1.0 });
        let duration = arena.set_motion(i, start, dest, 360, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        state_mut(arena, i)?.dash = Some(Dash {
            token,
            power: cast.power.clone(),
            previous: now,
            hits: Vec::new(),
            held: Vec::new(),
        });
        packets.extend(shield(arena, i, now)?);
        let motion = arena.actors[i].motion.ok_or_else(|| ArenaError::Failure("the dash has no motion".into()))?;
        packets.push(move_packet(motion.dest, 360, 3, id)?);
        packets.extend(arena.sync_speed(i, now)?);
        let motion = arena.actors[i].motion.ok_or_else(|| ArenaError::Failure("the dash has no motion".into()))?;
        arena.queue_actor(id, (now + 20).min(motion.end), ActorEvent::Kit(Box::new(OxEvent::Dash { token })));
        return Ok(packets);
    }
    let Some(skill) = slot_skill(slot) else {
        return Ok(packets);
    };
    packets.push(skill_packet(skill, start, cast.dest, 0, id, 0)?);
    let length = dist(start, cast.dest);
    let length = if length > 1.0 { length } else { 1.0 };
    let direction = ((cast.dest.0 - start.0) / length, (cast.dest.1 - start.1) / length);
    let radius = if slot == 2 { hypot(720.0, 132.0) } else { 240.0 };
    let raw = cast.power.mul(&dec(if slot == 2 { "3.57" } else { "1" }), &CTX)?;
    for target in enemies(arena, i, start, radius, now)? {
        let pos = arena.position_at(target, now);
        let delta = (pos.0 - start.0, pos.1 - start.1);
        if slot == 2 {
            let along = sum_floats(&[delta.0 * direction.0, delta.1 * direction.1]);
            let side = (delta.0 * direction.1 - delta.1 * direction.0).abs();
            if !((0.0..=720.0).contains(&along) && side <= (96 + 36) as f64) {
                continue;
            }
        }
        let target_id = arena.actors[target].id;
        packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        let buff = if slot == 2 { 378_304 } else { 378_402 };
        packets.extend(arena.buff(i, buff, now, Some(target_id), None, None)?);
        if !arena.has(target, buff, now) {
            continue;
        }
        let end = arena.active_buffs.get(&(target_id, buff)).map_or(now, |(_, end)| *end);
        let duration = end - now;
        let event = OxEvent::AfterCc {
            target: target_id,
            generation: arena.actors[target].generation,
            buff,
            version: arena.actors[target].buff_versions.get(&buff).copied().unwrap_or(0),
            slot,
        };
        arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(event)));
        if slot == 10 && dist(start, pos) != 0.0 {
            let dest = point_at(start, pos, 1.0 + 72.0 / dist(start, pos));
            let (body, stopped) = arena.prepare_displacement(target, now)?;
            packets.extend(stopped);
            let travel = arena.set_motion(target, body, dest, 360, now, 1)?;
            arena.actors[target].forced_until = now + travel;
            let end = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
            packets.push(move_packet(end, 360, 1, target_id)?);
        }
    }
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
        || (slot == 10 && state(arena, i)?.r_count == 0)
    {
        return Ok(Vec::new());
    }
    if slot != 10 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 8000,
        2 => 25000,
        _ => 3000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, slot)?);
        return Ok(packets);
    }
    if slot == 10 {
        state_mut(arena, i)?.r_count -= 1;
        if state(arena, i)?.r_next_charge == 0 {
            let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
            state_mut(arena, i)?.r_next_charge = next;
        }
    }
    let mut packets = cry(arena, i, now)?;
    if !arena.actors[i].alive() || arena.pk.finished {
        packets.push(cooldown_packet(arena, i, slot)?);
        return Ok(packets);
    }
    let (body, handoff) = arena.prepare_displacement(i, now)?;
    let body = if handoff.is_empty() { start } else { body };
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.ready = Some(Cast {
            token: state.serial,
            slot,
            dest,
            power,
            generation,
        });
        state.serial
    };
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    let delay = if slot == 2 { 1000 } else { 300 };
    arena.queue_actor(id, now + delay, ActorEvent::Kit(Box::new(OxEvent::Ready { token })));
    packets.push(skill_packet(skill, start, dest, 0, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(handoff);
    Ok(packets)
}
