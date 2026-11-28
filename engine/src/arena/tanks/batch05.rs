//! Small helpers that the kits of batch k05 share (Zhao Yun, Lu Bu, Zoro, Sword God,
//! Kirito and Mulan): the packets that their Python code builds in place.

use crate::decimal::{float_repr, Decimal};
use crate::geometry::Point;
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{id_bytes, pack_i16, scene};
use super::super::{Arena, Flight, HitSet, Id, Ms, Out, CTX, R};

/// `scene(skills=(actor._skill_event(skill, start, dest, target, ready=ready),))`.
pub(crate) fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

/// `scene(moves=(actor._move_event(position, speed, kind, owner),))`.
pub(crate) fn move_packet(position: Point, speed: i64, kind: u8, owner: Id) -> R<Out> {
    scene(Scene {
        moves: vec![protocol::move_event(position, pack_i16(speed)?, kind, owner)?],
        ..Default::default()
    })
}

/// `stop_move(scene_id, owner, position)`.
pub(crate) fn stop_packet(arena: &Arena, owner: Id, position: Point) -> R<Out> {
    Ok(protocol::stop_move(arena.scene_id, owner, position)?.into())
}

/// `(1583, struct.pack('<II', owner, skill))`: a prepared or looping skill ends.
pub(crate) fn end_skill(owner: Id, skill: i64) -> Out {
    let mut writer = Writer::new();
    writer.u32(owner).u32(skill as u32);
    Out::new(1583, writer.finish())
}

/// `scene(blown_bullets=(ident,))`.
pub(crate) fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// `_stop_packets(packets, position, movement)`: the packets without the attributes
/// (1560), the stop and the movement, then the stop, the movement and the attributes.
/// A `TargetedPacket` is a tuple, so `!=` and `in` compare only the ID and the body.
pub(crate) fn stop_packets(arena: &Arena, owner: Id, packets: Vec<Out>, position: Point, movement: Vec<Out>) -> R<Vec<Out>> {
    let stop = stop_packet(arena, owner, position)?;
    let same = |a: &Out, b: &Out| a.id == b.id && a.body == b.body;
    let attrs: Vec<Out> = packets.iter().filter(|p| p.id == 1560).cloned().collect();
    let mut result: Vec<Out> = packets
        .into_iter()
        .filter(|p| p.id != 1560 && !same(p, &stop) && !movement.iter().any(|m| same(p, m)))
        .collect();
    result.push(stop);
    result.extend(movement);
    result.extend(attrs);
    Ok(result)
}

/// `melee_common.prepare_displacement(target, now)` with the interrupt of the target.
pub(crate) fn displace(arena: &mut Arena, target: usize, now: Ms) -> R<(Point, Vec<Out>)> {
    let (_, mut packets) = arena.prepare_displacement(target, now)?;
    packets.extend(arena.interrupt(target, now)?);
    Ok((arena.position_at(target, now), packets))
}

/// `flight['hits']` as a set of `(id, generation)` keys for `common::piercing_step`: a
/// projectile of `shoot` starts with an empty set of IDs.
pub(crate) fn key_hits(flight: &mut Flight) {
    if let HitSet::Own(ids) = &flight.hits {
        if ids.is_empty() {
            flight.hits = HitSet::Keys(Vec::new());
        }
    }
}

/// `a // b` of two positive decimals: the whole quotient.
pub(crate) fn floor_div(a: &Decimal, b: &Decimal) -> R<i64> {
    let mut count = a.div(b, &CTX)?.to_integral_value(crate::decimal::Rounding::Down);
    while count.mul(b, &CTX)? > *a {
        count = count.sub(&Decimal::one(), &CTX)?;
    }
    while count.add(&Decimal::one(), &CTX)?.mul(b, &CTX)? <= *a {
        count = count.add(&Decimal::one(), &CTX)?;
    }
    Ok(count.to_i64()?)
}

/// `D(str(value))` of a value that is the int `whole` when `whole` is true, else a float.
pub(crate) fn decimal_of(value: f64, whole: bool) -> R<Decimal> {
    let text = if whole { format!("{}", value as i64) } else { float_repr(value) };
    Ok(text.parse()?)
}
