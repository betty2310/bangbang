//! The skills of the Edwina tank (`server/edwina_actions.py`). The resource is `Ext::mp`.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{scene, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, AttackKey, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::common::{aimed, enemies, in_strip};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Edwina.
pub(crate) const TANK: i64 = 10_000_066;

/// The slow of the aura on one target (`cast['slows'][key]`).
#[derive(Clone, Debug)]
pub(crate) struct Slow {
    pub key: (Id, u32),
    pub count: i64,
    pub end: Ms,
}

/// The aura of the E (`channel`).
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub generation: u32,
    pub slows: Vec<Slow>,
}

/// The prepared sword of slot 2 (`ready`).
#[derive(Clone, Debug)]
pub(crate) struct Sword {
    pub token: u32,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The state of an Edwina (`EdwinaActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Edwina {
    pub channel: Option<Channel>,
    pub ready: Option<Sword>,
    /// `combat['end']`: `None` is `combat = None`.
    pub combat: Option<Ms>,
    pub serial: u32,
}
tank_state!(Edwina, |state, shift| {
    if let Some(end) = &mut state.combat {
        shift(end);
    }
    if let Some(channel) = &mut state.channel {
        for slow in &mut channel.slows {
            shift(&mut slow.end);
        }
    }
});

/// The timed events of an Edwina.
#[derive(Clone, Debug)]
pub(crate) enum EdwinaEvent {
    /// `edwina_idle`: the check each second out of combat.
    Idle { generation: u32 },
    /// `edwina_aura`: one tick of the aura of the E.
    Aura { token: u32, index: i64 },
    /// `edwina_guard_heal`: one heal of the R.
    GuardHeal { generation: u32, version: u32 },
    /// `edwina_sword`: the prepared sword falls.
    Sword { token: u32 },
    /// `edwina_field`: one tick of the field of the sword (the cast dictionary).
    Field {
        start: Point,
        dest: Point,
        power: Decimal,
        generation: u32,
        id: u32,
        end: Ms,
        index: i64,
    },
}
tank_state!(EdwinaEvent, |event, shift| {
    if let EdwinaEvent::Field { end, .. } = event {
        shift(end);
    }
});

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    interrupt,
    on_spawn,
    on_combat,
    block_hit,
    blocked,
    speed,
    reject_buff,
    cc_immune,
    on_bullet_hit,
    flag,
    resource,
    resume_cooldown,
    resume_actor,
    mp: true,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(341_100),
        1 => Some(341_201),
        2 => Some(341_301),
        10 => Some(341_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Edwina::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Edwina> {
    arena.actors[i].state::<Edwina>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Edwina> {
    arena.actors[i].state_mut::<Edwina>()
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let most = actor.stat_int("iMp")?;
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

/// The body of `_cooldown(slot)`: the E has another skill while the aura is on.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 1 && state(arena, i)?.channel.is_some() { 341_221 } else { skill };
    Ok(protocol::props(skill as u32, slot, -1, end as u64, 0))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(1, True)` first.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 1 {
        packets.push(changed_packet(arena, i, slot)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// The resource after the speed, and the `ready` part of the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![skill_packet(341_301, start, ready.dest, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

fn skill_packet(skill: i64, start: Point, dest: Point, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, 0, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation) = (actor.id, actor.generation);
    state_mut(arena, i)?.combat = None;
    arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(EdwinaEvent::Idle { generation })));
    let mut packets = Vec::new();
    for template in [341_101, 341_102, 341_103, 341_104] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.push(changed_packet(arena, i, 1)?);
    Ok(packets)
}

fn on_combat(arena: &mut Arena, i: usize, now: Ms) -> R<()> {
    if arena.actors[i].alive() {
        state_mut(arena, i)?.combat = Some(now + 5000);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn block_hit(
    arena: &mut Arena,
    i: usize,
    _key: &AttackKey,
    amount: &Decimal,
    now: Ms,
    _basic: bool,
    _periodic: bool,
    _source: Option<usize>,
) -> R<(bool, Vec<Out>)> {
    if *amount > Decimal::zero() {
        on_combat(arena, i, now)?;
    }
    Ok((false, Vec::new()))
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

fn reject_buff(arena: &mut Arena, i: usize, _template: i64, source: usize, _: Ms) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() && arena.actors[source].camp != arena.actors[i].camp)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() || arena.base_cc_immune(i, now, slow)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Channel => state.channel.is_some(),
        _ => false,
    })
}

/// `_end_channel(now)`: the aura of the E stops.
fn end_channel(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.channel.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.channel = None;
    let wait = arena.skill_cooldown(i, 1000, 1)?;
    arena.actors[i].set_cooldown(1, now + wait);
    let mut packets = Vec::new();
    for template in [341_201, 341_202, 341_203, 341_204] {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.push(changed_packet(arena, i, 1)?);
    packets.push(cooldown_packet(arena, i, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if arena.actors[i].alive() {
        return Ok(Vec::new()); // Mobile E persists through crowd control; Space is protected.
    }
    state_mut(arena, i)?.ready = None;
    arena.actors[i].ext.damage_immune = false;
    let mut packets = end_channel(arena, i, now)?;
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, _target: usize, _now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    if actor.alive() && flight.source_generation == actor.generation {
        return resource(arena, i, 5);
    }
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<EdwinaEvent>() else {
        return Err(ArenaError::Failure(format!("not an Edwina event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        EdwinaEvent::Idle { generation } => {
            if !arena.actors[i].alive() || generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(EdwinaEvent::Idle { generation })));
            let state = state(arena, i)?;
            let idle = state.channel.is_none()
                && state.ready.is_none()
                && !arena.has(i, 341_401, now)
                && state.combat.is_none_or(|end| now >= end);
            let mut packets = Vec::new();
            for template in [341_111, 341_112] {
                if idle && !arena.has(i, template, now) {
                    packets.extend(arena.buff(i, template, now, None, None, None)?);
                }
                if !idle {
                    packets.extend(arena.remove_buff(i, template, now)?);
                }
            }
            if idle {
                let amount = arena.actors[i].max_hp.mul(&dec(".03"), &CTX)?;
                packets.extend(arena.restore_hp(i, &amount, now)?);
                packets.extend(resource(arena, i, 5)?);
            }
            Ok(packets)
        }
        EdwinaEvent::Aura { token, index } => {
            if state(arena, i)?.channel.as_ref().is_none_or(|cast| cast.token != token) || !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            if arena.actors[i].ext.mp < 10 {
                return end_channel(arena, i, now);
            }
            let mut packets = resource(arena, i, -10)?;
            // The events hold the aura dictionary: keep its slows even if the aura ends now.
            let mut slows = state(arena, i)?.channel.as_ref().map(|cast| cast.slows.clone()).unwrap_or_default();
            if index % 2 == 0 {
                let start = arena.position_at(i, now);
                for target in enemies(arena, i, true)? {
                    if dist(start, arena.position_at(target, now)) > 144.0 {
                        continue;
                    }
                    let raw = arena.combat_stat(i, Stat::EnergyAttack, now)?.mul(&dec("1.52"), &CTX)?;
                    let mut opts = DamageOpts::new(target, School::Energy);
                    opts.lifesteal = dec(".3");
                    packets.extend(arena.damage_with(i, raw, now, opts)?.0);
                    let key = (arena.actors[target].id, arena.actors[target].generation);
                    let count = slows
                        .iter()
                        .find(|slow| slow.key == key)
                        .filter(|slow| slow.end >= now)
                        .map_or(0, |slow| slow.count);
                    let stacks = 2.min(count + 1);
                    packets.extend(arena.buff(i, 341_212, now, Some(key.0), Some(1000), Some(stacks))?);
                    if arena.has(target, 341_212, now) {
                        match slows.iter_mut().find(|slow| slow.key == key) {
                            Some(slow) => {
                                slow.count = stacks;
                                slow.end = now + 1000;
                            }
                            None => slows.push(Slow {
                                key,
                                count: stacks,
                                end: now + 1000,
                            }),
                        }
                    }
                }
                if let Some(cast) = state_mut(arena, i)?.channel.as_mut().filter(|cast| cast.token == token) {
                    cast.slows = slows;
                }
            }
            let event = EdwinaEvent::Aura { token, index: index + 1 };
            arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(event)));
            Ok(packets)
        }
        EdwinaEvent::GuardHeal { generation, version } => {
            let actor = &arena.actors[i];
            if !actor.alive() || actor.generation != generation || actor.buff_versions.get(&341_401) != Some(&version) {
                return Ok(Vec::new());
            }
            let amount = actor.max_hp.mul(&dec(".03"), &CTX)?;
            let mut packets = arena.restore_hp(i, &amount, now)?;
            packets.extend(resource(arena, i, 10)?);
            Ok(packets)
        }
        EdwinaEvent::Sword { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            arena.actors[i].ext.damage_immune = false;
            let mut packets = arena.remove_buff(i, 341_321, now)?;
            packets.push(skill_packet(341_301, cast.start, cast.dest, id, 0)?);
            let raw = cast.power.mul(&dec("2.23"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if in_strip(arena.position_at(target, now), cast.start, cast.dest, 600.0, 150.0) {
                    packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Energy))?.0);
                }
            }
            let (ident, packet) = arena.add_object(i, 341_302, cast.start)?;
            packets.push(packet);
            for index in 1..=12 {
                let event = EdwinaEvent::Field {
                    start: cast.start,
                    dest: cast.dest,
                    power: cast.power.clone(),
                    generation: cast.generation,
                    id: ident,
                    end: now + 6000,
                    index,
                };
                arena.queue_actor(id, now + index * 500, ActorEvent::Kit(Box::new(event)));
            }
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        EdwinaEvent::Field {
            start,
            dest,
            power,
            generation,
            id: object,
            end,
            index,
        } => {
            let mut packets = Vec::new();
            let raw = power.mul(&dec(".82"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if in_strip(arena.position_at(target, now), start, dest, 600.0, 150.0) {
                    let target_id = arena.actors[target].id;
                    let mut opts = DamageOpts::new(target, School::Energy);
                    opts.periodic = true;
                    packets.extend(arena.damage_with(i, raw.clone(), now, opts)?.0);
                    packets.extend(arena.buff(i, 341_311, now, Some(target_id), Some(550), None)?);
                    packets.extend(arena.buff(i, 341_312, now, Some(target_id), Some(550), None)?);
                }
            }
            let actor = &arena.actors[i];
            if actor.alive()
                && actor.generation == generation
                && in_strip(arena.position_at(i, now), start, dest, 600.0, 150.0)
            {
                let duration = 550.min(1.max(end - now));
                packets.extend(arena.buff(i, 341_313, now, None, Some(duration), None)?);
                if index % 2 == 0 {
                    let amount = arena.actors[i].max_hp.mul(&dec(".03"), &CTX)?;
                    packets.extend(arena.restore_hp(i, &amount, now)?);
                    packets.extend(resource(arena, i, 15)?);
                }
            }
            if index == 12 {
                packets.extend(arena.remove_object(object, false)?);
            }
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive()
        || state(arena, i)?.ready.is_some()
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if slot != 10 && arena.blocked(i, false, now)? {
        return Ok(Vec::new());
    }
    if slot == 1 && state(arena, i)?.channel.is_some() {
        return end_channel(arena, i, now);
    }
    if matches!(slot, 0 | 2 | 10) && (start == dest || !arena.map.inside(dest)) {
        return Ok(Vec::new());
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 1000,
        2 => arena.skill_cooldown(i, 25000, 2)?,
        _ => arena.skill_cooldown(i, 10000, 10)?,
    };
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        packets.extend(arena.shoot_with(i, skill, start, dest, now, power, opts)?);
        return Ok(packets);
    }
    if slot == 1 {
        if arena.actors[i].ext.mp < 10 {
            arena.actors[i].set_cooldown(1, now);
            return Ok(Vec::new());
        }
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.channel = Some(Channel {
                token: state.serial,
                generation,
                slows: Vec::new(),
            });
            state.serial
        };
        for template in [341_201, 341_202, 341_203, 341_204] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(EdwinaEvent::Aura { token, index: 1 })));
        packets.push(changed_packet(arena, i, 1)?);
        return Ok(packets);
    }
    if slot == 10 {
        let endpoint = aimed(start, dest, 336.0, true);
        let (origin, stopped) = arena.prepare_displacement(i, now)?;
        let origin = if stopped.is_empty() { start } else { origin };
        let duration = arena.set_motion(i, origin, endpoint, 600, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let version = arena.actors[i].buff_versions.get(&341_401).copied().unwrap_or(0) + 1;
        for offset in (500..=2500).step_by(500) {
            let event = EdwinaEvent::GuardHeal { generation, version };
            arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(event)));
        }
        for template in [341_401, 341_402, 341_403, 341_404] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        packets.extend(stopped);
        let end = arena.actors[i].motion.map_or(endpoint, |motion| motion.dest);
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(end, 600, 3, id)?],
            ..Default::default()
        })?);
        return Ok(packets);
    }
    let (origin, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { origin };
    arena.actors[i].motion = None;
    let sword_dest = aimed(start, dest, 600.0, true);
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.ready = Some(Sword {
            token: state.serial,
            start,
            dest: sword_dest,
            power,
            generation,
        });
        state.serial
    };
    arena.actors[i].ext.damage_immune = true;
    arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(EdwinaEvent::Sword { token })));
    packets.extend(arena.buff(i, 341_321, now, None, Some(500), None)?);
    packets.push(skill_packet(341_301, start, sword_dest, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(stopped);
    Ok(packets)
}

/// `actor.channel is not None` (for the bot kit).
pub(crate) fn channel(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.channel.is_some())
}
