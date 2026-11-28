//! The skills of the Gundam tank (`server/gundam_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, hypot, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::{round_point, ActorEvent, Arena, ArenaError, Id, Ms, Out, CTX, R};
use super::{Action, Flag, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// `GUNDAM`.
pub(crate) const TANK: i64 = 10_000_019;

/// The state of a Gundam (`gundam_actions.GundamActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Gundam {
    /// The serial number of the laser that the tank prepares.
    pub ready: Option<u32>,
    pub cast_serial: u32,
    pub combo_target: Option<(Id, u32)>,
    pub combo_count: i64,
    pub combo_until: Ms,
}
tank_state!(Gundam, |state, shift| shift(&mut state.combo_until));

/// The timed events of a Gundam.
#[derive(Clone, Debug)]
pub(crate) enum GundamEvent {
    /// `missile`: one missile of the skill of slot 1 starts.
    Missile {
        generation: u32,
        target: Id,
        target_generation: u32,
        power: Decimal,
    },
    /// `laser`: the prepared laser of slot 2 fires.
    Laser {
        token: u32,
        generation: u32,
        start: Point,
        dest: Point,
        power: Decimal,
    },
}
tank_state!(GundamEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    on_bullet_hit,
    interrupt,
    on_death,
    update,
    blocked,
    flag,
    resume_event,
    ..DEFAULT
};

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Gundam::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Gundam> {
    arena.actors[i].state::<Gundam>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Gundam> {
    arena.actors[i].state_mut::<Gundam>()
}

/// `GundamActions.blocked(action, now)`.
fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

/// `GundamActions.update(now)`.
fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    if now >= state.combo_until {
        state.combo_target = None;
        state.combo_count = 0;
    }
    arena.base_update(i, now)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<GundamEvent>() else {
        return Err(ArenaError::Failure(format!("not a Gundam event: {event:?}")));
    };
    match event.clone() {
        GundamEvent::Missile {
            generation,
            target,
            target_generation,
            power,
        } => missile(arena, i, now, generation, target, target_generation, &power),
        GundamEvent::Laser {
            token,
            generation,
            start,
            dest,
            power,
        } => laser(arena, i, now, token, generation, start, dest, &power),
    }
}

/// The laser that a Gundam prepares, for `resume_packets`.
fn resume_event(arena: &Arena, i: usize, event: &dyn TankState, _: Ms) -> R<Vec<Out>> {
    let Some(GundamEvent::Laser {
        token,
        generation,
        start,
        dest,
        ..
    }) = event.as_any().downcast_ref::<GundamEvent>()
    else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if state(arena, i)?.ready == Some(*token) && actor.alive() && actor.generation == *generation {
        return Ok(vec![scene(Scene {
            skills: vec![protocol::skill_event(302_801, *start, *dest, 0, actor.id, 1)?],
            ..Default::default()
        })?]);
    }
    Ok(Vec::new())
}

/// `EXTRA_MISSILE_CHANCE`: the chance of one more missile after a basic attack hits.
const EXTRA_MISSILE_CHANCE: f64 = 0.25;

/// `SLOTS`: the skill of each slot.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(302_600),
        1 => Some(302_701),
        2 => Some(302_801),
        10 => Some(302_901),
        _ => None,
    }
}

/// `D(self.effects[effect]['fAddVal'])`.
fn add_value(arena: &Arena, effect: i64) -> R<Decimal> {
    Ok(arena.effect_row(effect)?.decimal("fAddVal")?)
}

/// `actor._cooldown(slot)`: packet 1572 with the end of the cooldown of a slot.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `GundamActions.interrupt(now)`: a prepared laser stops.
fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.ready.is_none() {
        return Ok(Vec::new());
    }
    let wait = arena.skill_cooldown(i, arena.skill_row(302_801)?.int("iSkillBreakCoolTime")?, 2)?;
    state_mut(arena, i)?.ready = None;
    let actor = &mut arena.actors[i];
    actor.set_cooldown(2, now + wait);
    let mut writer = Writer::new();
    writer.u32(actor.id).u32(302_801);
    Ok(vec![Out::new(1583, writer.finish()), cooldown_packet(arena, i, 2)?])
}

/// `GundamActions.on_death()`.
fn on_death(arena: &mut Arena, i: usize) -> R<()> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.combo_target = None;
    state.combo_count = 0;
    state.combo_until = 0;
    Ok(())
}

/// `GundamActions.on_bullet_hit(flight, target, now)`.
fn on_bullet_hit(
    arena: &mut Arena,
    i: usize,
    flight: &super::super::Flight,
    target: usize,
    now: Ms,
) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let target_id = arena.actors[target].id;
    if flight.template == 302_911 {
        packets.extend(arena.buff(i, 302_912, now, Some(target_id), None, None)?);
    }
    // The basic attack, the missiles and the recoil shot count. An extra missile does not.
    if flight.proc
        || !flight.basic
        || !arena.actors[i].alive()
        || flight.source_generation != arena.actors[i].generation
        || !arena.actors[target].alive()
    {
        return Ok(packets);
    }
    let key = (target_id, arena.actors[target].generation);
    let mark_time = arena.buff_row(302_601)?.int("iPersistTime")?;
    let state = state_mut(arena, i)?;
    if state.combo_target != Some(key) || now >= state.combo_until {
        state.combo_count = 0;
    }
    state.combo_target = Some(key);
    state.combo_count += 1;
    state.combo_until = now + mark_time;
    let count = state.combo_count;
    // `_clear_marks(target)`.
    for template in [302_601, 302_602] {
        if let Some((ident, _)) = arena.active_buffs.remove(&(target_id, template)) {
            packets.push(super::super::actor::buff_removed(target_id, ident));
        }
    }
    if count == 3 {
        state_mut(arena, i)?.combo_count = 0;
        packets.extend(arena.buff(i, 302_612, now, Some(target_id), None, None)?);
        let raw = flight.power.mul(&add_value(arena, 302_611)?, &CTX)?;
        packets.extend(arena.damage(i, &raw, now, target, School::Energy, true, None)?.0);
    } else {
        packets.extend(arena.buff(i, 302_600 + count, now, Some(target_id), None, None)?);
    }
    if arena.actors[target].alive() && arena.rng.random() < EXTRA_MISSILE_CHANCE {
        let raw = flight.power.mul(&add_value(arena, 302_701)?, &CTX)?;
        let (start, dest) = (arena.position_at(i, now), arena.position_at(target, now));
        packets.extend(arena.shoot(
            i,
            302_602,
            start,
            dest,
            now,
            raw,
            School::Energy,
            true,
            Some(target),
            1.0,
            true,
            flight.power.clone(),
        )?);
    }
    Ok(packets)
}

/// The event `missile`: one missile of the skill of slot 1 starts.
fn missile(
    arena: &mut Arena,
    i: usize,
    now: Ms,
    generation: u32,
    target: Id,
    target_generation: u32,
    power: &Decimal,
) -> R<Vec<Out>> {
    let target = arena.must_find(target)?;
    let (actor, victim) = (&arena.actors[i], &arena.actors[target]);
    if !(actor.alive() && actor.generation == generation && victim.alive() && victim.generation == target_generation) {
        return Ok(Vec::new());
    }
    let raw = power.mul(&add_value(arena, 302_701)?, &CTX)?;
    let (start, dest) = (arena.position_at(i, now), arena.position_at(target, now));
    arena.shoot(
        i,
        302_701,
        start,
        dest,
        now,
        raw,
        School::Energy,
        true,
        Some(target),
        1.0,
        false,
        power.clone(),
    )
}

/// The event `laser`: the prepared laser of slot 2 fires.
#[allow(clippy::too_many_arguments)]
fn laser(
    arena: &mut Arena,
    i: usize,
    now: Ms,
    token: u32,
    generation: u32,
    start: Point,
    dest: Point,
    power: &Decimal,
) -> R<Vec<Out>> {
    let ready = state(arena, i)?.ready;
    let actor = &arena.actors[i];
    if !actor.alive() || actor.generation != generation || ready != Some(token) {
        return Ok(Vec::new());
    }
    let (id, camp) = (actor.id, actor.camp);
    state_mut(arena, i)?.ready = None;
    let mut packets = vec![scene(Scene {
        skills: vec![protocol::skill_event(302_801, start, dest, 0, id, 0)?],
        ..Default::default()
    })?];
    let distance = dist(start, dest);
    let (ux, uy) = ((dest.0 - start.0) / distance, (dest.1 - start.1) / distance);
    let effect = arena.effect_row(302_801)?;
    let length = effect.int("iRange1")? as f64;
    let half_width = effect.int("iRange2")? as f64 / 2.0;
    let raw = power.mul(&effect.decimal("fAddVal")?, &CTX)?;
    // The area is a rectangle from the tank. The targets are the actors that are in
    // the arena now; this engine has no skill that makes a new actor.
    for target in 0..arena.actors.len() {
        let victim = &arena.actors[target];
        if !victim.alive() || victim.camp == camp {
            continue;
        }
        let (tx, ty) = arena.position_at(target, now);
        let (dx, dy) = (tx - start.0, ty - start.1);
        let (along, side) = (dx * ux + dy * uy, -dx * uy + dy * ux);
        let outside_x = py_max3(0.0, -along, along - length);
        let outside_y = py_max3(0.0, side.abs() - half_width, f64::NEG_INFINITY);
        if hypot(outside_x, outside_y) <= TANK_CONTACT_RADIUS {
            packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
        }
    }
    Ok(packets)
}

/// The builtin `max(a, b, c)` of Python: the first of the largest values.
fn py_max3(a: f64, b: f64, c: f64) -> f64 {
    let mut largest = a;
    for value in [b, c] {
        if value > largest {
            largest = value;
        }
    }
    largest
}

/// `GundamActions.cast(slot, start, dest, target_id, now)`.
pub(crate) fn cast(
    arena: &mut Arena,
    i: usize,
    slot: u8,
    start: Point,
    dest: Point,
    target_id: Id,
    now: Ms,
) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)? || arena.actors[i].cooldown(slot).is_some_and(|end| end > now) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let (id, camp, generation) = (arena.actors[i].id, arena.actors[i].camp, arena.actors[i].generation);
    let mut dest = dest;
    let mut target = None;
    if slot == 1 {
        let Some(position) = arena.find(target_id) else {
            return Ok(Vec::new());
        };
        let victim = &arena.actors[position];
        let range = arena.skill_row(skill)?.int("iRange")? as f64;
        if !victim.alive()
            || victim.camp == camp
            || arena.is_untargetable(position)?
            || dist(start, arena.position_at(position, now)) > range
        {
            return Ok(Vec::new());
        }
        dest = arena.position_at(position, now);
        target = Some(position);
    } else if !arena.map.inside(dest) || start == dest {
        return Ok(Vec::new());
    }
    let wait = if slot == 0 {
        arena.fire_interval(i, now)?
    } else {
        arena.skill_row(skill)?.int("iCoolTime")?
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let raw = power.mul(&add_value(arena, 302_600)?, &CTX)?;
        let mut packets = arena.shoot(
            i,
            skill,
            start,
            dest,
            now,
            raw,
            School::Energy,
            true,
            None,
            2.0,
            false,
            power,
        )?;
        packets.push(cooldown_packet(arena, i, slot)?);
        return Ok(packets);
    }
    if let Some(position) = target {
        let row = arena.skill_row(skill)?;
        let (count, interval) = (row.int("iCount")?, row.int("iInterval")?);
        let (victim, victim_generation) = (arena.actors[position].id, arena.actors[position].generation);
        for number in 1..=count {
            let event = ActorEvent::Kit(Box::new(GundamEvent::Missile {
                generation,
                target: victim,
                target_generation: victim_generation,
                power: power.clone(),
            }));
            arena.queue_actor(id, now + number * interval, event);
        }
        return Ok(vec![
            scene(Scene {
                skills: vec![protocol::skill_event(skill as u32, start, dest, victim, id, 0)?],
                ..Default::default()
            })?,
            cooldown_packet(arena, i, slot)?,
        ]);
    }
    if slot == 10 {
        let raw = power.mul(&add_value(arena, 302_911)?, &CTX)?;
        let mut packets = arena.shoot(
            i,
            302_911,
            start,
            dest,
            now,
            raw,
            School::Energy,
            true,
            None,
            1.0,
            false,
            power,
        )?;
        // The recoil moves the tank away from the shot.
        let effect = arena.effect_row(302_902)?;
        let (recoil, speed) = (effect.int("nEffectValB")?, effect.int("fEffectVal")?);
        let end = point_at(start, dest, -recoil as f64 / dist(start, dest));
        let mut end = arena.map.clamp_tank_position(end);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        if let Some(wall) = arena.map.wall_contact(body, end, TANK_CONTACT_RADIUS, &[], false) {
            let fraction = wall - 0.001;
            end = point_at(body, end, if fraction > 0.0 { fraction } else { 0.0 });
        }
        let end = round_point(end);
        let duration = arena.set_motion(i, body, end, speed, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let end = arena.actors[i].motion.map_or(end, |motion| motion.dest);
        packets.extend(stopped);
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(end, super::super::actor::pack_i16(speed)?, 3, id)?],
            ..Default::default()
        })?);
        packets.push(cooldown_packet(arena, i, slot)?);
        return Ok(packets);
    }
    // Slot 2: the tank stops and prepares the laser.
    let ready_time = arena.skill_row(skill)?.int("iReadyTime")?;
    let token = {
        let state = state_mut(arena, i)?;
        state.cast_serial += 1;
        state.ready = Some(state.cast_serial);
        state.cast_serial
    };
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { body };
    arena.actors[i].motion = None;
    let event = ActorEvent::Kit(Box::new(GundamEvent::Laser {
        token,
        generation,
        start,
        dest,
        power,
    }));
    arena.queue_actor(id, now + ready_time, event);
    let mut packets = vec![
        scene(Scene {
            moves: vec![protocol::move_event(start, 0, 5, id)?],
            skills: vec![protocol::skill_event(skill as u32, start, dest, 0, id, 1)?],
            ..Default::default()
        })?,
        cooldown_packet(arena, i, slot)?,
    ];
    packets.extend(stopped);
    Ok(packets)
}
