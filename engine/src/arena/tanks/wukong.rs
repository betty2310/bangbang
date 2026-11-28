//! The skills of the Wukong tank (`server/wukong_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Id, Ms, Out, CTX, R};
use super::common::{aimed, enemies, in_cone};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Wukong.
pub(crate) const TANK: i64 = 10_000_036;

/// The cast dictionary of the empowered sweep (slot 0) or of the spin (slot 10): `ready`.
#[derive(Clone, Debug)]
pub(crate) struct Sweep {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub skill: i64,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The cast dictionary of the vanish (slot 2): `vanish`.
#[derive(Clone, Debug)]
pub(crate) struct Vanish {
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    pub objects: Vec<u32>,
}

/// The state of a Wukong (`WukongActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Wukong {
    pub ready: Option<Sweep>,
    pub vanish: Option<Vanish>,
    pub serial: u32,
}
tank_state!(Wukong);

/// The timed events of a Wukong.
#[derive(Clone, Debug)]
pub(crate) enum WukongEvent {
    /// `wukong_hit`: the prepared sweep or spin hits.
    Hit { token: u32 },
    /// `wukong_land`: the vanish ends.
    Land { token: u32 },
}
tank_state!(WukongEvent);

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
    reject_buff,
    cc_immune,
    remove_buff,
    on_skill_damage,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(310_100),
        1 => Some(310_201),
        2 => Some(310_301),
        10 => Some(310_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Wukong::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Wukong> {
    arena.actors[i].state::<Wukong>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Wukong> {
    arena.actors[i].state_mut::<Wukong>()
}

/// `self.ready or self.vanish`.
fn busy(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.vanish.is_some())
}

/// The body of `_cooldown(slot)`: the empowered sweep has its own skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 0 && arena.has(i, 310_111, arena.clock()) { 310_121 } else { skill };
    Ok(protocol::props(skill as u32, slot, -1, end as u64, 0))
}

/// `_cooldown(slot)`.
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(0, True)` first.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 0 {
        packets.push(changed_packet(arena, i, slot)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 310_101, now, None, None, None)?;
    packets.push(changed_packet(arena, i, 0)?);
    Ok(packets)
}

/// `_empower(now)`: the next basic attack is a sweep.
fn empower(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 310_111, now, None, None, None)?;
    packets.extend(arena.buff(i, 310_112, now, None, None, None)?);
    packets.push(changed_packet(arena, i, 0)?);
    Ok(packets)
}

/// `_stop_packets(packets, position)`: the stop goes after the other packets and
/// before the attributes (1560).
fn stop_packets(arena: &Arena, i: usize, packets: Vec<Out>, position: Point) -> R<Vec<Out>> {
    let stop: Out = protocol::stop_move(arena.scene_id, arena.actors[i].id, position)?.into();
    // A `TargetedPacket` is a tuple: `p != stop` compares only the ID and the body.
    let (attrs, rest): (Vec<Out>, Vec<Out>) = packets.into_iter().partition(|p| p.id == 1560);
    let mut result: Vec<Out> = rest.into_iter().filter(|p| !(p.id == stop.id && p.body == stop.body)).collect();
    result.push(stop);
    result.extend(attrs);
    Ok(result)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 310_111 {
        packets.extend(arena.remove_buff(i, 310_112, now)?);
        packets.push(changed_packet(arena, i, 0)?);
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

fn reject_buff(arena: &mut Arena, i: usize, _template: i64, source: usize, _: Ms) -> R<bool> {
    Ok(state(arena, i)?.vanish.is_some() && arena.actors[source].camp != arena.actors[i].camp)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.vanish.is_some() || arena.base_cc_immune(i, now, slow)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(ready.skill, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

/// `on_skill_damage(source, hit, now)`: the guard of the E shortens the cooldowns and
/// gives a shield.
fn on_skill_damage(arena: &mut Arena, i: usize, _source: usize, hit: &HitResult, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || hit.potential_damage <= Decimal::zero() || !arena.has(i, 310_204, now) {
        return Ok(Vec::new());
    }
    let mut packets = arena.remove_buff(i, 310_204, now)?;
    for slot in [1, 10] {
        let end = arena.actors[i].cooldown(slot).unwrap_or(0);
        let left = (end - now).max(0);
        arena.actors[i].set_cooldown(slot, now + round_float(left as f64 * 0.75));
        packets.push(cooldown_packet(arena, i, slot)?);
    }
    let amount = arena.actors[i].max_hp.mul(&dec(".25"), &CTX)?;
    packets.extend(arena.add_shield(i, 310_223, amount, now, None, None)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if let Some(ready) = state_mut(arena, i)?.ready.take() {
        let mut writer = Writer::new();
        writer.u32(id).u32(ready.skill as u32);
        packets.push(Out::new(1583, writer.finish()));
    }
    if !arena.actors[i].alive() && state(arena, i)?.vanish.is_some() {
        let objects = state_mut(arena, i)?.vanish.take().map(|vanish| vanish.objects).unwrap_or_default();
        for ident in objects {
            packets.extend(arena.remove_object(ident, false)?);
        }
        arena.actors[i].ext.untargetable = false;
        arena.actors[i].ext.damage_immune = false;
    }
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
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<WukongEvent>() else {
        return Err(ArenaError::Failure(format!("not a Wukong event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match *event {
        WukongEvent::Hit { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let mut packets = vec![skill_packet(cast.skill, start, cast.dest, 0, id, 0)?];
            let sweep = cast.slot == 0;
            let raw = cast.power.mul(&if sweep { dec("2") } else { dec("1.77") }, &CTX)?;
            for target in enemies(arena, i, true)? {
                let pos = arena.position_at(target, now);
                let inside = if sweep { in_cone(pos, start, cast.dest, 192.0, 180.0) } else { dist(start, pos) <= 216.0 };
                if !inside {
                    continue;
                }
                let target_id = arena.actors[target].id;
                let mut opts = DamageOpts::new(target, School::Physical).basic(sweep);
                if sweep {
                    opts.lifesteal = dec(".25");
                }
                packets.extend(arena.damage_with(i, raw.clone(), now, opts)?.0);
                packets.extend(arena.buff(i, if sweep { 310_122 } else { 310_402 }, now, Some(target_id), None, None)?);
                if sweep {
                    packets.extend(arena.buff(i, 310_123, now, Some(target_id), None, None)?);
                }
            }
            if cast.slot == 10 {
                packets.extend(empower(arena, i, now)?);
            }
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        WukongEvent::Land { token } => {
            let Some(cast) = state(arena, i)?.vanish.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.vanish = None;
            arena.actors[i].ext.untargetable = false;
            arena.actors[i].ext.damage_immune = false;
            let mut packets = arena.remove_buff(i, 310_302, now)?;
            let raw = cast.power.mul(&dec("4.87"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if dist(cast.dest, arena.position_at(target, now)) <= 192.0 {
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                    packets.extend(arena.buff(i, 310_312, now, Some(target_id), None, None)?);
                }
            }
            packets.extend(empower(arena, i, now)?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 1 | 2) && (start == dest || !arena.map.inside(dest)) {
        return Ok(Vec::new());
    }
    let mut start = start;
    let cancelled_e = arena.has(i, 310_211, now) && arena.actors[i].motion.is_some();
    let mut packets = Vec::new();
    if cancelled_e {
        // A new accepted action cuts E short; never land the 72px body
        // inside an inner wall just because the dash can cross that wall.
        let origin = arena.actors[i].motion.map_or(start, |motion| motion.start);
        start = arena.move_destination(i, origin, arena.position_at(i, now))?;
        let actor = &mut arena.actors[i];
        actor.position = start;
        actor.motion = None;
        actor.forced_until = 0;
        packets.extend(arena.remove_buff(i, 310_211, now)?);
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 6000,
        2 => 20000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    packets.push(cooldown_packet(arena, i, slot)?);
    if slot == 0 && !arena.has(i, 310_111, now) {
        if cancelled_e {
            packets = stop_packets(arena, i, packets, start)?;
        }
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        packets.extend(arena.shoot_with(i, 310_100, start, dest, now, power, opts)?);
        return Ok(packets);
    }
    if slot == 0 || slot == 10 {
        let skill = if slot == 0 { 310_121 } else { 310_401 };
        if slot == 0 {
            packets.extend(arena.remove_buff(i, 310_111, now)?);
        }
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        arena.actors[i].position = body;
        arena.actors[i].motion = None;
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.ready = Some(Sweep {
            token,
            slot,
            skill,
            dest,
            power,
            generation,
        });
        let delay = if slot == 0 { 10 } else { 100 };
        arena.queue_actor(id, now + delay, ActorEvent::Kit(Box::new(WukongEvent::Hit { token })));
        packets.push(skill_packet(skill, start, dest, 0, id, 1)?);
        packets.extend(arena.sync_speed(i, now)?);
        return stop_packets(arena, i, packets, body);
    }
    if slot == 1 {
        let intended = aimed(start, dest, 384.0, true);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        let duration = arena.set_motion(i, body, intended, 960, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let end = arena.actors[i].motion.map_or(intended, |motion| motion.dest);
        let movement = scene(Scene {
            moves: vec![protocol::move_event(end, 960, 3, id)?],
            skills: vec![protocol::skill_event(310_201, start, end, 0, id, 0)?],
            ..Default::default()
        })?;
        if stopped.is_empty() {
            packets.push(movement.clone());
        }
        for template in [310_202, 310_203, 310_204, 310_211] {
            let duration = if template == 310_211 { Some(duration) } else { None };
            packets.extend(arena.buff(i, template, now, None, duration, None)?);
        }
        packets.extend(empower(arena, i, now)?);
        if !stopped.is_empty() {
            packets.extend(stopped);
            packets.push(movement);
        }
        return Ok(packets);
    }
    let dest = arena.blink_destination(i, start, aimed(start, dest, 264.0, false));
    arena.actors[i].position = dest;
    arena.actors[i].motion = None;
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.vanish = Some(Vanish {
        token,
        dest,
        power,
        generation,
        objects: Vec::new(),
    });
    arena.actors[i].ext.untargetable = true;
    arena.actors[i].ext.damage_immune = true;
    for (template, pos, life) in [(310_302, start, 360), (310_304, dest, 700), (310_305, dest, 1350)] {
        let (ident, packet) = arena.add_object(i, template, pos)?;
        packets.push(packet);
        if let Some(vanish) = state_mut(arena, i)?.vanish.as_mut() {
            vanish.objects.push(ident);
        }
        arena.queue_actor(id, now + life, ActorEvent::ObjectExpire(ident));
    }
    arena.queue_actor(id, now + 700, ActorEvent::Kit(Box::new(WukongEvent::Land { token })));
    packets.extend(arena.buff(i, 310_302, now, None, None, None)?);
    packets.extend(arena.sync_speed(i, now)?);
    stop_packets(arena, i, packets, dest)
}

/// `actor.vanish is not None` (for the bot kit).
pub(crate) fn vanished(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.vanish.is_some())
}
