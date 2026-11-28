//! The skills of the Gilgamesh tank (`server/gilgamesh_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point, TANK_CONTACT_RADIUS};

use super::super::actor::Stat;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::batch05::{key_hits, skill_packet};
use super::common::{enemies, piercing_step};
use super::{DamageOpts, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Gilgamesh.
pub(crate) const TANK: i64 = 10_000_088;

/// `SPACE_BUFFS`.
const SPACE_BUFFS: [i64; 4] = [362_302, 362_303, 362_304, 362_305];

/// A field of the E (`fields[ident]`).
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub generation: u32,
    pub end: Ms,
}

/// The weapon marks on one target (`marks[target.id]`).
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub target: Id,
    /// The `begin` of each hit.
    pub hits: Vec<Ms>,
    pub target_generation: u32,
    pub version: u32,
}

/// The volley of the Space (`sweep`).
#[derive(Clone, Debug)]
pub(crate) struct Sweep {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub begin: Ms,
    pub end: Ms,
    pub generation: u32,
    pub direction: (f64, f64),
}

/// The state of a Gilgamesh (`GilgameshActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Gilgamesh {
    pub fields: Vec<Field>,
    pub marks: Vec<Mark>,
    pub sweep: Option<Sweep>,
    pub serial: u32,
}
tank_state!(Gilgamesh, |state, shift| {
    for field in &mut state.fields {
        shift(&mut field.end);
    }
    for mark in &mut state.marks {
        for begin in &mut mark.hits {
            shift(begin);
        }
    }
    if let Some(sweep) = &mut state.sweep {
        shift(&mut sweep.begin);
        shift(&mut sweep.end);
    }
});

/// The timed events of a Gilgamesh.
#[derive(Clone, Debug)]
pub(crate) enum GilgameshEvent {
    /// `gil_field`: one tick of a field of the E.
    Field { id: u32, index: i64 },
    /// `gil_weapon`: one weapon of the Space.
    Weapon { token: u32, index: i64 },
}
tank_state!(GilgameshEvent);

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
    cc_immune,
    on_target_death,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(362_100),
        1 => Some(362_201),
        2 => Some(362_301),
        10 => Some(362_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Gilgamesh::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Gilgamesh> {
    arena.actors[i].state::<Gilgamesh>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Gilgamesh> {
    arena.actors[i].state_mut::<Gilgamesh>()
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let mut body = crate::protocol::props(skill as u32, slot, -1, end as u64, 0);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.marks.clear();
    let mut packets = arena.buff(i, 362_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 362_102, now, None, None, None)?);
    Ok(packets)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.sweep.as_ref().is_some_and(|sweep| now < sweep.begin) || arena.base_cc_immune(i, now, slow)?)
}

/// `_end_sweep(now)`.
fn end_sweep(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.sweep = None;
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    for template in SPACE_BUFFS {
        if arena.active_buffs.get(&(id, template)).is_some() {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let started = state(arena, i)?.sweep.as_ref().is_some_and(|sweep| now >= sweep.begin);
    if !arena.actors[i].alive() || started {
        return end_sweep(arena, i, now);
    }
    Ok(Vec::new())
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let started = state(arena, i)?.sweep.as_ref().is_some_and(|sweep| now >= sweep.begin);
    if started && arena.skill_sealed(i, 2, now)? {
        packets.extend(end_sweep(arena, i, now)?);
    }
    Ok(packets)
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, _now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    state_mut(arena, i)?.marks.retain(|mark| mark.target != target_id);
    Ok(Vec::new())
}

/// `_hit(target, raw, generation, now, periodic=)`: the damage, then a weapon mark; the
/// seventh mark in 2 seconds slows the target.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: Decimal, generation: u32, now: Ms, periodic: bool) -> R<Vec<Out>> {
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.periodic = periodic;
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    if !lost || !arena.actors[target].alive() || !arena.actors[i].alive() || arena.actors[i].generation != generation {
        return Ok(packets);
    }
    let target_id = arena.actors[target].id;
    let mark = state(arena, i)?.marks.iter().find(|mark| mark.target == target_id).cloned();
    let valid = mark.as_ref().is_some_and(|mark| {
        mark.target_generation == arena.actors[target].generation
            && arena.has(target, 362_103, now)
            && arena.actors[target].buff_versions.get(&362_103) == Some(&mark.version)
    });
    let mut hits: Vec<Ms> = match (&mark, valid) {
        (Some(mark), true) => mark.hits.iter().copied().filter(|begin| *begin >= now - 2000).collect(),
        _ => Vec::new(),
    };
    hits.push(now);
    if hits.len() >= 7 {
        state_mut(arena, i)?.marks.retain(|mark| mark.target != target_id);
        packets.extend(arena.remove_buff(target, 362_103, now)?);
        packets.extend(arena.buff(i, 362_107, now, Some(target_id), Some(2000), None)?);
        let pos = arena.position_at(target, now);
        let (ident, packet) = arena.add_object(i, 362_403, pos)?;
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + 500, ActorEvent::ObjectExpire(ident));
        packets.push(packet);
        return Ok(packets);
    }
    packets.extend(arena.buff(i, 362_103, now, Some(target_id), None, None)?);
    if arena.has(target, 362_103, now) {
        let version = arena.actors[target].buff_versions.get(&362_103).copied().unwrap_or(0);
        let target_generation = arena.actors[target].generation;
        let marks = &mut state_mut(arena, i)?.marks;
        let mark = Mark {
            target: target_id,
            hits,
            target_generation,
            version,
        };
        match marks.iter_mut().find(|mark| mark.target == target_id) {
            Some(old) => *old = mark,
            None => marks.push(mark),
        }
    }
    Ok(packets)
}

/// `_flight(flight, now)`: a weapon of the Space hits the first enemy.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 362_501 {
        return arena.base_flight(i, flight, now);
    }
    key_hits(&mut flight);
    piercing_step(arena, i, flight, now, false, TANK_CONTACT_RADIUS, |arena, flight, target, now| {
        hit(arena, i, target, flight.raw.clone(), flight.source_generation, now, false)
    })
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<GilgameshEvent>() else {
        return Err(ArenaError::Failure(format!("not a Gilgamesh event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        GilgameshEvent::Field { id: field_id, index } => {
            let Some(field) = state(arena, i)?.fields.iter().find(|field| field.id == field_id).cloned() else {
                return Ok(Vec::new());
            };
            let mut packets = Vec::new();
            let raw = field.power.mul(&dec(".6"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if dist(field.pos, arena.position_at(target, now)) <= 144.0 {
                    let target_id = arena.actors[target].id;
                    packets.extend(hit(arena, i, target, raw.clone(), field.generation, now, true)?);
                    packets.extend(arena.buff(i, 362_203, now, Some(target_id), None, Some(1))?);
                }
            }
            if index == 10 {
                state_mut(arena, i)?.fields.retain(|field| field.id != field_id);
                packets.extend(arena.remove_object(field_id, false)?);
            } else {
                let event = GilgameshEvent::Field { id: field_id, index: index + 1 };
                arena.queue_actor(id, now + 300, ActorEvent::Kit(Box::new(event)));
            }
            Ok(packets)
        }
        GilgameshEvent::Weapon { token, index } => {
            let Some(cast) = state(arena, i)?.sweep.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            if arena.skill_sealed(i, 2, now)? {
                return end_sweep(arena, i, now);
            }
            let (x, y) = arena.position_at(i, now);
            let (dx, dy) = cast.direction;
            let offset = arena.rng.uniform(-48.0, 48.0);
            let start = (round_float(x - dy * offset) as f64, round_float(y + dx * offset) as f64);
            let dest = (round_float(start.0 + dx * 840.0) as f64, round_float(start.1 + dy * 840.0) as f64);
            let raw = arena.combat_stat(i, Stat::EnergyAttack, now)?.mul(&dec(".72"), &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.through_walls = true;
            let mut packets = arena.shoot_with(i, 362_501, start, dest, now, raw, opts)?;
            if index < 39 {
                let event = GilgameshEvent::Weapon { token, index: index + 1 };
                arena.queue_actor(id, now + 100, ActorEvent::Kit(Box::new(event)));
            } else {
                packets.extend(end_sweep(arena, i, now)?);
            }
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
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
    if (matches!(slot, 0 | 2) && start == dest) || (slot == 1 && (!arena.map.inside(dest) || dist(start, dest) > 600.0)) {
        return Ok(Vec::new());
    }
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        2 => 25000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let mut packets;
    if slot == 0 {
        let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
    } else if slot == 1 {
        let (ident, packet) = arena.add_object(i, 362_201, dest)?;
        let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
        state_mut(arena, i)?.fields.push(Field {
            id: ident,
            pos: dest,
            power,
            generation,
            end: now + 3000,
        });
        let event = GilgameshEvent::Field { id: ident, index: 1 };
        arena.queue_actor(id, now + 300, ActorEvent::Kit(Box::new(event)));
        packets = vec![skill_packet(362_201, start, dest, 0, id, 0)?, packet];
    } else if slot == 2 {
        let length = dist(start, dest);
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.sweep = Some(Sweep {
                token: state.serial,
                begin: now + 300,
                end: now + 4300,
                generation,
                direction: ((dest.0 - start.0) / length, (dest.1 - start.1) / length),
            });
            state.serial
        };
        arena.queue_actor(id, now + 400, ActorEvent::Kit(Box::new(GilgameshEvent::Weapon { token, index: 0 })));
        packets = vec![skill_packet(362_301, start, dest, 0, id, 1)?];
        for template in SPACE_BUFFS {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
    } else {
        packets = vec![skill_packet(362_401, start, start, 0, id, 0)?];
        packets.extend(arena.buff(i, 362_401, now, None, None, None)?);
        packets.extend(arena.buff(i, 362_403, now, None, None, None)?);
        let amount = arena.actors[i].max_hp.mul(&dec(".2"), &CTX)?;
        packets.extend(arena.add_shield(i, 362_402, amount, now, None, None)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// The direction of the volley of the Space (`actor.sweep['direction']`), for the bot kit.
pub(crate) fn sweep_direction(arena: &Arena, i: usize) -> R<Option<(f64, f64)>> {
    Ok(state(arena, i)?.sweep.as_ref().map(|sweep| sweep.direction))
}
