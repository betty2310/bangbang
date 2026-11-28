//! The skills of the Groot tank (`server/groot_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, fire_packet, id_bytes, scene, Stat};
use super::super::{
    dec, round_float, sum_floats, ActorEvent, Arena, ArenaError, Flight, FlightKind, Id, Loan, LoanKey, Ms, Out, CTX, R,
};
use super::{ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Groot.
pub(crate) const TANK: i64 = 10_000_002;

/// `BORROW_KEYS`: the stats that the drain of slot 10 borrows.
const BORROW_KEYS: [Stat; 4] = [Stat::Attack, Stat::EnergyAttack, Stat::Armor, Stat::EnergyArmor];

/// `drain`: the aura of slot 10.
#[derive(Clone, Debug)]
pub(crate) struct Drain {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub power: Decimal,
    pub end: Ms,
    pub generation: u32,
}

/// A field of slot 2 (an item of `fields`).
#[derive(Clone, Debug)]
pub(crate) struct Field {
    /// The key of `fields`: the ID of the first object of the field.
    pub token: u32,
    /// `id`: the scene object of the field now.
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub end: Ms,
    /// `marks`: the mark of each `(target.id, target.generation)`, as an index of `Groot::marks`.
    pub marks: Vec<((Id, u32), usize)>,
}

/// One step of a movement mark (an item of `mark['steps']`).
#[derive(Clone, Debug)]
pub(crate) struct Step {
    pub end: Ms,
    pub distance: f64,
}

/// A movement mark of a field on an enemy. The events and the field share it.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub pos: Point,
    pub end: Ms,
    pub previous: Ms,
    pub steps: Vec<Step>,
    pub stage: i64,
    pub done: bool,
}

/// The base stats and the stacks of a stat loan of the drain (the keys `base` and
/// `stacks` of the loan of Groot).
#[derive(Clone, Debug)]
pub(crate) struct Borrow {
    pub key: LoanKey,
    pub base: Vec<(&'static str, Decimal)>,
    pub stacks: i64,
}

/// The state of a Groot (`GrootActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Groot {
    pub passive_ready_at: Ms,
    pub drain: Option<Drain>,
    pub fields: Vec<Field>,
    /// All movement marks; an event names a mark by its index.
    pub marks: Vec<Mark>,
    pub borrows: Vec<Borrow>,
    /// The keys of `field['marks']` of each field, also after the field ends: a
    /// `movement_mark` event holds the field dictionary.
    pub field_keys: Vec<(u32, Vec<(Id, u32)>)>,
    pub serial: u32,
}
tank_state!(Groot, |state, shift| {
    shift(&mut state.passive_ready_at);
    if let Some(drain) = &mut state.drain {
        shift(&mut drain.end);
    }
    for field in &mut state.fields {
        shift(&mut field.end);
    }
    for mark in &mut state.marks {
        shift(&mut mark.end);
        shift(&mut mark.previous);
        for step in &mut mark.steps {
            shift(&mut step.end);
        }
    }
});

/// The timed events of a Groot.
#[derive(Clone, Debug)]
pub(crate) enum GrootEvent {
    /// `regrowth`: a heal of the passive skill.
    Regrowth { generation: u32, version: u32 },
    /// `drain_tick`: one tick of the aura of slot 10.
    DrainTick { token: u32 },
    /// `field_open`: the field of slot 2 opens.
    FieldOpen { token: u32 },
    /// `field_tick`: the field gives its buffs again.
    FieldTick { token: u32 },
    /// `movement_mark`: the mark of a field measures the walk of an enemy.
    MovementMark { field: u32, key: (Id, u32), mark: usize },
}
tank_state!(GrootEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    interrupt,
    on_spawn,
    on_damage,
    refers,
    ..DEFAULT
};

/// `refers` of a turret: a `movement_mark` event holds the field with its marks.
fn refers(arena: &Arena, i: usize, event: &dyn TankState, id: Id) -> bool {
    let Some(GrootEvent::MovementMark { field, key, .. }) = event.as_any().downcast_ref::<GrootEvent>() else {
        return false;
    };
    key.0 == id
        || state(arena, i).is_ok_and(|state| {
            state
                .field_keys
                .iter()
                .any(|(token, keys)| token == field && keys.iter().any(|(ident, _)| *ident == id))
        })
}

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(416_100),
        1 => Some(416_201),
        2 => Some(416_301),
        10 => Some(416_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Groot::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Groot> {
    arena.actors[i].state::<Groot>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Groot> {
    arena.actors[i].state_mut::<Groot>()
}

/// `actor.drain` is set (for the bot kit).
pub(crate) fn draining(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.drain.is_some())
}

/// `actor.fields` is not empty (for the bot kit).
pub(crate) fn has_fields(arena: &Arena, i: usize) -> R<bool> {
    Ok(!state(arena, i)?.fields.is_empty())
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
    arena.buff(i, 416_101, now, None, None, None)
}

fn skill_scene(skill: u32, start: Point, dest: Point, target: Id, owner: Id) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill, start, dest, target, owner, 0)?],
        ..Default::default()
    })
}

/// `on_damage(source, hit, now, ...)`: the passive skill at less than 80 % HP.
#[allow(clippy::too_many_arguments)]
fn on_damage(
    arena: &mut Arena,
    i: usize,
    _source: usize,
    hit: &HitResult,
    now: Ms,
    _school: School,
    _reflected: bool,
    _attacker_ap: &Decimal,
) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    let threshold = actor.max_hp.mul(&dec(".8"), &CTX)?;
    if !actor.alive() || hit.hp_loss.is_zero() || actor.hp >= threshold || state(arena, i)?.passive_ready_at > now {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.passive_ready_at = now + 10000;
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let start = arena.position_at(i, now);
    let mut packets = vec![skill_scene(416_111, start, start, id, id)?];
    let amount = arena.actors[i].max_hp.mul(&dec(".05"), &CTX)?;
    packets.extend(arena.restore_hp(i, &amount, now)?);
    packets.extend(arena.buff(i, 416_102, now, None, Some(3000), None)?);
    packets.extend(arena.cleanse(i, now)?);
    packets.extend(arena.buff(i, 416_104, now, None, None, None)?);
    packets.extend(arena.buff(i, 416_105, now, None, Some(3000), None)?);
    for offset in [1000, 2000, 3000] {
        let version = arena.actors[i]
            .buff_versions
            .get(&416_102)
            .copied()
            .ok_or_else(|| ArenaError::Failure("buff 416102 has no version".into()))?;
        let event = GrootEvent::Regrowth { generation, version };
        arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(event)));
    }
    Ok(packets)
}

/// `interrupt(now)`: only the death ends the drain and the fields.
fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let mut packets = Vec::new();
    if state(arena, i)?.drain.is_some() {
        state_mut(arena, i)?.drain = None;
        let wait = arena.skill_cooldown(i, 8000, 10)?;
        arena.actors[i].set_cooldown(10, now + wait);
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    let objects: Vec<u32> = state(arena, i)?.fields.iter().map(|field| field.id).collect();
    for object in objects {
        packets.extend(arena.remove_object(object, false)?);
    }
    state_mut(arena, i)?.fields.clear();
    Ok(packets)
}

/// `_borrow(target, now)`: the drain borrows a part of the stats of the target.
fn borrow(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let target_id = arena.actors[target].id;
    let key = LoanKey::Groot(id, generation, target_id, arena.actors[target].generation);
    let old_end = arena.actors[i].ext.stat_loans.get(&key).map(|loan| loan.end);
    let continuing = old_end.is_some_and(|end| end > now) && arena.has(i, 416_413, now);
    let old = state(arena, i)?.borrows.iter().find(|borrow| borrow.key == key).cloned();
    let (base, stacks) = match old {
        Some(old) if continuing => (old.base, 10.min(old.stacks + 1)),
        _ => {
            let mut base = Vec::new();
            for stat in BORROW_KEYS {
                base.push((stat.field(), arena.combat_stat(target, stat, now)?));
            }
            (base, 1)
        }
    };
    let mut values = Vec::new();
    for (field, value) in &base {
        values.push((*field, value.mul(&dec(".05"), &CTX)?.mul(&Decimal::from(stacks), &CTX)?));
    }
    let mut packets = Vec::new();
    for (owner, templates) in [(id, [416_412, 416_413]), (target_id, [416_415, 416_416])] {
        for template in templates {
            packets.extend(arena.buff(i, template, now, Some(owner), None, None)?);
        }
    }
    let end = now + 2000;
    let mut negative = Vec::new();
    for (field, value) in &values {
        negative.push((*field, value.neg(&CTX)?));
    }
    arena.actors[i].ext.stat_loans.insert(
        key,
        Loan {
            end,
            armor_buff: 416_412,
            attack_buff: 416_413,
            values,
        },
    );
    let borrows = &mut state_mut(arena, i)?.borrows;
    borrows.retain(|borrow| borrow.key != key);
    borrows.push(Borrow { key, base, stacks });
    arena.actors[target].ext.stat_loans.insert(
        key,
        Loan {
            end,
            armor_buff: 416_415,
            attack_buff: 416_416,
            values: negative,
        },
    );
    Ok(packets)
}

/// The index of a field in `fields`.
fn field_index(arena: &Arena, i: usize, token: u32) -> R<Option<usize>> {
    Ok(state(arena, i)?.fields.iter().position(|field| field.token == token))
}

/// `_field_tick(field, now)`: the buffs of the field, and the marks on the enemies.
fn field_tick(arena: &mut Arena, i: usize, index: usize, now: Ms) -> R<Vec<Out>> {
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let pos = state(arena, i)?.fields[index].pos;
    let token = state(arena, i)?.fields[index].token;
    let mut packets = Vec::new();
    for target in 0..arena.actors.len() {
        if !arena.actors[target].alive() || dist(pos, arena.position_at(target, now)) > 264.0 {
            continue;
        }
        let target_id = arena.actors[target].id;
        if arena.actors[target].camp == camp {
            for template in [416_321, 416_322, 416_325] {
                packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
            }
            continue;
        }
        packets.extend(arena.strip_defenses(target, now)?);
        packets.extend(arena.buff(i, 416_323, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 416_324, now, Some(target_id), None, None)?);
        let key = (target_id, arena.actors[target].generation);
        let start = arena.position_at(target, now);
        let state = state_mut(arena, i)?;
        let index = state
            .fields
            .iter()
            .position(|field| field.token == token)
            .ok_or_else(|| ArenaError::Failure(format!("no field {token}")))?;
        let mark = state.fields[index].marks.iter().find(|(k, _)| *k == key).map(|(_, mark)| *mark);
        let mark = match mark {
            Some(mark) if state.marks[mark].end > now => mark,
            _ => {
                state.marks.push(Mark {
                    pos: start,
                    end: now + 2000,
                    previous: now,
                    steps: Vec::new(),
                    stage: 0,
                    done: false,
                });
                let mark = state.marks.len() - 1;
                let marks = &mut state.fields[index].marks;
                match marks.iter_mut().find(|(k, _)| *k == key) {
                    Some(item) => item.1 = mark,
                    None => {
                        marks.push((key, mark));
                        match state.field_keys.iter_mut().find(|(field, _)| *field == token) {
                            Some((_, keys)) => keys.push(key),
                            None => state.field_keys.push((token, vec![key])),
                        }
                    }
                }
                let event = GrootEvent::MovementMark { field: token, key, mark };
                arena.queue_actor(id, now + 20, ActorEvent::Kit(Box::new(event)));
                mark
            }
        };
        state_mut(arena, i)?.marks[mark].end = now + 2000;
    }
    Ok(packets)
}

/// `a // b` of two floats in Python.
fn py_floordiv(a: f64, b: f64) -> f64 {
    let mut rest = a % b;
    let mut div = (a - rest) / b;
    if rest != 0.0 && ((b < 0.0) != (rest < 0.0)) {
        rest += b;
        div -= 1.0;
    }
    let _ = rest;
    if div != 0.0 {
        let mut floor = div.floor();
        if div - floor > 0.5 {
            floor += 1.0;
        }
        floor
    } else {
        (0.0f64).copysign(a / b)
    }
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<GrootEvent>() else {
        return Err(ArenaError::Failure(format!("not a Groot event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    match event.clone() {
        GrootEvent::Regrowth { generation, version } => {
            let actor = &arena.actors[i];
            if actor.alive() && generation == actor.generation && actor.buff_versions.get(&416_102) == Some(&version) {
                let amount = actor.max_hp.mul(&dec(".02"), &CTX)?;
                return arena.restore_hp(i, &amount, now);
            }
            Ok(Vec::new())
        }
        GrootEvent::DrainTick { token } => {
            let Some(drain) = state(arena, i)?.drain.clone().filter(|drain| drain.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || drain.generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            let mut packets = vec![skill_scene(416_411, pos, pos, id, id)?];
            let raw = drain.power.mul(&dec(".42"), &CTX)?;
            let heal = drain.power.mul(&dec(".26"), &CTX)?;
            let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for target in targets {
                let Some(target) = arena.find(target) else { continue };
                let actor = &arena.actors[target];
                if !(actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 192.0) {
                    continue;
                }
                let (hit, lost) = arena.damage(i, &raw, now, target, School::Energy, false, None)?;
                packets.extend(hit);
                if lost {
                    packets.extend(borrow(arena, i, target, now)?);
                    packets.extend(arena.restore_hp(i, &heal, now)?);
                }
            }
            if now == drain.end {
                state_mut(arena, i)?.drain = None;
                packets.extend(arena.remove_buff(i, 416_403, now)?);
                packets.extend(arena.buff(i, 416_421, now, None, None, None)?);
                let wait = arena.skill_cooldown(i, 8000, 10)?;
                arena.actors[i].set_cooldown(10, now + wait);
                packets.push(cooldown_packet(arena, i, 10)?);
            }
            Ok(packets)
        }
        GrootEvent::FieldOpen { token } => {
            let Some(index) = field_index(arena, i, token)? else {
                return Ok(Vec::new());
            };
            let (object, pos, power) = {
                let field = &state(arena, i)?.fields[index];
                (field.id, field.pos, field.power.clone())
            };
            let mut packets = arena.remove_object(object, true)?;
            let (ident, packet) = arena.add_object(i, 416_311, pos)?;
            state_mut(arena, i)?.fields[index].id = ident;
            packets.push(packet);
            let heal = power.mul(&dec("1.95"), &CTX)?;
            let raw = power.mul(&dec("2.47"), &CTX)?;
            let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for target in targets {
                let Some(target) = arena.find(target) else { continue };
                if !arena.actors[target].alive() || dist(pos, arena.position_at(target, now)) > 264.0 {
                    continue;
                }
                let target_id = arena.actors[target].id;
                if arena.actors[target].camp == camp {
                    packets.extend(arena.restore_hp(target, &heal, now)?);
                    packets.extend(arena.buff(i, 416_313, now, Some(target_id), None, None)?);
                } else {
                    packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
                    packets.extend(arena.strip_defenses(target, now)?);
                    packets.extend(arena.buff(i, 416_315, now, Some(target_id), None, None)?);
                }
            }
            arena.queue_actor(id, now, ActorEvent::Kit(Box::new(GrootEvent::FieldTick { token })));
            Ok(packets)
        }
        GrootEvent::FieldTick { token } => {
            let Some(index) = field_index(arena, i, token)? else {
                return Ok(Vec::new());
            };
            let (object, end) = {
                let field = &state(arena, i)?.fields[index];
                (field.id, field.end)
            };
            if now >= end {
                state_mut(arena, i)?.fields.remove(index);
                return arena.remove_object(object, true);
            }
            arena.queue_actor(id, (now + 500).min(end), ActorEvent::Kit(Box::new(GrootEvent::FieldTick { token })));
            field_tick(arena, i, index, now)
        }
        GrootEvent::MovementMark { field, key, mark } => {
            let target = arena.must_find(key.0)?;
            let current = state(arena, i)?.marks[mark].clone();
            let actor = &arena.actors[target];
            if !actor.alive()
                || actor.generation != key.1
                || now >= current.end
                || !arena.has(target, 416_324, now)
                || current.done
            {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(target, now);
            let (distance, stage, end) = {
                let record = &mut state_mut(arena, i)?.marks[mark];
                record.steps.push(Step {
                    end: now,
                    distance: dist(record.pos, pos),
                });
                record.steps.retain(|step| step.end > now - 2000);
                record.pos = pos;
                record.previous = now;
                let distances: Vec<f64> = record.steps.iter().map(|step| step.distance).collect();
                let distance = sum_floats(&distances);
                let stage = 3.min(py_floordiv(distance, 90.0) as i64);
                (distance, stage, record.end)
            };
            let target_id = arena.actors[target].id;
            let mut packets = Vec::new();
            if stage != current.stage {
                for template in [416_341, 416_342, 416_343] {
                    packets.extend(arena.remove_buff(target, template, now)?);
                }
                if stage != 0 {
                    packets.extend(arena.buff(i, 416_340 + stage, now, Some(target_id), None, None)?);
                }
                state_mut(arena, i)?.marks[mark].stage = stage;
            }
            if distance >= 360.0 {
                state_mut(arena, i)?.marks[mark].done = true;
                for template in [416_351, 416_352] {
                    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
                }
                let raw = arena.actors[target].hp.mul(&dec(".25"), &CTX)?;
                packets.extend(arena.damage(i, &raw, now, target, School::True, false, None)?.0);
            } else {
                let event = GrootEvent::MovementMark { field, key, mark };
                arena.queue_actor(id, (now + 20).min(end), ActorEvent::Kit(Box::new(event)));
            }
            Ok(packets)
        }
    }
}

/// `_flight(flight, now)`: the seed of slot 1 bursts at a wall or at its end.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 416_201 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    let camp = arena.actors[i].camp;
    let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for target in targets {
        let Some(target) = arena.find(target) else { continue };
        if !arena.actors[target].alive() || arena.actors[target].camp == camp || !arena.projectile_blocked(i, target, now)? {
            continue;
        }
        let hit = arena.actor_contact(start, end, target, previous, now, 36.0);
        if hit.is_some_and(|hit| wall.is_none_or(|wall| hit < wall)) {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
    }
    let id = arena.actors[i].id;
    if wall.is_none() && now < finish {
        flight.previous = now;
        arena.queue_actor(id, (now + 20).min(finish), ActorEvent::Flight(flight));
        return Ok(Vec::new());
    }
    let pos = match wall {
        Some(wall) => point_at(start, end, wall),
        None => end,
    };
    let mut packets = vec![scene(Scene {
        blown_bullets: vec![id_bytes(flight.id)],
        ..Default::default()
    })?];
    let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for target in targets {
        let Some(target) = arena.find(target) else { continue };
        let actor = &arena.actors[target];
        if !(actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 168.0) {
            continue;
        }
        let target_id = actor.id;
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Energy, false, None)?.0);
        for template in [416_202, 416_203] {
            packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
        }
    }
    let (ident, packet) = arena.add_object(i, 416_204, pos)?;
    arena.queue_actor(id, now + 800, ActorEvent::ObjectExpire(ident));
    packets.push(packet);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if slot == 10 && state(arena, i)?.drain.is_some() {
        return Ok(Vec::new());
    }
    if slot != 10 && (!arena.map.inside(dest) || (slot != 2 && start == dest)) {
        return Ok(Vec::new());
    }
    if (slot == 1 && dist(start, dest) > 480.0) || (slot == 2 && dist(start, dest) > 360.0) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => arena.skill_cooldown(i, 6000, 1)?,
        2 => arena.skill_cooldown(i, 30000, 2)?,
        _ => 5000,
    };
    arena.actors[i].set_cooldown(slot, now + wait);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let mut packets;
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
    } else if slot == 1 {
        let ident = arena.new_id(2);
        let factor = Decimal::one().add(&arena.attr_bonus(i, &[37], now)?, &CTX)?.to_f64();
        let speed = round_float(600.0 * factor);
        let duration = round_float(dist(start, dest) * 1000.0 / speed as f64).max(1);
        let raw = power.mul(&dec("1.89"), &CTX)?;
        let mut flight = Flight::new(FlightKind::Bullet, ident, start, dest, now, duration, raw, generation);
        flight.template = 416_201;
        flight.speed = speed;
        arena.queue_flight(i, now + duration.min(20), flight, now);
        packets = vec![fire_packet(ident, id, start, dest, speed, 416_201)?];
    } else if slot == 2 {
        let (ident, packet) = arena.add_object(i, 416_301, dest)?;
        state_mut(arena, i)?.fields.push(Field {
            token: ident,
            id: ident,
            pos: dest,
            power,
            end: now + 5000,
            marks: Vec::new(),
        });
        arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(GrootEvent::FieldOpen { token: ident })));
        packets = vec![skill_scene(416_301, start, dest, 0, id)?, packet];
    } else {
        let end = now + 5000;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.drain = Some(Drain {
                token: state.serial,
                power,
                end,
                generation,
            });
            state.serial
        };
        packets = vec![skill_scene(416_401, start, start, id, id)?];
        for template in [416_401, 416_402, 416_403] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        for offset in (500..=5000).step_by(500) {
            arena.queue_actor(id, now + offset, ActorEvent::Kit(Box::new(GrootEvent::DrainTick { token })));
        }
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
