//! The packets that give a client the full state of a match: at the entry
//! (`server/battle_entry.py`) and after it (`resume_packets` of
//! `server/battle_persistence.py`).

use crate::decimal::Rounding;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene, Writer};

use super::actor::{attribute_packet, pack_i16, scene};
use super::tanks::Resume;
use super::{
    ceil_decimal, map_objects, pk_rules, round_float, round_point, ActorEvent, Arena, Callback, Ms, Out,
    FOREVER, R, SKILL_TABLE, TANK_BASE_TABLE,
};

/// The templates of the three buffs that lock a tank during the introduction.
const INTRO_LOCKS: [u32; 3] = [50_353, 336_302, 4_083];
/// The fields of the skills of a tank, with their slots.
const SKILL_FIELDS: [(&str, u8); 5] = [
    ("nBullet", 0),
    ("nSkill1", 1),
    ("nSkill2", 2),
    ("nSkill3", 3),
    ("nSkill4", 10),
];

/// `actor_info(actor, now)`: the `TankInfo` record of a tank.
pub(crate) fn actor_info(arena: &Arena, i: usize, now: Ms) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    // `getattr(actor, 'mp', iMp)`: after a respawn each tank has `mp == iMp`.
    let mp = if actor.rules.mp { Some(actor.ext.mp) } else { None };
    tank_info(
        arena,
        i,
        arena.position_at(i, now),
        ceil_decimal(&actor.hp)?,
        ceil_decimal(&actor.max_hp)?,
        arena.shield_amount(i, now)?,
        mp,
    )
}

/// The `TankInfo` record of a bot that starts again: `_tank_info(..., actor.spawn,
/// int(actor.hp), mp)`, with the HP also as the maximum and with no shield.
pub(crate) fn respawn_info(arena: &Arena, i: usize) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let hp = actor.hp.to_integral_value(Rounding::Down).to_i64()?;
    tank_info(arena, i, actor.spawn, hp, hp, 0, None)
}

/// `_tank_info(...)`. `mp` is the resource now; `None` is `iMp`.
fn tank_info(arena: &Arena, i: usize, position: Point, hp: i64, max_hp: i64, shield: i64, mp: Option<i64>) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let max_mp = actor.stats.int_or("iMp", 0)? as i32;
    let mp = mp.map_or(max_mp, |mp| mp as i32);
    let level = actor.info.tank_level;
    let mut writer = Writer::new();
    writer
        .u32(actor.id)
        .u32(actor.info.acct_id)
        .position(position)?
        .i32(hp as i32)
        .i32(max_hp as i32)
        .u8(0)
        .u8(actor.camp)
        .pstr(&actor.info.name)?;
    // A tank of level 6 has the buff 15001, which the client shows as a ring.
    if level == 6 {
        writer
            .u16(1)
            .u32(15_001)
            .u32((7 << 26) - 1 - actor.id)
            .u8(1)
            .u32(actor.id);
    } else {
        writer.u16(0);
    }
    writer
        .i16(-1)
        .u32(0)
        .u8(1)
        .u8(level as u8)
        .i32(mp)
        .i32(max_mp)
        .i32(shield as i32);
    Ok(writer.finish())
}

/// `self_snapshot_packets(state, actor)`: packet 1550 with the data of the tank of
/// the player.
pub(crate) fn self_snapshot_packets(arena: &Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    let base = arena.tables.row_by_id(TANK_BASE_TABLE, "nTankId", actor.info.tank_id)?;
    let stats = arena
        .tables
        .tank_stats(actor.info.tank_id, actor.info.tank_level, actor.info.tank_strength)?;
    let mut skills: Vec<Vec<u8>> = Vec::new();
    for (field, slot) in SKILL_FIELDS {
        // `int(stats.get(field) or base.get(field) or "0")`.
        let text = [stats.get(field), base.get(field)]
            .into_iter()
            .flatten()
            .find(|text| !text.is_empty())
            .unwrap_or("0");
        let skill = crate::tables::parse_int(text)
            .ok_or_else(|| super::ArenaError::Failure(format!("the skill {text} is not a number")))?;
        if skill == 0 {
            continue;
        }
        if actor.cooldown(slot).is_some() {
            let mut body = (arena.actors[i].rules.cooldown_packet)(arena, i, slot)?.body;
            body.truncate(22);
            skills.push(body);
        } else {
            let count = arena.tables.row_by_id(SKILL_TABLE, "nId", skill)?.int("iStackCount")?;
            let count = i8::try_from(count)
                .map_err(|_| super::ArenaError::Failure(format!("the stack count {count} does not fit")))?;
            let mut writer = Writer::new();
            writer.u32(skill as u32).u8(slot).i8(count).u32(0).u32(0).u32(0).u32(0);
            skills.push(writer.finish());
        }
    }
    let interval = arena.fire_interval(i, now)?;
    let mut writer = Writer::new();
    writer
        .bytes(&actor_info(arena, i, now)?)
        .i16(interval.clamp(-32768, 32767) as i16)
        .i16(pack_i16(arena.speed(i, now)?)?)
        .vector(&skills)?;
    // The kills, the deaths and the assists that the client shows.
    writer.u16(0);
    for index in [2, 0, 3] {
        let value = arena.pk.stats.get(&actor.id).map_or(0, |stats| stats[index]);
        let value = u8::try_from(value.min(255))
            .map_err(|_| super::ArenaError::Failure(format!("the statistic {value} is negative")))?;
        writer.u8(value);
    }
    let mut packets = vec![Out::new(1550, writer.finish())];
    if !(-32768..=32767).contains(&interval) {
        packets.push(attribute_packet(actor.info.acct_id, 4, interval));
    }
    Ok(packets)
}

/// `static_packets(arena)`: packet 1556 for each object of the map that is not broken.
pub(crate) fn static_packets(arena: &Arena) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for npc in &arena.npcs {
        let position = arena.must_find((3 << 26) | npc.instance)?;
        if arena.actors[position].alive() {
            packets.push(map_objects::snapshot(arena, position)?);
        }
    }
    Ok(packets)
}

/// The packets 1558 that lock the tanks until the introduction ends.
fn intro_locks(arena: &Arena, now: Ms) -> Vec<Out> {
    let remaining = arena.pk.intro_until - now;
    let mut locks = Vec::new();
    if remaining <= 0 {
        return locks;
    }
    for (actor, ids) in arena.pk.intro_buffs.iter().flatten() {
        for (template, ident) in INTRO_LOCKS.iter().zip(ids) {
            let mut writer = Writer::new();
            writer
                .u32(*actor)
                .u32(*template)
                .u32(*ident)
                .u8(1)
                .u32(*actor)
                .u32(remaining as u32);
            locks.push(Out::new(1558, writer.finish()));
        }
    }
    locks
}

/// `entry_packets(state, arena, viewer, wall_seconds=...)` for a PK map.
pub(crate) fn entry_packets(arena: &Arena, viewer: usize, wall_seconds: i64, now: Ms) -> R<Vec<Out>> {
    let mut others = Vec::new();
    for position in 0..arena.actors.len() {
        if position != viewer && !arena.actors[position].is_npc() {
            others.push(actor_info(arena, position, now)?);
        }
    }
    let elapsed = (now - arena.pk.begin).div_euclid(1000).max(0);
    let start = u32::try_from(wall_seconds - elapsed)
        .map_err(|_| super::ArenaError::Failure("the start time does not fit in 32 bits".into()))?;
    let mut begin = Writer::new();
    begin.u32(start).u8(0);
    let mut list = Writer::new();
    list.vector(&others)?;
    let mut packets = vec![Out::new(1586, begin.finish())];
    packets.extend(self_snapshot_packets(arena, viewer, now)?);
    packets.push(Out::new(1551, list.finish()));
    packets.extend(static_packets(arena)?);
    packets.extend(pk_rules::score_packets(arena)?);
    packets.extend(intro_locks(arena, now));
    Ok(packets)
}

/// `resume_packets(arena, viewer)`: the objects, buffs, movements and projectiles
/// that are in progress. No skill or damage occurs again.
pub(crate) fn resume_packets(arena: &Arena, viewer: usize, now: Ms) -> R<Vec<Out>> {
    if arena.pk.finished {
        return Ok(vec![pk_rules::settlement(arena)?]);
    }
    let viewer_id = arena.actors[viewer].id;
    let mut packets = Vec::new();
    for item in arena.pk.drops.values() {
        packets.push(map_objects::item_packet(arena, item)?);
    }
    // The summons must exist before buffs, HP, motion or projectiles name them.
    for (position, actor) in arena.actors.iter().enumerate() {
        if actor.is_npc() && !actor.info.map_object && actor.alive() {
            packets.extend((actor.rules.resume_actor)(arena, position, viewer, now, Resume::Snapshot)?);
        }
    }
    for (position, actor) in arena.actors.iter().enumerate() {
        if actor.is_npc() && !actor.alive() {
            continue;
        }
        if !actor.alive() && !actor.is_npc() {
            let due = if actor.respawn_at != 0 { actor.respawn_at } else { now };
            let mut writer = Writer::new();
            writer.u32(actor.info.acct_id).i32((due - now).max(0) as i32);
            packets.push(Out::new(1553, writer.finish()));
        }
        for (slot, _) in &actor.cooldowns {
            packets.extend((actor.rules.resume_cooldown)(arena, position, *slot, actor.id == viewer_id)?);
        }
        packets.extend((actor.rules.resume_actor)(arena, position, viewer, now, Resume::BeforeBuffs)?);
        for ((owner, template), (ident, end)) in arena.active_buffs.iter() {
            if *owner != actor.id || *end <= now {
                continue;
            }
            let duration = if *end == FOREVER { u32::MAX } else { (*end - now) as u32 };
            let stacks = actor.buff_stacks.get(template).copied().unwrap_or(1);
            let source = actor
                .buff_sources
                .get(template)
                .copied()
                .ok_or_else(|| super::ArenaError::Failure(format!("the buff {template} has no source")))?;
            let mut writer = Writer::new();
            writer
                .u32(*owner)
                .u32(*template as u32)
                .u32(*ident)
                .u8(stacks as u8)
                .u32(source)
                .u32(duration);
            packets.push(Out::new(1558, writer.finish()));
        }
        packets.extend((actor.rules.resume_actor)(arena, position, viewer, now, Resume::AfterBuffs)?);
        if !actor.is_npc() {
            packets.push(attribute_packet(actor.info.acct_id, 1, arena.speed(position, now)?));
            packets.push(attribute_packet(
                actor.info.acct_id,
                4,
                arena.fire_interval(position, now)?,
            ));
        }
        packets.extend((actor.rules.resume_actor)(arena, position, viewer, now, Resume::AfterSpeed)?);
        if let Some(motion) = actor.motion.filter(|motion| motion.end > now) {
            let start = arena.position_at(position, now);
            let speed = round_float(dist(start, motion.dest) * 1000.0 / (motion.end - now) as f64).max(1);
            // A walk of another tank continues to its end point, not for a full cell.
            let kind = if actor.id != viewer_id && actor.motion_kind == 0 {
                3
            } else {
                actor.motion_kind
            };
            packets.push(scene(Scene {
                moves: vec![protocol::move_event(motion.dest, pack_i16(speed)?, kind, actor.id)?],
                ..Default::default()
            })?);
        }
    }
    // The scene objects of the kits. The other camp does not see a hidden object.
    let viewer_camp = arena.actors[viewer].camp;
    for body in arena.objects.values() {
        let template = body.get(4..8).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let camp = body.get(16).copied().unwrap_or(0);
        if !matches!(template, 307211 | 376401 | 358301) || camp == viewer_camp {
            let mut packet = arena.scene_id.to_le_bytes().to_vec();
            packet.extend_from_slice(body);
            packets.push(Out::new(1556, packet));
        }
    }
    // Python reads the events in the order of its heap list.
    for event in arena.pending.events() {
        let Callback::Actor(owner, event) = &event.payload else {
            continue;
        };
        match event {
            ActorEvent::Kit(state) => {
                let position = arena.must_find(*owner)?;
                packets.extend((arena.actors[position].rules.resume_event)(arena, position, state.as_ref(), now)?);
            }
            ActorEvent::Flight(flight) if flight.finish > now => {
                let position = if flight.target.is_some() {
                    flight.pos
                } else {
                    let fraction = (now - flight.begin) as f64 / (flight.finish - flight.begin) as f64;
                    // `min(1, max(0, f))`.
                    let fraction = if fraction > 0.0 { fraction } else { 0.0 };
                    let fraction = if fraction < 1.0 { fraction } else { 1.0 };
                    (
                        flight.start.0 + (flight.end.0 - flight.start.0) * fraction,
                        flight.start.1 + (flight.end.1 - flight.start.1) * fraction,
                    )
                };
                let mut writer = Writer::new();
                writer
                    .u32(flight.id)
                    .u32(*owner)
                    .position(round_point(position))?
                    .position(round_point(flight.end))?
                    .i16(pack_i16(flight.speed)?)
                    .u32(flight.template as u32);
                packets.push(scene(Scene {
                    fires: vec![writer.finish()],
                    ..Default::default()
                })?);
            }
            _ => {}
        }
    }
    // The presentations of the skills that the tanks prepare or channel now.
    for position in 0..arena.actors.len() {
        packets.extend((arena.actors[position].rules.resume_actor)(arena, position, viewer, now, Resume::Presentation)?);
    }
    Ok(packets)
}
