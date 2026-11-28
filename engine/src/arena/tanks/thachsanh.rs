//! The skills of the Thach Sanh tank (`server/thachsanh_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, id_bytes, pack_i16, scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Thach Sanh.
pub(crate) const TANK: i64 = 10_000_063;

/// `SPACE`: the buffs of slot 2.
const SPACE: [i64; 5] = [338_302, 338_303, 338_304, 338_305, 338_306];

/// The state of a Thach Sanh (`ThachSanhActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ThachSanh {
    /// `roll`: the roll of slot 10. Python compares the identity of the dictionary;
    /// this number replaces it.
    pub roll: Option<u32>,
    pub serial: u32,
    /// The shared raw budgets of the arrows of slot 1 (`flight['context']`), by cast.
    pub budgets: Vec<(u32, Vec<((Id, u32), Decimal)>)>,
}
tank_state!(ThachSanh);

/// `flight['context']` of an arrow of slot 1: the budget of its cast.
#[derive(Clone, Debug)]
pub(crate) struct Budget {
    pub cast: u32,
}
tank_state!(Budget);

/// The timed events of a Thach Sanh.
#[derive(Clone, Debug)]
pub(crate) enum ThachSanhEvent {
    /// `thach_roll_end`: the roll of slot 10 ends.
    RollEnd { token: u32 },
}
tank_state!(ThachSanhEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    remove_buff,
    blocked,
    flag,
    resume_cooldown,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(338_100),
        1 => Some(338_201),
        2 => Some(338_301),
        10 => Some(338_101),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(ThachSanh::default()));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&ThachSanh> {
    arena.actors[i].state::<ThachSanh>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut ThachSanh> {
    arena.actors[i].state_mut::<ThachSanh>()
}

/// The body of `_cooldown(slot)`: the basic attack of slot 2 has another skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 0 && arena.has(i, 338_302, arena.clock()) { 338_311 } else { skill };
    Ok(protocol::props(skill as u32, slot, -1, end as u64, 0))
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let mut body = cooldown_body(arena, i, slot)?;
    body.extend_from_slice(&arena.actors[i].id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_cooldown(slot, True)`: packet 1579 has no owner; it changes the button of the
/// local player.
fn changed_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    Ok(Out::new(1579, cooldown_body(arena, i, slot)?))
}

/// `_basic_slot()`: a bot keeps packet 1572 with its own ID.
fn basic_slot(arena: &Arena, i: usize) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if arena.actors[i].id == 1 {
        packets.push(changed_packet(arena, i, 0)?);
    }
    packets.push(cooldown_packet(arena, i, 0)?);
    Ok(packets)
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

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in [338_411, 338_412, 338_413] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.extend(basic_slot(arena, i)?);
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let existed = arena.active_buffs.contains(&(arena.actors[i].id, template));
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 338_302 && existed {
        packets.extend(basic_slot(arena, i)?);
    }
    Ok(packets)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.roll.is_some())
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Roll && state(arena, i).is_ok_and(|state| state.roll.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.roll.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.roll = None;
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let id = actor.id;
    let mut packets = vec![scene(Scene {
        moves: vec![protocol::move_event(position, 0, 5, id)?],
        ..Default::default()
    })?];
    packets.extend(arena.remove_buff(i, 338_106, now)?);
    Ok(packets)
}

/// `_reward(now, generation)`: a kill extends slot 2 and resets slot 10.
fn reward(arena: &mut Arena, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || arena.actors[i].generation != generation {
        return Ok(Vec::new());
    }
    let mut packets = arena.buff(i, 338_421, now, None, None, None)?;
    if arena.has(i, 338_305, now) {
        let id = arena.actors[i].id;
        // Five more seconds of the remaining time, not a new form.
        for template in SPACE {
            let end = arena.active_buffs.get(&(id, template)).map_or(0, |(_, end)| *end);
            if end > now {
                packets.extend(arena.buff(i, template, now, None, Some(end - now + 5000), None)?);
            }
        }
        packets.extend(arena.buff(i, 338_405, now, None, None, None)?);
        packets.extend(arena.buff(i, 338_406, now, None, None, None)?);
        arena.actors[i].set_cooldown(10, 0);
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    Ok(packets)
}

/// `_hit(flight, target, now)`.
fn hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let key = (arena.actors[target].id, arena.actors[target].generation);
    let mut raw = flight.raw.clone();
    if flight.template == 338_201 {
        let cast = flight
            .context
            .as_ref()
            .and_then(|context| context.as_any().downcast_ref::<Budget>())
            .map(|budget| budget.cast)
            .ok_or_else(|| ArenaError::Failure("a Thach Sanh arrow without its budget".into()))?;
        let limit = flight.power.mul(&dec("2.25"), &CTX)?;
        let state = state_mut(arena, i)?;
        let Some((_, budget)) = state.budgets.iter_mut().find(|(serial, _)| *serial == cast) else {
            return Err(ArenaError::Failure(format!("no budget for the cast {cast}")));
        };
        let used = budget
            .iter()
            .find(|(owner, _)| *owner == key)
            .map_or_else(Decimal::zero, |(_, used)| used.clone());
        let zero = Decimal::zero();
        let left = limit.sub(&used, &CTX)?;
        raw = Decimal::py_min(&raw, Decimal::py_max(&zero, &left)).clone();
        // The budget counts the raw damage, before armor and shields.
        let total = used.add(&raw, &CTX)?;
        match budget.iter_mut().find(|(owner, _)| *owner == key) {
            Some(item) => item.1 = total,
            None => budget.push((key, total)),
        }
    }
    let mut packets = Vec::new();
    if !raw.is_zero() {
        let was_alive = arena.actors[target].alive();
        let steal = if flight.source_generation == arena.actors[i].generation {
            flight.lifesteal.clone()
        } else {
            Decimal::zero()
        };
        // The kit rolls the critical hit and the basic lifesteal itself.
        let mut opts = DamageOpts::new(target, School::Physical).basic(flight.basic);
        opts.lifesteal = steal;
        opts.critical_handled = flight.basic;
        opts.crystal_vamp = !flight.basic;
        opts.critical_display = flight.critical_display;
        packets.extend(arena.damage_with(i, raw, now, opts)?.0);
        if was_alive && !arena.actors[target].alive() {
            packets.extend(reward(arena, i, now, flight.source_generation)?);
        }
    }
    if flight.template == 338_201 {
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 338_202, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

fn hit_keys(flight: &Flight) -> &[(Id, u32)] {
    match &flight.hits {
        HitSet::Keys(keys) => keys,
        _ => &[],
    }
}

fn add_hit(flight: &mut Flight, key: (Id, u32)) {
    match &mut flight.hits {
        HitSet::Keys(keys) => keys.push(key),
        hits => *hits = HitSet::Keys(vec![key]),
    }
}

fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// `_flight`: all projectiles of the kit. The arrows of slot 2 pierce; all stop at walls.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if actor.alive() && actor.camp != camp && !hit_keys(&flight).contains(&(actor.id, actor.generation)) {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, 36.0) {
                contacts.push((hit, actor.id));
            }
        }
    }
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    for (contact, ident) in contacts {
        if wall.is_some_and(|wall| contact >= wall) {
            break;
        }
        let target = arena.must_find(ident)?;
        add_hit(&mut flight, (ident, arena.actors[target].generation));
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        packets.extend(hit(arena, i, &flight, target, now)?);
        if flight.template != 338_311 {
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
    }
    if now >= finish || wall.is_some() {
        packets.push(if wall.is_some() { blown(flight.id)? } else { expired_bullet(flight.id)? });
        return Ok(packets);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(ThachSanhEvent::RollEnd { token }) = event.as_any().downcast_ref::<ThachSanhEvent>() else {
        return Err(ArenaError::Failure(format!("not a Thach Sanh event: {event:?}")));
    };
    if state(arena, i)?.roll != Some(*token) {
        return Ok(Vec::new());
    }
    let (_, mut packets) = arena.prepare_displacement(i, now)?;
    packets.extend(interrupt(arena, i, now, false)?);
    Ok(packets)
}

/// `ThachSanhActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || !arena.actors[i].alive()
        || state(arena, i)?.roll.is_some()
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
        || (slot != 10 && arena.blocked(i, false, now)?)
    {
        return Ok(Vec::new());
    }
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        2 => 30000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    if slot == 0 {
        let one = Decimal::one();
        let chance = Decimal::py_min(&one, &arena.attr_bonus(i, &[27], now)?).to_f64();
        let critical = arena.rng.random() < chance;
        let ratio = if critical {
            let bonus = Decimal::from(2).add(&arena.attr_bonus(i, &[31], now)?, &CTX)?;
            Decimal::py_max(&one, &bonus).clone()
        } else {
            one.clone()
        };
        let template = if arena.has(i, 338_302, now) { 338_311 } else { 338_100 };
        let raw = power.mul(&dec("1.5"), &CTX)?.mul(&ratio, &CTX)?;
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.power = Some(power);
        opts.speed_multiplier = 1.5;
        opts.lifesteal = arena.attr_bonus(i, &[28], now)?;
        opts.critical_display = critical;
        packets.extend(arena.shoot_with(i, template, start, dest, now, raw, opts)?);
        return Ok(packets);
    }
    if slot == 1 {
        // Five arrows in a sector of 30 degrees share one raw budget.
        let cast = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            let serial = state.serial;
            state.budgets.push((serial, Vec::new()));
            serial
        };
        let angle = (dest.1 - start.1).atan2(dest.0 - start.0);
        for offset in [-15.0f64, -7.5, 0.0, 7.5, 15.0] {
            let rad = angle + offset.to_radians();
            let aim = (
                round_float(start.0 + 600.0 * rad.cos()) as f64,
                round_float(start.1 + 600.0 * rad.sin()) as f64,
            );
            let mut opts = ShootOpts::new(School::Physical);
            opts.power = Some(power.clone());
            opts.context = Some(Box::new(Budget { cast }));
            let raw = power.mul(&dec("1.5"), &CTX)?;
            packets.extend(arena.shoot_with(i, 338_201, start, aim, now, raw, opts)?);
        }
        return Ok(packets);
    }
    if slot == 2 {
        let amount = arena.actors[i].max_hp.mul(&dec(".25"), &CTX)?;
        packets.extend(arena.restore_hp(i, &amount, now)?);
        for template in SPACE {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        packets.extend(basic_slot(arena, i)?);
        return Ok(packets);
    }
    let (body, stopped) = arena.prepare_displacement(i, now)?;
    let body = if stopped.is_empty() { start } else { body };
    // The roll clears crowd control under hard control too, not other marks.
    let id = arena.actors[i].id;
    let keys: Vec<(Id, i64)> = arena.active_buffs.keys().copied().collect();
    for (owner, template) in keys {
        if owner != id {
            continue;
        }
        let row = arena.buff_row(template)?;
        let effect = row.int("nEffectType")?;
        let slow = effect == 201
            && row.get("nTypeParam") == Some("11")
            && row.get("fEffectValA").unwrap_or("0").parse::<Decimal>()? < Decimal::zero();
        if row.get("iAspect") == Some("-1") && (matches!(effect, 30 | 35 | 36 | 66) || slow) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    arena.actors[i].set_cooldown(1, 0);
    packets.push(cooldown_packet(arena, i, 1)?);
    for template in [338_103, 338_104, 338_105, 338_106] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    let dest = point_at(start, dest, 264.0 / dist(start, dest));
    let duration = arena.set_motion(i, body, dest, 720, now, 4)?;
    let motion = arena.actors[i]
        .motion
        .ok_or_else(|| ArenaError::Failure("a roll without a motion".into()))?;
    arena.actors[i].forced_until = motion.end;
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.roll = Some(state.serial);
        state.serial
    };
    arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(ThachSanhEvent::RollEnd { token })));
    packets.extend(stopped);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(motion.dest, pack_i16(720)?, 4, id)?],
        skills: vec![protocol::skill_event(338_101, start, motion.dest, 0, id, 0)?],
        ..Default::default()
    })?);
    Ok(packets)
}
