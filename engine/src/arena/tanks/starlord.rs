//! The skills of the Star-Lord tank (`server/starlord_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, pack_i16, scene, Stat};
use super::super::dict::Dict;
use super::super::{dec, round_float, round_point, ActorEvent, Arena, ArenaError, Flight, Id, Motion, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Star-Lord.
pub(crate) const TANK: i64 = 10_000_089;

/// `BURNS`: the four stages of the burn.
const BURNS: [i64; 4] = [364_102, 364_105, 364_106, 364_107];

/// `SPACE_BUFFS`: the buffs of the sweep of slot 2.
const SPACE_BUFFS: [i64; 5] = [364_301, 364_302, 364_303, 364_304, 364_305];

/// `ready` and `jump`: the jump of slot 10, before and after the takeoff.
#[derive(Clone, Debug)]
pub(crate) struct Jump {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    pub was_immune: bool,
    pub was_untargetable: bool,
}

/// `sweep`: the sweep of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Sweep {
    pub token: u32,
    pub power: Decimal,
    pub generation: u32,
    pub end: Ms,
}

/// A mark of `marks`: the burn of this Star-Lord on one target.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub token: u32,
    pub template: i64,
    pub stacks: i64,
    pub power: Decimal,
    pub end: Ms,
    pub next_stack_at: Ms,
    pub version: u32,
    pub source_generation: u32,
    pub target_generation: u32,
}

/// The state of a Star-Lord (`StarLordActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct StarLord {
    pub marks: Dict<Id, Mark>,
    pub ready: Option<Jump>,
    pub jump: Option<Jump>,
    pub sweep: Option<Sweep>,
    pub serial: u32,
}
tank_state!(StarLord, |state, shift| {
    for mark in state.marks.values_mut() {
        shift(&mut mark.end);
        shift(&mut mark.next_stack_at);
    }
    if let Some(sweep) = &mut state.sweep {
        shift(&mut sweep.end);
    }
});

/// The timed events of a Star-Lord.
#[derive(Clone, Debug)]
pub(crate) enum StarLordEvent {
    /// `star_visual_remove`: a takeoff or landing prop goes.
    VisualRemove { ident: u32 },
    /// `star_burn`: the delayed tick of a burn.
    Burn { target: Id, token: u32 },
    /// `star_burn_end`: a burn ends.
    BurnEnd { target: Id, token: u32 },
    /// `star_sweep`: a tick of the sweep.
    Sweep { token: u32, index: i64 },
    /// `star_takeoff`: the prepared jump starts.
    Takeoff { token: u32 },
    /// `star_land`: the jump lands.
    Land { token: u32 },
}
tank_state!(StarLordEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    on_target_death,
    blocked,
    speed,
    cc_immune,
    flag,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(364_100),
        1 => Some(364_201),
        2 => Some(364_301),
        10 => Some(364_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(StarLord::default()));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&StarLord> {
    arena.actors[i].state::<StarLord>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut StarLord> {
    arena.actors[i].state_mut::<StarLord>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    arena.buff(i, 364_101, now, None, None, None)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(arena.base_blocked(i, action, now)?
        || state.ready.is_some()
        || state.jump.is_some()
        || (action == Action::Attack && state.sweep.is_some()))
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.jump.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.jump.is_some() || arena.base_cc_immune(i, now, slow)?)
}

/// `ready` is the attribute that the core reads.
fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, _now: Ms) -> R<Vec<Out>> {
    let id = arena.actors[target].id;
    state_mut(arena, i)?.marks.remove(&id);
    Ok(Vec::new())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let Some(ready) = (if stage == Resume::Presentation { state(arena, i)?.ready.as_ref() } else { None }) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(364_401, start, ready.dest, 0, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `_end_jump(now)`.
fn end_jump(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.jump.take() else {
        return Ok(Vec::new());
    };
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.ext.untargetable = cast.was_untargetable;
    actor.ext.damage_immune = cast.was_immune;
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let mut packets = arena.remove_buff(i, 364_409, now)?;
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_end_sweep(now)`.
fn end_sweep(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.sweep = None;
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    for template in SPACE_BUFFS {
        if arena.active_buffs.contains(&(id, template)) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state_mut(arena, i)?.ready.take().is_some() {
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(364_401);
        packets.push(Out::new(1583, writer.finish()));
    }
    packets.extend(end_jump(arena, i, now)?);
    // User: CC does not stop the sweep. Death does, while old burns persist.
    if !arena.actors[i].alive() {
        packets.extend(end_sweep(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_damage(target, raw, now, generation, basic=, periodic=)`: a kill in the sweep heals.
#[allow(clippy::too_many_arguments)]
fn damage(
    arena: &mut Arena,
    i: usize,
    target: usize,
    raw: Decimal,
    now: Ms,
    generation: u32,
    basic: bool,
    periodic: bool,
) -> R<(Vec<Out>, bool)> {
    let was_alive = arena.actors[target].alive();
    let mut opts = DamageOpts::new(target, School::Energy).basic(basic);
    opts.periodic = periodic;
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    let sweeping = state(arena, i)?.sweep.as_ref().is_some_and(|sweep| now <= sweep.end);
    if was_alive
        && !arena.actors[target].alive()
        && arena.actors[i].alive()
        && generation == arena.actors[i].generation
        && sweeping
    {
        let heal = arena.actors[i].max_hp.mul(&dec(".1"), &CTX)?;
        packets.extend(arena.restore_hp(i, &heal, now)?);
        packets.extend(arena.buff(i, 364_307, now, None, None, None)?);
    }
    Ok((packets, lost))
}

/// The mark of `marks` for the target, when it has this token (`marks.get(id) is mark`).
fn same_mark(arena: &Arena, i: usize, target: Id, token: u32) -> R<Option<Mark>> {
    Ok(state(arena, i)?.marks.get(&target).filter(|mark| mark.token == token).cloned())
}

/// `_valid_mark(target, mark, now)` for the mark with this token.
fn valid_mark(arena: &Arena, i: usize, target: usize, token: u32, now: Ms) -> R<bool> {
    let actor = &arena.actors[target];
    let Some(mark) = same_mark(arena, i, actor.id, token)? else {
        return Ok(false);
    };
    Ok(actor.alive()
        && actor.generation == mark.target_generation
        && now < mark.end
        && arena.has(target, mark.template, now)
        && actor.buff_versions.get(&mark.template) == Some(&mark.version))
}

/// `_burn(target, power, generation, now)`: a new burn replaces the old one.
fn burn(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let old = state(arena, i)?.marks.get(&target_id).cloned();
    let valid = match &old {
        Some(old) => old.source_generation == generation && valid_mark(arena, i, target, old.token, now)?,
        None => false,
    };
    let (mut stacks, mut next_stack) = match &old {
        Some(old) if valid => (old.stacks, old.next_stack_at),
        _ => (0, 0),
    };
    if now >= next_stack {
        stacks = (stacks + 1).min(4);
        next_stack = now + 500;
    }
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    for template in BURNS {
        if arena.has(target, template, now) && arena.buff_from(target, template, id) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let template = BURNS[(stacks - 1) as usize];
    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    packets.extend(arena.buff(i, 364_103, now, Some(target_id), None, Some(stacks))?);
    let version = arena.actors[target].buff_versions.get(&template).copied().unwrap_or(0);
    let target_generation = arena.actors[target].generation;
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.marks.insert(
        target_id,
        Mark {
            token,
            template,
            stacks,
            power: power.clone(),
            end: now + 2000,
            next_stack_at: next_stack,
            version,
            source_generation: generation,
            target_generation,
        },
    );
    // A refresh replaces the delayed tick's identity; the immediate tick bypasses _hit.
    let raw = power.mul(&dec(".1"), &CTX)?.mul(&Decimal::from(stacks), &CTX)?;
    packets.extend(damage(arena, i, target, raw, now, generation, false, true)?.0);
    if arena.actors[target].alive() {
        arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(StarLordEvent::Burn { target: target_id, token })));
        arena.queue_actor(id, now + 2000, ActorEvent::Kit(Box::new(StarLordEvent::BurnEnd { target: target_id, token })));
    }
    Ok(packets)
}

/// `_hit(target, raw, power, generation, now, basic=)`.
#[allow(clippy::too_many_arguments)]
fn hit(arena: &mut Arena, i: usize, target: usize, raw: Decimal, power: &Decimal, generation: u32, now: Ms, basic: bool) -> R<Vec<Out>> {
    let (mut packets, lost) = damage(arena, i, target, raw, now, generation, basic, false)?;
    if lost {
        packets.extend(burn(arena, i, target, power, generation, now)?);
    }
    Ok(packets)
}

/// `_enemies(pos, radius, now)`.
fn enemies(arena: &Arena, i: usize, pos: Point, radius: f64, now: Ms) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut targets = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if actor.alive()
            && actor.camp != camp
            && arena.is_area_targetable(target)?
            && dist(pos, arena.position_at(target, now)) <= radius
        {
            targets.push(target);
        }
    }
    Ok(targets)
}

/// `_push(target, center, now)`: the takeoff pushes the enemies away.
fn push(arena: &mut Arena, target: usize, center: Point, now: Ms) -> R<Vec<Out>> {
    let current = arena.position_at(target, now);
    let distance = dist(current, center);
    if distance == 0.0 || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let start = arena.stop_position(target, now);
    let safe_distance = dist(start, center);
    let mut dest = if safe_distance != 0.0 {
        point_at(center, start, 1.0 + 144.0 / safe_distance)
    } else {
        point_at(center, current, 144.0 / distance)
    };
    if let Some(wall) = arena.map.wall_contact(start, dest, 36.0, &[], false) {
        let fraction = wall - 0.001;
        dest = point_at(start, dest, if fraction > 0.0 { fraction } else { 0.0 });
    }
    if start != current {
        arena.actors[target].position = start;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    let target_id = arena.actors[target].id;
    if start != current {
        packets.push(protocol::stop_move(arena.scene_id, target_id, start)?.into());
    }
    let duration = arena.set_motion(target, start, dest, 720, now, 1)?;
    arena.actors[target].forced_until = now + duration;
    let dest = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(dest, pack_i16(720)?, 1, target_id)?],
        ..Default::default()
    })?);
    Ok(packets)
}

/// `_object(template, pos, duration, now)`.
fn object(arena: &mut Arena, i: usize, template: i64, pos: Point, duration: Ms, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, template, pos)?;
    // These two native takeoff/landing props have their movies on removal.
    let event = if matches!(template, 364_404 | 364_402) {
        ActorEvent::Kit(Box::new(StarLordEvent::VisualRemove { ident }))
    } else {
        ActorEvent::ObjectExpire(ident)
    };
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + duration, event);
    Ok(vec![packet])
}

fn bullet_end(ident: u32, blown: bool) -> R<Out> {
    if blown {
        return scene(Scene {
            blown_bullets: vec![id_bytes(ident)],
            ..Default::default()
        });
    }
    expired_bullet(ident)
}

/// `_flight` of each projectile of the kit: the shot of slot 1 explodes in an area and
/// shortens the cooldowns.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let basic = flight.template == 364_100;
    let camp = arena.actors[i].camp;
    // `min(contacts)`: the first contact, then the lowest ID.
    let mut first: Option<(f64, Id)> = None;
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if actor.alive() && actor.camp != camp && !arena.is_untargetable(target)? {
            let radius = if basic { 36.0 } else { 66.0 };
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, radius) {
                let key = (hit, actor.id);
                if first.is_none_or(|least| key.0 < least.0 || (key.0 == least.0 && key.1 < least.1)) {
                    first = Some(key);
                }
            }
        }
    }
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    if let Some((contact, ident)) = first.filter(|(contact, _)| wall.is_none_or(|wall| *contact < wall)) {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        let mut packets = vec![bullet_end(flight.id, true)?];
        let (raw, power, generation) = (flight.raw.clone(), flight.power.clone(), flight.source_generation);
        if basic {
            packets.extend(hit(arena, i, target, raw, &power, generation, now, true)?);
            if arena.actors[i].alive() && arena.actors[i].generation == generation {
                packets.extend(arena.buff(i, 364_109, now, None, None, None)?);
            }
        } else {
            let center = round_point(point_at(start, end, contact));
            let targets = enemies(arena, i, center, 144.0, now)?;
            for &victim in &targets {
                packets.extend(hit(arena, i, victim, raw.clone(), &power, generation, now, false)?);
            }
            if arena.actors[i].alive() && arena.actors[i].generation == generation {
                for slot in [1, 2, 10] {
                    let current = arena.actors[i].cooldown(slot).unwrap_or(0);
                    arena.actors[i].set_cooldown(slot, now.max(current - 1000 * targets.len() as Ms));
                    packets.push(cooldown_packet(arena, i, slot)?);
                }
            }
        }
        return Ok(packets);
    }
    if wall.is_some() || now >= finish {
        return Ok(vec![bullet_end(flight.id, wall.is_some())?]);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<StarLordEvent>() else {
        return Err(ArenaError::Failure(format!("not a Star-Lord event: {event:?}")));
    };
    match *event {
        StarLordEvent::VisualRemove { ident } => arena.remove_object(ident, true),
        StarLordEvent::Burn { target: ident, token } | StarLordEvent::BurnEnd { target: ident, token } => {
            let tick = matches!(event, StarLordEvent::Burn { .. });
            let target = arena.must_find(ident)?;
            if tick && valid_mark(arena, i, target, token, now)? {
                let Some(mark) = same_mark(arena, i, ident, token)? else {
                    return Ok(Vec::new());
                };
                let raw = mark.power.mul(&dec(".1"), &CTX)?.mul(&Decimal::from(mark.stacks), &CTX)?;
                return Ok(damage(arena, i, target, raw, now, mark.source_generation, false, true)?.0);
            }
            if same_mark(arena, i, ident, token)?.is_some() {
                state_mut(arena, i)?.marks.remove(&ident);
            }
            Ok(Vec::new())
        }
        StarLordEvent::Sweep { token, index } => {
            let Some(cast) = state(arena, i)?.sweep.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if cast.token != token || !actor.alive() || actor.generation != cast.generation {
                return Ok(Vec::new());
            }
            let id = actor.id;
            let center = arena.position_at(i, now);
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(364_501, center, center, id, id, 0)?],
                ..Default::default()
            })?];
            for target in enemies(arena, i, center, 288.0, now)? {
                packets.extend(hit(arena, i, target, cast.power.clone(), &cast.power, cast.generation, now, false)?);
            }
            if index == 12 {
                packets.extend(end_sweep(arena, i, now)?);
                return Ok(packets);
            }
            arena.queue_actor(id, now + 250, ActorEvent::Kit(Box::new(StarLordEvent::Sweep { token, index: index + 1 })));
            Ok(packets)
        }
        StarLordEvent::Takeoff { token } => takeoff(arena, i, now, token),
        StarLordEvent::Land { token } => {
            let Some(cast) = state(arena, i)?.jump.clone() else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[i];
            if cast.token != token || !actor.alive() || actor.generation != cast.generation {
                return Ok(Vec::new());
            }
            let center = arena.position_at(i, now);
            let mut packets = end_jump(arena, i, now)?;
            packets.extend(object(arena, i, 364_408, center, 500, now)?);
            let raw = cast.power.mul(&dec("1.68"), &CTX)?;
            for target in enemies(arena, i, center, 144.0, now)? {
                packets.extend(hit(arena, i, target, raw.clone(), &cast.power, cast.generation, now, false)?);
            }
            Ok(packets)
        }
    }
}

/// `_set_motion(start, dest, speed, now, kind)` with a speed that is a float.
fn set_motion(arena: &mut Arena, i: usize, start: Point, dest: Point, speed: f64, now: Ms, kind: u8) -> Ms {
    let dest = if arena.effect_blocked(i) { start } else { dest };
    let start = arena.map.clamp_tank_position(start);
    let dest = arena.clip_motion(start, dest, now);
    let duration = round_float(dist(start, dest) * 1000.0 / speed).max(1);
    let actor = &mut arena.actors[i];
    actor.position = dest;
    actor.motion = Some(Motion {
        start,
        dest,
        begin: now,
        end: now + duration,
    });
    actor.motion_kind = kind;
    duration
}

/// The event `star_takeoff`: the tank jumps; the takeoff hits and pushes.
fn takeoff(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != token || !actor.alive() || actor.generation != cast.generation {
        return Ok(Vec::new());
    }
    {
        let state = state_mut(arena, i)?;
        state.ready = None;
        state.jump = Some(cast.clone());
    }
    arena.actors[i].ext.untargetable = true;
    arena.actors[i].ext.damage_immune = true;
    arena.actors[i].ext.info_written = true;
    let start = arena.position_at(i, now);
    let dest = arena.move_destination(i, start, cast.dest)?;
    let distance = dist(start, dest) * 2.0;
    let speed = if distance > 1.0 { distance } else { 1.0 };
    let duration = set_motion(arena, i, start, dest, speed, now, 4);
    arena.actors[i].forced_until = now + duration;
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(StarLordEvent::Land { token })));
    let mut packets = arena.buff(i, 364_409, now, None, Some(duration), None)?;
    packets.extend(object(arena, i, 364_404, start, 100, now)?);
    packets.extend(object(arena, i, 364_402, dest, 400, now)?);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(dest, pack_i16(round_float(speed))?, 4, id)?],
        ..Default::default()
    })?);
    let raw = cast.power.mul(&dec("1.39"), &CTX)?;
    for target in enemies(arena, i, start, 144.0, now)? {
        packets.extend(hit(arena, i, target, raw.clone(), &cast.power, cast.generation, now, false)?);
        if arena.pk.finished {
            break;
        }
        if arena.actors[target].alive() {
            packets.extend(push(arena, target, start, now)?);
        }
    }
    Ok(packets)
}

/// `StarLordActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 6000,
        2 => 30000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    let mut packets;
    match slot {
        0 | 1 => {
            let raw = power.mul(&dec(if slot == 0 { "1.5" } else { "1.93" }), &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = slot == 0;
            opts.power = Some(power);
            opts.speed_multiplier = if slot == 0 { 1.5 } else { 1.0 };
            packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
        }
        2 => {
            let generation = arena.actors[i].generation;
            let token = next_token(arena, i)?;
            state_mut(arena, i)?.sweep = Some(Sweep {
                token,
                power,
                generation,
                end: now + 3000,
            });
            packets = Vec::new();
            for template in SPACE_BUFFS.into_iter().chain([364_308]) {
                packets.extend(arena.buff(i, template, now, None, None, None)?);
            }
            arena.queue_actor(id, now + 250, ActorEvent::Kit(Box::new(StarLordEvent::Sweep { token, index: 1 })));
        }
        _ => {
            let distance = dist(start, dest);
            let dest = if distance > 408.0 { point_at(start, dest, 408.0 / distance) } else { dest };
            let generation = arena.actors[i].generation;
            let token = next_token(arena, i)?;
            let ext = &arena.actors[i].ext;
            let jump = Jump {
                token,
                dest: round_point(dest),
                power,
                generation,
                was_immune: ext.damage_immune,
                was_untargetable: ext.untargetable,
            };
            state_mut(arena, i)?.ready = Some(jump);
            arena.actors[i].position = start;
            arena.actors[i].motion = None;
            arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(StarLordEvent::Takeoff { token })));
            packets = arena.buff(i, 364_403, now, None, None, None)?;
            packets.push(scene(Scene {
                skills: vec![protocol::skill_event(364_401, start, dest, 0, id, 1)?],
                ..Default::default()
            })?);
            packets.extend(arena.sync_speed(i, now)?);
        }
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// `ai03_marks` of `bot_ai03.observation`: the stacks of a valid burn of this
/// Star-Lord on the target, when the burn comes from its current life.
pub(crate) fn observed_stacks(arena: &Arena, i: usize, target: usize, now: Ms) -> R<i64> {
    let Some(mark) = state(arena, i)?.marks.get(&arena.actors[target].id).cloned() else {
        return Ok(0);
    };
    if mark.source_generation == arena.actors[i].generation && valid_mark(arena, i, target, mark.token, now)? {
        return Ok(mark.stacks);
    }
    Ok(0)
}
