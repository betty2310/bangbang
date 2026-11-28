//! The skills of Black Panther (`server/panther_actions.py`): a two-stage carry, a
//! jump with mouse-aimed bombs and a Space of six strikes and a finale.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{circle_contact, dist, hypot, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, scene, Stat};
use super::super::bots::team_visible;
use super::super::{dec, round_float, round_point, ActorEvent, Arena, ArenaError, Flight, Id, Motion, Ms, Out, CTX, R};
use super::batch05::{blown, move_packet, stop_packet};
use super::{Action, DamageOpts, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Black Panther.
pub(crate) const TANK: i64 = 10_000_100;

const OWN_BUFFS: [i64; 13] = [
    375_202, 375_211, 375_220, 375_404, 375_405, 375_406, 375_407, 375_302, 375_305, 375_306, 375_313, 375_321, 375_330,
];

/// `combo['kind']`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    E,
    Space,
    R,
}

/// `combo['phase']`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    None,
    EFirst,
    EWait,
    ESecond,
    RFlight,
    RJump,
    RWaitBombs,
}

/// A target that the second E carries (`held[ident]`).
#[derive(Clone, Debug)]
pub(crate) struct Held {
    pub generation: u32,
    pub motion: Option<Motion>,
}

/// The cast of a skill (`combo`).
#[derive(Clone, Debug)]
pub(crate) struct Combo {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub kind: Kind,
    pub generation: u32,
    pub start: Point,
    pub aim: Point,
    pub power: Decimal,
    pub begin: Ms,
    pub previous: Ms,
    pub phase: Phase,
    pub hits: Vec<(Id, u32)>,
    /// `held`, in the order of the dictionary.
    pub held: Vec<(Id, Held)>,
    pub target: Option<Id>,
    pub target_generation: u32,
    pub was_immune: bool,
    pub was_untargetable: bool,
    pub resolving: bool,
    pub finale: bool,
}

/// The state of a Black Panther (`PantherActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Panther {
    pub combo: Option<Combo>,
    pub serial: u32,
}
tank_state!(Panther, |state, shift| {
    if let Some(combo) = &mut state.combo {
        shift(&mut combo.begin);
        shift(&mut combo.previous);
        for (_, held) in &mut combo.held {
            if let Some(motion) = &mut held.motion {
                shift(&mut motion.begin);
                shift(&mut motion.end);
            }
        }
    }
});

/// The context of the projectile of the R: the token of its cast.
#[derive(Clone, Debug)]
pub(crate) struct CastToken(pub u32);
tank_state!(CastToken);

/// The timed events of a Black Panther.
#[derive(Clone, Debug)]
pub(crate) enum PantherEvent {
    /// `panther_visual_remove`.
    VisualRemove(u32),
    Dash { token: u32 },
    ESecond { token: u32 },
    RAim { token: u32 },
    Bombs { token: u32 },
    SpaceHit { token: u32, index: i64 },
    SpaceFinalReady { token: u32 },
    SpaceFinal { token: u32 },
}
tank_state!(PantherEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    handle,
    blocked,
    speed,
    cc_immune,
    on_target_death,
    refers,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(375_100),
        1 => Some(375_201),
        2 => Some(375_301),
        10 => Some(375_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Panther::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Panther> {
    arena.actors[i].state::<Panther>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Panther> {
    arena.actors[i].state_mut::<Panther>()
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: PantherEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// The live cast with this token.
fn combo_mut(arena: &mut Arena, i: usize, token: u32) -> R<Option<&mut Combo>> {
    Ok(state_mut(arena, i)?.combo.as_mut().filter(|combo| combo.token == token))
}

fn combo(arena: &Arena, i: usize, token: u32) -> R<Option<Combo>> {
    Ok(state(arena, i)?.combo.clone().filter(|combo| combo.token == token))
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
    let mut packets = arena.buff(i, 375_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 375_102, now, None, None, None)?);
    Ok(packets)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.combo.is_some())
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.combo.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.combo.as_ref().is_some_and(|combo| combo.kind == Kind::Space) || arena.base_cc_immune(i, now, slow)?)
}

/// `_valid(cast)`.
fn valid(arena: &Arena, i: usize, token: u32) -> R<bool> {
    let actor = &arena.actors[i];
    Ok(state(arena, i)?
        .combo
        .as_ref()
        .is_some_and(|combo| combo.token == token && actor.alive() && actor.generation == combo.generation))
}

/// `_enemies(position, radius, now)`.
fn near_enemies(arena: &Arena, i: usize, position: Point, radius: f64, now: Ms) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if actor.alive()
            && actor.camp != camp
            && !arena.is_untargetable(j)?
            && dist(position, arena.position_at(j, now)) <= radius
            && team_visible(arena, i, j, now)?
        {
            found.push(j);
        }
    }
    Ok(found)
}

/// `_object(template, position, duration, now)`.
fn object(arena: &mut Arena, i: usize, template: i64, position: Point, duration: Ms, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, template, position)?;
    let id = arena.actors[i].id;
    if template == 375_326 {
        arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(PantherEvent::VisualRemove(ident))));
    } else {
        arena.queue_actor(id, now + duration, ActorEvent::ObjectExpire(ident));
    }
    Ok(vec![packet])
}

/// `_finish(now)`.
fn finish(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.combo.take() else {
        return Ok(Vec::new());
    };
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    if cast.kind == Kind::Space {
        actor.ext.untargetable = cast.was_untargetable;
        actor.ext.damage_immune = cast.was_immune;
        actor.ext.info_written = true;
    }
    let id = actor.id;
    let mut packets = vec![move_packet(position, 0, 5, id)?];
    let finished = arena.pk.finished;
    for (ident, held) in &cast.held {
        let target = arena.must_find(*ident)?;
        let actor = &arena.actors[target];
        if actor.generation == held.generation && (actor.motion == held.motion || (finished && actor.motion.is_none())) {
            let position = arena.position_at(target, now);
            let actor = &mut arena.actors[target];
            actor.position = position;
            actor.motion = None;
            actor.forced_until = now;
            packets.push(move_packet(position, 0, 5, *ident)?);
        }
    }
    for template in OWN_BUFFS {
        if arena.active_buffs.contains(&(id, template)) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    if !finished {
        packets.extend(arena.sync_speed(i, now)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    finish(arena, i, now)
}

/// `_motion(cast, start, dest, speed, now, kind)`.
fn motion(arena: &mut Arena, i: usize, token: u32, start: Point, dest: Point, speed: i64, now: Ms, kind: u8) -> R<Vec<Out>> {
    arena.set_motion(i, start, dest, speed, now, kind)?;
    let motion = arena.actors[i].motion.ok_or_else(|| ArenaError::Failure("no motion".into()))?;
    arena.actors[i].forced_until = motion.end;
    if let Some(cast) = combo_mut(arena, i, token)? {
        cast.previous = now;
    }
    queue(arena, i, (now + 20).min(motion.end), PantherEvent::Dash { token });
    let id = arena.actors[i].id;
    Ok(vec![move_packet(motion.dest, speed, kind, id)?])
}

/// `_dash(cast, now)`: one step of the E or of the jump of the R.
fn dash(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    if arena.actors[i].motion.is_none() {
        return finish(arena, i, now);
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if matches!(cast.phase, Phase::EFirst | Phase::ESecond) {
        let camp = arena.actors[i].camp;
        let mut contacts: Vec<(f64, Id)> = Vec::new();
        for target in 0..arena.actors.len() {
            let actor = &arena.actors[target];
            if actor.alive()
                && actor.camp != camp
                && !arena.is_untargetable(target)?
                && !cast.hits.contains(&(actor.id, actor.generation))
            {
                if let Some(hit) = arena.actor_contact(start, end, target, cast.previous, now, TANK_CONTACT_RADIUS) {
                    contacts.push((hit, actor.id));
                }
            }
        }
        contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let phase = cast.phase;
        for (hit, ident) in contacts {
            let target = arena.must_find(ident)?;
            let target_generation = arena.actors[target].generation;
            if let Some(live) = combo_mut(arena, i, token)? {
                live.hits.push((ident, target_generation));
            }
            if phase == Phase::EFirst {
                let impact = round_point(point_at(start, end, hit));
                // E can be interrupted during its wait; that stop must already be clear.
                let position = arena.stop_position_at(i, now, impact);
                let actor = &mut arena.actors[i];
                actor.position = position;
                actor.motion = None;
                actor.forced_until = now;
                if let Some(live) = combo_mut(arena, i, token)? {
                    live.phase = Phase::EWait;
                    live.target = Some(ident);
                    live.target_generation = target_generation;
                }
                packets.extend(arena.remove_buff(i, 375_202, now)?);
                packets.push(stop_packet(arena, id, position)?);
                let target_pos = arena.position_at(target, now);
                packets.push(scene(Scene {
                    moves: vec![protocol::move_event(position, 0, 5, id)?],
                    skills: vec![protocol::skill_event(375_210, impact, target_pos, ident, id, 0)?],
                    ..Default::default()
                })?);
                let raw = cast.power.mul(&dec("1.25"), &CTX)?;
                packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
                if arena.pk.finished {
                    packets.extend(finish(arena, i, now)?);
                    return Ok(packets);
                }
                if !valid(arena, i, token)? {
                    return Ok(packets);
                }
                packets.extend(arena.buff(i, 375_211, now, None, None, None)?);
                queue(arena, i, now + 200, PantherEvent::ESecond { token });
                return Ok(packets);
            }
            // Carry along the remaining dash; one impact per victim/life.
            if !arena.cc_immune(target, now, false)? {
                packets.extend(arena.interrupt(target, now)?);
                let target_start = arena.position_at(target, now);
                let dest = arena.actors[i].motion.map_or(end, |motion| motion.dest);
                arena.set_motion(target, target_start, dest, 792, now, 1)?;
                let target_motion = arena.actors[target].motion;
                if let Some(motion) = target_motion {
                    arena.actors[target].forced_until = motion.end;
                }
                if let Some(live) = combo_mut(arena, i, token)? {
                    let held = Held {
                        generation: target_generation,
                        motion: target_motion,
                    };
                    match live.held.iter_mut().find(|(key, _)| *key == ident) {
                        Some((_, current)) => *current = held,
                        None => live.held.push((ident, held)),
                    }
                }
                let moved = target_motion.map_or(target_start, |motion| motion.dest);
                packets.push(move_packet(moved, 792, 1, ident)?);
            }
            let raw = cast.power.mul(&dec("1.65"), &CTX)?;
            packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
            if arena.pk.finished {
                packets.extend(finish(arena, i, now)?);
                return Ok(packets);
            }
            if !valid(arena, i, token)? {
                return Ok(packets);
            }
        }
    }
    let Some(motion_end) = arena.actors[i].motion.map(|motion| motion.end) else {
        return Err(ArenaError::Failure("a Panther dash without motion".into()));
    };
    if now >= motion_end {
        if cast.phase == Phase::RJump {
            let position = arena.position_at(i, now);
            let actor = &mut arena.actors[i];
            actor.position = position;
            actor.motion = None;
            actor.forced_until = now;
            if let Some(live) = combo_mut(arena, i, token)? {
                live.phase = Phase::RWaitBombs;
            }
            packets.push(move_packet(position, 0, 5, id)?);
            return Ok(packets);
        }
        packets.extend(finish(arena, i, now)?);
        return Ok(packets);
    }
    if let Some(live) = combo_mut(arena, i, token)? {
        live.previous = now;
    }
    queue(arena, i, (now + 20).min(motion_end), PantherEvent::Dash { token });
    Ok(packets)
}

/// `_e_second(cast, now)`: the second carry toward the first victim.
fn e_second(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    let mut target = arena.must_find(cast.target.unwrap_or(0))?;
    let start = arena.position_at(i, now);
    if !arena.actors[target].alive()
        || arena.actors[target].generation != cast.target_generation
        || arena.is_untargetable(target)?
    {
        let candidates = near_enemies(arena, i, start, 336.0, now)?;
        if candidates.is_empty() {
            return finish(arena, i, now);
        }
        let mut best: Option<(f64, Id, usize)> = None;
        for j in candidates {
            let key = (dist(start, arena.position_at(j, now)), arena.actors[j].id);
            if best.is_none_or(|(d, id, _)| key.0 < d || (key.0 == d && key.1 < id)) {
                best = Some((key.0, key.1, j));
            }
        }
        target = best.map(|(_, _, j)| j).unwrap_or(target);
    }
    let mut direction = arena.position_at(target, now);
    if direction == start {
        direction = cast.aim;
    }
    let length = dist(start, direction);
    let dest = point_at(start, direction, 240.0 / if length > 1.0 { length } else { 1.0 });
    if let Some(live) = combo_mut(arena, i, token)? {
        live.phase = Phase::ESecond;
        live.hits.clear();
        live.held.clear();
    }
    let mut packets = arena.remove_buff(i, 375_211, now)?;
    packets.extend(arena.buff(i, 375_220, now, None, None, None)?);
    packets.extend(motion(arena, i, token, start, dest, 792, now, 3)?);
    Ok(packets)
}

/// `_r_hit(cast, target, now)`: the R lands on its target and the tank jumps back.
fn r_hit(arena: &mut Arena, i: usize, token: u32, target: usize, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    let target_pos = arena.position_at(target, now);
    let position = arena.move_destination(i, start, target_pos)?;
    arena.actors[i].position = position;
    arena.actors[i].motion = None;
    let id = arena.actors[i].id;
    let mut packets = vec![move_packet(position, 0, 5, id)?];
    let raw = cast.power.mul(&dec("1.45"), &CTX)?;
    packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
    if arena.pk.finished {
        packets.extend(finish(arena, i, now)?);
        return Ok(packets);
    }
    if !valid(arena, i, token)? {
        return Ok(packets);
    }
    let target_id = arena.actors[target].id;
    packets.extend(arena.buff(i, 375_430, now, Some(target_id), None, None)?);
    for template in [375_404, 375_405, 375_407] {
        // Native auto-move removal resumes held walking immediately. Keep its invisible
        // marker until _finish: bombs follow the jump by 100 ms.
        let duration = if template == 375_407 { Some(-1) } else { None };
        packets.extend(arena.buff(i, template, now, None, duration, None)?);
    }
    if let Some(live) = combo_mut(arena, i, token)? {
        live.phase = Phase::RJump;
    }
    let position = arena.actors[i].position;
    let (dx, dy) = (cast.start.0 - position.0, cast.start.1 - position.1);
    let length = hypot(dx, dy);
    let length = if length > 1.0 { length } else { 1.0 };
    let dest = arena.move_destination(i, position, (position.0 + 336.0 * dx / length, position.1 + 336.0 * dy / length))?;
    // User-approved interpretation: the raw 700 is the jump duration.
    let speed = round_float(dist(position, dest) * 1000.0 / 700.0).max(1);
    packets.extend(motion(arena, i, token, position, dest, speed, now, 4)?);
    queue(arena, i, now + 300, PantherEvent::RAim { token });
    queue(arena, i, now + 800, PantherEvent::Bombs { token });
    Ok(packets)
}

/// `_bombs(cast, now)`: five bombs to the aim.
fn bombs(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    let mut dest = cast.aim;
    if start == dest {
        dest = (start.0 + 1.0, start.1);
    }
    let angle = (dest.1 - start.1).atan2(dest.0 - start.0);
    let raw = cast.power.mul(&dec("1.94"), &CTX)?;
    let mut packets = Vec::new();
    for offset in [-45.0f64, -22.5, 0.0, 22.5, 45.0] {
        let rad = angle + offset.to_radians();
        let aim = (
            round_float(start.0 + 336.0 * rad.cos()) as f64,
            round_float(start.1 + 336.0 * rad.sin()) as f64,
        );
        let mut opts = ShootOpts::new(School::Physical);
        opts.power = Some(cast.power.clone());
        packets.extend(arena.shoot_with(i, 375_420, start, aim, now, raw.clone(), opts)?);
    }
    packets.extend(finish(arena, i, now)?);
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 375_100 {
        return arena.base_flight(i, flight, now);
    }
    if flight.template == 375_310 {
        if now >= flight.finish {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        let due = flight.finish;
        arena.queue_flight(i, due, *flight, now);
        return Ok(Vec::new()); // Presentation only; the Space schedule owns the hit.
    }
    let mut packets = Vec::new();
    if flight.template == 375_401 {
        let token = flight
            .context
            .as_ref()
            .and_then(|context| context.as_any().downcast_ref::<CastToken>())
            .map_or(0, |context| context.0);
        let target = arena.must_find(flight.target.unwrap_or(0))?;
        if !valid(arena, i, token)?
            || !arena.actors[target].alive()
            || arena.is_untargetable(target)?
            || Some(arena.actors[target].generation) != flight.target_generation
        {
            let current = state(arena, i)?.combo.as_ref().is_some_and(|combo| combo.token == token);
            let mut packets = if current { finish(arena, i, now)? } else { Vec::new() };
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let (start, dest) = (flight.pos, arena.position_at(target, now));
        let length = dist(start, dest);
        let reach = flight.speed as f64 * (now - flight.previous) as f64 / 1000.0 / if length > 1.0 { length } else { 1.0 };
        let end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
        if dest != flight.end {
            let mut writer = Writer::new();
            writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
            packets.push(Out::new(1562, writer.finish()));
            flight.end = dest;
        }
        flight.pos = end;
        let before = arena.position_at(target, flight.previous);
        if circle_contact(start, end, before, dest, TANK_CONTACT_RADIUS).is_some() {
            if arena.projectile_blocked(i, target, now)? {
                packets.extend(finish(arena, i, now)?);
            } else {
                packets.extend(r_hit(arena, i, token, target, now)?);
            }
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        if now >= flight.finish {
            packets.extend(finish(arena, i, now)?);
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
    } else {
        let (begin, finish_at, previous) = (flight.begin, flight.finish, flight.previous);
        let span = (finish_at - begin) as f64;
        let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
        let fraction = (now - begin) as f64 / span;
        let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        let camp = arena.actors[i].camp;
        let mut contact: Option<(f64, Id)> = None;
        for target in 0..arena.actors.len() {
            if !arena.actors[target].alive() || arena.actors[target].camp == camp {
                continue;
            }
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, TANK_CONTACT_RADIUS) {
                let id = arena.actors[target].id;
                if contact.is_none_or(|(least, ident)| hit < least || (hit == least && id < ident)) {
                    contact = Some((hit, id));
                }
            }
        }
        let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
        let at_target = contact.filter(|(hit, _)| wall.is_none_or(|wall| *hit < wall));
        if let Some((_, ident)) = at_target {
            let target = arena.must_find(ident)?;
            if arena.projectile_blocked(i, target, now)? {
                return Ok(vec![expired_bullet(flight.id)?]);
            }
        }
        if at_target.is_some() || wall.is_some() || now >= finish_at {
            let fraction = match (at_target, wall) {
                (Some((hit, _)), _) => hit,
                (None, Some(wall)) => wall,
                (None, None) => 1.0,
            };
            let pos = round_point(point_at(start, end, fraction));
            let mut packets = object(arena, i, 375_420, pos, 100, now)?;
            for target in 0..arena.actors.len() {
                if arena.actors[target].alive()
                    && arena.actors[target].camp != camp
                    && dist(pos, arena.position_at(target, now)) <= 96.0
                {
                    let opts = DamageOpts::new(target, School::Physical);
                    packets.extend(arena.damage_with(i, flight.raw.clone(), now, opts)?.0);
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 375_421, now, Some(target_id), None, None)?);
                }
            }
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
    }
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

/// `_space_final(cast, now)`: the finale of the Space.
fn space_final(arena: &mut Arena, i: usize, token: u32, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    if cast.finale {
        return Ok(Vec::new());
    }
    if let Some(live) = combo_mut(arena, i, token)? {
        live.finale = true;
    }
    let center = arena.position_at(i, now);
    let mut packets = finish(arena, i, now)?;
    packets.extend(object(arena, i, 375_323, center, 300, now)?);
    packets.extend(object(arena, i, 375_326, center, 100, now)?);
    let camp = arena.actors[i].camp;
    for target in 0..arena.actors.len() {
        if !arena.actors[target].alive()
            || arena.actors[target].camp == camp
            || dist(center, arena.position_at(target, now)) > 144.0
        {
            continue;
        }
        let victim = &arena.actors[target];
        let missing = victim.max_hp.sub(&victim.hp, &CTX)?;
        let raw = cast.power.mul(&dec("3.5"), &CTX)?.add(&missing.mul(&dec(".15"), &CTX)?, &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        let target_id = arena.actors[target].id;
        if arena.actors[target].alive() && !arena.cc_immune(target, now, false)? {
            packets.extend(arena.interrupt(target, now)?);
            let pos = arena.position_at(target, now);
            let mut aim = if pos != center { pos } else { cast.aim };
            if aim == center {
                aim = (center.0 + 1.0, center.1);
            }
            let (dx, dy) = (aim.0 - center.0, aim.1 - center.1);
            let length = hypot(dx, dy);
            arena.set_motion(target, pos, (pos.0 + 144.0 * dx / length, pos.1 + 144.0 * dy / length), 720, now, 1)?;
            let target_motion = arena.actors[target].motion;
            if let Some(motion) = target_motion {
                arena.actors[target].forced_until = motion.end;
            }
            packets.push(move_packet(target_motion.map_or(pos, |motion| motion.dest), 720, 1, target_id)?);
        }
        packets.extend(arena.buff(i, 375_309, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `_space_hit(cast, index, now)`: one strike of the Space.
fn space_hit(arena: &mut Arena, i: usize, token: u32, index: i64, now: Ms) -> R<Vec<Out>> {
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    let Some(cast) = combo(arena, i, token)? else {
        return Ok(Vec::new());
    };
    let center = arena.position_at(i, now);
    let mut target = arena.must_find(cast.target.unwrap_or(0))?;
    if index != 0 || !arena.actors[target].alive() || arena.actors[target].generation != cast.target_generation {
        let candidates = near_enemies(arena, i, center, 408.0, now)?;
        if candidates.is_empty() {
            return space_final(arena, i, token, now);
        }
        target = *arena.rng.choice(&candidates)?;
    }
    if arena.is_untargetable(target)? {
        return space_final(arena, i, token, now);
    }
    let pos = arena.position_at(target, now);
    let position = arena.blink_destination(i, center, pos);
    arena.actors[i].position = position;
    arena.actors[i].motion = None;
    let (target_id, target_generation) = (arena.actors[target].id, arena.actors[target].generation);
    if let Some(live) = combo_mut(arena, i, token)? {
        live.target = Some(target_id);
        live.target_generation = target_generation;
        live.resolving = true;
    }
    let id = arena.actors[i].id;
    let mut packets = vec![move_packet(position, 0, 5, id)?];
    if index == 0 {
        packets.extend(arena.remove_buff(i, 375_302, now)?);
        packets.extend(arena.buff(i, 375_305, now, None, None, None)?);
        packets.extend(arena.buff(i, 375_306, now, None, Some(3800), None)?);
    } else {
        // Original follow-up slash has a projectile exhibit. It is a visual event
        // only; this scheduled strike owns the damage exactly once.
        let mut opts = ShootOpts::new(School::Physical);
        opts.target = Some(target);
        packets.extend(arena.shoot_with(i, 375_310, center, pos, now, Decimal::zero(), opts)?);
    }
    let mark = if index == 0 { 375_304 } else { 375_312 };
    packets.extend(arena.buff(i, mark, now, Some(target_id), None, None)?);
    let camp = arena.actors[i].camp;
    let raw = cast.power.mul(&dec("2.22"), &CTX)?;
    for victim in 0..arena.actors.len() {
        if arena.actors[victim].alive() && arena.actors[victim].camp != camp && dist(pos, arena.position_at(victim, now)) <= 72.0 {
            packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(victim, School::Physical))?.0);
            let victim_id = arena.actors[victim].id;
            packets.extend(arena.buff(i, 375_309, now, Some(victim_id), None, None)?);
        }
    }
    if let Some(live) = combo_mut(arena, i, token)? {
        live.resolving = false;
    }
    if valid(arena, i, token)? && near_enemies(arena, i, pos, 408.0, now)?.is_empty() {
        packets.extend(space_final(arena, i, token, now)?);
    }
    Ok(packets)
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.combo.clone() else {
        return Ok(Vec::new());
    };
    if cast.kind == Kind::Space && !cast.resolving && cast.target == Some(arena.actors[target].id) {
        let pos = arena.position_at(i, now);
        if near_enemies(arena, i, pos, 408.0, now)?.is_empty() {
            return space_final(arena, i, cast.token, now);
        }
    }
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<PantherEvent>() else {
        return Err(ArenaError::Failure(format!("not a Panther event: {event:?}")));
    };
    let event = event.clone();
    if let PantherEvent::VisualRemove(ident) = event {
        // Native presentation prop375326 begins its impact SWF on remove.
        return arena.remove_object(ident, true);
    }
    let token = match event {
        PantherEvent::VisualRemove(_) => 0,
        PantherEvent::Dash { token }
        | PantherEvent::ESecond { token }
        | PantherEvent::RAim { token }
        | PantherEvent::Bombs { token }
        | PantherEvent::SpaceHit { token, .. }
        | PantherEvent::SpaceFinalReady { token }
        | PantherEvent::SpaceFinal { token } => token,
    };
    if !valid(arena, i, token)? {
        return Ok(Vec::new());
    }
    match event {
        PantherEvent::VisualRemove(_) => Ok(Vec::new()),
        PantherEvent::Dash { .. } => dash(arena, i, token, now),
        PantherEvent::ESecond { .. } => e_second(arena, i, token, now),
        PantherEvent::RAim { .. } => arena.buff(i, 375_406, now, None, None, None),
        PantherEvent::Bombs { .. } => bombs(arena, i, token, now),
        PantherEvent::SpaceHit { index, .. } => space_hit(arena, i, token, index, now),
        PantherEvent::SpaceFinalReady { .. } => arena.buff(i, 375_313, now, None, None, None),
        PantherEvent::SpaceFinal { .. } => space_final(arena, i, token, now),
    }
}

/// `refers`: an event of the live cast names the targets of the cast.
fn refers(arena: &Arena, i: usize, event: &dyn TankState, id: Id) -> bool {
    if super::fields_refer(arena, i, event, id) {
        return true;
    }
    state(arena, i).is_ok_and(|state| {
        state
            .combo
            .as_ref()
            .is_some_and(|combo| combo.target == Some(id) || combo.held.iter().any(|(key, _)| *key == id))
    })
}

/// `handle(message, payload)`: 514 steers the bombs of the R.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    if message != 514 {
        return arena.base_handle(i, message, payload, now);
    }
    let aiming = state(arena, i)?.combo.as_ref().is_some_and(|combo| combo.kind == Kind::R);
    if payload.len() == 8 && aiming && arena.actors[i].alive() {
        let scene_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
        let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
        if scene_id == arena.scene_id && (x, y) != arena.position_at(i, now) {
            if let Some(combo) = state_mut(arena, i)?.combo.as_mut() {
                combo.aim = (x, y); // Original client projects 2000 units.
            }
        }
    }
    Ok(Vec::new())
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    let target = arena.find(target_id);
    if slot == 2 || slot == 10 {
        let Some(target) = target else { return Ok(Vec::new()) };
        let range = if slot == 2 { 240.0 } else { 408.0 };
        if !arena.actors[target].alive()
            || arena.actors[target].camp == arena.actors[i].camp
            || arena.is_untargetable(target)?
            || dist(start, arena.position_at(target, now)) > range
            || !team_visible(arena, i, target, now)?
        {
            return Ok(Vec::new());
        }
    } else if !arena.map.inside(dest) || start == dest {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        1 => 8000,
        2 => 25000,
        10 => 6000,
        _ => interval,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.power = Some(power.clone());
        packets.extend(arena.shoot_with(i, 375_100, start, dest, now, power, opts)?);
        return Ok(packets);
    }
    let (mut body, mut handoff) = (start, Vec::new());
    if slot == 1 {
        let (position, stopped) = arena.prepare_displacement(i, now)?;
        body = if stopped.is_empty() { start } else { position };
        handoff = stopped;
    }
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.serial
    };
    let kind = match slot {
        1 => Kind::E,
        2 => Kind::Space,
        _ => Kind::R,
    };
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?.combo = Some(Combo {
        token,
        kind,
        generation,
        start,
        aim: dest,
        power: power.clone(),
        begin: now,
        previous: 0,
        phase: Phase::None,
        hits: Vec::new(),
        held: Vec::new(),
        target: None,
        target_generation: 0,
        was_immune: false,
        was_untargetable: false,
        resolving: false,
        finale: false,
    });
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    if slot == 1 {
        if let Some(live) = combo_mut(arena, i, token)? {
            live.phase = Phase::EFirst;
        }
        let dest = point_at(start, dest, 408.0 / dist(start, dest));
        packets.extend(arena.buff(i, 375_202, now, None, None, None)?);
        packets.extend(handoff);
        packets.extend(motion(arena, i, token, body, dest, 840, now, 3)?);
    } else if slot == 10 {
        let Some(target) = target else { return Ok(packets) };
        if let Some(live) = combo_mut(arena, i, token)? {
            live.phase = Phase::RFlight;
        }
        let target_pos = arena.position_at(target, now);
        let mut opts = ShootOpts::new(School::Physical);
        opts.target = Some(target);
        opts.power = Some(power);
        opts.through_walls = true;
        opts.context = Some(Box::new(CastToken(token)));
        packets.extend(arena.shoot_with(i, 375_401, start, target_pos, now, Decimal::zero(), opts)?);
    } else {
        let Some(target) = target else { return Ok(packets) };
        let (target_id, target_generation) = (arena.actors[target].id, arena.actors[target].generation);
        let ext = &arena.actors[i].ext;
        let (was_immune, was_untargetable) = (ext.damage_immune, ext.untargetable);
        if let Some(live) = combo_mut(arena, i, token)? {
            live.target = Some(target_id);
            live.target_generation = target_generation;
            live.was_immune = was_immune;
            live.was_untargetable = was_untargetable;
        }
        let actor = &mut arena.actors[i];
        actor.position = start;
        actor.motion = None;
        actor.ext.damage_immune = true;
        actor.ext.untargetable = true;
        actor.ext.info_written = true;
        actor.ext.info_immune_first = true;
        packets.extend(arena.buff(i, 375_302, now, None, None, None)?);
        packets.extend(arena.buff(i, 375_308, now, Some(target_id), None, None)?);
        packets.extend(object(arena, i, 375_307, start, 700, now)?);
        for index in 0..6 {
            queue(arena, i, now + 600 + index * 500, PantherEvent::SpaceHit { token, index });
        }
        queue(arena, i, now + 3800, PantherEvent::SpaceFinalReady { token });
        queue(arena, i, now + 4400, PantherEvent::SpaceFinal { token });
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// The cast of the kit (for the bot kit): `None`, or its kind.
pub(crate) fn combo_kind(arena: &Arena, i: usize) -> R<Option<Kind>> {
    Ok(state(arena, i)?.combo.as_ref().map(|combo| combo.kind))
}

/// `actor.combo['aim'] = dest` of a bot R (`bot_ai08.steer`).
pub(crate) fn steer_aim(arena: &mut Arena, i: usize, dest: Point) -> R<()> {
    if let Some(combo) = state_mut(arena, i)?.combo.as_mut() {
        if combo.kind == Kind::R {
            combo.aim = dest;
        }
    }
    Ok(())
}
