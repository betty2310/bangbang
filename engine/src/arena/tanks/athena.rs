//! The skills of the Athena tank (`server/athena_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::bots::observable;
use super::super::{dec, ActorEvent, Arena, ArenaError, AthenaGrant, Id, Ms, Out, CTX, R};
use super::{Action, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Athena.
pub(crate) const TANK: i64 = 10_000_085;

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// The cast dictionary of slot 1, 2 or 10.
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub target: Id,
    pub target_generation: u32,
    pub power: Decimal,
    pub max_hp: Decimal,
    pub dest: Point,
}

/// The state of an Athena (`AthenaActions`). The resource is `Ext::mp`.
#[derive(Clone, Debug)]
pub(crate) struct Athena {
    pub r_count: i64,
    pub r_next_charge: Ms,
    /// `ready`: the shield of slot 1 that the tank prepares.
    pub ready: Option<Cast>,
    pub serial: u32,
}
tank_state!(Athena, |state, shift| shift(&mut state.r_next_charge));

/// The timed events of an Athena.
#[derive(Clone, Debug)]
pub(crate) enum AthenaEvent {
    /// `athena_mp`: the resource grows each 3 s.
    Mp { generation: u32 },
    /// `athena_hot`: one heal of the passive skill.
    Hot { generation: u32, version: u32, amount: Decimal },
    /// `athena_e`: the prepared shield of slot 1 (the target is in the cast dictionary).
    E { token: u32, target: Id },
    /// `athena_blessing`: the heal at the end of slot 2.
    Blessing {
        target: Id,
        generation: u32,
        version: u32,
        amount: Decimal,
    },
    /// `athena_mark`: the burst of the mark of slot 10.
    Mark {
        target: Id,
        target_generation: u32,
        power: Decimal,
        version: u32,
    },
}
tank_state!(AthenaEvent);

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
    flag,
    resource,
    resume_actor,
    mp: true,
    charge_slots: &[10],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(359_100),
        1 => Some(359_201),
        2 => Some(359_301),
        10 => Some(359_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Athena {
        r_count: 3,
        r_next_charge: 0,
        ready: None,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Athena> {
    arena.actors[i].state::<Athena>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Athena> {
    arena.actors[i].state_mut::<Athena>()
}

/// The scene packet with the resource of an actor.
pub(crate) fn mp_packet(id: Id, mp: i64) -> R<Out> {
    let mut writer = Writer::new();
    writer.u32(id).i32(mp as i32);
    scene(Scene {
        mp: vec![writer.finish()],
        ..Default::default()
    })
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new());
    }
    let most = actor.stat_int("iMp")?;
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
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

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation, mp) = (actor.id, actor.generation, actor.ext.mp);
    arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(AthenaEvent::Mp { generation })));
    let mut packets = arena.buff(i, 359_101, now, None, None, None)?;
    packets.push(mp_packet(id, mp)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 1, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    loop {
        let next = state(arena, i)?.r_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.r_count + 1).min(3);
        let next = if count < 3 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.r_count = count;
        state.r_next_charge = next;
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_speed(now)`: the tank does not move while it prepares the shield.
fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() || arena.base_blocked(i, action, now)?)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.ready.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let mut writer = Writer::new();
    writer.u32(arena.actors[i].id).u32(359_201);
    let mut packets = vec![Out::new(1583, writer.finish())];
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The `ready` part of the presentations of `resume_packets`, and the resource after
/// the speed.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![scene(Scene {
                skills: vec![protocol::skill_event(359_201, start, ready.dest, ready.target, actor.id, 1)?],
                ..Default::default()
            })?])
        }
        _ => Ok(Vec::new()),
    }
}

/// `actor.hp / actor.max_hp`.
fn ratio(arena: &Arena, j: usize) -> R<Decimal> {
    let actor = &arena.actors[j];
    Ok(actor.hp.div(&actor.max_hp, &CTX)?)
}

/// `_passive(power, now)`: a heal on the weakest tank of the camp, and the heal over
/// time of Athena.
fn passive(arena: &mut Arena, i: usize, power: &Decimal, now: Ms) -> R<Vec<Out>> {
    let (camp, id) = (arena.actors[i].camp, arena.actors[i].id);
    let pos = arena.position_at(i, now);
    let mut best: Option<(Decimal, Id, usize)> = None;
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if !(actor.alive() && actor.camp == camp && actor.id >> 26 == 0 && dist(pos, arena.position_at(j, now)) <= 300.0) {
            continue;
        }
        let key = (ratio(arena, j)?, actor.id);
        let better = match &best {
            None => true,
            Some((least, ident, _)) => key.0 < *least || (key.0 == *least && key.1 < *ident),
        };
        if better {
            best = Some((key.0, key.1, j));
        }
    }
    let mut packets = Vec::new();
    if let Some((_, target_id, target)) = best {
        let dest = arena.position_at(target, now);
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(359_111, pos, dest, target_id, id, 0)?],
            ..Default::default()
        })?);
        packets.extend(arena.buff(i, 359_112, now, Some(target_id), None, None)?);
        let amount = power.mul(&dec("1.5"), &CTX)?;
        packets.extend(arena.restore_hp(target, &amount, now)?);
    }
    packets.extend(arena.buff(i, 359_113, now, None, None, None)?);
    let version = arena.actors[i]
        .buff_versions
        .get(&359_113)
        .copied()
        .ok_or_else(|| ArenaError::Failure("buff 359113 has no version".into()))?;
    let generation = arena.actors[i].generation;
    let amount = power.mul(&dec(".3"), &CTX)?;
    for step in 1..=5 {
        let event = AthenaEvent::Hot {
            generation,
            version,
            amount: amount.clone(),
        };
        arena.queue_actor(id, now + 400 * step, ActorEvent::Kit(Box::new(event)));
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<AthenaEvent>() else {
        return Err(ArenaError::Failure(format!("not an Athena event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    match event.clone() {
        AthenaEvent::Mp { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(AthenaEvent::Mp { generation })));
            resource(arena, i, 10)
        }
        AthenaEvent::Hot {
            generation,
            version,
            amount,
        } => {
            let actor = &arena.actors[i];
            if actor.alive() && generation == actor.generation && actor.buff_versions.get(&359_113) == Some(&version) {
                return arena.restore_hp(i, &amount, now);
            }
            Ok(Vec::new())
        }
        AthenaEvent::E { token, .. } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.skill_sealed(i, 1, now)? || arena.base_blocked(i, Action::Attack, now)? {
                return arena.interrupt(i, now);
            }
            state_mut(arena, i)?.ready = None;
            let mut packets = arena.sync_speed(i, now)?;
            let Some(target) = arena.find(cast.target) else {
                return Ok(packets);
            };
            if !arena.actors[target].alive() || arena.actors[target].generation != cast.target_generation {
                return Ok(packets);
            }
            let (start, dest) = (arena.position_at(i, now), arena.position_at(target, now));
            packets.push(scene(Scene {
                skills: vec![protocol::skill_event(359_201, start, dest, cast.target, id, 0)?],
                ..Default::default()
            })?);
            packets.extend(arena.cleanse(target, now)?);
            let previous = arena.actors[target].buff_versions.get(&359_201).copied().unwrap_or(0);
            let amount = cast.max_hp.mul(&dec(".3"), &CTX)?;
            packets.extend(arena.add_shield(target, 359_201, amount, now, Some(i), None)?);
            if arena.has(target, 359_201, now)
                && arena.actors[target].buff_versions.get(&359_201).copied().unwrap_or(0) > previous
            {
                let generation = arena.actors[i].generation;
                arena.actors[target].ext.athena_shield = Some(AthenaGrant {
                    owner: id,
                    generation,
                    absorbed: Decimal::zero(),
                    step: cast.max_hp.mul(&dec(".03"), &CTX)?,
                });
            }
            packets.extend(passive(arena, i, &cast.power, now)?);
            Ok(packets)
        }
        AthenaEvent::Blessing {
            target,
            generation,
            version,
            amount,
        } => {
            let Some(target) = arena.find(target) else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[target];
            if actor.alive() && actor.generation == generation && actor.buff_versions.get(&359_302) == Some(&version) {
                return arena.restore_hp(target, &amount, now);
            }
            Ok(Vec::new())
        }
        AthenaEvent::Mark {
            target,
            target_generation,
            power,
            version,
        } => {
            let Some(target) = arena.find(target) else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[target];
            if !actor.alive()
                || actor.generation != target_generation
                || actor.buff_versions.get(&359_401) != Some(&version)
            {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(target, now);
            let (ident, packet) = arena.add_object(i, 359_701, pos)?;
            arena.queue_actor(id, now + 500, ActorEvent::ObjectExpire(ident));
            let mut packets = vec![packet];
            let raw = power.mul(&dec("1.76"), &CTX)?;
            for enemy in 0..arena.actors.len() {
                let actor = &arena.actors[enemy];
                if !(actor.alive() && actor.camp != camp && dist(pos, arena.position_at(enemy, now)) <= 96.0) {
                    continue;
                }
                let missing = actor.max_hp.sub(&actor.hp, &CTX)?;
                packets.extend(arena.damage(i, &raw, now, enemy, School::Energy, false, None)?.0);
                let extra = missing.mul(&dec(".15"), &CTX)?;
                packets.extend(arena.damage(i, &extra, now, enemy, School::True, false, None)?.0);
            }
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    if slot == 0 {
        if start == dest || !arena.map.inside(dest) {
            return Ok(Vec::new());
        }
        let wait = arena.fire_interval(i, now)?;
        arena.actors[i].set_cooldown(0, now + wait);
        let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        opts.power = Some(power.clone());
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    let target;
    if slot == 1 || slot == 2 {
        let Some(position) = arena.find(target_id) else {
            return Ok(Vec::new());
        };
        let actor = &arena.actors[position];
        if !actor.alive() || actor.camp != camp || dist(start, arena.position_at(position, now)) > 480.0 {
            return Ok(Vec::new());
        }
        target = position;
    } else {
        if state(arena, i)?.r_count == 0 || arena.actors[i].ext.mp < 50 {
            return Ok(Vec::new());
        }
        // Only an enemy that the camp sees now; the scouts are the tanks of the camp.
        let scouts: Vec<usize> = (0..arena.actors.len())
            .filter(|&a| arena.actors[a].alive() && arena.actors[a].camp == camp && !arena.actors[a].is_npc())
            .collect();
        let mut best: Option<((bool, f64, Id), usize)> = None;
        for j in 0..arena.actors.len() {
            let actor = &arena.actors[j];
            if !actor.alive() || actor.camp == camp || arena.is_untargetable(j)? {
                continue;
            }
            let distance = dist(start, arena.position_at(j, now));
            if distance > 600.0 {
                continue;
            }
            let mut seen = false;
            for &scout in &scouts {
                if observable(arena, scout, j, now)? {
                    seen = true;
                    break;
                }
            }
            if !seen {
                continue;
            }
            let key = (actor.id >> 26 != 0, distance, actor.id);
            if best.as_ref().is_none_or(|(least, _)| key.partial_cmp(least) == Some(std::cmp::Ordering::Less)) {
                best = Some((key, j));
            }
        }
        let Some((_, position)) = best else {
            return Ok(Vec::new());
        };
        target = position;
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        1 => 8000,
        2 => 25000,
        _ => 2000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let (target_id, target_generation) = (arena.actors[target].id, arena.actors[target].generation);
    let max_hp = arena.actors[i].max_hp.clone();
    let cast_dest = arena.position_at(target, now);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 1 {
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Cast {
                token: state.serial,
                target: target_id,
                target_generation,
                power: power.clone(),
                max_hp,
                dest: cast_dest,
            });
            state.serial
        };
        arena.actors[i].position = start;
        arena.actors[i].motion = None;
        arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(AthenaEvent::E { token, target: target_id })));
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(359_201, start, cast_dest, target_id, id, 1)?],
            ..Default::default()
        })?);
        packets.extend(arena.sync_speed(i, now)?);
        return Ok(packets);
    }
    packets.push(scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, cast_dest, target_id, id, 0)?],
        ..Default::default()
    })?);
    if slot == 2 {
        let version = arena.actors[target].buff_versions.get(&359_302).copied().unwrap_or(0) + 1;
        let event = AthenaEvent::Blessing {
            target: target_id,
            generation: target_generation,
            version,
            amount: arena.actors[i].max_hp.mul(&dec(".3"), &CTX)?,
        };
        arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(event)));
        packets.extend(arena.buff(i, 359_301, now, Some(target_id), Some(3000), None)?);
        packets.extend(arena.buff(i, 359_302, now, Some(target_id), None, None)?);
    } else {
        state_mut(arena, i)?.r_count -= 1;
        if state(arena, i)?.r_next_charge == 0 {
            let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
            state_mut(arena, i)?.r_next_charge = next;
        }
        packets.extend(resource(arena, i, -50)?);
        packets.extend(arena.buff(i, 359_401, now, Some(target_id), None, None)?);
        if arena.has(target, 359_401, now) {
            let version = arena.actors[target]
                .buff_versions
                .get(&359_401)
                .copied()
                .ok_or_else(|| ArenaError::Failure("buff 359401 has no version".into()))?;
            let event = AthenaEvent::Mark {
                target: target_id,
                target_generation,
                power: power.clone(),
                version,
            };
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(event)));
        }
        packets[0] = cooldown_packet(arena, i, 10)?;
    }
    packets.extend(passive(arena, i, &power, now)?);
    Ok(packets)
}

/// `actor.r_count` (for the bot kit).
pub(crate) fn r_count(arena: &Arena, i: usize) -> R<i64> {
    Ok(state(arena, i)?.r_count)
}
