//! `melee_common.py`: the geometry and the piercing contact that many kits share.
//! `prepare_displacement` is `Arena::prepare_displacement` in `actor.rs`.

#![allow(dead_code)] // The functions are for the kits; not each kit uses each function.

use crate::geometry::{dist, hypot, point_at, Point};
use crate::protocol::Scene;

use super::super::actor::{expired_bullet, id_bytes, scene};
use super::super::{Arena, Flight, HitSet, Motion, Ms, Out, R};

/// `aimed(start, dest, distance, fixed=)`: the point at `distance` on the line to
/// `dest`, rounded. Without `fixed` the point is not after `dest`.
pub(crate) fn aimed(start: Point, dest: Point, distance: f64, fixed: bool) -> Point {
    let length = dist(start, dest);
    if length == 0.0 {
        return start;
    }
    let fraction = if fixed || distance / length < 1.0 { distance / length } else { 1.0 };
    super::super::round_point(point_at(start, dest, fraction))
}

/// `enemies(actor, area=)`: the living actors of the other camps that the actor can
/// select, in the order of `arena.actors`.
pub(crate) fn enemies(arena: &Arena, i: usize, area: bool) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let other = &arena.actors[j];
        if !other.alive() || other.camp == camp {
            continue;
        }
        let selectable = if area { arena.is_area_targetable(j)? } else { !arena.is_untargetable(j)? };
        if selectable {
            found.push(j);
        }
    }
    Ok(found)
}

/// `in_cone(pos, start, dest, radius, degrees)`.
pub(crate) fn in_cone(pos: Point, start: Point, dest: Point, radius: f64, degrees: f64) -> bool {
    if dist(start, pos) > radius {
        return false;
    }
    let angle = (pos.1 - start.1).atan2(pos.0 - start.0) - (dest.1 - start.1).atan2(dest.0 - start.0);
    angle.sin().atan2(angle.cos()).abs() <= (degrees / 2.0).to_radians()
}

/// `in_strip(pos, start, dest, length, width)`.
pub(crate) fn in_strip(pos: Point, start: Point, dest: Point, length: f64, width: f64) -> bool {
    let (dx, dy) = (dest.0 - start.0, dest.1 - start.1);
    let distance = hypot(dx, dy);
    if distance == 0.0 {
        return false;
    }
    let (x, y) = (pos.0 - start.0, pos.1 - start.1);
    let along = (x * dx + y * dy) / distance;
    0.0 <= along && along <= length && (x * dy - y * dx).abs() / distance <= width / 2.0
}

/// `piercing_step(actor, flight, now, on_hit, pierce=, contact_radius=)`: one step of a
/// projectile that hits each enemy once. `flight.hits` must be `HitSet::Keys`.
/// `on_hit(arena, flight, target, now)` gets the projectile that it can change.
pub(crate) fn piercing_step(
    arena: &mut Arena,
    i: usize,
    mut flight: Box<Flight>,
    now: Ms,
    pierce: bool,
    contact_radius: f64,
    mut on_hit: impl FnMut(&mut Arena, &mut Flight, usize, Ms) -> R<Vec<Out>>,
) -> R<Vec<Out>> {
    let span = (flight.finish - flight.begin) as f64;
    let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / span);
    let fraction = (now - flight.begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let wall = if flight.through_walls {
        None
    } else {
        arena.map.wall_contact(start, end, 0.0, &[], false)
    };
    let mut contacts: Vec<(f64, u32, usize)> = Vec::new();
    for target in enemies(arena, i, false)? {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if hit_keys(&flight).contains(&key) {
            continue;
        }
        if let Some(hit) = arena.actor_contact(start, end, target, flight.previous, now, contact_radius) {
            if wall.is_none_or(|wall| hit < wall) {
                contacts.push((hit, key.0, target));
            }
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    let blown = |ident: u32| {
        scene(Scene {
            blown_bullets: vec![id_bytes(ident)],
            ..Default::default()
        })
    };
    for (_, _, target) in contacts {
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if let HitSet::Keys(keys) = &mut flight.hits {
            keys.push(key);
        }
        packets.extend(on_hit(arena, &mut flight, target, now)?);
        if !pierce {
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
    }
    if wall.is_some() {
        packets.push(blown(flight.id)?);
        return Ok(packets);
    }
    if now >= flight.finish {
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

fn hit_keys(flight: &Flight) -> &[(u32, u32)] {
    match &flight.hits {
        HitSet::Keys(keys) => keys,
        _ => &[],
    }
}

/// `accept_water_reclip(target, cast)`: the motion of the target is the motion that a
/// water wall of Thuy Tinh cut from the motion of this cast. `cast_motion` is
/// `cast['motion']`, `water_origin` is `cast['water_motion_origin']['motion']`; the
/// function sets it when it accepts.
pub(crate) fn accept_water_reclip(arena: &Arena, target: usize, cast_motion: Option<Motion>, water_origin: &mut Option<Motion>) -> bool {
    let actor = &arena.actors[target];
    let Some(record) = &actor.ext.water_motion_reclip else {
        return false;
    };
    if record.generation != actor.generation || actor.motion.is_none() || actor.motion != record.motion {
        return false;
    }
    let Some(origin) = record.origin else {
        return false;
    };
    if water_origin.or(cast_motion) != Some(origin) {
        return false;
    }
    *water_origin = Some(origin);
    true
}
