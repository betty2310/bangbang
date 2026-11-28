//! The skills of the Quan Vu tank (`server/quanvu_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene};

use super::super::actor::{pack_i16, scene, Stat};
use super::super::{
    dec, round_float, round_point, ActorEvent, Arena, ArenaError, FlightKind, Id, Ms, Out, CTX, R,
};
use super::{TankRules, DEFAULT};
use crate::tank_state;

/// `QUAN_VU`.
pub(crate) const TANK: i64 = 10_000_056;
/// `R_USE_INTERVAL_MS`.
const R_USE_INTERVAL_MS: i64 = 1500;
/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// The state of a Quan Vu (`QuanVuActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct QuanVu {
    pub e_second_until: Ms,
    pub r_count: i64,
    pub r_next_charge: Ms,
    pub dash_id: u32,
}
tank_state!(QuanVu, |state, shift| {
    shift(&mut state.e_second_until);
    shift(&mut state.r_next_charge);
});

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    on_dash_hit,
    on_death,
    update,
    damage_bonus,
    dash_id,
    charge_slots: &[10],
    resume_cooldown,
    ..DEFAULT
};

fn init(arena: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    let r_count = arena.skill_row(331_221)?.int("iStackCount")?;
    actor.kit = super::super::Kit::Tank(Box::new(QuanVu {
        r_count,
        ..QuanVu::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&QuanVu> {
    arena.actors[i].state::<QuanVu>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut QuanVu> {
    arena.actors[i].state_mut::<QuanVu>()
}

/// `getattr(actor, 'e_second_until', 0)` for the bots.
pub(crate) fn e_second_until(arena: &Arena, i: usize) -> Ms {
    state(arena, i).map_or(0, |state| state.e_second_until)
}

fn dash_id(arena: &Arena, i: usize) -> Option<u32> {
    state(arena, i).ok().map(|state| state.dash_id)
}

/// `damage_bonus(target)`: more damage on a target with less than half of its HP.
fn damage_bonus(arena: &Arena, _: usize, target: usize) -> R<Decimal> {
    let victim = &arena.actors[target];
    let half = victim.hp.mul(&Decimal::from(2), &CTX)? < victim.max_hp;
    let extra = if half {
        arena.buff_row(331_102)?.decimal("fEffectValA")?
    } else {
        Decimal::zero()
    };
    Ok(Decimal::one().add(&extra, &CTX)?)
}

fn on_death(arena: &mut Arena, i: usize) -> R<()> {
    let state = state_mut(arena, i)?;
    state.e_second_until = 0;
    state.dash_id += 1;
    Ok(())
}

/// `on_dash_hit(position, target, now)`: the dash of slot 1 stops at the first enemy.
fn on_dash_hit(arena: &mut Arena, i: usize, position: Point, target: usize, now: Ms) -> R<Vec<Out>> {
    let position = arena.stop_position_at(i, now, position);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    let id = actor.id;
    let victim = arena.actors[target].id;
    let mut packets = vec![
        protocol::stop_move(arena.scene_id, id, position)?.into(),
        scene(Scene {
            skills: vec![protocol::skill_event(331_203, position, arena.position_at(target, now), victim, id, 0)?],
            ..Default::default()
        })?,
    ];
    if arena.actors[target].alive() {
        packets.extend(arena.buff(i, 331_204, now, Some(victim), None, None)?);
    }
    Ok(packets)
}

/// `_cooldown(slot, changed)`: packet 1579 for object 1 when `changed`, else 1572.
fn cooldown(arena: &Arena, i: usize, slot: u8, changed: bool) -> R<Out> {
    let actor = &arena.actors[i];
    let state = state(arena, i)?;
    let mut skill: u32 = match slot {
        0 => 331_100,
        1 => 331_201,
        2 => 331_301,
        10 => 331_221,
        _ => return Err(ArenaError::Failure(format!("no skill slot {slot}"))),
    };
    let Some(mut end) = actor.cooldown(slot) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    if slot == 1 && state.e_second_until != 0 {
        (skill, end) = (331_211, 0);
    }
    let (count, next) = if slot == 10 { (state.r_count as i8, state.r_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill, slot, count, end as u64, next as u64);
    if changed && actor.id == 1 {
        return Ok(Out::new(1579, body));
    }
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    cooldown(arena, i, slot, false)
}

/// `resume_packets` sends `_cooldown(slot, True)` first for slots 1 and 2 of the viewer.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && (slot == 1 || slot == 2) {
        packets.push(cooldown(arena, i, slot, true)?);
    }
    packets.push(cooldown(arena, i, slot, false)?);
    Ok(packets)
}

/// `_space_hit(start, now, victim)`: the execute or the damage of slot 2, then the
/// knock back.
fn space_hit(arena: &mut Arena, i: usize, start: Point, now: Ms, victim: usize) -> R<Vec<Out>> {
    let threshold = arena.effect_row(331_301)?.decimal("fEffectVal")?;
    let target = &arena.actors[victim];
    let execute = target.hp <= target.max_hp.mul(&threshold, &CTX)?;
    let mut packets = Vec::new();
    if execute {
        // The general damage immunity is not an immunity to the execute.
        let floor = target.ext.death_floor.clone().unwrap_or_else(Decimal::zero);
        if floor.is_zero() {
            let credit = (arena.actors[i].id, arena.actors[i].generation);
            arena.actors[victim].damage_credit = Some(credit);
            let result = arena.commit_hp(victim, &Decimal::zero(), now, false);
            arena.actors[victim].damage_credit = None;
            packets.extend(result?);
            if arena.actors[victim].alive() {
                // A form change on the first lethal hit is not a kill.
                return Ok(packets);
            }
            let id = arena.actors[i].id;
            packets.push(scene(Scene {
                skills: vec![protocol::skill_event(331_101, start, start, id, id, 0)?],
                ..Default::default()
            })?);
            let actor = &arena.actors[i];
            let heal = actor.max_hp.sub(&actor.hp, &CTX)?.mul(&dec("0.25"), &CTX)?;
            packets.extend(arena.restore_hp(i, &heal, now)?);
            let stacks = arena.skill_row(331_221)?.int("iStackCount")?;
            let wait = arena.skill_cooldown(i, 1500, 2)?;
            let state = state_mut(arena, i)?;
            state.e_second_until = 0;
            state.r_count = stacks;
            state.r_next_charge = 0;
            let actor = &mut arena.actors[i];
            actor.set_cooldown(1, 0);
            actor.set_cooldown(10, 0);
            actor.set_cooldown(2, now + wait);
            packets.push(cooldown(arena, i, 1, true)?);
            packets.push(cooldown(arena, i, 1, false)?);
            packets.push(cooldown(arena, i, 10, false)?);
            packets.push(cooldown(arena, i, 2, false)?);
        }
    } else {
        let raw = arena
            .combat_stat(i, Stat::Attack, now)?
            .mul(&arena.effect_row(331_302)?.decimal("fAddVal")?, &CTX)?;
        packets.extend(arena.damage(i, &raw, now, victim, School::Physical, false, None)?.0);
    }
    if arena.pk.finished {
        return Ok(packets);
    }
    if arena.actors[victim].alive() && !arena.cc_immune(victim, now, false)? {
        let current = arena.position_at(victim, now);
        let origin = arena.stop_position(victim, now);
        let distance = dist(start, origin);
        if distance != 0.0 {
            // The dash of the victim ends before its new motion.
            if origin != current {
                arena.actors[victim].position = origin;
                arena.actors[victim].motion = None;
            }
            packets.extend(arena.interrupt(victim, now)?);
            let victim_id = arena.actors[victim].id;
            if origin != current {
                packets.push(protocol::stop_move(arena.scene_id, victim_id, origin)?.into());
            }
            let effect = arena.effect_row(331_303)?;
            let (push, speed) = (effect.int("nEffectValB")?, effect.int("fEffectVal")?);
            let mut dest = point_at(start, origin, 1.0 + push as f64 / distance);
            if let Some(wall) = arena.map.wall_contact(origin, dest, TANK_CONTACT_RADIUS, &[], false) {
                let fraction = wall - 0.001;
                dest = point_at(origin, dest, if fraction > 0.0 { fraction } else { 0.0 });
            }
            let dest = round_point(dest);
            let duration = arena.set_motion(victim, origin, dest, speed, now, 3)?;
            let dest = arena.actors[victim].motion.map_or(dest, |motion| motion.dest);
            arena.actors[victim].forced_until = now + duration;
            packets.push(scene(Scene {
                moves: vec![protocol::move_event(dest, pack_i16(speed)?, 3, victim_id)?],
                ..Default::default()
            })?);
        }
    }
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let until = state(arena, i)?.e_second_until;
    if until != 0 && now >= until {
        state_mut(arena, i)?.e_second_until = 0;
        packets.push(cooldown(arena, i, 1, true)?);
        packets.push(cooldown(arena, i, 1, false)?);
    }
    let next = state(arena, i)?.r_next_charge;
    if next != 0 && now >= next {
        let row = arena.skill_row(331_221)?;
        let (maximum, recharge) = (row.int("iStackCount")?, row.int("iCoolTime")?);
        let recharge = arena.skill_cooldown(i, recharge, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        while state.r_count < maximum && now >= state.r_next_charge {
            state.r_count += 1;
            state.r_next_charge += recharge;
        }
        if state.r_count == maximum {
            state.r_next_charge = 0;
        }
        packets.push(cooldown(arena, i, 10, false)?);
    }
    Ok(packets)
}

/// `cast(slot, start, dest, target, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target: Id, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let second_e = slot == 1 && state(arena, i)?.e_second_until > now;
    let Some(end) = arena.actors[i].cooldown(slot) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    if arena.blocked(i, false, now)? || (end > now && !second_e) {
        return Ok(packets);
    }
    let mut dest = dest;
    let mut victim = None;
    if second_e || slot == 2 {
        let Some(position) = arena.find(target) else {
            return Ok(packets);
        };
        let other = &arena.actors[position];
        if other.camp == arena.actors[i].camp || !other.alive() || arena.is_untargetable(position)? {
            return Ok(packets);
        }
        let range = arena.skill_row(if second_e { 331_211 } else { 331_301 })?.int("iRange")?;
        dest = arena.position_at(position, now);
        if dist(start, dest) > range as f64 {
            return Ok(packets);
        }
        victim = Some(position);
    } else if (slot == 0 || slot == 1) && (!arena.map.inside(dest) || dest == start) {
        return Ok(packets);
    }
    let id = arena.actors[i].id;
    if slot == 0 {
        let interval = arena.fire_interval(i, now)?;
        arena.actors[i].set_cooldown(0, now + interval);
        let power = arena.combat_stat(i, Stat::Attack, now)?;
        let energy = arena.combat_stat(i, Stat::EnergyAttack, now)?;
        packets.extend(arena.shoot(i, 331_100, start, dest, now, power, School::Physical, true, None, 1.0, false, energy)?);
        packets.push(cooldown(arena, i, 0, false)?);
    } else if second_e {
        let Some(victim) = victim else {
            return Ok(packets);
        };
        let dest = arena.blink_destination(i, start, dest);
        {
            let state = state_mut(arena, i)?;
            // An E2 stops a flight of E1 that has not ended.
            state.dash_id += 1;
            state.e_second_until = 0;
        }
        let actor = &mut arena.actors[i];
        actor.position = dest;
        actor.motion = None;
        actor.forced_until = 0;
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(dest, 0, 5, id)?],
            skills: vec![protocol::skill_event(331_211, start, dest, target, id, 0)?],
            ..Default::default()
        })?);
        packets.push(cooldown(arena, i, 1, true)?);
        packets.push(cooldown(arena, i, 1, false)?);
        let victim_id = arena.actors[victim].id;
        packets.extend(arena.buff(i, 331_211, now, Some(victim_id), None, None)?);
        packets.extend(arena.buff(i, 331_212, now, Some(victim_id), None, None)?);
        let dot = arena.buff_row(331_212)?;
        let (fix, interval, persist) = (dot.decimal("fFixParam")?, dot.int("iCoolTime")?, dot.int("iPersistTime")?);
        let raw = arena.combat_stat(i, Stat::Attack, now)?.mul(&fix, &CTX)?;
        packets.extend(arena.damage(i, &raw, now, victim, School::Physical, false, None)?.0);
        if arena.has(victim, 331_212, now) {
            let generation = arena.actors[i].generation;
            let target_generation = arena.actors[victim].generation;
            let version = arena.actors[victim].buff_versions.get(&331_212).copied().unwrap_or(0);
            let mut offset = interval;
            while offset < persist + 1 {
                let event = ActorEvent::Damage {
                    generation: target_generation,
                    raw: raw.clone(),
                    buff_id: 331_212,
                    version,
                    target: Some(victim_id),
                    source_generation: Some(generation),
                };
                arena.queue_actor(id, now + offset, event);
                offset += interval;
            }
        }
    } else if slot == 1 {
        let distance = dist(start, dest);
        let range = arena.skill_row(331_201)?.int("iRange")? as f64;
        let length = if range < distance { range } else { distance };
        let dest = (
            round_float(start.0 + (dest.0 - start.0) * length / distance) as f64,
            round_float(start.1 + (dest.1 - start.1) * length / distance) as f64,
        );
        // The description allows the dash through the obstructions of the map.
        let speed_text = arena.effect_row(331_201)?.get("fEffectVal").unwrap_or("0").to_string();
        let speed = speed_text
            .parse::<f64>()
            .map_err(|_| ArenaError::Failure(format!("speed {speed_text}")))? as i64;
        let duration = arena.set_motion(i, start, dest, speed, now, 3)?;
        let dest = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
        arena.actors[i].forced_until = now + duration;
        let wait = arena.skill_cooldown(i, arena.skill_row(331_201)?.int("iCoolTime")?, 1)?;
        arena.actors[i].set_cooldown(1, now + wait);
        let persist = arena.buff_row(331_205)?.int("iPersistTime")?;
        state_mut(arena, i)?.e_second_until = now + persist;
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(dest, pack_i16(speed)?, 3, id)?],
            skills: vec![protocol::skill_event(331_201, start, dest, 0, id, 0)?],
            ..Default::default()
        })?);
        packets.extend(arena.buff(i, 331_202, now, None, None, None)?);
        packets.extend(arena.buff(i, 331_206, now, None, None, None)?);
        packets.push(cooldown(arena, i, 1, true)?);
        let dash = {
            let state = state_mut(arena, i)?;
            state.dash_id += 1;
            state.dash_id
        };
        let raw = arena
            .combat_stat(i, Stat::Attack, now)?
            .mul(&arena.effect_row(331_203)?.decimal("fAddVal")?, &CTX)?;
        arena.launch(i, FlightKind::Dash, dash, start, dest, duration, raw, now);
    } else if slot == 10 {
        if state(arena, i)?.r_count == 0 {
            return Ok(packets);
        }
        state_mut(arena, i)?.r_count -= 1;
        let wait = arena.skill_cooldown(i, R_USE_INTERVAL_MS, 10)?;
        arena.actors[i].set_cooldown(10, now + wait);
        if state(arena, i)?.r_next_charge == 0 {
            let recharge = arena.skill_cooldown(i, arena.skill_row(331_221)?.int("iCoolTime")?, NO_SLOT)?;
            state_mut(arena, i)?.r_next_charge = now + recharge;
        }
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(331_221, start, start, id, id, 0)?],
            ..Default::default()
        })?);
        packets.push(cooldown(arena, i, 10, false)?);
        let mut any_damage = false;
        let camp = arena.actors[i].camp;
        let effect = arena.effect_row(331_221)?;
        let (radius, factor) = (effect.int("iRange1")? as f64, effect.decimal("fAddVal")?);
        for target in 0..arena.actors.len() {
            let other = &arena.actors[target];
            if !(other.alive()
                && other.camp != camp
                && arena.is_area_targetable(target)?
                && dist(start, arena.position_at(target, now)) <= radius)
            {
                continue;
            }
            let raw = arena.combat_stat(i, Stat::Attack, now)?.mul(&factor, &CTX)?;
            let (hits, damaged) = arena.damage(i, &raw, now, target, School::Physical, false, None)?;
            packets.extend(hits);
            any_damage |= damaged;
            if arena.actors[target].alive() {
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 331_222, now, Some(target_id), None, None)?);
            }
        }
        if any_damage {
            let end = arena.actors[i].cooldown(1).unwrap_or(0);
            if end > now {
                arena.actors[i].set_cooldown(1, now.max(end - 1000));
            }
            packets.push(cooldown(arena, i, 1, false)?);
            packets.extend(arena.buff(i, 331_224, now, None, None, None)?);
        }
    } else if slot == 2 {
        let Some(victim) = victim else {
            return Ok(packets);
        };
        let wait = arena.skill_cooldown(i, arena.skill_row(331_301)?.int("iCoolTime")?, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(331_301, start, dest, target, id, 0)?],
            ..Default::default()
        })?);
        packets.push(cooldown(arena, i, 2, false)?);
        packets.extend(arena.buff(i, 331_304, now, None, None, None)?);
        packets.extend(space_hit(arena, i, start, now, victim)?);
    }
    Ok(packets)
}
