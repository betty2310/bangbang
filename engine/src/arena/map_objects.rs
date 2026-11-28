//! Map objects that a tank can destroy, repair boxes, dropped items and air drops
//! (`server/map_objects.py` and `apply_bonuses` of `server/quicksand_map.py`).

use crate::combat_math;
use crate::decimal::Decimal;
use crate::geometry::{dist, rect_contact, Point, Rect};
use crate::protocol::Writer;

use super::actor::{damage_number, fire_packet, removed_packet};
use super::tanks::{TankRules, DEFAULT};
use super::{
    ceil_decimal, dec, round_point, ActorEvent, Arena, Drop, Flight, Id, Info, Kit, MapAmmo, MapObject, Ms, Out,
    Repair, CTX, GUNDAM, NPC_TABLE, R, TANK_BASE_TABLE,
};

/// The methods that `MapObject` overrides.
pub(crate) static RULES: TankRules = TankRules {
    sync_speed: |_, _, _| Ok(Vec::new()),
    reject_buff,
    cc_immune: |_, _, _, _| Ok(true),
    set_motion,
    move_destination: |arena, i, _, _| Ok(arena.actors[i].spawn),
    restore_hp: |_, _, _, _| Ok(Vec::new()),
    add_shield: |_, _, _, _, _, _, _| Ok(Vec::new()),
    update: |_, _, _| Ok(Vec::new()),
    commit_hp,
    ..DEFAULT
};

/// `MapObject.reject_buff(row, source, now)`: a map object takes only its own repair mark.
fn reject_buff(arena: &mut Arena, i: usize, template: i64, source: usize, _: Ms) -> R<bool> {
    let repair_box = arena.actors[i].map_object().is_some_and(|object| object.repair_box);
    Ok(!(repair_box && source == i && template == 40001))
}

/// `MapObject._set_motion`: a map object does not move.
fn set_motion(arena: &mut Arena, i: usize, _: Point, _: Point, _: i64, now: Ms, _: u8) -> R<i64> {
    let actor = &mut arena.actors[i];
    actor.motion = Some(super::Motion {
        start: actor.spawn,
        dest: actor.spawn,
        begin: now,
        end: now + 1,
    });
    Ok(1)
}

/// `ORDINARY_TEMPLATES`: obstacles that lose a quarter of their HP with each hit.
pub(crate) const ORDINARY_TEMPLATES: [i64; 51] = {
    let mut templates = [0i64; 51];
    let mut position = 0;
    let mut template = 2000;
    while template < 2042 {
        templates[position] = template;
        position += 1;
        template += 1;
    }
    template = 3004;
    while template < 3010 {
        templates[position] = template;
        position += 1;
        template += 1;
    }
    templates[48] = 5030;
    templates[49] = 5031;
    templates[50] = 9003;
    templates
};

/// `PICKUPS`: the items that an obstacle or an air drop can give.
const PICKUPS: [i64; 7] = [105, 106, 412, 413, 414, 417, 418];
/// `BONUSES` of `quicksand_map.py`: the buffs that each tank has on these maps.
const BONUSES: [i64; 3] = [10_400_231, 10_400_232, 10_400_233];

/// `install(arena)`: makes a `MapObject` for each object of the map.
pub(crate) fn install(arena: &mut Arena, now: Ms) -> R<()> {
    for npc in arena.npcs.clone() {
        let row = arena.tables.row_by_id(NPC_TABLE, "nTemplateId", npc.template)?;
        let kind = row.int("iType")?;
        let (w, h) = (row.int_or("iWidth", 0)? as f64, row.int_or("iHeight", 0)? as f64);
        let info = Info {
            acct_id: 0,
            name: row.get("szName").unwrap_or_default().to_string(),
            tank_id: GUNDAM,
            tank_level: 1,
            tank_strength: 0,
            human: false,
            in_room: true,
            spawn_index: 0,
            npc_template: Some(npc.template),
            map_object: true,
            map_turret: false,
            owner: None,
            military: Vec::new(),
            crystals: Vec::new(),
            difficulty: Default::default(),
        };
        let mut stats = arena.tables.tank_stats(GUNDAM, 1, 0)?;
        stats.set("iHp", &npc.hp.to_string());
        let armor = row
            .get("iBdArmor")
            .filter(|text| !text.is_empty())
            .unwrap_or("0")
            .to_string();
        stats.set("iArmor", &armor);
        for field in [
            "iEgArmor",
            "iAttack",
            "iEgAtk",
            "iCentesis",
            "iEgCtsis",
            "iSpeed",
            "iMp",
        ] {
            stats.set(field, "0");
        }
        let ordinary = kind == 1;
        let object = MapObject {
            map_rect: Rect::new(npc.x - w / 2.0, npc.y - h / 2.0, npc.x + w / 2.0, npc.y + h / 2.0),
            repair_box: kind == 6,
            repair: None,
            ordinary_obstacle: ordinary,
        };
        // An ordinary obstacle has no camp, so that the two camps can hit it.
        let camp = if ordinary { 0 } else { npc.camp };
        let id = (3 << 26) | npc.instance;
        let mut actor = arena.new_actor(id, info, camp, (npc.x, npc.y), stats, &RULES, Kit::MapObject(object), now)?;
        actor.cooldowns.clear();
        arena.add_actor(actor);
    }
    Ok(())
}

/// `MapObject.snapshot(now)`: packet 1556 for an object.
pub(crate) fn snapshot(arena: &Arena, i: usize) -> R<Out> {
    let actor = &arena.actors[i];
    let mut writer = Writer::new();
    writer
        .u32(arena.scene_id)
        .u32(actor.id)
        .u32(actor.info.npc_template.unwrap_or(0) as u32)
        .position(actor.position)?
        .i32(ceil_decimal(&actor.hp)? as i32)
        .u8(actor.camp)
        .i32(ceil_decimal(&actor.max_hp)? as i32)
        .u32(0)
        .i32(0)
        .u16(0);
    Ok(Out::new(1556, writer.finish()))
}

/// `item_packet(arena, item)`: packet 1556 for a dropped item.
pub(crate) fn item_packet(arena: &Arena, item: &Drop) -> R<Out> {
    let mut writer = Writer::new();
    writer
        .u32(arena.scene_id)
        .u32(item.id)
        .u32(item.template as u32)
        .position(item.pos)?
        .i32(1)
        .u8(0)
        .i32(1)
        .u32(0)
        .i32(0)
        .u16(0);
    Ok(Out::new(1556, writer.finish()))
}

/// `MapObject.commit_hp(hp, now, critical=...)`.
pub(crate) fn commit_hp(arena: &mut Arena, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || arena.pk.finished {
        return Ok(Vec::new());
    }
    let zero = Decimal::zero();
    let actor = &arena.actors[i];
    let ordinary = actor.map_object().is_some_and(|object| object.ordinary_obstacle);
    let mut hp = hp.clone();
    if ordinary && hp < actor.hp {
        let quarter = actor.max_hp.div(&Decimal::from(4), &CTX)?;
        let left = actor.hp.sub(&quarter, &CTX)?;
        hp = Decimal::py_max(&zero, &left).clone();
    }
    let quantized = combat_math::quantize(&hp)?;
    let after = Decimal::py_max(&zero, &quantized).clone();
    let actor = &mut arena.actors[i];
    let before = std::mem::replace(&mut actor.hp, after);
    let delta = ceil_decimal(&actor.hp)? - ceil_decimal(&before)?;
    let (id, position, credit) = (actor.id, actor.position, actor.damage_credit);
    let mut packets = vec![
        damage_number(
            id,
            delta,
            critical && delta < 0,
            credit.map_or(id, |(source, _)| source),
        ),
        arena.hp_packet(i)?,
    ];
    if !arena.actors[i].alive() {
        packets.push(removed_packet(id)?);
        packets.extend(cancel_repair(arena, i, now)?);
        rebuild_geometry(arena);
        packets.extend(drop_item(arena, position)?);
    }
    Ok(packets)
}

/// `MapObject.cancel_repair(now)`.
fn cancel_repair(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let cast = arena.actors[i].map_object_mut().and_then(|object| object.repair.take());
    let mut packets = arena.remove_buff(i, 40001, now)?;
    if let Some(cast) = cast {
        if let Some(target) = arena.find(cast.target) {
            if arena.actors[target].generation == cast.generation {
                packets.extend(arena.remove_buff(target, 10, now)?);
            }
        }
    }
    Ok(packets)
}

/// `MapObject.start_repair(target, now)`.
fn start_repair(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    arena.repair_serial += 1;
    let token = arena.repair_serial;
    let (id, victim) = (arena.actors[i].id, &arena.actors[target]);
    let cast = Repair {
        token,
        target: victim.id,
        generation: victim.generation,
        begin: now,
        end: now + 5000,
        amount: victim.max_hp.mul(&dec(".04"), &CTX)?,
    };
    let target_id = victim.id;
    if let Some(object) = arena.actors[i].map_object_mut() {
        object.repair = Some(cast);
    }
    arena.actors[target].repair_ready_at = now + 15000;
    let mut packets = arena.buff(i, 40001, now, None, Some(5000), None)?;
    packets.extend(arena.buff(i, 10, now, Some(target_id), Some(5000), None)?);
    packets.extend(arena.buff(i, 11, now, Some(target_id), Some(15000), None)?);
    for count in 1..=5u8 {
        arena.queue_actor(id, now + Ms::from(count) * 1000, ActorEvent::MapRepair { token, count });
    }
    Ok(packets)
}

/// The event `map_repair`: one of the five heals of a repair.
pub(crate) fn repair_event(arena: &mut Arena, i: usize, now: Ms, token: u64, count: u8) -> R<Vec<Out>> {
    let Some(cast) = arena.actors[i]
        .map_object()
        .and_then(|object| object.repair.clone())
        .filter(|cast| cast.token == token)
    else {
        return Ok(Vec::new());
    };
    let target = arena.find(cast.target);
    let valid = arena.actors[i].alive()
        && target
            .is_some_and(|target| arena.actors[target].alive() && arena.actors[target].generation == cast.generation);
    let Some(target) = target.filter(|_| valid) else {
        return cancel_repair(arena, i, now);
    };
    let mut packets = arena.restore_hp(target, &cast.amount, now)?;
    if count == 5 {
        packets.extend(cancel_repair(arena, i, now)?);
    }
    Ok(packets)
}

/// `rebuild_geometry(arena)`: the walls without the objects that are destroyed.
fn rebuild_geometry(arena: &mut Arena) {
    let removed: Vec<Rect> = arena
        .actors
        .iter()
        .filter(|actor| !actor.alive())
        .filter_map(|actor| actor.map_object().map(|object| object.map_rect))
        .collect();
    arena.map.remove_objects(&removed);
    // The routes and the other results that the bots keep are for the old walls.
    arena.nav.clear_caches();
    arena.bot_caches.clear();
    arena.geometry_version += 1;
    for brain in arena.bot_brains.values_mut() {
        brain.repath_at = 0;
        brain.path.clear();
    }
}

/// `drop_item(arena, pos)`: an obstacle that is destroyed can drop an item.
fn drop_item(arena: &mut Arena, pos: Point) -> R<Vec<Out>> {
    let draw = arena.rng.random();
    if draw >= 0.3 {
        return Ok(Vec::new());
    }
    let position = ((draw / 0.3 * PICKUPS.len() as f64) as usize).min(PICKUPS.len() - 1);
    let item = Drop {
        id: arena.new_id(4),
        template: PICKUPS[position],
        pos,
    };
    let packet = item_packet(arena, &item)?;
    arena.pk.drops.insert(item.id, item);
    Ok(vec![packet])
}

/// `air_drop_tick(arena, now)`: one item at a fixed point of the map each minute.
pub(crate) fn air_drop_tick(arena: &mut Arena, now: Ms) -> R<Vec<Out>> {
    if arena.pk.finished || now < arena.pk.air_drop_due_at {
        return Ok(Vec::new());
    }
    let id = arena.new_id(4);
    let template = *arena.rng.choice(&PICKUPS)?;
    let pos = *arena.rng.choice(&arena.air_drops)?;
    let item = Drop { id, template, pos };
    let packet = item_packet(arena, &item)?;
    arena.pk.drops.insert(id, item);
    arena.pk.air_drop_due_at += 60000;
    Ok(vec![packet])
}

/// `quicksand_map.apply_bonuses(actor, now)`.
pub(crate) fn apply_bonuses(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if arena.actors[i].is_npc() || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    for buff in BONUSES {
        if !arena.has_buff(id, buff, now) {
            packets.extend(arena.buff(i, buff, now, None, Some(-1), Some(1))?);
        }
    }
    Ok(packets)
}

/// `repair_contact(arena, box, pos, now)`: the tank is at the box, with no wall between.
pub(crate) fn repair_contact(arena: &Arena, object: usize, pos: Point) -> bool {
    let actor = &arena.actors[object];
    let Some(rect) = actor.map_object().map(|state| state.map_rect) else {
        return false;
    };
    let rects = [rect];
    if rect_contact(pos, pos, &rects, 60.0 - 0.001).is_none() {
        return false;
    }
    let contact = rect_contact(pos, actor.position, &rects, 36.0).unwrap_or(0.0);
    // `contact or 0`, then `max(0, contact - .0001)`.
    let fraction = contact - 0.0001;
    let fraction = if fraction > 0.0 { fraction } else { 0.0 };
    let end = (
        pos.0 + (actor.position.0 - pos.0) * fraction,
        pos.1 + (actor.position.1 - pos.1) * fraction,
    );
    arena.map.wall_contact(pos, end, 35.999, &[], false).is_none()
}

/// `tick(arena, now)`: the repair boxes and the items on the ground.
pub(crate) fn tick(arena: &mut Arena, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    // `sorted(tanks, key=lambda a: a.id)`: the tanks that are alive, by ID.
    let mut tanks: Vec<usize> = (0..arena.actors.len())
        .filter(|position| arena.actors[*position].alive() && !arena.actors[*position].is_npc())
        .collect();
    tanks.sort_by_key(|position| arena.actors[*position].id);
    for object in 0..arena.actors.len() {
        let actor = &arena.actors[object];
        let Some(state) = actor.map_object() else { continue };
        if !state.repair_box || !actor.alive() {
            continue;
        }
        if let Some(cast) = &state.repair {
            let valid = arena.find(cast.target).is_some_and(|target| {
                arena.actors[target].alive() && arena.actors[target].generation == cast.generation
            });
            if valid {
                continue;
            }
            packets.extend(cancel_repair(arena, object, now)?);
        }
        for &tank in &tanks {
            let pos = arena.position_at(tank, now);
            let (actor, candidate) = (&arena.actors[object], &arena.actors[tank]);
            if (actor.camp == 0 || actor.camp == candidate.camp)
                && candidate.hp < candidate.max_hp
                && now >= candidate.repair_ready_at
                && repair_contact(arena, object, pos)
            {
                packets.extend(start_repair(arena, object, tank, now)?);
                break;
            }
        }
    }
    let items: Vec<Drop> = arena.pk.drops.values().cloned().collect();
    for item in items {
        for &tank in &tanks {
            if dist(arena.position_at(tank, now), item.pos) > 48.0 {
                continue;
            }
            let id = arena.actors[tank].id;
            match item.template {
                412 => {
                    if arena.actors[tank].hp >= arena.actors[tank].max_hp {
                        continue;
                    }
                    let heal = arena.actors[tank].max_hp.mul(&dec(".1"), &CTX)?;
                    packets.extend(arena.restore_hp(tank, &heal, now)?);
                }
                413 => {
                    packets.extend(arena.buff(tank, 30101, now, None, Some(-1), None)?);
                    if arena.has_buff(id, 30101, now) {
                        arena.actors[tank].map_shield_hits = 3;
                    }
                }
                414 => {
                    for buff in [30102, 30108, 30109] {
                        packets.extend(arena.buff(tank, buff, now, None, Some(-1), None)?);
                    }
                }
                417 => packets.extend(arena.buff(tank, 30105, now, None, Some(10000), None)?),
                418 => packets.extend(arena.buff(tank, 30106, now, None, Some(30000), None)?),
                105 | 106 => {
                    for buff in [203, 204] {
                        packets.extend(arena.remove_buff(tank, buff, now)?);
                    }
                    arena.actors[tank].map_ammo = Some(MapAmmo {
                        template: item.template,
                        remaining: 15,
                    });
                    let buff = if item.template == 105 { 203 } else { 204 };
                    packets.extend(arena.buff(tank, buff, now, None, Some(-1), None)?);
                }
                _ => continue,
            }
            arena.pk.drops.remove(&item.id);
            packets.push(removed_packet(item.id)?);
            break;
        }
    }
    Ok(packets)
}

/// `enhance_shot(actor, flight, now)`: map ammunition adds two shots to a basic attack.
pub(crate) fn enhance_shot(arena: &mut Arena, i: usize, flight: &Flight, now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    let Some(ammo) = actor.map_ammo.clone() else {
        return Ok(Vec::new());
    };
    if !actor.alive() || actor.is_npc() || !flight.basic || flight.proc || flight.target.is_some() {
        return Ok(Vec::new());
    }
    let base = arena.tables.row_by_id(TANK_BASE_TABLE, "nTankId", actor.info.tank_id)?;
    if flight.template != base.int("nBullet")? {
        return Ok(Vec::new());
    }
    if flight.template == 386_100 {
        return Ok(Vec::new()); // Tsubasa's native bouncing attack.
    }
    // Buffs that replace or scatter the basic attack keep their own rules.
    let id = actor.id;
    for (template, _) in actor.buff_started.iter() {
        if *template == 203 || *template == 204 || !arena.has_buff(id, *template, now) {
            continue;
        }
        if matches!(arena.buff_row(*template)?.int("nEffectType")?, 24 | 25 | 52) {
            return Ok(Vec::new());
        }
    }
    if actor.map_ammo_shot == flight.attack_key {
        return Ok(Vec::new());
    }
    let generation = actor.generation;
    let actor = &mut arena.actors[i];
    actor.map_ammo_shot = flight.attack_key.clone();
    let remaining = ammo.remaining - 1;
    if let Some(current) = &mut actor.map_ammo {
        current.remaining = remaining;
    }
    let mut packets = Vec::new();
    for number in 1..=2 {
        let mut extra = Box::new(flight.clone());
        extra.id = arena.new_id(2);
        extra.source_generation = generation;
        if ammo.template == 105 {
            let turn = if number == 1 { -15.0f64 } else { 15.0 };
            let angle = (flight.end.1 - flight.start.1).atan2(flight.end.0 - flight.start.0) + turn.to_radians();
            let length = dist(flight.start, flight.end);
            extra.end = round_point((
                flight.start.0 + length * angle.cos(),
                flight.start.1 + length * angle.sin(),
            ));
            packets.extend(launch_extra(arena, i, extra, now)?);
        } else {
            arena.queue_actor(id, now + number * 100, ActorEvent::MapAmmoShot(extra));
        }
    }
    if remaining == 0 {
        arena.actors[i].map_ammo = None;
        let buff = if ammo.template == 105 { 203 } else { 204 };
        packets.extend(arena.remove_buff(i, buff, now)?);
    }
    Ok(packets)
}

/// `launch_extra(actor, flight, now)`: an extra shot starts from the tank.
pub(crate) fn launch_extra(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    if !actor.alive() || actor.generation != flight.source_generation {
        return Ok(Vec::new());
    }
    let id: Id = actor.id;
    let duration = flight.finish - flight.begin;
    let direction = (flight.end.0 - flight.start.0, flight.end.1 - flight.start.1);
    let start = arena.position_at(i, now);
    flight.start = start;
    flight.pos = start;
    flight.end = (start.0 + direction.0, start.1 + direction.1);
    flight.begin = now;
    flight.previous = now;
    flight.finish = now + duration;
    let packet = fire_packet(flight.id, id, start, flight.end, flight.speed, flight.template)?;
    arena.queue_actor(id, now + duration.min(20), ActorEvent::Flight(flight));
    Ok(vec![packet])
}
