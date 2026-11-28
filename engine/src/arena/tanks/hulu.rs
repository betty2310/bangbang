//! The skills of the Hulu tank (`server/hulu_actions.py`): `HuluActions` and the
//! turret of slot 10 (`HuluTurret`, NPC 20017).

use crate::combat_math::{quantize, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{fire_packet, id_bytes, removed_packet, scene, Stat};
use super::super::{
    ceil_decimal, dec, round_point, ActorEvent, Arena, ArenaError, Callback, Flight, HitSet, Id, Info, Kit, Ms, Out,
    CTX, R,
};
use super::{ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Hulu.
pub(crate) const TANK: i64 = 10_000_037;
/// The NPC template of the turret.
pub(crate) const TURRET: i64 = 20_017;

/// The cast dictionary of an area of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Area {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub end: Ms,
    pub generation: u32,
}

/// The timed events of a Hulu.
#[derive(Clone, Debug)]
pub(crate) enum HuluEvent {
    /// `hulu_passive`: the heal of the passive skill each 3 s.
    Passive { generation: u32 },
    /// `hulu_convert`: a part of the shield of slot 1 becomes HP.
    Convert {
        target: Id,
        generation: u32,
        version: u32,
        amount: Decimal,
    },
    /// `hulu_area`: one tick of the area of slot 2.
    Area(Area),
}
tank_state!(HuluEvent, |event, shift| {
    if let HuluEvent::Area(area) = event {
        shift(&mut area.end);
    }
});

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    cast,
    cooldown_packet,
    event,
    on_spawn,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(311_100),
        1 => Some(311_201),
        2 => Some(311_301),
        10 => Some(311_401),
        _ => None,
    }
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

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(HuluEvent::Passive { generation })));
    arena.buff(i, 311_101, now, None, None, None)
}

fn skill_scene(skill: u32, start: Point, dest: Point, target: Id, owner: Id) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill, start, dest, target, owner, 0)?],
        ..Default::default()
    })
}

/// `_area(cast, now, healing=...)`.
fn area(arena: &mut Arena, i: usize, cast: &Area, now: Ms, healing: bool) -> R<Vec<Out>> {
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    let heal = cast.power.mul(&dec(".5"), &CTX)?;
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if !(actor.alive() && actor.camp == camp && dist(cast.pos, arena.position_at(target, now)) <= 264.0) {
            continue;
        }
        let target_id = actor.id;
        if healing {
            packets.extend(arena.restore_hp(target, &heal, now)?);
        }
        let duration = 550.min(cast.end - now);
        if duration > 0 {
            packets.extend(arena.buff(i, 311_312, now, Some(target_id), Some(duration), None)?);
            packets.extend(arena.buff(i, 311_313, now, Some(target_id), Some(duration), None)?);
        }
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<HuluEvent>() else {
        return Err(ArenaError::Failure(format!("not a Hulu event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    match event.clone() {
        HuluEvent::Passive { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(HuluEvent::Passive { generation })));
            let pos = arena.position_at(i, now);
            let heal = arena.combat_stat(i, Stat::EnergyAttack, now)?.mul(&dec(".5"), &CTX)?;
            let mut packets = vec![skill_scene(311_111, pos, pos, id, id)?];
            for target in 0..arena.actors.len() {
                let actor = &arena.actors[target];
                if actor.alive() && actor.camp == camp && dist(pos, arena.position_at(target, now)) <= 360.0 {
                    packets.extend(arena.restore_hp(target, &heal, now)?);
                }
            }
            Ok(packets)
        }
        HuluEvent::Convert {
            target,
            generation,
            version,
            amount,
        } => {
            let Some(target) = arena.find(target) else {
                return Ok(Vec::new());
            };
            let actor = &arena.actors[target];
            if !actor.alive() || actor.generation != generation || actor.buff_versions.get(&311_201) != Some(&version) {
                return Ok(Vec::new());
            }
            let Some(index) = actor.shields.iter().position(|s| s.id == "311201" && s.expires_ms >= now) else {
                return Ok(Vec::new());
            };
            let remaining = actor.shields[index].remaining.clone();
            let converted = Decimal::py_min(&remaining, &amount).clone();
            let left = quantize(&remaining.sub(&converted, &CTX)?)?;
            arena.actors[target].shields[index].remaining = left;
            let mut packets = arena.restore_hp(target, &converted, now)?;
            if converted == remaining {
                packets.extend(arena.remove_buff(target, 311_201, now)?);
            }
            packets.push(arena.shield_packet(target, now)?);
            Ok(packets)
        }
        HuluEvent::Area(cast) => {
            let mut packets = area(arena, i, &cast, now, true)?;
            if now < cast.end {
                arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(HuluEvent::Area(cast))));
            } else {
                packets.extend(arena.remove_object(cast.id, false)?);
            }
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let target = arena.find(target_id);
    if slot == 1 {
        let valid = target.is_some_and(|t| {
            arena.actors[t].alive() && arena.actors[t].camp == camp && dist(start, arena.position_at(t, now)) <= 480.0
        });
        if !valid {
            return Ok(Vec::new());
        }
    } else if !arena.map.inside(dest) || (slot == 0 && start == dest) {
        return Ok(Vec::new());
    } else if (slot == 2 || slot == 10) && dist(start, dest) > (if slot == 2 { 480.0 } else { 336.0 }) {
        return Ok(Vec::new());
    }
    if slot == 10
        && (arena.map.clamp_tank_position(dest) != dest || arena.map.wall_contact(dest, dest, 36.0, &[], false).is_some())
    {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 6000,
        2 => 25000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    let (shown, shown_target) = match target.filter(|_| slot == 1) {
        Some(t) => (arena.position_at(t, now), arena.actors[t].id),
        None => (dest, 0),
    };
    let mut packets = vec![cooldown_packet(arena, i, slot)?, skill_scene(skill as u32, start, shown, shown_target, id)?];
    if slot == 1 {
        let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
        let (target_id, generation) = (arena.actors[target].id, arena.actors[target].generation);
        let version = arena.actors[target].buff_versions.get(&311_201).copied().unwrap_or(0) + 1;
        // The conversions are in the queue before the natural end at the fifth tick.
        let amount = power.mul(&dec(".45"), &CTX)?;
        for step in 1..=5 {
            let event = HuluEvent::Convert {
                target: target_id,
                generation,
                version,
                amount: amount.clone(),
            };
            arena.queue_actor(id, now + step * 1200, ActorEvent::Kit(Box::new(event)));
        }
        let shield = power.mul(&dec("2.25"), &CTX)?;
        packets.extend(arena.add_shield(target, 311_201, shield, now, Some(i), None)?);
        if arena.has(target, 311_201, now) && arena.actors[target].buff_versions.get(&311_201) == Some(&version) {
            for buff in [311_202, 311_203, 311_204] {
                packets.extend(arena.buff(i, buff, now, Some(target_id), None, None)?);
            }
        }
    } else if slot == 2 {
        let (ident, packet) = arena.add_object(i, 311_301, dest)?;
        let cast = Area {
            id: ident,
            pos: dest,
            power,
            end: now + 4000,
            generation: arena.actors[i].generation,
        };
        packets.push(packet);
        packets.extend(area(arena, i, &cast, now, false)?);
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(HuluEvent::Area(cast))));
    } else {
        packets.extend(summon(arena, i, dest, now)?);
    }
    Ok(packets)
}

/// The turret of slot 10: `HuluTurret(arena, new_id(5), info, camp, dest)`, its
/// snapshot and its `on_spawn`.
fn summon(arena: &mut Arena, i: usize, dest: Point, now: Ms) -> R<Vec<Out>> {
    let owner = &arena.actors[i];
    let mut stats = owner.stats.clone();
    for stat in [
        Stat::Attack,
        Stat::EnergyAttack,
        Stat::Armor,
        Stat::EnergyArmor,
        Stat::Penetration,
        Stat::EnergyPenetration,
    ] {
        stats.set(stat.field(), &arena.combat_stat(i, stat, now)?.to_string());
    }
    let owner = &arena.actors[i];
    stats.set("iHp", &owner.max_hp.mul(&dec(".5"), &CTX)?.to_string());
    stats.set("iSpeed", "0");
    stats.set("iFireInterv", "1000");
    stats.set("nFireRange", "360");
    let info = Info {
        acct_id: owner.info.acct_id,
        name: "Hồ Lô".into(),
        tank_id: TANK,
        tank_level: owner.info.tank_level,
        tank_strength: 0,
        human: false,
        in_room: true,
        spawn_index: 0,
        npc_template: Some(TURRET),
        map_object: false,
        map_turret: false,
        owner: Some(owner.id),
        military: Vec::new(),
        crystals: Vec::new(),
        difficulty: Default::default(),
    };
    let camp = owner.camp;
    let ident = arena.new_id(5);
    let clock = arena.clock;
    let mut turret = arena.new_actor(ident, info, camp, dest, stats, &TURRET_RULES, Kit::Tank(Box::new(Turret::default())), clock)?;
    turret.cooldowns.clear();
    turret.last_speed = 0;
    turret.last_interval = 1000;
    arena.add_actor(turret);
    let position = arena.must_find(ident)?;
    let mut packets = vec![snapshot(arena, position, now)?];
    packets.extend(turret_spawn(arena, position, now)?);
    Ok(packets)
}

/// The state of a turret (`HuluTurret`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Turret {
    pub passive_ready_at: Ms,
}
tank_state!(Turret, |state, shift| shift(&mut state.passive_ready_at));

/// The timed events of a turret.
#[derive(Clone, Debug)]
pub(crate) enum TurretEvent {
    /// `turret_tick`: the turret loses HP and shoots, each second.
    Tick(i64),
    /// `turret_reveal`: the turret shows the enemies near it.
    Reveal,
}
tank_state!(TurretEvent);

/// The rules of `HuluTurret`. The turret is not in `ALL`: only Hulu makes it.
pub(crate) static TURRET_RULES: TankRules = TankRules {
    tank_id: TANK,
    event: turret_event,
    sync_speed: no_speed_packets,
    set_motion: stay,
    move_destination: no_move,
    on_spawn: turret_spawn,
    commit_hp: turret_commit_hp,
    respawn: turret_respawn,
    resume_actor: turret_resume,
    ..DEFAULT
};

fn turret_state(arena: &Arena, i: usize) -> R<&Turret> {
    arena.actors[i].state::<Turret>()
}

/// `snapshot(now)`: packet 1556 of the turret.
fn snapshot(arena: &Arena, i: usize, now: Ms) -> R<Out> {
    let actor = &arena.actors[i];
    let mut writer = Writer::new();
    writer
        .u32(actor.id)
        .u32(TURRET as u32)
        .position(arena.position_at(i, now))?
        .i32(ceil_decimal(&actor.hp)? as i32)
        .u8(actor.camp)
        .i32(ceil_decimal(&actor.max_hp)? as i32)
        .u32(actor.info.owner.unwrap_or(0))
        .i32(arena.shield_amount(i, now)? as i32)
        .u16(0);
    let mut body = arena.scene_id.to_le_bytes().to_vec();
    body.extend_from_slice(&writer.finish());
    Ok(Out::new(1556, body))
}

/// The snapshot of a living turret, in the first loop of `resume_packets`.
fn turret_resume(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: super::Resume) -> R<Vec<Out>> {
    if stage == super::Resume::Snapshot {
        return Ok(vec![snapshot(arena, i, now)?]);
    }
    Ok(Vec::new())
}

/// `sync_speed(now)`: S1560 names an account, not an NPC.
fn no_speed_packets(_: &mut Arena, _: usize, _: Ms) -> R<Vec<Out>> {
    Ok(Vec::new())
}

/// `_set_motion`: the turret stays at its point.
fn stay(arena: &mut Arena, i: usize, _: Point, _: Point, _: i64, now: Ms, _: u8) -> R<i64> {
    let actor = &mut arena.actors[i];
    actor.position = actor.spawn;
    actor.motion = Some(super::super::Motion {
        start: actor.spawn,
        dest: actor.spawn,
        begin: now,
        end: now + 1,
    });
    Ok(1)
}

/// `move_destination(start, dest)`: a pull or a push does not move a turret.
fn no_move(_: &Arena, _: usize, start: Point, _: Point) -> R<Point> {
    Ok(start)
}

fn turret_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    arena.actors[i].state_mut::<Turret>()?.passive_ready_at = now + 1000;
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(TurretEvent::Tick(1))));
    arena.queue_actor(id, now + 250, ActorEvent::Kit(Box::new(TurretEvent::Reveal)));
    let mut packets = arena.buff(i, 311_421, now, None, None, None)?;
    packets.extend(arena.buff(i, 311_431, now, None, None, None)?);
    Ok(packets)
}

/// `commit_hp(hp, now, critical=...)`: a turret that dies leaves the scene.
fn turret_commit_hp(arena: &mut Arena, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
    let before = arena.actors[i].alive();
    let mut packets = arena.base_commit_hp(i, hp, now, critical)?;
    if before && !arena.actors[i].alive() {
        packets.push(removed_packet(arena.actors[i].id)?);
    }
    Ok(packets)
}

/// `refers(args)` of `_respawn` for a projectile: an integer of the dictionary is `id`.
fn flight_refers(arena: &Arena, owner: usize, flight: &Flight, id: Id) -> bool {
    let hits = match &flight.hits {
        HitSet::Own(ids) => ids.contains(&id),
        HitSet::Shared(set) => arena.hit_sets.get(set).is_some_and(|ids| ids.contains(&id)),
        HitSet::Keys(keys) => keys.iter().any(|(ident, _)| *ident == id),
    };
    let kit = |state: &Option<Box<dyn TankState>>| {
        state
            .as_ref()
            .is_some_and(|state| (arena.actors[owner].rules.refers)(arena, owner, state.as_ref(), id))
    };
    flight.target == Some(id)
        || hits
        || flight.attack_key.as_ref().is_some_and(|key| key.owner() == id)
        || kit(&flight.context)
        || kit(&flight.extra)
}

/// `busy` of `HuluTurret._respawn`: an event of the turret waits, or the data of an
/// event names the turret.
fn busy(arena: &Arena, id: Id) -> bool {
    arena.pending.events().iter().any(|event| match &event.payload {
        Callback::MapTick | Callback::PkTick => false,
        Callback::OnSpawn(owner) => *owner == id,
        Callback::Actor(owner, event) => {
            if *owner == id {
                return true;
            }
            let Some(position) = arena.find(*owner) else {
                return false;
            };
            match event {
                ActorEvent::Flight(flight) | ActorEvent::MapAmmoShot(flight) => flight_refers(arena, position, flight, id),
                ActorEvent::Unbuff { key, .. } => key.0 == id,
                ActorEvent::Damage { target, .. } => *target == Some(id),
                ActorEvent::Kit(state) => (arena.actors[position].rules.refers)(arena, position, state.as_ref(), id),
                // A repair box repairs tanks only.
                ActorEvent::Respawn(_) | ActorEvent::ObjectExpire(_) | ActorEvent::MapRepair { .. } => false,
            }
        }
    })
}

/// `_respawn(now, generation)`: the dead turret stays while an event names it, then
/// leaves the arena.
fn turret_respawn(arena: &mut Arena, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
    let id = arena.actors[i].id;
    if busy(arena, id) {
        arena.queue_actor(id, now + 1000, ActorEvent::Respawn(generation));
    } else {
        arena.remove_actor(id);
    }
    Ok(Vec::new())
}

/// `taunt_attack(target, now)`: a ray to the target, with damage at once.
fn taunt_attack(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let start = arena.position_at(i, now);
    let pos = arena.position_at(target, now);
    if !arena.actors[i].alive()
        || !arena.actors[target].alive()
        || arena.is_untargetable(target)?
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, 0, now)?
        || now < turret_state(arena, i)?.passive_ready_at
        || dist(start, pos) > 360.0
        || arena.map.wall_contact(start, pos, 0.0, &[], false).is_some()
    {
        return Ok(Vec::new());
    }
    arena.actors[i].state_mut::<Turret>()?.passive_ready_at = now + 1000;
    let distance = dist(start, pos);
    let mut dest = point_at(start, pos, 360.0 / if distance > 1.0 { distance } else { 1.0 });
    if let Some(wall) = arena.map.wall_contact(start, dest, 0.0, &[], false) {
        let fraction = wall - 0.001;
        dest = point_at(start, dest, if fraction > 0.0 { fraction } else { 0.0 });
    }
    let dest = round_point(dest);
    let ident = arena.new_id(2);
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let mut packets = vec![fire_packet(ident, id, start, dest, 32767, 311_411)?];
    let enemies: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for enemy in enemies {
        let Some(enemy) = arena.find(enemy) else { continue };
        let actor = &arena.actors[enemy];
        if !actor.alive() || actor.camp == camp || arena.actor_contact(start, dest, enemy, now, now, 48.0).is_none() {
            continue;
        }
        let enemy_id = actor.id;
        let raw = arena.combat_stat(i, Stat::EnergyAttack, now)?.mul(&dec(".5"), &CTX)?;
        packets.extend(arena.damage(i, &raw, now, enemy, School::Energy, true, None)?.0);
        packets.extend(arena.buff(i, 311_412, now, Some(enemy_id), None, None)?);
    }
    // The client divides the distance by the speed also without a sprite.
    let mut writer = Writer::new();
    writer.u32(ident).position(dest)?.position(dest)?;
    packets.push(Out::new(1562, writer.finish()));
    packets.push(scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })?);
    Ok(packets)
}

fn turret_event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<TurretEvent>() else {
        return Err(ArenaError::Failure(format!("not a turret event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    match event.clone() {
        TurretEvent::Reveal => {
            let pos = arena.position_at(i, now);
            let mut packets = Vec::new();
            for target in 0..arena.actors.len() {
                let actor = &arena.actors[target];
                if actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 480.0 {
                    let target_id = actor.id;
                    packets.extend(arena.buff(i, 311_422, now, Some(target_id), None, None)?);
                }
            }
            arena.queue_actor(id, now + 250, ActorEvent::Kit(Box::new(TurretEvent::Reveal)));
            Ok(packets)
        }
        TurretEvent::Tick(tick) => {
            if tick == 10 {
                return arena.commit_hp(i, &Decimal::zero(), now, false);
            }
            let actor = &arena.actors[i];
            let hp = actor.hp.sub(&actor.max_hp.mul(&dec(".02"), &CTX)?, &CTX)?;
            let zero = Decimal::zero();
            let hp = Decimal::py_max(&zero, &hp).clone();
            let mut packets = arena.commit_hp(i, &hp, now, false)?;
            if !arena.actors[i].alive() {
                return Ok(packets);
            }
            let start = arena.position_at(i, now);
            let mut best: Option<((f64, Id), usize)> = None;
            for target in 0..arena.actors.len() {
                let actor = &arena.actors[target];
                if !actor.alive() || actor.camp == camp || arena.is_untargetable(target)? {
                    continue;
                }
                let pos = arena.position_at(target, now);
                if dist(start, pos) > 360.0 || arena.map.wall_contact(start, pos, 0.0, &[], false).is_some() {
                    continue;
                }
                let key = (dist(start, pos), actor.id);
                if best.as_ref().is_none_or(|(least, _)| key.partial_cmp(least) == Some(std::cmp::Ordering::Less)) {
                    best = Some((key, target));
                }
            }
            if let Some((_, target)) = best {
                if !arena.blocked(i, false, now)? && !arena.skill_sealed(i, 0, now)? {
                    packets.extend(taunt_attack(arena, i, target, now)?);
                }
            }
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(TurretEvent::Tick(tick + 1))));
            Ok(packets)
        }
    }
}

/// The turrets of a Hulu that are alive (for the bot kit).
pub(crate) fn turrets(arena: &Arena, i: usize) -> Vec<usize> {
    let id = arena.actors[i].id;
    (0..arena.actors.len())
        .filter(|&j| {
            let actor = &arena.actors[j];
            actor.alive() && actor.info.owner == Some(id) && actor.info.npc_template == Some(TURRET)
        })
        .collect()
}
