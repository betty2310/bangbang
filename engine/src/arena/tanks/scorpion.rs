//! The skills of the Scorpion tank (`server/scorpion_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::dict::Dict;
use super::super::{
    dec, round_float, sum_floats, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R,
};
use super::{DamageOpts, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Scorpion.
pub(crate) const TANK: i64 = 10_000_069;

/// `POISON`: the buffs of the ten stacks of the poison.
const POISON: [i64; 10] = [343_111, 343_112, 343_113, 343_114, 343_115, 343_116, 343_117, 343_118, 343_119, 343_120];

/// `DOT`: the part of the power that each tick of the poison deals, by stack.
const DOT: [&str; 10] = [".10", ".13", ".16", ".20", ".24", ".31", ".38", ".48", ".60", ".75"];

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// A mark of `marks`: the poison of this Scorpion on one target.
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub stacks: i64,
    pub template: i64,
    pub version: u32,
    pub end: Ms,
    pub power: Decimal,
    pub source_generation: u32,
    pub target_generation: u32,
}

/// `spray`: the cone of slot 10.
#[derive(Clone, Debug)]
pub(crate) struct Spray {
    pub token: u32,
    pub generation: u32,
    pub power: Decimal,
    pub direction: Point,
}

/// The state of a Scorpion (`ScorpionActions`).
#[derive(Clone, Debug)]
pub(crate) struct Scorpion {
    pub marks: Dict<Id, Mark>,
    pub spray: Option<Spray>,
    pub space_count: i64,
    pub space_next_charge: Ms,
    pub serial: u32,
}
tank_state!(Scorpion, |state, shift| {
    shift(&mut state.space_next_charge);
    for mark in state.marks.values_mut() {
        shift(&mut mark.end);
    }
});

/// The timed events of a Scorpion.
#[derive(Clone, Debug)]
pub(crate) enum ScorpionEvent {
    /// `scorpion_dot`: a tick of the poison of a target.
    Dot { target: Id, token: u32 },
    /// `scorpion_spray`: a wave of the cone of slot 10.
    Spray { token: u32, index: i64 },
}
tank_state!(ScorpionEvent);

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
    on_target_death,
    remove_buff,
    resume_cooldown,
    charge_slots: &[2],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(343_100),
        1 => Some(343_201),
        2 => Some(343_301),
        10 => Some(343_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Scorpion {
        marks: Dict::new(),
        spray: None,
        space_count: 2,
        space_next_charge: 0,
        serial: 0,
    }));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Scorpion> {
    arena.actors[i].state::<Scorpion>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Scorpion> {
    arena.actors[i].state_mut::<Scorpion>()
}

/// The body of `_cooldown(slot)`: the basic attack of slot 1 has another skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 0 && arena.has(i, 343_201, arena.clock()) { 343_211 } else { skill };
    let state = state(arena, i)?;
    let (count, next) = if slot == 2 { (state.space_count as i8, state.space_next_charge) } else { (-1, 0) };
    Ok(protocol::props(skill as u32, slot, count, end as u64, next as u64))
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let mut body = cooldown_body(arena, i, slot)?;
    body.extend_from_slice(&arena.actors[i].id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_cooldown(slot, True)`: packet 1579 has no owner.
fn changed_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    Ok(Out::new(1579, cooldown_body(arena, i, slot)?))
}

/// `_basic_slot()`: packet 1579 only for object 1.
fn basic_slot(arena: &Arena, i: usize) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if arena.actors[i].id == 1 {
        packets.push(changed_packet(arena, i, 0)?);
    }
    packets.push(cooldown_packet(arena, i, 0)?);
    Ok(packets)
}

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(0, True)` first.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 0 {
        packets.push(changed_packet(arena, i, slot)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 343_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 343_102, now, None, None, None)?);
    packets.extend(basic_slot(arena, i)?);
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let existed = arena.active_buffs.contains(&(arena.actors[i].id, template));
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 343_201 && existed {
        packets.extend(basic_slot(arena, i)?);
    }
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.space_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 15000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        while state.space_count < 2 && now >= state.space_next_charge {
            state.space_count += 1;
            state.space_next_charge += recharge;
        }
        if state.space_count == 2 {
            state.space_next_charge = 0;
        }
        packets.push(cooldown_packet(arena, i, 2)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, _now: Ms, _stun: bool) -> R<Vec<Out>> {
    state_mut(arena, i)?.spray = None;
    Ok(Vec::new())
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, _now: Ms) -> R<Vec<Out>> {
    let id = arena.actors[target].id;
    state_mut(arena, i)?.marks.remove(&id);
    Ok(Vec::new())
}

/// `_mark_valid(target, mark, now, final_tick=)`, where `mark` is the mark with this
/// token: false when `marks` has another mark for the target.
fn mark_valid(arena: &Arena, i: usize, target: usize, token: u32, now: Ms, final_tick: bool) -> R<bool> {
    let actor = &arena.actors[target];
    let Some(mark) = state(arena, i)?.marks.get(&actor.id).filter(|mark| mark.token == token) else {
        return Ok(false);
    };
    Ok(actor.alive()
        && actor.generation == mark.target_generation
        && actor.buff_versions.get(&mark.template) == Some(&mark.version)
        && (if final_tick { now <= mark.end } else { now < mark.end })
        && (final_tick || arena.has(target, mark.template, now)))
}

/// `_poison(target, power, generation, now)`: one more stack; a new mark starts its clock.
fn poison(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let old = state(arena, i)?.marks.get(&target_id).cloned();
    let valid = match &old {
        Some(old) => old.source_generation == generation && mark_valid(arena, i, target, old.token, now, false)?,
        None => false,
    };
    let count = match &old {
        Some(old) if valid => (old.stacks + 1).min(10),
        _ => 1,
    };
    let mut packets = Vec::new();
    for template in POISON {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let template = POISON[(count - 1) as usize];
    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    let version = arena.actors[target].buff_versions.get(&template).copied().unwrap_or(0);
    let target_generation = arena.actors[target].generation;
    let token = match &old {
        Some(old) if valid => old.token,
        _ => {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.serial
        }
    };
    state_mut(arena, i)?.marks.insert(
        target_id,
        Mark {
            token,
            stacks: count,
            template,
            version,
            end: now + 5000,
            power: power.clone(),
            source_generation: generation,
            target_generation,
        },
    );
    if !valid {
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(ScorpionEvent::Dot { target: target_id, token })));
    }
    // Refresh duration/power but retain the existing 1 s clock.
    Ok(packets)
}

/// `_consume(target, now)`: the Space takes the mark of the target.
fn consume(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    let mark = state_mut(arena, i)?.marks.remove(&target_id);
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    if let Some(mark) = mark {
        if arena.has(target, mark.template, now) && arena.buff_from(target, mark.template, id) {
            packets.extend(arena.remove_buff(target, mark.template, now)?);
        }
    }
    Ok(packets)
}

/// The `(id, generation)` keys of `flight['hits']`. A new projectile has an empty set.
fn hit_keys(flight: &Flight) -> &[(Id, u32)] {
    match &flight.hits {
        HitSet::Keys(keys) => keys,
        _ => &[],
    }
}

fn add_hit(flight: &mut Flight, key: (Id, u32)) {
    match &mut flight.hits {
        HitSet::Keys(keys) => keys.push(key),
        hits => *hits = HitSet::Keys(vec![key]),
    }
}

fn bullet_end(ident: u32, wall: bool) -> R<Out> {
    if wall {
        return scene(Scene {
            blown_bullets: vec![id_bytes(ident)],
            ..Default::default()
        });
    }
    expired_bullet(ident)
}

/// `_flight` of each projectile of the kit: the empowered basic attack pierces and
/// goes through walls.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let enhanced = flight.template == 343_211;
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        if actor.alive()
            && actor.camp != camp
            && !arena.is_untargetable(target)?
            && !hit_keys(&flight).contains(&(actor.id, actor.generation))
        {
            let radius = if enhanced { 36.0 + 24.0 } else { 36.0 };
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, radius) {
                contacts.push((hit, actor.id));
            }
        }
    }
    let wall = if enhanced { None } else { arena.map.wall_contact(start, end, 0.0, &[], false) };
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    for (contact, ident) in contacts {
        if wall.is_some_and(|wall| contact >= wall) {
            break;
        }
        let target = arena.must_find(ident)?;
        add_hit(&mut flight, (ident, arena.actors[target].generation));
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let opts = DamageOpts::new(target, School::Energy).basic(true);
        packets.extend(arena.damage_with(i, flight.raw.clone(), now, opts)?.0);
        let power = flight.power.clone();
        packets.extend(poison(arena, i, target, &power, flight.source_generation, now)?);
        if !enhanced {
            packets.push(bullet_end(flight.id, true)?);
            return Ok(packets);
        }
    }
    if now >= finish || wall.is_some() {
        packets.push(bullet_end(flight.id, wall.is_some())?);
        return Ok(packets);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(packets)
}

/// `_explode(target, center, stacks, power, now)`: a consumed mark explodes.
fn explode(arena: &mut Arena, i: usize, target: usize, center: Point, stacks: i64, power: &Decimal, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    // User retained V1, not the geometric raw table.
    let factor = Decimal::one().add(&dec(".5").mul(&Decimal::from((stacks - 1).div_euclid(3)), &CTX)?, &CTX)?;
    let raw = power.mul(&factor, &CTX)?;
    let camp = arena.actors[i].camp;
    let count = arena.actors.len();
    for victim in 0..count {
        let actor = &arena.actors[victim];
        if actor.alive() && actor.camp != camp && dist(center, arena.position_at(victim, now)) <= 120.0 {
            let mut opts = DamageOpts::new(victim, School::Energy);
            opts.lifesteal = dec(".25");
            packets.extend(arena.damage_with(i, raw.clone(), now, opts)?.0);
        }
    }
    if stacks == 10 {
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 343_321, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 343_322, now, Some(target_id), None, None)?);
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ScorpionEvent>() else {
        return Err(ArenaError::Failure(format!("not a Scorpion event: {event:?}")));
    };
    match *event {
        ScorpionEvent::Dot { target, token } => dot(arena, i, now, target, token),
        ScorpionEvent::Spray { token, index } => spray(arena, i, now, token, index),
    }
}

/// The mark of `marks` for the target, when it has this token (`marks.get(ident) is mark`).
fn same_mark(arena: &Arena, i: usize, target: Id, token: u32) -> R<Option<Mark>> {
    Ok(state(arena, i)?.marks.get(&target).filter(|mark| mark.token == token).cloned())
}

/// The event `scorpion_dot`.
fn dot(arena: &mut Arena, i: usize, now: Ms, ident: Id, token: u32) -> R<Vec<Out>> {
    let target = arena.must_find(ident)?;
    if !mark_valid(arena, i, target, token, now, true)? {
        if same_mark(arena, i, ident, token)?.is_some() {
            state_mut(arena, i)?.marks.remove(&ident);
        }
        return Ok(Vec::new());
    }
    let Some(mark) = same_mark(arena, i, ident, token)? else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    let steal = if actor.generation == mark.source_generation && actor.alive() { dec(".5") } else { Decimal::zero() };
    let raw = mark.power.mul(&dec(DOT[(mark.stacks - 1) as usize]), &CTX)?;
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.lifesteal = steal;
    opts.periodic = true;
    let packets = arena.damage_with(i, raw, now, opts)?.0;
    if let Some(mark) = same_mark(arena, i, ident, token)? {
        if now < mark.end {
            let id = arena.actors[i].id;
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(ScorpionEvent::Dot { target: ident, token })));
        } else {
            // No natural-expiry explosion.
            state_mut(arena, i)?.marks.remove(&ident);
        }
    }
    Ok(packets)
}

/// The event `scorpion_spray`: one of five waves of the cone.
fn spray(arena: &mut Arena, i: usize, now: Ms, token: u32, index: i64) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.spray.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != token || !actor.alive() || actor.generation != cast.generation {
        return Ok(Vec::new());
    }
    let id = actor.id;
    let center = arena.position_at(i, now);
    let dest = (
        round_float(center.0 + cast.direction.0 * 480.0) as f64,
        round_float(center.1 + cast.direction.1 * 480.0) as f64,
    );
    let mut packets = vec![scene(Scene {
        skills: vec![protocol::skill_event(343_401, center, dest, 0, id, 0)?],
        ..Default::default()
    })?];
    let camp = arena.actors[i].camp;
    let count = arena.actors.len();
    let limit = 15.0f64.to_radians().cos();
    for target in 0..count {
        let actor = &arena.actors[target];
        if !actor.alive() || actor.camp == camp || arena.is_untargetable(target)? {
            continue;
        }
        let pos = arena.position_at(target, now);
        let distance = dist(center, pos);
        let dot = sum_floats(&[(pos.0 - center.0) * cast.direction.0, (pos.1 - center.1) * cast.direction.1]);
        if distance <= 480.0 && (distance == 0.0 || dot >= distance * limit) {
            let raw = cast.power.mul(&dec(".58"), &CTX)?;
            packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Energy))?.0);
            packets.extend(poison(arena, i, target, &cast.power, cast.generation, now)?);
        }
    }
    let current = state(arena, i)?.spray.as_ref().is_some_and(|spray| spray.token == token);
    if index < 4 && current {
        arena.queue_actor(id, now + 300, ActorEvent::Kit(Box::new(ScorpionEvent::Spray { token, index: index + 1 })));
    } else if current {
        state_mut(arena, i)?.spray = None;
    }
    Ok(packets)
}

/// `ScorpionActions.cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if slot == 2 && state(arena, i)?.space_count == 0 {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 10) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 6000,
        2 => 5000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    match slot {
        0 => {
            let template = if arena.has(i, 343_201, now) { 343_211 } else { 343_100 };
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            opts.power = Some(power.clone());
            packets.extend(arena.shoot_with(i, template, start, dest, now, power, opts)?);
        }
        1 => {
            for template in [343_201, 343_202, 343_203] {
                packets.extend(arena.buff(i, template, now, None, None, None)?);
            }
            packets.extend(basic_slot(arena, i)?);
        }
        10 => {
            let length = dist(start, dest);
            let direction = ((dest.0 - start.0) / length, (dest.1 - start.1) / length);
            let generation = arena.actors[i].generation;
            let token = {
                let state = state_mut(arena, i)?;
                state.serial += 1;
                state.spray = Some(Spray {
                    token: state.serial,
                    generation,
                    power,
                    direction,
                });
                state.serial
            };
            packets.extend(spray(arena, i, now, token, 0)?);
        }
        _ => {
            if state(arena, i)?.space_count == 2 {
                let recharge = arena.skill_cooldown(i, 15000, NO_SLOT)?;
                state_mut(arena, i)?.space_next_charge = now + recharge;
            }
            state_mut(arena, i)?.space_count -= 1;
            let camp = arena.actors[i].camp;
            let mut targets = Vec::new();
            for target in 0..arena.actors.len() {
                let actor = &arena.actors[target];
                if actor.alive()
                    && actor.camp != camp
                    && !arena.is_untargetable(target)?
                    && dist(start, arena.position_at(target, now)) <= 600.0
                {
                    targets.push(target);
                }
            }
            let mut explosions = Vec::new();
            // Snapshot/consume every pre-cast mark before any damage or proc.
            for &target in &targets {
                let target_id = arena.actors[target].id;
                if let Some(mark) = state(arena, i)?.marks.get(&target_id).cloned() {
                    if mark_valid(arena, i, target, mark.token, now, false)? {
                        explosions.push((target, arena.position_at(target, now), mark.stacks));
                        packets.extend(consume(arena, i, target, now)?);
                    }
                }
            }
            packets.push(scene(Scene {
                skills: vec![protocol::skill_event(343_301, start, start, id, id, 0)?],
                ..Default::default()
            })?);
            let (ident, packet) = arena.add_object(i, 343_303, start)?;
            packets.push(packet);
            arena.queue_actor(id, now + 300, ActorEvent::ObjectExpire(ident));
            for &target in &targets {
                let mut opts = DamageOpts::new(target, School::Energy);
                opts.lifesteal = dec(".5");
                packets.extend(arena.damage_with(i, power.mul(&dec("2.37"), &CTX)?, now, opts)?.0);
                let target_id = arena.actors[target].id;
                for template in [343_302, 343_304, 343_305] {
                    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
                }
            }
            for (target, center, stacks) in explosions {
                packets.extend(explode(arena, i, target, center, stacks, &power, now)?);
            }
        }
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// `ai03_marks` of `bot_ai03.observation`: the stacks of a valid mark of this
/// Scorpion on the target, when the mark comes from its current life.
pub(crate) fn observed_stacks(arena: &Arena, i: usize, target: usize, now: Ms) -> R<i64> {
    let Some(mark) = state(arena, i)?.marks.get(&arena.actors[target].id).cloned() else {
        return Ok(0);
    };
    if mark.source_generation == arena.actors[i].generation && mark_valid(arena, i, target, mark.token, now, false)? {
        return Ok(mark.stacks);
    }
    Ok(0)
}
