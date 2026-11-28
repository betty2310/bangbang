//! The skills of the Legolas tank (`server/legolas_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, id_bytes, pack_i16, scene, Stat};
use super::super::dict::Dict;
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Legolas.
pub(crate) const TANK: i64 = 10_000_041;

/// `MARKS`: the three stages of the mark of the basic attack.
const MARKS: [i64; 3] = [315_101, 315_102, 315_103];

/// `ready`: the rain of slot 10 that the tank prepares.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The kind of a field (`field['kind']` and the kind of its event).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FieldKind {
    MarkBlast,
    RootStart,
    RainStart,
    RootTick,
    RainTick,
}

/// A field of `fields`: a scene object with a timed effect.
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub end: Ms,
    pub kind: FieldKind,
    pub generation: u32,
}

/// The state of a Legolas (`LegolasActions`).
#[derive(Clone, Debug)]
pub(crate) struct Legolas {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Ready>,
    pub fields: Dict<u32, Field>,
    pub serial: u32,
}
tank_state!(Legolas, |state, shift| {
    shift(&mut state.e_next_charge);
    for field in state.fields.values_mut() {
        shift(&mut field.end);
    }
});

/// The timed events of a Legolas.
#[derive(Clone, Debug)]
pub(crate) enum LegolasEvent {
    /// `rain_cast`: the prepared rain of slot 10 starts.
    RainCast { token: u32 },
    /// An event of the field with this object ID.
    Field { kind: FieldKind, ident: u32 },
}
tank_state!(LegolasEvent);

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    flight,
    on_bullet_hit,
    interrupt,
    update,
    blocked,
    flag,
    resume_actor,
    charge_slots: &[1],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(315_100),
        1 => Some(315_201),
        2 => Some(315_301),
        10 => Some(315_401),
        _ => None,
    }
}

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Legolas {
        e_count: 3,
        e_next_charge: 0,
        ready: None,
        fields: Dict::new(),
        serial: 0,
    }));
    Ok(())
}

pub(crate) fn state(arena: &Arena, i: usize) -> R<&Legolas> {
    arena.actors[i].state::<Legolas>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Legolas> {
    arena.actors[i].state_mut::<Legolas>()
}

/// `_cooldown(slot)`: slot 1 has charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = if slot == 1 { (state.e_count as i8, state.e_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.e_next_charge;
    if next != 0 && now >= next {
        let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        while state.e_count < 3 && now >= state.e_next_charge {
            state.e_count += 1;
            state.e_next_charge += recharge;
        }
        if state.e_count == 3 {
            state.e_next_charge = 0;
        }
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    Ok(packets)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(arena.base_blocked(i, action, now)? || state(arena, i)?.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, _now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.ready.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let mut writer = Writer::new();
    writer.u32(arena.actors[i].id).u32(315_401);
    Ok(vec![Out::new(1583, writer.finish())])
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let Some(ready) = (if stage == Resume::Presentation { state(arena, i)?.ready.as_ref() } else { None }) else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![scene(Scene {
        skills: vec![protocol::skill_event(315_401, start, ready.dest, 0, arena.actors[i].id, 1)?],
        ..Default::default()
    })?])
}

/// `_stage(target, now)`: the stage of the mark of this Legolas on the target.
pub(crate) fn stage(arena: &Arena, i: usize, target: usize, now: Ms) -> i64 {
    let id = arena.actors[i].id;
    let mut best = 0;
    for (index, template) in MARKS.iter().enumerate() {
        if arena.has(target, *template, now) && arena.buff_from(target, *template, id) {
            best = best.max(index as i64 + 1);
        }
    }
    best
}

/// Removes each mark of the target (`for template in MARKS: ...remove_buff`).
fn clear_marks(arena: &mut Arena, target: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in MARKS {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    Ok(packets)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.template != 315_100
        || flight.source_generation != arena.actors[i].generation
        || !arena.actors[i].alive()
        || !arena.actors[target].alive()
    {
        return Ok(Vec::new());
    }
    let next = (stage(arena, i, target, now) + 1).min(3);
    let mut packets = clear_marks(arena, target, now)?;
    let target_id = arena.actors[target].id;
    packets.extend(arena.buff(i, MARKS[(next - 1) as usize], now, Some(target_id), None, None)?);
    packets.extend(arena.buff(i, 315_121, now, None, None, None)?);
    Ok(packets)
}

/// `_field(template, pos, power, now, duration, kind, generation)`.
#[allow(clippy::too_many_arguments)]
fn add_field(
    arena: &mut Arena,
    i: usize,
    template: i64,
    pos: Point,
    power: Decimal,
    now: Ms,
    duration: Ms,
    kind: FieldKind,
    generation: u32,
) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, template, pos)?;
    let field = Field {
        id: ident,
        pos,
        power,
        end: now + duration,
        kind,
        generation,
    };
    state_mut(arena, i)?.fields.insert(ident, field);
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + duration, ActorEvent::Kit(Box::new(LegolasEvent::Field { kind, ident })));
    Ok(vec![packet])
}

/// `_detonate(target, power, generation, now)`: the marks of the target explode.
fn detonate(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    let stage = stage(arena, i, target, now);
    if stage == 0 || !arena.actors[target].alive() {
        return Ok(Vec::new());
    }
    let mut packets = clear_marks(arena, target, now)?;
    let target_id = arena.actors[target].id;
    packets.extend(arena.buff(i, 315_112, now, Some(target_id), None, None)?);
    if stage == 3 {
        let pos = arena.position_at(target, now);
        packets.extend(add_field(arena, i, 315_104, pos, power.clone(), now, 400, FieldKind::MarkBlast, generation)?);
        return Ok(packets);
    }
    let actor = &arena.actors[i];
    let vamp = if actor.alive() && actor.generation == generation { dec(".5") } else { Decimal::zero() };
    let ratio = if stage == 1 { dec(".5") } else { Decimal::one() };
    let mut opts = DamageOpts::new(target, School::Physical);
    opts.lifesteal = vamp;
    packets.extend(arena.damage_with(i, power.mul(&ratio, &CTX)?, now, opts)?.0);
    Ok(packets)
}

/// `_push(target, start, now)`: the second hit of slot 1 pushes the target away.
fn push(arena: &mut Arena, target: usize, start: Point, now: Ms) -> R<Vec<Out>> {
    if arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let current = arena.position_at(target, now);
    let distance = dist(start, current);
    if distance == 0.0 {
        return Ok(Vec::new());
    }
    let origin = arena.stop_position(target, now);
    let safe_distance = dist(start, origin);
    let dest = if safe_distance != 0.0 {
        point_at(start, origin, 1.0 + 72.0 / safe_distance)
    } else {
        point_at(start, current, 72.0 / distance)
    };
    let mut dest = arena.map.clamp_tank_position(dest);
    if let Some(wall) = arena.map.wall_contact(origin, dest, TANK_CONTACT_RADIUS, &[], false) {
        let fraction = wall - 0.001;
        dest = point_at(origin, dest, if fraction > 0.0 { fraction } else { 0.0 });
    }
    let dest = round_point(dest);
    if origin != current {
        arena.actors[target].position = origin;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    let target_id = arena.actors[target].id;
    if origin != current {
        packets.push(protocol::stop_move(arena.scene_id, target_id, origin)?.into());
    }
    let duration = arena.set_motion(target, origin, dest, 720, now, 3)?;
    arena.actors[target].forced_until = now + duration;
    let dest = arena.actors[target].motion.map_or(dest, |motion| motion.dest);
    packets.push(scene(Scene {
        moves: vec![protocol::move_event(dest, pack_i16(720)?, 3, target_id)?],
        ..Default::default()
    })?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<LegolasEvent>() else {
        return Err(ArenaError::Failure(format!("not a Legolas event: {event:?}")));
    };
    match *event {
        LegolasEvent::RainCast { token } => rain_cast(arena, i, now, token),
        LegolasEvent::Field { kind, ident } => field_event(arena, i, now, kind, ident),
    }
}

/// The event `rain_cast`: the marks in the area explode, then the rain starts.
fn rain_cast(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone() else {
        return Ok(Vec::new());
    };
    let actor = &arena.actors[i];
    if cast.token != token || !actor.alive() || actor.generation != cast.generation {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    // A new actor of a mark explosion is not a target of this explosion.
    let count = arena.actors.len();
    for target in 0..count {
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && dist(cast.dest, arena.position_at(target, now)) <= 144.0
        {
            packets.extend(detonate(arena, i, target, &cast.power, cast.generation, now)?);
        }
    }
    packets.extend(add_field(arena, i, 315_402, cast.dest, cast.power, now, 500, FieldKind::RainStart, cast.generation)?);
    Ok(packets)
}

/// The events of a field: `mark_blast`, `root_start`, `rain_start`, `root_tick`, `rain_tick`.
fn field_event(arena: &mut Arena, i: usize, now: Ms, kind: FieldKind, ident: u32) -> R<Vec<Out>> {
    let Some(mut field) = state(arena, i)?.fields.get(&ident).cloned() else {
        return Ok(Vec::new());
    };
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    if matches!(kind, FieldKind::RootStart | FieldKind::RainStart) {
        state_mut(arena, i)?.fields.remove(&field.id);
        packets.extend(arena.remove_object(field.id, true)?);
        let root = kind == FieldKind::RootStart;
        let (ident, packet) = arena.add_object(i, if root { 315_304 } else { 315_403 }, field.pos)?;
        field.id = ident;
        field.end = now + if root { 2000 } else { 3000 };
        field.kind = if root { FieldKind::RootTick } else { FieldKind::RainTick };
        let next = field.kind;
        state_mut(arena, i)?.fields.insert(ident, field);
        let due = if root { now } else { now + 750 };
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(LegolasEvent::Field { kind: next, ident })));
        packets.push(packet);
        return Ok(packets);
    }
    let camp = arena.actors[i].camp;
    let count = arena.actors.len();
    for target in 0..count {
        if !arena.actors[target].alive()
            || arena.actors[target].camp == camp
            || dist(field.pos, arena.position_at(target, now)) > 144.0
        {
            continue;
        }
        let target_id = arena.actors[target].id;
        if kind == FieldKind::RootTick {
            if now < field.end {
                let duration = (field.end - now).min(750);
                packets.extend(arena.buff(i, 315_305, now, Some(target_id), Some(duration), None)?);
            }
        } else {
            let blast = kind == FieldKind::MarkBlast;
            let actor = &arena.actors[i];
            let vamp = if blast && actor.alive() && actor.generation == field.generation {
                dec(".5")
            } else {
                Decimal::zero()
            };
            let ratio = if blast { Decimal::from(2) } else { dec(".75") };
            let mut opts = DamageOpts::new(target, School::Physical);
            opts.lifesteal = vamp;
            opts.periodic = kind == FieldKind::RainTick;
            packets.extend(arena.damage_with(i, field.power.mul(&ratio, &CTX)?, now, opts)?.0);
            if kind == FieldKind::RainTick {
                packets.extend(arena.buff(i, 315_405, now, Some(target_id), None, None)?);
                packets.extend(detonate(arena, i, target, &field.power, field.generation, now)?);
            }
        }
    }
    if kind == FieldKind::MarkBlast || now >= field.end {
        state_mut(arena, i)?.fields.remove(&field.id);
        packets.extend(arena.remove_object(field.id, true)?);
    } else {
        let due = (now + 750).min(field.end);
        arena.queue_actor(id, due, ActorEvent::Kit(Box::new(LegolasEvent::Field { kind, ident: field.id })));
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

fn blown(ident: u32) -> R<Out> {
    scene(Scene {
        blown_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// `_flight` of the basic attack and of the arrows of slots 1 and 2: they fly through
/// the walls.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if !matches!(flight.template, 315_100 | 315_201 | 315_301) {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let radius = if flight.basic { 36.0 } else { 36.0 + 48.0 };
    let mut contacts: Vec<(f64, Id)> = Vec::new();
    for target in 0..arena.actors.len() {
        let actor = &arena.actors[target];
        let key = (actor.id, actor.generation);
        if actor.alive() && actor.camp != camp && !hit_keys(&flight).contains(&key) {
            if let Some(hit) = arena.actor_contact(start, end, target, previous, now, radius) {
                contacts.push((hit, actor.id));
            }
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut packets = Vec::new();
    for (_, ident) in contacts {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        add_hit(&mut flight, (arena.actors[target].id, arena.actors[target].generation));
        let pos = arena.position_at(target, now);
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Physical, flight.basic, None)?.0);
        if flight.basic {
            packets.extend(on_bullet_hit(arena, i, &flight, target, now)?);
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
        // Damage can end the match, which stops all actors.
        if arena.pk.finished {
            break;
        }
        packets.extend(detonate(arena, i, target, &flight.power, flight.source_generation, now)?);
        if arena.pk.finished {
            break;
        }
        if flight.template == 315_301 {
            let field = add_field(
                arena,
                i,
                315_303,
                pos,
                flight.power.clone(),
                now,
                200,
                FieldKind::RootStart,
                flight.source_generation,
            )?;
            packets.extend(field);
            packets.push(blown(flight.id)?);
            return Ok(packets);
        }
        if arena.actors[target].alive() {
            let id = arena.actors[i].id;
            if arena.has(target, 315_203, now) && arena.buff_from(target, 315_203, id) {
                packets.extend(arena.remove_buff(target, 315_203, now)?);
                packets.extend(push(arena, target, flight.start, now)?);
            } else {
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 315_203, now, Some(target_id), None, None)?);
            }
        }
    }
    if now >= finish {
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(packets)
}

/// `prepare_displacement(actor, now, interrupt=False, cancel_motion=True)`.
fn cancel_motion(arena: &mut Arena, i: usize, now: Ms) -> R<(Point, Vec<Out>)> {
    let mut packets = Vec::new();
    let actor = &arena.actors[i];
    let (motion, forced_until) = (actor.motion, actor.forced_until);
    if let Some(motion) = motion {
        let mut position = arena.position_at(i, now);
        if (actor.motion_kind != 0 || forced_until > now) && motion.end > now {
            position = arena.stop_position(i, now);
        }
        let id = actor.id;
        arena.actors[i].position = position;
        arena.actors[i].motion = None;
        packets.push(protocol::stop_move(arena.scene_id, id, position)?.into());
        if forced_until > now && forced_until == motion.end {
            arena.actors[i].forced_until = now;
        }
    }
    Ok((arena.position_at(i, now), packets))
}

/// `LegolasActions.cast(slot, start, dest, target_id, now)`.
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
    let e_count = state(arena, i)?.e_count;
    if !arena.map.inside(dest) || (slot != 10 && dest == start) || (slot == 1 && e_count == 0) {
        return Ok(Vec::new());
    }
    if slot == 10 && dist(start, dest) > 600.0 {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 1000,
        2 => 25000,
        _ => 10000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets;
    if slot == 10 {
        let generation = arena.actors[i].generation;
        let token = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            state.ready = Some(Ready {
                token: state.serial,
                dest,
                power,
                generation,
            });
            state.serial
        };
        let (body, stopped) = cancel_motion(arena, i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + 200, ActorEvent::Kit(Box::new(LegolasEvent::RainCast { token })));
        packets = vec![scene(Scene {
            skills: vec![protocol::skill_event(315_401, start, dest, 0, id, 1)?],
            ..Default::default()
        })?];
        packets.extend(arena.buff(i, 315_411, now, None, None, None)?);
        packets.extend(stopped);
    } else {
        if slot == 1 {
            let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
            let state = state_mut(arena, i)?;
            state.e_count -= 1;
            if state.e_next_charge == 0 {
                state.e_next_charge = now + recharge;
            }
        }
        let ratio = match slot {
            0 => dec("1.5"),
            1 => dec("2.01"),
            _ => dec("4.37"),
        };
        let raw = power.mul(&ratio, &CTX)?;
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = slot == 0;
        opts.speed_multiplier = if slot == 0 { 1.5 } else { 1.0 };
        opts.power = Some(power);
        opts.through_walls = true;
        packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}
