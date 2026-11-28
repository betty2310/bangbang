//! The skills of the Lu Bu tank (`server/lubu_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol;

use super::super::actor::{expired_bullet, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{blown, end_skill, key_hits, skill_packet, stop_packet, stop_packets};
use super::common::{aimed, enemies, in_cone, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Lu Bu.
pub(crate) const TANK: i64 = 10_000_075;

/// `ready`: the leap of slot 1 or of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub skill: i64,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    /// `object`: the scene object of the leap of slot 2.
    pub object: Option<u32>,
}

/// The state of a Lu Bu (`LuBuActions`). The resource is `Ext::mp`.
#[derive(Clone, Debug, Default)]
pub(crate) struct LuBu {
    pub ready: Option<Ready>,
    pub serial: u32,
}
tank_state!(LuBu);

/// The timed events of a Lu Bu.
#[derive(Clone, Debug)]
pub(crate) enum LuBuEvent {
    /// `lubu_regen`.
    Regen { generation: u32 },
    /// `lubu_arrive`.
    Arrive { token: u32 },
}
tank_state!(LuBuEvent);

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
    reject_buff,
    remove_buff,
    flag,
    resource,
    mp: true,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(349_100),
        1 => Some(349_201),
        2 => Some(349_301),
        10 => Some(349_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(LuBu::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&LuBu> {
    arena.actors[i].state::<LuBu>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut LuBu> {
    arena.actors[i].state_mut::<LuBu>()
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

/// The body of `_cooldown(slot)`: the second E and the empowered basic have their own skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let now = arena.clock();
    let second = slot == 1 && arena.has(i, 349_204, now);
    let enhanced = slot == 0 && arena.has(i, 349_111, now);
    let skill = if second {
        349_211
    } else if enhanced {
        349_121
    } else {
        skill
    };
    Ok(protocol::props(skill as u32, slot, -1, if second { 0 } else { end as u64 }, 0))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(slot, True)` first
/// for the slots 0 and 1.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && (slot == 0 || slot == 1) {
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
            Ok(vec![skill_packet(ready.skill, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation) = (actor.id, actor.generation);
    arena.queue_actor(id, now + 5000, ActorEvent::Kit(Box::new(LuBuEvent::Regen { generation })));
    let mut packets = arena.buff(i, 349_101, now, None, None, None)?;
    packets.push(changed_packet(arena, i, 0)?);
    packets.push(changed_packet(arena, i, 1)?);
    Ok(packets)
}

/// `_empower(now)`: a shield and an empowered basic attack.
fn empower(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let amount = arena.actors[i].max_hp.mul(&dec(".15"), &CTX)?;
    let mut packets = arena.add_shield(i, 349_112, amount, now, None, None)?;
    for template in [349_111, 349_113, 349_114] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.push(changed_packet(arena, i, 0)?);
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 349_111 {
        packets.extend(arena.remove_buff(i, 349_113, now)?);
        packets.extend(arena.remove_buff(i, 349_114, now)?);
        packets.push(changed_packet(arena, i, 0)?);
    }
    if template == 349_204 {
        packets.push(changed_packet(arena, i, 1)?);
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

fn leaping(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.ready.as_ref().is_some_and(|ready| ready.slot == 2))
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(leaping(arena, i)? || arena.base_cc_immune(i, now, slow)?)
}

fn reject_buff(arena: &mut Arena, i: usize, _template: i64, source: usize, _: Ms) -> R<bool> {
    Ok(leaping(arena, i)? && arena.actors[source].camp != arena.actors[i].camp)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.ready.take() else {
        return Ok(Vec::new());
    };
    arena.actors[i].ext.untargetable = false;
    arena.actors[i].ext.damage_immune = false;
    let mut packets = match cast.object {
        Some(object) => arena.remove_object(object, false)?,
        None => Vec::new(),
    };
    packets.push(end_skill(arena.actors[i].id, cast.skill));
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let leap = state(arena, i)?.ready.as_ref().map(|ready| ready.slot);
    if leap.is_some_and(|slot| slot != 2) && arena.skill_sealed(i, 1, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_r_hit(flight, target, now)`.
fn r_hit(arena: &mut Arena, i: usize, flight: &mut Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.damage_with(i, flight.raw.clone(), now, DamageOpts::new(target, School::Physical))?.0;
    let target_id = arena.actors[target].id;
    packets.extend(arena.buff(i, 349_402, now, Some(target_id), None, None)?);
    if arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation {
        packets.extend(resource(arena, i, 20)?);
    }
    Ok(packets)
}

/// `_flight(flight, now)`: the R pierces; the basic shots burst at the first enemy.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 349_401 {
        key_hits(&mut flight);
        return piercing_step(arena, i, flight, now, true, 36.0, |arena, flight, target, now| {
            r_hit(arena, i, flight, target, now)
        });
    }
    if flight.template != 349_100 && flight.template != 349_121 {
        return arena.base_flight(i, flight, now);
    }
    let span = (flight.finish - flight.begin) as f64;
    let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / span);
    let fraction = (now - flight.begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let mut best: Option<(f64, Id, usize)> = None;
    for a in enemies(arena, i, false)? {
        if let Some(hit) = arena.actor_contact(start, end, a, flight.previous, now, TANK_CONTACT_RADIUS) {
            let id = arena.actors[a].id;
            if best.is_none_or(|(h, b, _)| hit < h || (hit == h && id < b)) {
                best = Some((hit, id, a));
            }
        }
    }
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    let enhanced = flight.template == 349_121;
    if let Some((hit, _, target)) = best.filter(|(hit, _, _)| wall.is_none_or(|wall| *hit < wall)) {
        if arena.projectile_blocked(i, target, now)? {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        let center = point_at(start, end, hit);
        let mut landed = false;
        let mut packets = Vec::new();
        let radius = if enhanced { 120.0 } else { 96.0 };
        for victim in enemies(arena, i, true)? {
            if victim == target || dist(center, arena.position_at(victim, now)) <= radius {
                let (result, lost) = arena.damage(i, &flight.raw, now, victim, School::Physical, true, None)?;
                packets.extend(result);
                landed = landed || lost;
            }
        }
        if arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation {
            packets.extend(resource(arena, i, if enhanced { 15 } else { 5 })?);
            if landed && enhanced {
                for slot in [1, 2, 10] {
                    let end = arena.actors[i].cooldown(slot).unwrap_or(0);
                    arena.actors[i].set_cooldown(slot, now.max(end - 1000));
                    packets.push(cooldown_packet(arena, i, slot)?);
                }
            }
        }
        packets.push(blown(flight.id)?);
        return Ok(packets);
    }
    if wall.is_some() {
        return Ok(vec![blown(flight.id)?]);
    }
    if now >= flight.finish {
        return Ok(vec![expired_bullet(flight.id)?]);
    }
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<LuBuEvent>() else {
        return Err(ArenaError::Failure(format!("not a Lu Bu event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match *event {
        LuBuEvent::Regen { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 5000, ActorEvent::Kit(Box::new(LuBuEvent::Regen { generation })));
            resource(arena, i, 10)
        }
        LuBuEvent::Arrive { token } => arrive(arena, i, now, token),
    }
}

/// `lubu_arrive`: the leap lands.
fn arrive(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let id = arena.actors[i].id;
    arena.actors[i].ext.untargetable = false;
    arena.actors[i].ext.damage_immune = false;
    let position = arena.blink_destination(i, cast.start, cast.dest);
    arena.actors[i].position = position;
    arena.actors[i].motion = None;
    let mut packets = vec![stop_packet(arena, id, position)?];
    let first = cast.slot == 1;
    if first {
        packets.push(skill_packet(349_201, cast.start, position, 0, id, 0)?);
    } else {
        // Landing is ITEM_REMOVE: Flash plays SceneItem.szRemoveSwf/Mp3.
        if let Some(object) = cast.object {
            packets.extend(arena.remove_object(object, true)?);
        }
        packets.extend(arena.remove_buff(i, 349_302, now)?);
    }
    let mut landed = false;
    let radius = if first { 168.0 } else { 192.0 };
    let raw = cast.power.mul(&if first { dec("1.55") } else { dec("3.88") }, &CTX)?;
    for target in enemies(arena, i, true)? {
        if dist(position, arena.position_at(target, now)) > radius {
            continue;
        }
        let (result, lost) = arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?;
        packets.extend(result);
        landed = landed || lost;
        let target_id = arena.actors[target].id;
        let templates = if first { [349_205, 349_203] } else { [349_322, 349_323] };
        for template in templates {
            packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
        }
    }
    if first && landed {
        packets.extend(arena.buff(i, 349_204, now, None, None, None)?);
        packets.push(changed_packet(arena, i, 1)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    let second = slot == 1 && arena.has(i, 349_204, now);
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || (!second && arena.actors[i].cooldown(slot).is_some_and(|end| end > now))
    {
        return Ok(Vec::new());
    }
    if !arena.map.inside(dest) || start == dest {
        return Ok(Vec::new());
    }
    let cost = if second {
        0
    } else {
        match slot {
            0 => 0,
            1 => 30,
            2 => 50,
            _ => 20,
        }
    };
    if arena.actors[i].ext.mp < cost {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    if !second {
        let interval = arena.fire_interval(i, now)?;
        let wait = match slot {
            0 => interval,
            1 => 8000,
            2 => 25000,
            _ => 6000,
        };
        let wait = arena.skill_cooldown(i, wait, slot)?;
        arena.actors[i].set_cooldown(slot, now + wait);
    }
    let mut packets = resource(arena, i, -cost)?;
    packets.push(cooldown_packet(arena, i, slot)?);
    if slot == 0 {
        let enhanced = arena.has(i, 349_111, now);
        if enhanced {
            packets.extend(arena.remove_buff(i, 349_111, now)?);
        }
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let (template, raw) = if enhanced {
            (349_121, power.mul(&Decimal::from(2), &CTX)?)
        } else {
            (349_100, power.mul(&Decimal::one(), &CTX)?)
        };
        packets.extend(arena.shoot_with(i, template, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    packets.extend(empower(arena, i, now)?);
    if second {
        packets.extend(arena.remove_buff(i, 349_204, now)?);
        packets.push(skill_packet(349_211, start, dest, 0, id, 0)?);
        let raw = power.mul(&dec("1.58"), &CTX)?;
        for target in enemies(arena, i, true)? {
            if in_cone(arena.position_at(target, now), start, dest, 168.0, 180.0) {
                packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                let actor = &arena.actors[i];
                let heal = actor.max_hp.sub(&actor.hp, &CTX)?.mul(&dec(".15"), &CTX)?;
                packets.extend(arena.restore_hp(i, &heal, now)?);
            }
        }
        return Ok(packets);
    }
    if slot == 10 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.through_walls = true;
        let raw = power.mul(&dec("1.84"), &CTX)?;
        packets.extend(arena.shoot_with(i, 349_401, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    let body = if slot == 1 {
        let (origin, stopped) = arena.prepare_displacement(i, now)?;
        if stopped.is_empty() {
            start
        } else {
            origin
        }
    } else {
        start
    };
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    let dest = arena.blink_destination(i, start, aimed(start, dest, if slot == 1 { 240.0 } else { 720.0 }, false));
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.serial
    };
    let skill = slot_skill(slot).unwrap_or(0);
    let mut ready = Ready {
        token,
        slot,
        skill,
        start,
        dest,
        power,
        object: None,
    };
    if slot == 2 {
        arena.actors[i].ext.untargetable = true;
        arena.actors[i].ext.damage_immune = true;
        let (ident, packet) = arena.add_object(i, 349_311, dest)?;
        ready.object = Some(ident);
        packets.push(packet);
        state_mut(arena, i)?.ready = Some(ready);
        packets.extend(arena.buff(i, 349_302, now, None, None, None)?);
    } else {
        state_mut(arena, i)?.ready = Some(ready);
    }
    let delay = if slot == 1 { 50 } else { 1000 };
    arena.queue_actor(id, now + delay, ActorEvent::Kit(Box::new(LuBuEvent::Arrive { token })));
    packets.push(skill_packet(skill, start, dest, 0, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    stop_packets(arena, id, packets, body, Vec::new())
}

/// `actor.ready['slot']` (for the bot kit).
pub(crate) fn ready_slot(arena: &Arena, i: usize) -> R<Option<u8>> {
    Ok(state(arena, i)?.ready.as_ref().map(|ready| ready.slot))
}
