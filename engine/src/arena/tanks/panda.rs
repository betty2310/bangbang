//! The skills of the Panda tank (`server/panda_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{pack_i16, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of the Panda.
pub(crate) const TANK: i64 = 10_000_003;

/// `ready`: the skill of slot 1 or 2 that the tank prepares. After the start of slot 2
/// the same dictionary is the `aura`.
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub power: Decimal,
    pub generation: u32,
    pub dest: Point,
    /// `target` and `target_generation` of slot 2.
    pub target: Option<(Id, u32)>,
    /// `end` of the aura of slot 2.
    pub end: Ms,
}

/// `roll`: the roll of slot 10.
#[derive(Clone, Debug)]
pub(crate) struct Roll {
    pub token: u32,
    pub start: Point,
    pub dest: Point,
    pub began: Ms,
    pub previous: Ms,
    pub duration: Ms,
    pub hit: Vec<Id>,
    pub power: Decimal,
}

/// The state of a Panda (`PandaActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Panda {
    pub ready: Option<Cast>,
    pub aura: Option<Cast>,
    pub roll: Option<Roll>,
    pub serial: u32,
}
tank_state!(Panda, |state, shift| {
    for cast in [&mut state.ready, &mut state.aura].into_iter().flatten() {
        shift(&mut cast.end);
    }
    if let Some(roll) = &mut state.roll {
        shift(&mut roll.began);
        shift(&mut roll.previous);
    }
});

/// The timed events of a Panda.
#[derive(Clone, Debug)]
pub(crate) enum PandaEvent {
    /// `prepared`: the prepared skill starts.
    Prepared { token: u32 },
    /// `aura_tick`: one hit of the aura of slot 2.
    AuraTick { token: u32 },
    /// `aura_end`: the aura of slot 2 ends.
    AuraEnd { token: u32 },
    /// `roll_tick`: one step of the roll of slot 10.
    RollTick { token: u32 },
}
tank_state!(PandaEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    on_bullet_hit,
    interrupt,
    on_death,
    on_damage,
    blocked,
    flag,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(301_100),
        1 => Some(301_201),
        2 => Some(301_301),
        10 => Some(301_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Panda::default()));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Panda> {
    arena.actors[i].state::<Panda>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Panda> {
    arena.actors[i].state_mut::<Panda>()
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Roll => state.roll.is_some(),
        _ => false,
    })
}

/// The cooldown of slot 2 after the aura or after a cancel.
fn space_cooldown(arena: &mut Arena, i: usize, now: Ms) -> R<Out> {
    let wait = arena.skill_cooldown(i, 20000, 2)?;
    arena.actors[i].set_cooldown(2, now + wait);
    cooldown_packet(arena, i, 2)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let alive = arena.actors[i].alive();
    let id = arena.actors[i].id;
    let ready = state(arena, i)?.ready.as_ref().map(|cast| cast.slot);
    if let Some(slot) = ready.filter(|slot| *slot != 1 || !alive) {
        state_mut(arena, i)?.ready = None;
        let mut writer = Writer::new();
        writer.u32(id).u32(slot_skill(slot).unwrap_or(0) as u32);
        packets.push(Out::new(1583, writer.finish()));
        if slot == 2 {
            packets.push(space_cooldown(arena, i, now)?);
        }
    }
    if state(arena, i)?.roll.is_some() {
        state_mut(arena, i)?.roll = None;
        arena.actors[i].forced_until = now;
        packets.extend(arena.remove_buff(i, 301_403, now)?);
    }
    // Slot 2 is an aura that moves with the tank, not a channel.
    if !arena.actors[i].alive() && state(arena, i)?.aura.is_some() {
        state_mut(arena, i)?.aura = None;
        packets.push(space_cooldown(arena, i, now)?);
    }
    Ok(packets)
}

fn on_death(arena: &mut Arena, i: usize) -> R<()> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.aura = None;
    state.roll = None;
    Ok(())
}

/// `on_bullet_hit`: a basic attack that hits heals 1 % (also for a bot).
fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, _target: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    if flight.template == 301_100 && actor.alive() && flight.source_generation == actor.generation {
        let amount = actor.max_hp.mul(&dec(".01"), &CTX)?;
        return arena.restore_hp(i, &amount, now);
    }
    Ok(Vec::new())
}

/// `on_damage`: in the aura, energy damage shoots back with half of the attack power
/// of the attacker at the hit.
#[allow(clippy::too_many_arguments)]
fn on_damage(
    arena: &mut Arena,
    i: usize,
    source: usize,
    hit: &HitResult,
    now: Ms,
    school: School,
    reflected: bool,
    attacker_ap: &Decimal,
) -> R<Vec<Out>> {
    let Some(end) = state(arena, i)?.aura.as_ref().map(|aura| aura.end) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive()
        || now >= end
        || school != School::Energy
        || reflected
        || hit.potential_damage <= Decimal::zero()
        || !arena.actors[source].alive()
    {
        return Ok(Vec::new());
    }
    let (start, dest) = (arena.position_at(i, now), arena.position_at(source, now));
    let raw = attacker_ap.mul(&dec(".5"), &CTX)?;
    let mut opts = ShootOpts::new(School::Physical);
    opts.target = Some(source);
    opts.reflected = true;
    opts.lifesteal = Decimal::one();
    arena.shoot_with(i, 301_331, start, dest, now, raw, opts)
}

/// `_cleanse(now)`: the own negative buffs, stuns and roots end.
fn cleanse(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    let keys: Vec<(Id, i64)> = arena.active_buffs.keys().copied().collect();
    for (owner, template) in keys {
        if owner != id {
            continue;
        }
        let row = arena.buff_row(template)?;
        if row.get("iAspect") == Some("-1") || matches!(row.int("nEffectType")?, 30 | 36) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    Ok(packets)
}

/// `_targets(now, radius)`: the enemies that an area can hit.
fn targets(arena: &Arena, i: usize, now: Ms, radius: Option<f64>) -> R<Vec<usize>> {
    let start = arena.position_at(i, now);
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if actor.camp != camp
            && actor.alive()
            && arena.is_area_targetable(j)?
            && radius.is_none_or(|radius| dist(start, arena.position_at(j, now)) <= radius)
        {
            found.push(j);
        }
    }
    Ok(found)
}

/// `_space_target(ident, now)`: the target of slot 2, when it is valid.
fn space_target(arena: &Arena, i: usize, ident: Option<Id>, now: Ms) -> R<Option<usize>> {
    let Some(target) = ident.and_then(|ident| arena.find(ident)) else {
        return Ok(None);
    };
    let victim = &arena.actors[target];
    if victim.camp == arena.actors[i].camp || !victim.alive() || arena.is_untargetable(target)? {
        return Ok(None);
    }
    let types = arena.buff_types(target, now)?;
    if types.contains(&26) && !types.contains(&32) {
        return Ok(None);
    }
    let range = arena.skill_row(301_301)?.int("iRange")? as f64;
    if dist(arena.position_at(i, now), arena.position_at(target, now)) > range {
        return Ok(None);
    }
    Ok(Some(target))
}

/// `_pull(target, now)`: slot 1 pulls an enemy to the tank.
fn pull(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let start = arena.position_at(i, now);
    let current = arena.position_at(target, now);
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? || dist(start, current) <= 72.0 {
        return Ok(Vec::new());
    }
    // The full path of a dash that stops decides the origin.
    let origin = arena.stop_position(target, now);
    let distance = dist(start, origin);
    let mut dest = if distance > 72.0 { point_at(start, origin, 72.0 / distance) } else { origin };
    if let Some(wall) = arena.map.wall_contact(origin, dest, TANK_CONTACT_RADIUS, &[], false) {
        let fraction = wall - 0.001;
        dest = point_at(origin, dest, if fraction > 0.0 { fraction } else { 0.0 });
    }
    let position = arena.move_destination(target, origin, dest)?;
    arena.actors[target].position = position;
    arena.actors[target].motion = None;
    let mut packets = arena.interrupt(target, now)?;
    let (position, target_id) = (arena.actors[target].position, arena.actors[target].id);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(position, 0, 5, target_id)?],
        ..Default::default()
    })?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<PandaEvent>() else {
        return Err(ArenaError::Failure(format!("not a Panda event: {event:?}")));
    };
    match *event {
        PandaEvent::Prepared { token } => prepared(arena, i, now, token),
        PandaEvent::AuraTick { token } | PandaEvent::AuraEnd { token } => {
            let Some(cast) = state(arena, i)?.aura.clone() else {
                return Ok(Vec::new());
            };
            if cast.token != token || !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            if matches!(event, PandaEvent::AuraEnd { .. }) {
                state_mut(arena, i)?.aura = None;
                return Ok(vec![space_cooldown(arena, i, now)?]);
            }
            let mut packets = Vec::new();
            for target in targets(arena, i, now, Some(192.0))? {
                let mut opts = DamageOpts::new(target, School::Physical);
                opts.lifesteal = Decimal::one();
                packets.extend(arena.damage_with(i, cast.power.mul(&dec(".25"), &CTX)?, now, opts)?.0);
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 301_312, now, Some(target_id), None, None)?);
            }
            Ok(packets)
        }
        PandaEvent::RollTick { token } => roll_tick(arena, i, now, token),
    }
}

/// The event `prepared`: slot 1 (cleanse, shield and pull) or slot 2 (the jump and
/// the aura) starts.
fn prepared(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut cast) = state(arena, i)?.ready.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != token || !actor.alive() || cast.generation != actor.generation {
        return Ok(Vec::new());
    }
    let id = actor.id;
    state_mut(arena, i)?.ready = None;
    let start = arena.position_at(i, now);
    if cast.slot == 1 {
        let mut packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(301_201, start, start, id, id, 0)?],
            ..Default::default()
        })?];
        packets.extend(cleanse(arena, i, now)?);
        let amount = arena.actors[i].max_hp.mul(&dec(".15"), &CTX)?;
        packets.extend(arena.add_shield(i, 301_201, amount, now, None, None)?);
        for target in targets(arena, i, now, Some(192.0))? {
            // The effects are pull, stun, then damage: a kill first would skip the pull.
            packets.extend(pull(arena, i, target, now)?);
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 301_204, now, Some(target_id), None, None)?);
            let raw = cast.power.mul(&dec("1.57"), &CTX)?;
            packets.extend(arena.damage(i, &raw, now, target, School::Physical, false, None)?.0);
            // Damage can end the match and stop all actors.
            if arena.pk.finished {
                break;
            }
        }
        return Ok(packets);
    }
    let target = space_target(arena, i, cast.target.map(|(ident, _)| ident), now)?;
    let Some(target) = target.filter(|&t| Some(arena.actors[t].generation) == cast.target.map(|(_, g)| g)) else {
        let mut writer = Writer::new();
        writer.u32(id).u32(301_301);
        let mut packets = vec![Out::new(1583, writer.finish())];
        packets.push(space_cooldown(arena, i, now)?);
        return Ok(packets);
    };
    let target_pos = arena.position_at(target, now);
    let dest = arena.move_destination(i, start, target_pos)?;
    arena.actors[i].position = dest;
    arena.actors[i].motion = None;
    cast.end = now + 5000;
    let (power, cast_token) = (cast.power.clone(), cast.token);
    state_mut(arena, i)?.aura = Some(cast);
    // The jump must reach the tank too: the client turns SERVER5 at speed 0 into S1554
    // before the effect of the skill.
    let target_id = arena.actors[target].id;
    let mut packets = vec![scene(Scene {
        moves: vec![protocol::move_event(dest, 0, 5, id)?],
        skills: vec![protocol::skill_event(301_301, start, dest, target_id, id, 0)?],
        ..Default::default()
    })?];
    for template in [301_303, 301_305, 301_306] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    let mut opts = DamageOpts::new(target, School::Physical);
    opts.lifesteal = Decimal::one();
    packets.extend(arena.damage_with(i, power.mul(&dec("2.33"), &CTX)?, now, opts)?.0);
    packets.extend(arena.buff(i, 301_302, now, Some(target_id), None, None)?);
    for offset in (250..=5000).step_by(250) {
        let event = PandaEvent::AuraTick { token: cast_token };
        arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(event)));
    }
    let event = PandaEvent::AuraEnd { token: cast_token };
    arena.queue_actor(id, now + 5000, ActorEvent::Kit(Box::new(event)));
    Ok(packets)
}

/// The event `roll_tick`: the roll hits each enemy on its path one time.
fn roll_tick(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut roll) = state(arena, i)?.roll.clone() else {
        return Ok(Vec::new());
    };
    if roll.token != token || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let start = point_at(roll.start, roll.dest, (roll.previous - roll.began) as f64 / roll.duration as f64);
    let end = arena.position_at(i, now);
    let mut packets = Vec::new();
    for target in targets(arena, i, now, None)? {
        let target_id = arena.actors[target].id;
        if roll.hit.contains(&target_id) {
            continue;
        }
        if arena.actor_contact(start, end, target, roll.previous, now, TANK_CONTACT_RADIUS).is_some() {
            roll.hit.push(target_id);
            if let Some(current) = state_mut(arena, i)?.roll.as_mut().filter(|current| current.token == token) {
                current.hit.push(target_id);
            }
            // The effects 301411, 301412, then 301413.
            packets.extend(arena.buff(i, 301_411, now, Some(target_id), None, None)?);
            packets.extend(arena.buff(i, 301_412, now, Some(target_id), None, None)?);
            let raw = roll.power.mul(&dec("1.71"), &CTX)?;
            packets.extend(arena.damage(i, &raw, now, target, School::Physical, false, None)?.0);
        }
    }
    if now >= roll.began + roll.duration {
        state_mut(arena, i)?.roll = None;
        packets.extend(arena.remove_buff(i, 301_403, now)?);
    } else {
        if let Some(current) = state_mut(arena, i)?.roll.as_mut().filter(|current| current.token == token) {
            current.previous = now;
        }
        let id = arena.actors[i].id;
        let due = (now + 20).min(roll.began + roll.duration);
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(PandaEvent::RollTick { token })));
    }
    Ok(packets)
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let Some(ready) = (if stage == Resume::Presentation { state(arena, i)?.ready.as_ref() } else { None }) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    let target = match ready.target {
        Some((ident, _)) => ident,
        None if ready.slot == 2 => arena.enemy(i)?.map_or(0, |enemy| arena.actors[enemy].id),
        None => 0,
    };
    let skill = slot_skill(ready.slot).unwrap_or(0) as u32;
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(skill, start, ready.dest, target, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `PandaActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive()
        || state(arena, i)?.ready.is_some()
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    // iUseInStun=1: slot 1 cleanses under hard control too.
    if slot != 1 && arena.base_blocked(i, Action::Attack, now)? {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut dest = dest;
    let mut target = None;
    if slot == 2 {
        target = space_target(arena, i, Some(target_id), now)?;
        let Some(position) = target.filter(|_| state(arena, i).is_ok_and(|state| state.aura.is_none())) else {
            return Ok(Vec::new());
        };
        dest = arena.position_at(position, now);
    } else if (slot == 0 || slot == 10) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let wait = if slot == 0 {
        arena.fire_interval(i, now)?
    } else {
        arena.skill_row(skill)?.int("iCoolTime")?
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, 301_100, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 10 {
        let dest = point_at(start, dest, 336.0 / dist(start, dest));
        let mut dest = arena.map.clamp_tank_position(dest);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        if let Some(wall) = arena.map.wall_contact(body, dest, TANK_CONTACT_RADIUS, &[], false) {
            let fraction = wall - 0.001;
            dest = point_at(body, dest, if fraction > 0.0 { fraction } else { 0.0 });
        }
        let dest = round_point(dest);
        let duration = arena.set_motion(i, body, dest, 720, now, 4)?;
        let dest = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
        arena.actors[i].forced_until = now + duration;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.roll = Some(Roll {
                token: state.serial,
                start: body,
                dest,
                began: now,
                previous: now,
                duration,
                hit: Vec::new(),
                power,
            });
            state.serial
        };
        arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(PandaEvent::RollTick { token })));
        let movement = scene(Scene {
            moves: vec![protocol::move_event(dest, pack_i16(720)?, 4, id)?],
            skills: vec![protocol::skill_event(301_401, start, dest, 0, id, 0)?],
            ..Default::default()
        })?;
        let mut packets = vec![cooldown_packet(arena, i, 10)?];
        packets.extend(arena.buff(i, 301_403, now, None, None, None)?);
        if stopped.is_empty() {
            let mut all = vec![movement];
            all.extend(packets);
            return Ok(all);
        }
        packets.extend(stopped);
        packets.push(movement);
        return Ok(packets);
    }
    let row = arena.skill_row(skill)?;
    let (cool_time, ready_time) = (row.int("iCoolTime")?, row.int("iReadyTime")?);
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { body };
    arena.actors[i].motion = None;
    let mut packets = if state(arena, i)?.roll.is_some() { interrupt(arena, i, now, false)? } else { Vec::new() };
    let generation = arena.actors[i].generation;
    let space = match target {
        Some(position) if slot == 2 => Some((arena.actors[position].id, arena.actors[position].generation)),
        _ => None,
    };
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.ready = Some(Cast {
            token: state.serial,
            slot,
            power,
            generation,
            dest,
            target: space,
            end: 0,
        });
        state.serial
    };
    if slot == 2 {
        let wait = arena.skill_cooldown(i, cool_time, 2)?;
        arena.actors[i].set_cooldown(2, now + ready_time + 5000 + wait);
    }
    arena.queue_actor(id, now + ready_time, ActorEvent::Kit(Box::new(PandaEvent::Prepared { token })));
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(start, 0, 5, id)?],
        skills: vec![protocol::skill_event(skill as u32, start, dest, target_id, id, 1)?],
        ..Default::default()
    })?);
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(stopped);
    Ok(packets)
}
