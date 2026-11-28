//! The skills of Thuy Tinh (`server/thuytinh_actions.py`): five marks, one reward per
//! freeze and water walls. The blocks of the wall are `Ext::water_wall`, which the core
//! reads (`water_rects`, `clip_motion`, the water checks of projectiles).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, rect_contact, Point, Rect};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{id_bytes, scene, Stat};
use super::super::{
    dec, round_float, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, WaterReclip, WaterWall, CTX, R,
};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Thuy Tinh.
pub(crate) const TANK: i64 = 10_000_079;

const MARKS: [i64; 4] = [353_200, 353_201, 353_202, 353_204];
const ICE: [i64; 4] = [353_121, 353_122, 353_123, 353_125];

/// The prepared Space (`ready`).
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The ice of the passive (`ice`).
#[derive(Clone, Debug)]
pub(crate) struct Ice {
    pub token: u32,
    pub generation: u32,
}

/// The water wall (`water_wall`): the IDs of the blocks; their centers and the end
/// are in `Ext::water_wall`.
#[derive(Clone, Debug)]
pub(crate) struct Wall {
    pub token: u32,
    pub blocks: Vec<u32>,
    pub prop: u32,
}

/// The state of a Thuy Tinh (`ThuyTinhActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ThuyTinh {
    pub ice: Option<Ice>,
    pub ready: Option<Ready>,
    pub wall: Option<Wall>,
    pub passive_ready_at: Ms,
    pub serial: u32,
}
tank_state!(ThuyTinh, |state, shift| shift(&mut state.passive_ready_at));

/// The timed events of a Thuy Tinh.
#[derive(Clone, Debug)]
pub(crate) enum ThuyEvent {
    /// `thuy_ice`: one heal of the ice.
    Ice { token: u32, index: i64 },
    /// `thuy_wall_end`.
    WallEnd { token: u32 },
    /// `thuy_space_cast`: the prepared Space flies.
    SpaceCast { token: u32 },
    /// `thuy_area`: one tick of the area of the Space (the cast dictionary).
    Area {
        id: u32,
        pos: Point,
        power: Decimal,
        generation: u32,
        index: i64,
    },
}
tank_state!(ThuyEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    on_bullet_hit,
    interrupt,
    update,
    on_spawn,
    blocked,
    speed,
    cc_immune,
    reject_buff,
    commit_hp,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(353_100),
        1 => Some(353_201),
        2 => Some(353_301),
        10 => Some(353_101),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(ThuyTinh::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&ThuyTinh> {
    arena.actors[i].state::<ThuyTinh>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut ThuyTinh> {
    arena.actors[i].state_mut::<ThuyTinh>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `actor.ice` (for the bot kit).
pub(crate) fn ice(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.ice.is_some())
}

/// `actor.water_wall` (for the bot kit).
pub(crate) fn has_wall(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.wall.is_some())
}

/// The centers of the blocks of the water wall (`water_wall['blocks']`), for the bot kit.
pub(crate) fn wall_blocks(arena: &Arena, i: usize) -> Vec<Point> {
    arena.actors[i].ext.water_wall.as_ref().map(|wall| wall.blocks.clone()).unwrap_or_default()
}

/// The body of `_cooldown(slot)`: slot 1 cancels the wall while the buff is on.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let cancel = slot == 1 && state(arena, i)?.wall.is_some() && arena.has(i, 353_501, arena.clock());
    Ok(if cancel {
        protocol::props(353_501, slot, -1, 0, 0)
    } else {
        protocol::props(skill as u32, slot, -1, end as u64, 0)
    })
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

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(353_301, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 353_111, now, None, None, None)?;
    packets.push(changed_packet(arena, i, 1)?);
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.ice.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() || arena.base_blocked(i, action, now)?)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.ice.is_some() || arena.base_cc_immune(i, now, slow)?)
}

fn reject_buff(arena: &mut Arena, i: usize, _template: i64, source: usize, _: Ms) -> R<bool> {
    Ok(state(arena, i)?.ice.is_some() && arena.actors[source].camp != arena.actors[i].camp)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// `_end_ice(now)`.
fn end_ice(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.ice.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ice = None;
    let mut packets = Vec::new();
    for template in ICE {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.extend(arena.buff(i, 353_131, now, None, None, None)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `commit_hp(hp, now, critical=)`: the first lethal hit in 15 s freezes the tank.
fn commit_hp(arena: &mut Arena, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
    let ready = {
        let state = state(arena, i)?;
        state.ice.is_none() && now >= state.passive_ready_at
    };
    if !(arena.actors[i].hp > Decimal::zero() && hp.is_zero() && ready) {
        return arena.base_commit_hp(i, hp, now, critical);
    }
    let mut packets = arena.interrupt(i, now)?;
    packets.extend(arena.cleanse(i, now)?);
    state_mut(arena, i)?.passive_ready_at = now + 15000;
    packets.extend(arena.base_commit_hp(i, &Decimal::one(), now, critical)?);
    let token = next_token(arena, i)?;
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?.ice = Some(Ice { token, generation });
    let id = arena.actors[i].id;
    for index in 1..=4 {
        arena.queue_actor(id, now + index * 500, ActorEvent::Kit(Box::new(ThuyEvent::Ice { token, index })));
    }
    for template in ICE {
        packets.extend(arena.buff(i, template, now, None, Some(2000), None)?);
    }
    packets.extend(arena.buff(i, 353_124, now, None, Some(15000), None)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(353_301);
        packets.push(Out::new(1583, writer.finish()));
    }
    if !arena.actors[i].alive() {
        packets.extend(end_ice(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 2, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_mark(target, now, count)`: five marks freeze the target.
fn mark(arena: &mut Arena, i: usize, target: usize, now: Ms, count: usize) -> R<Vec<Out>> {
    if !arena.actors[target].alive()
        || arena.has(target, 353_403, now)
        || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)?
    {
        return Ok(Vec::new());
    }
    let stage = MARKS
        .iter()
        .enumerate()
        .filter(|(_, template)| arena.has(target, **template, now))
        .map(|(index, _)| index + 1)
        .max()
        .unwrap_or(0);
    let mut packets = Vec::new();
    for template in MARKS {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let target_id = arena.actors[target].id;
    if stage + count < 5 {
        packets.extend(arena.buff(i, MARKS[stage + count - 1], now, Some(target_id), None, None)?);
        return Ok(packets);
    }
    for template in [353_401, 353_403, 353_205] {
        packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.template == 353_100 {
        return mark(arena, i, target, now, 1);
    }
    Ok(Vec::new())
}

/// `_remove_wall(now)`.
fn remove_wall(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(wall) = state_mut(arena, i)?.wall.take() else {
        return Ok(Vec::new());
    };
    arena.actors[i].ext.water_wall = None;
    let mut packets = Vec::new();
    for ident in wall.blocks {
        packets.extend(arena.remove_object(ident, true)?);
    }
    packets.extend(arena.remove_object(wall.prop, false)?);
    packets.extend(arena.remove_buff(i, 353_501, now)?);
    packets.push(changed_packet(arena, i, 1)?);
    packets.push(cooldown_packet(arena, i, 1)?);
    Ok(packets)
}

fn move_packet(position: Point, speed: i64, kind: u8, owner: Id) -> R<Out> {
    let speed = i16::try_from(speed).map_err(|_| ArenaError::Failure(format!("speed {speed} out of range")))?;
    scene(Scene {
        moves: vec![protocol::move_event(position, speed, kind, owner)?],
        ..Default::default()
    })
}

/// `_create_wall(start, center, power, now)`.
fn create_wall(arena: &mut Arena, i: usize, start: Point, center: Point, power: &Decimal, now: Ms) -> R<Vec<Out>> {
    let length = dist(start, center);
    let normal = ((center.0 - start.0) / length, (center.1 - start.1) / length);
    let axis = (-normal.1, normal.0);
    let mut packets = Vec::new();
    let camp = arena.actors[i].camp;
    // The damage rectangle of the effect is separate from the wall of 648.
    let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for id in ids {
        let Some(target) = arena.find(id) else { continue };
        let pos = arena.position_at(target, now);
        let offset = (pos.0 - center.0, pos.1 - center.1);
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && (offset.0 * axis.0 + offset.1 * axis.1).abs() <= 108.0
            && (offset.0 * normal.0 + offset.1 * normal.1).abs() <= 36.0
        {
            let raw = power.mul(&dec("2.21"), &CTX)?;
            packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
            if arena.pk.finished {
                return Ok(packets);
            }
            packets.extend(mark(arena, i, target, now, 2)?);
        }
    }
    let centers: Vec<Point> = (-4..=4)
        .map(|index: i64| {
            (
                round_float(center.0 + axis.0 * index as f64 * 72.0) as f64,
                round_float(center.1 + axis.1 * index as f64 * 72.0) as f64,
            )
        })
        .filter(|&p| arena.map.clamp_tank_position(p) == p)
        .collect();
    let planned: Vec<Rect> = centers
        .iter()
        .map(|p| Rect::new(p.0 - 36.0, p.1 - 36.0, p.0 + 36.0, p.1 + 36.0))
        .collect();
    let (prop, packet) = arena.add_object(i, 353_205, center)?;
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.wall = Some(Wall {
        token,
        blocks: Vec::new(),
        prop,
    });
    arena.actors[i].ext.water_wall = Some(WaterWall {
        end: now + 4000,
        blocks: Vec::new(),
    });
    packets.push(packet);
    let (owner_id, scene_id) = (arena.actors[i].id, arena.scene_id);
    for (pos, rect) in centers.iter().zip(&planned) {
        let mut pushes: Option<Vec<(Id, Point)>> = Some(Vec::new());
        for target in 0..arena.actors.len() {
            let current = arena.position_at(target, now);
            if !arena.actors[target].alive() || rect_contact(current, current, &[*rect], 36.0 - 0.001).is_none() {
                continue;
            }
            if arena.actors[target].info.npc_template.is_some() {
                pushes = None; // Fixed turret: skip this block, never move it.
                break;
            }
            let target_id = arena.actors[target].id;
            let moved = pushes.as_ref().map(|list| list.clone()).unwrap_or_default();
            let occupied: Vec<Point> = (0..arena.actors.len())
                .filter(|&a| arena.actors[a].alive() && arena.actors[a].id != target_id)
                .map(|a| {
                    let id = arena.actors[a].id;
                    moved.iter().find(|(owner, _)| *owner == id).map_or_else(|| arena.position_at(a, now), |(_, p)| *p)
                })
                .collect();
            let Some(dest) = arena.free_position(current, now, &planned, &occupied) else {
                pushes = None;
                break;
            };
            if let Some(list) = pushes.as_mut() {
                match list.iter_mut().find(|(owner, _)| *owner == target_id) {
                    Some(item) => item.1 = dest,
                    None => list.push((target_id, dest)),
                }
            }
        }
        let Some(pushes) = pushes else {
            continue;
        };
        for (owner, dest) in pushes {
            let target = arena.must_find(owner)?;
            packets.extend(arena.interrupt(target, now)?);
            let actor = &mut arena.actors[target];
            actor.position = dest;
            actor.motion = None;
            actor.forced_until = now;
            packets.push(move_packet(dest, 0, 5, owner)?);
        }
        let block = arena.new_id(3);
        let mut writer = Writer::new();
        writer
            .u32(block)
            .u32(353_201)
            .position(*pos)?
            .i32(-1)
            .u8(camp)
            .i32(-1)
            .u32(owner_id)
            .i32(0)
            .u16(0);
        let body = writer.finish();
        arena.objects.insert(block, body.clone());
        if let Some(wall) = state_mut(arena, i)?.wall.as_mut() {
            wall.blocks.push(block);
        }
        if let Some(wall) = arena.actors[i].ext.water_wall.as_mut() {
            wall.blocks.push(*pos);
        }
        let mut message = scene_id.to_le_bytes().to_vec();
        message.extend_from_slice(&body);
        packets.push(Out::new(1556, message));
    }
    // Clip movements already under way when the obstacle appeared.
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        let Some(motion) = actor.motion else { continue };
        if !actor.alive() || motion.end <= now {
            continue;
        }
        let (origin, dest) = (arena.position_at(target, now), motion.dest);
        if actor.motion_kind == 0
            && actor.forced_until <= now
            && rect_contact(origin, dest, &arena.water_rects(now), 36.0 - 0.001).is_none()
        {
            // A distant new wall must not apply dash-footprint clearance
            // to an ordinary step already accepted by the nine-grid rule.
            continue;
        }
        let clipped = arena.clip_motion(origin, dest, now);
        if clipped == dest {
            continue;
        }
        let generation = actor.generation;
        let motion_origin = match &actor.ext.water_motion_reclip {
            Some(record) if record.generation == generation && record.motion == Some(motion) => record.origin,
            _ => Some(motion),
        };
        let speed = round_float(dist(origin, dest) * 1000.0 / (motion.end - now) as f64).max(1);
        let kind = actor.motion_kind;
        let target_id = actor.id;
        let (origin, stopped) = arena.prepare_displacement(target, now)?;
        packets.extend(stopped);
        let clipped = arena.clip_motion(origin, dest, now);
        let duration = arena.set_motion(target, origin, clipped, speed, now, kind)?;
        let actor = &mut arena.actors[target];
        actor.forced_until = actor.forced_until.min(now + duration);
        if kind == 1 {
            // Preserve only the first/current segment, not an unbounded history.
            actor.ext.water_motion_reclip = Some(WaterReclip {
                generation,
                origin: motion_origin,
                motion: actor.motion,
            });
        }
        packets.push(move_packet(clipped, speed, kind, target_id)?);
    }
    arena.queue_actor(owner_id, now + 4000, ActorEvent::Kit(Box::new(ThuyEvent::WallEnd { token })));
    packets.extend(arena.buff(i, 353_501, now, None, None, None)?);
    packets.push(changed_packet(arena, i, 1)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ThuyEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not a Thuy Tinh event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event {
        ThuyEvent::Ice { token, index } => {
            let current = state(arena, i)?.ice.as_ref().filter(|ice| ice.token == token).map(|ice| ice.generation);
            let actor = &arena.actors[i];
            if current.is_none_or(|generation| !actor.alive() || actor.generation != generation) {
                return Ok(Vec::new());
            }
            let amount = actor.max_hp.mul(&dec(".0375"), &CTX)?;
            let mut packets = arena.restore_hp(i, &amount, now)?;
            if index == 4 {
                packets.extend(end_ice(arena, i, now)?);
            }
            Ok(packets)
        }
        ThuyEvent::WallEnd { token } => {
            if state(arena, i)?.wall.as_ref().is_some_and(|wall| wall.token == token) {
                return remove_wall(arena, i, now);
            }
            Ok(Vec::new())
        }
        ThuyEvent::SpaceCast { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.skill_sealed(i, 2, now)? {
                return arena.interrupt(i, now);
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let mut opts = ShootOpts::new(School::Energy);
            opts.power = Some(cast.power.clone());
            opts.through_walls = true;
            opts.fixed_destination = true;
            let mut packets = arena.shoot_with(i, 353_301, start, cast.dest, now, Decimal::zero(), opts)?;
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        ThuyEvent::Area {
            id: object,
            pos,
            power,
            generation,
            index,
        } => {
            let mut packets = Vec::new();
            let camp = arena.actors[i].camp;
            let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for target_id in ids {
                let Some(target) = arena.find(target_id) else { continue };
                if !arena.actors[target].alive()
                    || arena.actors[target].camp == camp
                    || dist(pos, arena.position_at(target, now)) > 288.0
                {
                    continue;
                }
                let raw = power.mul(&dec(".81"), &CTX)?;
                let mut opts = DamageOpts::new(target, School::Energy);
                opts.periodic = true;
                packets.extend(arena.damage_with(i, raw, now, opts)?.0);
                packets.extend(mark(arena, i, target, now, 1)?);
                packets.extend(arena.buff(i, 353_304, now, Some(target_id), None, None)?);
            }
            let actor = &arena.actors[i];
            if actor.alive() && actor.generation == generation && dist(pos, arena.position_at(i, now)) <= 288.0 {
                let amount = power.mul(&dec(".5"), &CTX)?;
                packets.extend(arena.restore_hp(i, &amount, now)?);
            }
            if index == 8 {
                packets.extend(arena.remove_object(object, false)?);
            } else {
                let event = ThuyEvent::Area {
                    id: object,
                    pos,
                    power,
                    generation,
                    index: index + 1,
                };
                arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(event)));
            }
            Ok(packets)
        }
    }
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 353_100 {
        return arena.base_flight(i, flight, now);
    }
    if now < flight.finish {
        flight.previous = now;
        let due = (now + 20).min(flight.finish);
        arena.queue_flight(i, due, *flight, now);
        return Ok(Vec::new());
    }
    let (ident, packet) = arena.add_object(i, 353_301, flight.end)?;
    let event = ThuyEvent::Area {
        id: ident,
        pos: flight.end,
        power: flight.power.clone(),
        generation: flight.source_generation,
        index: 1,
    };
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(event)));
    Ok(vec![
        scene(Scene {
            blown_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?,
        packet,
    ])
}

fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)? || arena.skill_sealed(i, slot, now)? {
        return Ok(Vec::new());
    }
    let cancel = slot == 1 && state(arena, i)?.wall.is_some() && arena.has(i, 353_501, now);
    if !cancel && arena.actors[i].cooldown(slot).is_some_and(|end| end > now) {
        return Ok(Vec::new());
    }
    if !cancel
        && (!arena.map.inside(dest) || (matches!(slot, 0 | 1) && start == dest) || (slot != 0 && dist(start, dest) > 600.0))
    {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    if cancel {
        let mut packets = end_ice(arena, i, now)?;
        packets.push(skill_packet(353_501, start, start, id, id, 0)?);
        packets.extend(remove_wall(arena, i, now)?);
        return Ok(packets);
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 10000,
        2 => 25000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    let mut packets = end_ice(arena, i, now)?;
    packets.push(skill_packet(skill, start, dest, 0, id, u8::from(slot == 2))?);
    if slot == 10 {
        let camp = arena.actors[i].camp;
        let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
        for target_id in ids {
            let Some(target) = arena.find(target_id) else { continue };
            if !arena.actors[target].alive()
                || arena.actors[target].camp == camp
                || dist(dest, arena.position_at(target, now)) > 192.0
            {
                continue;
            }
            let missing = arena.actors[target].max_hp.sub(&arena.actors[target].hp, &CTX)?;
            packets.extend(arena.buff(i, 353_300, now, Some(target_id), None, None)?);
            packets.extend(mark(arena, i, target, now, 1)?);
            let version = arena.actors[target].buff_versions.get(&353_205).copied().unwrap_or(0);
            let extra = arena.has(target, 353_205, now) && arena.actors[target].ext.freeze_consumed_version != Some(version);
            if extra {
                arena.actors[target].ext.freeze_consumed_version = Some(version);
            }
            let raw = power.mul(&dec("1.75"), &CTX)?;
            packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
            if extra {
                let raw = power.mul(&dec("2.25"), &CTX)?.add(&missing.mul(&dec(".15"), &CTX)?, &CTX)?;
                packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
                packets.extend(arena.buff(i, 353_601, now, Some(target_id), None, None)?);
                arena.actors[i].set_cooldown(10, now);
            }
        }
    } else if slot == 1 {
        packets.extend(create_wall(arena, i, start, dest, &power, now)?);
    } else {
        let (_, stopped) = arena.prepare_displacement(i, now)?;
        let (ident, packet) = arena.add_object(i, 353_801, dest)?;
        arena.queue_actor(id, now + 50, ActorEvent::ObjectExpire(ident));
        let token = next_token(arena, i)?;
        let generation = arena.actors[i].generation;
        state_mut(arena, i)?.ready = Some(Ready {
            token,
            dest,
            power,
            generation,
        });
        arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(ThuyEvent::SpaceCast { token })));
        packets.push(packet);
        packets.push(cooldown_packet(arena, i, slot)?);
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(stopped);
        return Ok(packets);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}
