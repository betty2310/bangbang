//! The skills of Diao Chan (`server/diaochan_actions.py`): marks, the charm and the
//! fans that fly back.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, fire_packet, id_bytes, scene, Stat};
use super::super::bots::team_visible;
use super::super::{dec, round_float, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Diao Chan.
pub(crate) const TANK: i64 = 10_000_074;

const MARKS: [i64; 4] = [348_111, 348_112, 348_113, 348_114];
const NO_SLOT: u8 = u8::MAX;

/// A prepared skill (`ready`); the dash of slot 1 keeps it (`dash`).
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The state of a Diao Chan (`DiaoChanActions`).
#[derive(Clone, Debug)]
pub(crate) struct DiaoChan {
    pub ready: Option<Ready>,
    /// `dash`: the token of the cast of the dash.
    pub dash: Option<u32>,
    pub space_count: i64,
    pub space_next_charge: Ms,
    pub serial: u32,
}
tank_state!(DiaoChan, |state, shift| shift(&mut state.space_next_charge));

/// The charm on a target (the `charm` dictionary).
#[derive(Clone, Debug)]
pub(crate) struct Charm {
    pub target: Id,
    pub target_generation: u32,
    pub version: u32,
    pub end: Ms,
}

/// The timed events of a Diao Chan.
#[derive(Clone, Debug)]
pub(crate) enum DiaoEvent {
    /// `diao_flowers`: one flower of the dash.
    Flowers { power: Decimal, generation: u32, index: i64 },
    /// `diao_charm`: one step of the charm.
    Charm(Charm),
    /// `diao_dash_end`.
    DashEnd { token: u32 },
    /// `diao_cast`: the prepared skill starts.
    Cast { token: u32 },
}
tank_state!(DiaoEvent, |event, shift| {
    if let DiaoEvent::Charm(charm) = event {
        shift(&mut charm.end);
    }
});

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    update,
    on_spawn,
    blocked,
    speed,
    flag,
    resume_actor,
    charge_slots: &[2],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(348_100),
        1 => Some(348_201),
        2 => Some(348_301),
        10 => Some(348_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(DiaoChan {
        ready: None,
        dash: None,
        space_count: 3,
        space_next_charge: 0,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&DiaoChan> {
    arena.actors[i].state::<DiaoChan>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut DiaoChan> {
    arena.actors[i].state_mut::<DiaoChan>()
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = if slot == 2 { (state.space_count as i8, state.space_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    let skill = slot_skill(ready.slot).unwrap_or(0);
    Ok(vec![skill_packet(skill, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

fn skill_packet(skill: i64, start: Point, dest: Point, target: Id, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, target, owner, ready)?],
        ..Default::default()
    })
}

fn move_packet(position: Point, speed: i16, kind: u8, owner: Id) -> R<Out> {
    scene(Scene {
        moves: vec![protocol::move_event(position, speed, kind, owner)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 348_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 348_102, now, None, None, None)?);
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.dash.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.dash.is_some() || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    })
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if let Some(ready) = &state(arena, i)?.ready {
        let mut writer = Writer::new();
        writer.u32(id).u32(slot_skill(ready.slot).unwrap_or(0) as u32);
        packets.push(Out::new(1583, writer.finish()));
    }
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.dash = None;
    if arena.actors[i].motion.is_some() {
        let position = arena.position_at(i, now);
        let actor = &mut arena.actors[i];
        actor.position = position;
        actor.motion = None;
        actor.forced_until = now;
        packets.push(move_packet(position, 0, 5, id)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(slot) = state(arena, i)?.ready.as_ref().map(|ready| ready.slot) {
        if arena.skill_sealed(i, slot, now)? {
            packets.extend(arena.interrupt(i, now)?);
        }
    }
    loop {
        let next = state(arena, i)?.space_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.space_count + 1).min(3);
        state_mut(arena, i)?.space_count = count;
        let next = if count < 3 { next + arena.skill_cooldown(i, 8000, NO_SLOT)? } else { 0 };
        state_mut(arena, i)?.space_next_charge = next;
        packets.push(cooldown_packet(arena, i, 2)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `.25` when the projectile comes from the living Diao Chan of this life, else 0.
fn lifesteal(arena: &Arena, i: usize, generation: u32) -> Decimal {
    if arena.actors[i].alive() && generation == arena.actors[i].generation {
        dec(".25")
    } else {
        Decimal::zero()
    }
}

/// `_mark(target, power, generation, now)`: four marks burst.
fn mark(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let count = MARKS
        .iter()
        .enumerate()
        .filter(|(_, template)| arena.has(target, **template, now))
        .map(|(index, _)| index + 1)
        .max()
        .unwrap_or(0);
    let mut packets = Vec::new();
    for template in MARKS {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let target_id = arena.actors[target].id;
    if count < 4 {
        packets.extend(arena.buff(i, MARKS[count], now, Some(target_id), None, None)?);
        return Ok(packets);
    }
    let pos = arena.position_at(target, now);
    packets.extend(arena.buff(i, 348_122, now, Some(target_id), None, None)?);
    let camp = arena.actors[i].camp;
    let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for id in ids {
        let Some(victim) = arena.find(id) else { continue };
        if arena.actors[victim].alive() && arena.actors[victim].camp != camp && dist(pos, arena.position_at(victim, now)) <= 192.0 {
            let mut opts = DamageOpts::new(victim, School::True);
            opts.lifesteal = lifesteal(arena, i, generation);
            packets.extend(arena.damage_with(i, power.clone(), now, opts)?.0);
            packets.extend(arena.buff(i, 348_123, now, Some(id), None, None)?);
        }
    }
    Ok(packets)
}

/// `_impact(flight, target, now)`.
fn impact(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.lifesteal = lifesteal(arena, i, flight.source_generation);
    let mut packets = arena.damage_with(i, flight.raw.clone(), now, opts)?.0;
    packets.extend(mark(arena, i, target, &flight.power, flight.source_generation, now)?);
    let target_id = arena.actors[target].id;
    if matches!(flight.template, 348_211 | 348_301 | 348_311) {
        packets.extend(arena.buff(i, 348_313, now, Some(target_id), None, None)?);
    }
    if matches!(flight.template, 348_301 | 348_311)
        && arena.actors[i].alive()
        && flight.source_generation == arena.actors[i].generation
    {
        for slot in [1, 10] {
            let end = arena.actors[i].cooldown(slot).unwrap_or(0);
            let left = (end - now).max(0);
            arena.actors[i].set_cooldown(slot, now + round_float(left as f64 * 0.7));
            packets.push(cooldown_packet(arena, i, slot)?);
        }
    }
    if flight.template == 348_401 && arena.actors[target].alive() {
        if arena.pk.finished {
            return Ok(packets);
        }
        for template in [348_402, 348_403, 348_404] {
            packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
        }
        if arena.has(target, 348_402, now) && arena.buff_from(target, 348_402, arena.actors[i].id) {
            let charm = Charm {
                target: target_id,
                target_generation: arena.actors[target].generation,
                version: arena.actors[target].buff_versions.get(&348_402).copied().unwrap_or(0),
                end: now + 1000,
            };
            // `prepare_displacement(target, now)`: the stop, then the interrupt.
            let (_, stopped) = arena.prepare_displacement(target, now)?;
            packets.extend(stopped);
            packets.extend(arena.interrupt(target, now)?);
            packets.extend(charm_step(arena, i, &charm, now)?);
        }
    }
    Ok(packets)
}

/// `_charm(cast, now)`: the target walks to Diao Chan.
fn charm_step(arena: &mut Arena, i: usize, cast: &Charm, now: Ms) -> R<Vec<Out>> {
    let Some(target) = arena.find(cast.target) else {
        return Ok(Vec::new());
    };
    let victim = &arena.actors[target];
    if !victim.alive()
        || victim.generation != cast.target_generation
        || !arena.has(target, 348_402, now)
        || victim.buff_versions.get(&348_402) != Some(&cast.version)
    {
        return Ok(Vec::new());
    }
    let (start, center) = (arena.position_at(target, now), arena.position_at(i, now));
    let distance = dist(start, center);
    let speed = round_float(victim.stat_int("iSpeed")? as f64 * 0.5).max(1);
    let step = 100.min(cast.end - now);
    let mut packets = Vec::new();
    if distance > 72.0 {
        // A later push can still be crossing a wall: keep its origin until its safe pose.
        let (origin, stopped) = arena.prepare_displacement(target, now)?;
        packets.extend(stopped);
        let remaining = dist(origin, center);
        let reach = (speed * step) as f64 / 1000.0;
        let room = remaining - 72.0;
        let room = if room > 0.0 { room } else { 0.0 };
        let length = if reach < room { reach } else { room };
        let dest = point_at(origin, center, length / if remaining > 1.0 { remaining } else { 1.0 });
        let duration = arena.set_motion(target, origin, dest, speed, now, 1)?;
        arena.actors[target].forced_until = now + duration;
        let end = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
        let speed = i16::try_from(speed).map_err(|_| ArenaError::Failure(format!("speed {speed}")))?;
        packets.push(move_packet(end, speed, 1, cast.target)?);
    }
    if now + step < cast.end {
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + step, ActorEvent::Kit(Box::new(DiaoEvent::Charm(cast.clone()))));
    }
    Ok(packets)
}

/// The `(id, generation)` keys of `flight['hits']`.
fn hit_keys(flight: &mut Flight) -> &mut Vec<(Id, u32)> {
    if !matches!(flight.hits, HitSet::Keys(_)) {
        flight.hits = HitSet::Keys(Vec::new());
    }
    match &mut flight.hits {
        HitSet::Keys(keys) => keys,
        _ => unreachable!(),
    }
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 348_100 {
        return arena.base_flight(i, flight, now);
    }
    let returning = flight.template == 348_311;
    let fan = matches!(flight.template, 348_301 | 348_311);
    if fan && (!arena.actors[i].alive() || arena.actors[i].generation != flight.source_generation) {
        return Ok(vec![expired_bullet(flight.id)?]);
    }
    let previous = flight.previous;
    let homing = if returning { Some(i) } else { flight.target.and_then(|id| arena.find(id)) };
    let mut packets = Vec::new();
    let (start, end, reached);
    if let Some(homing) = homing {
        if !arena.actors[homing].alive()
            || Some(arena.actors[homing].generation) != flight.target_generation
            || (!returning && arena.is_untargetable(homing)?)
        {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        start = flight.pos;
        let dest = arena.position_at(homing, now);
        let distance = dist(start, dest);
        let reach = flight.speed as f64 * (now - previous) as f64 / 1000.0 / if distance > 1.0 { distance } else { 1.0 };
        end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
        if dest != flight.end {
            let mut writer = Writer::new();
            writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
            packets.push(Out::new(1562, writer.finish()));
            flight.end = dest;
        }
        reached = dist(end, dest) < 1.0;
    } else {
        let span = (flight.finish - flight.begin) as f64;
        start = point_at(flight.start, flight.end, (previous - flight.begin) as f64 / span);
        let fraction = (now - flight.begin) as f64 / span;
        end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        reached = now >= flight.finish;
    }
    let candidates: Vec<usize> = match homing {
        Some(homing) if !returning => vec![homing],
        _ => (0..arena.actors.len()).collect(),
    };
    let radius = if fan {
        84.0
    } else if flight.template == 348_401 {
        72.0
    } else {
        36.0
    };
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in candidates {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && !arena.is_untargetable(target)?
            && !hit_keys(&mut flight).contains(&key)
        {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, radius) {
                contacts.push((hit, key.0));
            }
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, ident) in contacts {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let key = (arena.actors[target].id, arena.actors[target].generation);
        hit_keys(&mut flight).push(key);
        packets.extend(impact(arena, i, &flight, target, now)?);
        if !fan {
            packets.push(scene(Scene {
                blown_bullets: vec![id_bytes(flight.id)],
                ..Default::default()
            })?);
            return Ok(packets);
        }
    }
    flight.pos = end;
    if reached || now >= flight.begin + 5000 {
        packets.push(expired_bullet(flight.id)?);
        if fan && !returning {
            let pos = round_point(end);
            let dest = arena.position_at(i, now);
            let bonus = Decimal::one().add(&arena.attr_bonus(i, &[37], now)?, &CTX)?.to_f64();
            let speed = round_float(240.0 * bonus).max(1);
            let duration = ((dist(pos, dest) * 1000.0 / speed as f64).ceil() as Ms).max(1);
            let mut ret = flight.clone();
            ret.id = arena.new_id(2);
            ret.template = 348_311;
            ret.start = pos;
            ret.end = dest;
            ret.pos = pos;
            ret.begin = now;
            ret.previous = now;
            ret.finish = now + duration;
            ret.speed = speed;
            ret.target = Some(arena.actors[i].id);
            ret.target_generation = Some(arena.actors[i].generation);
            ret.raw = flight.power.mul(&dec("1.8"), &CTX)?;
            ret.hits = HitSet::Keys(Vec::new());
            packets.push(fire_packet(ret.id, arena.actors[i].id, pos, dest, speed, 348_311)?);
            arena.queue_flight(i, now + 20.min(duration), *ret, now);
        }
        return Ok(packets);
    }
    flight.previous = now;
    if let Some(homing) = homing {
        // A moving target can outlive the launch ETA; keep the limit of five seconds.
        let left = dist(end, arena.position_at(homing, now)) * 1000.0 / flight.speed as f64;
        let eta = now + (left.ceil() as Ms).max(1);
        flight.finish = (flight.begin + 5000).min(eta);
    }
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<DiaoEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not a Diao Chan event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event {
        DiaoEvent::Flowers { power, generation, index } => {
            if !arena.actors[i].alive() || generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            let start = arena.position_at(i, now);
            let camp = arena.actors[i].camp;
            let radius = if index == 0 { 336.0 } else { 480.0 };
            let mut candidates = Vec::new();
            for a in 0..arena.actors.len() {
                if arena.actors[a].alive()
                    && arena.actors[a].camp != camp
                    && !arena.is_untargetable(a)?
                    && dist(start, arena.position_at(a, now)) <= radius
                    && team_visible(arena, i, a, now)?
                {
                    candidates.push(a);
                }
            }
            if index == 0 && candidates.is_empty() {
                return Ok(Vec::new());
            }
            let mut packets = Vec::new();
            let key = |a: usize| (arena.actors[a].is_npc(), dist(start, arena.position_at(a, now)), arena.actors[a].id);
            let mut best: Option<usize> = None;
            for &a in &candidates {
                if best.is_none_or(|b| key(a).partial_cmp(&key(b)) == Some(std::cmp::Ordering::Less)) {
                    best = Some(a);
                }
            }
            if let Some(target) = best {
                let mut opts = ShootOpts::new(School::Energy);
                opts.target = Some(target);
                opts.power = Some(power.clone());
                opts.through_walls = true;
                let raw = power.mul(&dec(".5"), &CTX)?;
                let dest = arena.position_at(target, now);
                packets.extend(arena.shoot_with(i, 348_211, start, dest, now, raw, opts)?);
            }
            if index < 3 {
                let event = DiaoEvent::Flowers {
                    power,
                    generation,
                    index: index + 1,
                };
                arena.queue_actor(id, now + 150, ActorEvent::Kit(Box::new(event)));
            }
            Ok(packets)
        }
        DiaoEvent::Charm(charm) => charm_step(arena, i, &charm, now),
        DiaoEvent::DashEnd { token } => {
            if state(arena, i)?.dash != Some(token) {
                return Ok(Vec::new());
            }
            let (origin, stopped) = arena.prepare_displacement(i, now)?;
            state_mut(arena, i)?.dash = None;
            let actor = &mut arena.actors[i];
            actor.position = origin;
            actor.motion = None;
            actor.forced_until = now;
            let mut packets = stopped;
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        DiaoEvent::Cast { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.skill_sealed(i, cast.slot, now)? {
                return arena.interrupt(i, now);
            }
            state_mut(arena, i)?.ready = None;
            let (start, slot) = (arena.position_at(i, now), cast.slot);
            let mut packets = vec![skill_packet(slot_skill(slot).unwrap_or(0), start, cast.dest, 0, id, 0)?];
            if slot == 1 {
                let duration = arena.set_motion(i, start, cast.dest, 960, now, 3)?;
                arena.actors[i].forced_until = now + duration;
                state_mut(arena, i)?.dash = Some(token);
                arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(DiaoEvent::DashEnd { token })));
                let flowers = DiaoEvent::Flowers {
                    power: cast.power.clone(),
                    generation: cast.generation,
                    index: 0,
                };
                arena.queue_actor(id, now + 200, ActorEvent::Kit(Box::new(flowers)));
                for template in [348_202, 348_203, 348_204, 348_205, 348_211] {
                    let duration = if template == 348_202 { Some(1000) } else { None };
                    packets.extend(arena.buff(i, template, now, None, duration, None)?);
                }
                let end = arena.actors[i].motion.map_or(cast.dest, |motion| motion.dest);
                packets.push(move_packet(end, 960, 3, id)?);
            } else if slot == 10 {
                let mut opts = ShootOpts::new(School::Energy);
                opts.power = Some(cast.power.clone());
                opts.through_walls = true;
                let raw = cast.power.mul(&dec("1.52"), &CTX)?;
                packets.extend(arena.shoot_with(i, 348_401, start, cast.dest, now, raw, opts)?);
            } else {
                let theta = (cast.dest.1 - start.1).atan2(cast.dest.0 - start.0);
                for offset in [-15.0f64, 0.0, 15.0] {
                    let angle = theta + offset.to_radians();
                    let dest = (
                        start.0 + round_float(480.0 * angle.cos()) as f64,
                        start.1 + round_float(480.0 * angle.sin()) as f64,
                    );
                    let mut opts = ShootOpts::new(School::Energy);
                    opts.power = Some(cast.power.clone());
                    opts.through_walls = true;
                    let raw = cast.power.mul(&dec(".6"), &CTX)?;
                    packets.extend(arena.shoot_with(i, 348_301, start, dest, now, raw, opts)?);
                }
            }
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}

fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if !arena.map.inside(dest) || start == dest || (slot == 2 && state(arena, i)?.space_count == 0) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 6000,
        2 => 3000,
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
    let mut dest = dest;
    if slot == 1 {
        dest = arena.move_destination(i, start, point_at(start, dest, 360.0 / dist(start, dest)))?;
    }
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.serial
    };
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?.ready = Some(Ready {
        token,
        slot,
        dest,
        power,
        generation,
    });
    let (origin, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { origin };
    arena.actors[i].motion = None;
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + 100, ActorEvent::Kit(Box::new(DiaoEvent::Cast { token })));
    let mut packets = Vec::new();
    if slot == 2 {
        state_mut(arena, i)?.space_count -= 1;
        if state(arena, i)?.space_next_charge == 0 {
            let next = now + arena.skill_cooldown(i, 8000, NO_SLOT)?;
            state_mut(arena, i)?.space_next_charge = next;
        }
        packets.extend(arena.buff(i, 348_321, now, None, None, None)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.push(skill_packet(skill, start, dest, 0, id, 1)?);
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(stopped);
    Ok(packets)
}
