//! The skills of the Teddy tank (`server/teddy_actions.py`). Teddy has no skill 10.

use crate::combat_math::School;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, fire_packet, id_bytes, scene, Stat};
use super::super::{dec, round_float, Arena, ArenaError, Flight, FlightKind, Id, Ms, Out, CTX, R};
use super::{ShootOpts, TankRules, DEFAULT};

/// The tank ID of Teddy.
pub(crate) const TANK: i64 = 10_000_032;

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    flight,
    on_bullet_hit,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(306_100),
        1 => Some(306_201),
        2 => Some(306_301),
        _ => None,
    }
}

/// `self.cooldowns = {slot: 0 for slot in SLOTS}`.
fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(super::NoState));
    actor.cooldowns = vec![(0, 0), (1, 0), (2, 0)];
    Ok(())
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

/// `on_bullet_hit`: the basic attack breaks the armor and slows.
fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.template != 306_100 {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let mut packets = Vec::new();
    for template in [306_101, 306_102, 306_103] {
        packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

/// `_flight`: the bomb of slot 2 explodes at its point after its travel time.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 306_301 {
        return arena.base_flight(i, flight, now);
    }
    let (begin, finish, previous) = (flight.begin, flight.finish, flight.previous);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let count = arena.actors.len();
    for target in 0..count {
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && arena.projectile_blocked(i, target, now)?
            && arena.actor_contact(start, end, target, previous, now, 36.0).is_some()
        {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
    }
    if now < finish {
        flight.previous = now;
        arena.queue_flight(i, (now + 20).min(finish), *flight, now);
        return Ok(Vec::new());
    }
    let mut packets = vec![scene(Scene {
        blown_bullets: vec![id_bytes(flight.id)],
        ..Default::default()
    })?];
    for target in 0..count {
        let distance = dist(flight.end, arena.position_at(target, now));
        if !arena.actors[target].alive() || arena.actors[target].camp == camp || distance > 216.0 {
            continue;
        }
        // The damage first; each effect keeps its own radius.
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Energy, false, None)?.0);
        if distance <= 144.0 {
            let target_id = arena.actors[target].id;
            for template in [306_311, 306_321, 306_331, 306_341] {
                packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
            }
        }
    }
    Ok(packets)
}

/// `TeddyActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive()
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    // iUseInStun=1 for slot 1.
    if slot != 1 && arena.blocked(i, false, now)? {
        return Ok(Vec::new());
    }
    if slot != 1 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    if slot == 2 && dist(start, dest) > 528.0 {
        return Ok(Vec::new());
    }
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        _ => 25000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    let mut packets;
    if slot == 0 {
        let raw = arena.combat_stat(i, Stat::EnergyAttack, now)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
    } else if slot == 1 {
        packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(306_201, start, start, id, id, 0)?],
            ..Default::default()
        })?];
        let camp = arena.actors[i].camp;
        let mut allies: Vec<(f64, Id, usize)> = (0..arena.actors.len())
            .filter(|&j| {
                let other = &arena.actors[j];
                other.id != id && other.camp == camp && other.alive() && !other.info.map_object
            })
            .map(|j| (dist(start, arena.position_at(j, now)), arena.actors[j].id, j))
            .collect();
        allies.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut targets = vec![i];
        targets.extend(allies.iter().take(2).map(|item| item.2));
        for target in targets {
            let amount = arena.actors[target].max_hp.mul(&dec(".2"), &CTX)?;
            packets.extend(arena.restore_hp(target, &amount, now)?);
        }
        let keys: Vec<(Id, i64)> = arena.active_buffs.keys().copied().collect();
        for (owner, template) in keys {
            if owner == id && arena.buff_row(template)?.get("iAspect") == Some("-1") {
                packets.extend(arena.remove_buff(i, template, now)?);
            }
        }
    } else {
        // A six-frame projectile that explodes at the selected point after its travel
        // time, whatever is between.
        let ident = arena.new_id(2);
        let fast = arena.has(i, 10_400_233, now);
        let factor = if fast { 1.15 } else { 1.0 };
        let speed = round_float(dist(start, dest) * factor).max(1);
        let duration = if fast { round_float(1000.0 / 1.15) } else { 1000 };
        let raw = arena.combat_stat(i, Stat::EnergyAttack, now)?.mul(&dec("3.79"), &CTX)?;
        let generation = arena.actors[i].generation;
        let mut bomb = Flight::new(FlightKind::Bullet, ident, start, dest, now, duration, raw, generation);
        bomb.template = 306_301;
        bomb.speed = speed;
        arena.queue_flight(i, now + 20, bomb, now);
        packets = vec![fire_packet(ident, id, start, dest, speed, 306_301)?];
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
