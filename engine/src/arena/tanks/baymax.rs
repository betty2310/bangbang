//! The skills of the Baymax tank (`server/baymax_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{fire_packet, id_bytes, pack_i16, scene, Stat};
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, FlightKind, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::{Action, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Baymax.
pub(crate) const TANK: i64 = 10_000_073;

/// `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// The cast dictionary of slot 2 (`ready`, then `dash`) or of slot 10 (`link`).
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub target: Id,
    pub target_generation: u32,
    pub power: Decimal,
    pub max_hp: Decimal,
    pub dest: Point,
    /// `guard_version`: the version of the buff 347303 on the target (slot 2).
    pub guard_version: Option<u32>,
    /// `version`: the version of the buff 347401 on the target (slot 10).
    pub version: Option<u32>,
    pub previous: Ms,
    pub hits: Vec<(Id, u32)>,
}

/// `form`: the form after the flight of slot 2.
#[derive(Clone, Debug)]
pub(crate) struct Form {
    pub token: u32,
    pub generation: u32,
    pub power: Decimal,
    pub end: Ms,
}

/// The state of a Baymax (`BaymaxActions`). The resource is `Ext::mp`.
#[derive(Clone, Debug)]
pub(crate) struct Baymax {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub passive_ready_at: Ms,
    pub ready: Option<Cast>,
    pub dash: Option<Cast>,
    pub link: Option<Cast>,
    pub form: Option<Form>,
    pub serial: u32,
}
tank_state!(Baymax, |state, shift| {
    shift(&mut state.e_next_charge);
    shift(&mut state.passive_ready_at);
    for cast in [&mut state.ready, &mut state.dash, &mut state.link].into_iter().flatten() {
        shift(&mut cast.previous);
    }
    if let Some(form) = &mut state.form {
        shift(&mut form.end);
    }
});

/// The timed events of a Baymax.
#[derive(Clone, Debug)]
pub(crate) enum BaymaxEvent {
    /// `bay_mp`: the resource grows each second.
    Mp { generation: u32 },
    /// `bay_refund`: the resource that a hit of slot 1 gives back.
    Refund { generation: u32, version: u32 },
    /// `bay_link`: one second of the tether of slot 10. The events of a cast have the
    /// target of the cast dictionary.
    Link { token: u32, target: Id },
    /// `bay_ready`: the prepared flight of slot 2 starts.
    Ready { token: u32, target: Id },
    /// `bay_dash`: one step of the flight of slot 2.
    Dash { token: u32, target: Id },
    /// `bay_form`: one pulse of the form.
    Form { token: u32 },
}
tank_state!(BaymaxEvent);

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
    on_target_death,
    emergency,
    flag,
    resource,
    resume_cooldown,
    resume_actor,
    mp: true,
    refers,
    charge_slots: &[1],
    ..DEFAULT
};

/// `refers` of a turret: the cast dictionary of an event has the target and the hits.
fn refers(arena: &Arena, i: usize, event: &dyn TankState, id: Id) -> bool {
    if super::fields_refer(arena, i, event, id) {
        return true;
    }
    let token = match event.as_any().downcast_ref::<BaymaxEvent>() {
        Some(BaymaxEvent::Ready { token, .. } | BaymaxEvent::Dash { token, .. }) => *token,
        _ => return false,
    };
    let Ok(state) = state(arena, i) else {
        return false;
    };
    [&state.ready, &state.dash]
        .into_iter()
        .flatten()
        .any(|cast| cast.token == token && cast.hits.iter().any(|(ident, _)| *ident == id))
}

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(347_100),
        1 => Some(347_201),
        2 => Some(347_301),
        10 => Some(347_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Baymax {
        e_count: 3,
        e_next_charge: 0,
        passive_ready_at: 0,
        ready: None,
        dash: None,
        link: None,
        form: None,
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Baymax> {
    arena.actors[i].state::<Baymax>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Baymax> {
    arena.actors[i].state_mut::<Baymax>()
}

/// The target of the tether of slot 10 (`actor.link['target']`), for the bot kit.
pub(crate) fn link_target(arena: &Arena, i: usize) -> R<Option<Id>> {
    Ok(state(arena, i)?.link.as_ref().map(|cast| cast.target))
}

/// `actor.form` is set (for the bot kit).
pub(crate) fn has_form(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.form.is_some())
}

/// `actor.ready or actor.dash` (for the bot kit).
pub(crate) fn busy(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.dash.is_some())
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new());
    }
    let most = actor.stat_int("iMp")?;
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

/// The body of `_cooldown(slot, changed)`.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let skill = if slot == 10 && state.link.is_some() { 347_421 } else { skill };
    let (count, next) = if slot == 1 { (state.e_count as i8, state.e_next_charge) } else { (-1, 0) };
    Ok(protocol::props(skill as u32, slot, count, end as u64, next as u64))
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let mut body = cooldown_body(arena, i, slot)?;
    body.extend_from_slice(&arena.actors[i].id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_cooldown(slot, True)`: packet 1579 for the button of the local player.
fn changed_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    Ok(Out::new(1579, cooldown_body(arena, i, slot)?))
}

/// `_link_slot()`.
fn link_slot(arena: &Arena, i: usize) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if arena.actors[i].id == 1 {
        packets.push(changed_packet(arena, i, 10)?);
    }
    packets.push(cooldown_packet(arena, i, 10)?);
    Ok(packets)
}

/// The cooldowns of `resume_packets`: the viewer also gets packet 1579 of slot 10.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 10 {
        packets.push(changed_packet(arena, i, 10)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// The resource after the speed, and the `ready` part of the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![scene(Scene {
                skills: vec![protocol::skill_event(347_301, start, ready.dest, ready.target, actor.id, 1)?],
                ..Default::default()
            })?])
        }
        _ => Ok(Vec::new()),
    }
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    let Ok(state) = state(arena, i) else {
        return false;
    };
    match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    }
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation, mp) = (actor.id, actor.generation, actor.ext.mp);
    {
        let state = state_mut(arena, i)?;
        state.ready = None;
        state.dash = None;
        state.link = None;
        state.form = None;
    }
    arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(BaymaxEvent::Mp { generation })));
    let mut packets = arena.buff(i, 347_101, now, None, None, None)?;
    packets.push(mp_packet(id, mp)?);
    let ready_at = state(arena, i)?.passive_ready_at;
    if ready_at > now {
        packets.extend(arena.buff(i, 347_103, now, None, Some(ready_at - now), None)?);
    }
    packets.extend(link_slot(arena, i)?);
    Ok(packets)
}

/// `actor.hp / actor.max_hp`.
fn ratio(arena: &Arena, j: usize) -> R<Decimal> {
    let actor = &arena.actors[j];
    Ok(actor.hp.div(&actor.max_hp, &CTX)?)
}

/// `_emergency(now)`: the passive skill heals a tank of the camp with few HP.
fn emergency(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || state(arena, i)?.passive_ready_at > now {
        return Ok(Vec::new());
    }
    let camp = arena.actors[i].camp;
    let pos = arena.position_at(i, now);
    let mut best: Option<(Decimal, Id, usize)> = None;
    for j in 0..arena.actors.len() {
        let actor = &arena.actors[j];
        if !actor.alive() || actor.camp != camp || actor.info.map_object {
            continue;
        }
        if actor.hp > actor.max_hp.mul(&dec(".3"), &CTX)? || dist(pos, arena.position_at(j, now)) > 360.0 {
            continue;
        }
        let key = (ratio(arena, j)?, actor.id);
        let better = match &best {
            None => true,
            Some((least, ident, _)) => key.0 < *least || (key.0 == *least && key.1 < *ident),
        };
        if better {
            best = Some((key.0, key.1, j));
        }
    }
    let Some((_, target_id, target)) = best else {
        return Ok(Vec::new());
    };
    state_mut(arena, i)?.passive_ready_at = now + 30000;
    let mut packets = arena.buff(i, 347_103, now, None, None, None)?;
    packets.extend(arena.buff(i, 347_102, now, Some(target_id), None, None)?);
    packets.extend(arena.buff(i, 347_104, now, Some(target_id), None, None)?);
    let amount = arena.combat_stat(i, Stat::Attack, now)?.mul(&dec("4.5"), &CTX)?;
    packets.extend(arena.restore_hp(target, &amount, now)?);
    Ok(packets)
}

/// `_valid_link(now)`.
fn valid_link(arena: &Arena, i: usize, now: Ms) -> R<bool> {
    let Some(cast) = state(arena, i)?.link.as_ref() else {
        return Ok(false);
    };
    let actor = &arena.actors[i];
    if !actor.alive() || actor.ext.mp <= 0 {
        return Ok(false);
    }
    let Some(target) = arena.find(cast.target) else {
        return Ok(false);
    };
    let other = &arena.actors[target];
    Ok(other.alive()
        && other.generation == cast.target_generation
        && arena.has(target, 347_401, now)
        && other.buff_versions.get(&347_401).copied() == cast.version
        && dist(arena.position_at(i, now), arena.position_at(target, now)) <= 360.0)
}

/// `_end_link(now)`.
fn end_link(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.link.take() else {
        return Ok(Vec::new());
    };
    let mut packets = arena.remove_buff(i, 347_402, now)?;
    if let Some(target) = arena.find(cast.target) {
        if arena.actors[target].buff_versions.get(&347_401).copied() == cast.version {
            packets.extend(arena.remove_buff(target, 347_401, now)?);
        }
    }
    packets.extend(link_slot(arena, i)?);
    Ok(packets)
}

/// `_clear_guard(cast, now)`.
fn clear_guard(arena: &mut Arena, cast: &Cast, now: Ms) -> R<Vec<Out>> {
    if let Some(target) = arena.find(cast.target) {
        if arena.actors[target].buff_versions.get(&347_303).copied() == cast.guard_version {
            return arena.remove_buff(target, 347_303, now);
        }
    }
    Ok(Vec::new())
}

fn move_scene(position: Point, speed: i64, kind: u8, owner: Id) -> R<Out> {
    scene(Scene {
        moves: vec![protocol::move_event(position, pack_i16(speed)?, kind, owner)?],
        ..Default::default()
    })
}

/// `interrupt(now)`: the prepared skill or the flight of slot 2 stops; the death also
/// ends the tether and the form.
fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    let (ready, dash) = {
        let state = state_mut(arena, i)?;
        (state.ready.take(), state.dash.take())
    };
    let was_dash = dash.is_some();
    if let Some(cast) = ready.or(dash) {
        if was_dash {
            // Target death or a skill seal can end the flight inside a wall.
            let stop = arena.stop_position(i, now);
            let actor = &mut arena.actors[i];
            actor.position = stop;
            actor.motion = None;
            actor.forced_until = 0;
            packets.push(move_scene(stop, 0, 5, id)?);
        }
        packets.extend(clear_guard(arena, &cast, now)?);
        packets.extend(arena.remove_buff(i, 347_302, now)?);
        let mut writer = Writer::new();
        writer.u32(id).u32(347_301);
        packets.push(Out::new(1583, writer.finish()));
    }
    if !arena.actors[i].alive() {
        packets.extend(end_link(arena, i, now)?);
        state_mut(arena, i)?.form = None;
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    let mut packets = if state(arena, i)?.link.as_ref().is_some_and(|cast| cast.target == target_id) {
        end_link(arena, i, now)?
    } else {
        Vec::new()
    };
    let state = state(arena, i)?;
    let cast = state.ready.as_ref().or(state.dash.as_ref());
    if cast.is_some_and(|cast| cast.target == target_id) {
        packets.extend(arena.interrupt(i, now)?);
    }
    Ok(packets)
}

/// `_speed(now)`: the tank does not move while it prepares the flight.
fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(busy(arena, i)? || arena.base_blocked(i, action, now)?)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let (busy, dash) = {
        let state = state(arena, i)?;
        (state.ready.is_some() || state.dash.is_some(), state.dash.is_some())
    };
    if busy && (arena.skill_sealed(i, 2, now)? || (dash && arena.actors[i].motion.is_none())) {
        packets.extend(arena.interrupt(i, now)?);
    }
    if state(arena, i)?.link.is_some() && !valid_link(arena, i, now)? {
        packets.extend(end_link(arena, i, now)?);
    }
    loop {
        let next = state(arena, i)?.e_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.e_count + 1).min(3);
        let next = if count < 3 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.e_count = count;
        state.e_next_charge = next;
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    packets.extend(emergency(arena, i, now)?);
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_push(target, origin, distance, speed, now)`: a knock back.
fn push(arena: &mut Arena, i: usize, target: usize, origin: Point, distance: f64, speed: i64, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let current = arena.position_at(target, now);
    let start = arena.stop_position(target, now);
    let length = dist(origin, start);
    let dest = if length != 0.0 {
        point_at(origin, start, 1.0 + distance / length)
    } else {
        (start.0 + distance, start.1)
    };
    if start != current {
        arena.actors[target].position = start;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    let target_id = arena.actors[target].id;
    if start != current {
        packets.push(protocol::stop_move(arena.scene_id, target_id, start)?.into());
    }
    let duration = arena.set_motion(target, start, dest, speed, now, 1)?;
    arena.actors[target].forced_until = now + duration;
    let end = arena.actors[target]
        .motion
        .map(|motion| motion.dest)
        .ok_or_else(|| ArenaError::Failure("a push without a motion".into()))?;
    let _ = i;
    packets.push(move_scene(end, speed, 1, target_id)?);
    Ok(packets)
}

/// `_arrive(cast, target, now)`: the flight of slot 2 reaches the ally.
fn arrive(arena: &mut Arena, i: usize, cast: Cast, target: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.dash = None;
    let pos = arena.position_at(i, now);
    let (id, camp, generation) = (arena.actors[i].id, arena.actors[i].camp, arena.actors[i].generation);
    {
        let actor = &mut arena.actors[i];
        actor.position = pos;
        actor.motion = None;
        actor.forced_until = 0;
    }
    let mut packets = clear_guard(arena, &cast, now)?;
    packets.extend(arena.remove_buff(i, 347_302, now)?);
    let shield = cast.max_hp.mul(&dec(".5"), &CTX)?;
    packets.extend(arena.add_shield(i, 347_321, shield.clone(), now, None, None)?);
    packets.extend(arena.add_shield(target, 347_331, shield, now, Some(i), None)?);
    let target_id = arena.actors[target].id;
    packets.extend(arena.buff(i, 347_322, now, Some(target_id), None, None)?);
    let enemies: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for enemy in enemies {
        let Some(enemy) = arena.find(enemy) else { continue };
        let position = arena.actors[i].position;
        let actor = &arena.actors[enemy];
        if actor.alive() && actor.camp != camp && dist(position, arena.position_at(enemy, now)) <= 216.0 {
            packets.extend(push(arena, i, enemy, position, 240.0, 480, now)?);
        }
    }
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.form = Some(Form {
        token,
        generation,
        power: cast.power.clone(),
        end: now + 10000,
    });
    for buff in [347_324, 347_325, 347_326, 347_327] {
        packets.extend(arena.buff(i, buff, now, None, None, None)?);
    }
    arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(BaymaxEvent::Form { token })));
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_flight(flight, now)`: the fist of slot 1 bursts at its end.
fn flight(arena: &mut Arena, i: usize, flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 347_201 {
        return arena.base_flight(i, flight, now);
    }
    let id = arena.actors[i].id;
    if now < flight.finish {
        let finish = flight.finish;
        arena.queue_actor(id, finish, ActorEvent::Flight(flight));
        return Ok(Vec::new());
    }
    let pos = flight.end;
    let (ident, packet) = arena.add_object(i, 347_201, pos)?;
    arena.queue_actor(id, now + 100, ActorEvent::ObjectExpire(ident));
    let mut packets = vec![
        scene(Scene {
            blown_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?,
        packet,
    ];
    let camp = arena.actors[i].camp;
    let mut hit = false;
    let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for target in targets {
        let Some(target) = arena.find(target) else { continue };
        let actor = &arena.actors[target];
        if !(actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 120.0) {
            continue;
        }
        hit = true;
        let target_id = actor.id;
        packets.extend(arena.damage(i, &flight.raw, now, target, School::Physical, false, None)?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        packets.extend(push(arena, i, target, pos, 120.0, 360, now)?);
        packets.extend(arena.buff(i, 347_213, now, Some(target_id), None, None)?);
    }
    let actor = &arena.actors[i];
    if hit && actor.alive() && actor.generation == flight.source_generation {
        let generation = actor.generation;
        let previous = actor.buff_versions.get(&347_214).copied();
        packets.extend(arena.buff(i, 347_214, now, None, None, None)?);
        let version = arena.actors[i].buff_versions.get(&347_214).copied();
        if version != previous && arena.has(i, 347_214, now) && arena.buff_from(i, 347_214, id) {
            let version = version.ok_or_else(|| ArenaError::Failure("buff 347214 has no version".into()))?;
            for step in 1..=5 {
                let event = BaymaxEvent::Refund { generation, version };
                arena.queue_actor(id, now + 200 * step, ActorEvent::Kit(Box::new(event)));
            }
        }
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<BaymaxEvent>() else {
        return Err(ArenaError::Failure(format!("not a Baymax event: {event:?}")));
    };
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    match event.clone() {
        BaymaxEvent::Mp { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(BaymaxEvent::Mp { generation })));
            resource(arena, i, 5)
        }
        BaymaxEvent::Refund { generation, version } => {
            let actor = &arena.actors[i];
            if actor.alive() && actor.generation == generation && actor.buff_versions.get(&347_214) == Some(&version) {
                return resource(arena, i, 5);
            }
            Ok(Vec::new())
        }
        BaymaxEvent::Link { token, .. } => {
            let Some(cast) = state(arena, i)?.link.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !valid_link(arena, i, now)? || arena.actors[i].ext.mp < 10 {
                return end_link(arena, i, now);
            }
            let target = arena.must_find(cast.target)?;
            let mut packets = resource(arena, i, -10)?;
            packets.extend(arena.restore_hp(i, &cast.power, now)?);
            packets.extend(arena.restore_hp(target, &cast.power, now)?);
            if arena.actors[i].ext.mp == 0 {
                packets.extend(end_link(arena, i, now)?);
                return Ok(packets);
            }
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(BaymaxEvent::Link { token, target: cast.target })));
            Ok(packets)
        }
        BaymaxEvent::Ready { token, .. } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            let target = arena.find(cast.target);
            let valid = target.is_some_and(|t| {
                arena.actors[t].alive() && arena.actors[t].generation == cast.target_generation
            });
            if !arena.actors[i].alive()
                || !valid
                || arena.skill_sealed(i, 2, now)?
                || arena.base_blocked(i, Action::Attack, now)?
            {
                return arena.interrupt(i, now);
            }
            let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
            let (start, dest) = (arena.position_at(i, now), arena.position_at(target, now));
            {
                let state = state_mut(arena, i)?;
                state.ready = None;
                state.dash = Some(cast.clone());
            }
            let duration = arena.set_motion(i, start, dest, 720, now, 3)?;
            arena.actors[i].forced_until = now + duration;
            if let Some(dash) = &mut state_mut(arena, i)?.dash {
                dash.previous = now;
            }
            let forced = arena.actors[i].forced_until;
            arena.queue_actor(id, (now + 20).min(forced), ActorEvent::Kit(Box::new(BaymaxEvent::Dash { token, target: cast.target })));
            let mut packets = arena.buff(i, 347_302, now, None, None, None)?;
            let end = arena.actors[i]
                .motion
                .map(|motion| motion.dest)
                .ok_or_else(|| ArenaError::Failure("a flight without a motion".into()))?;
            packets.push(scene(Scene {
                skills: vec![protocol::skill_event(347_301, start, dest, cast.target, id, 0)?],
                moves: vec![protocol::move_event(end, 720, 3, id)?],
                ..Default::default()
            })?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        BaymaxEvent::Dash { token, .. } => {
            let Some(cast) = state(arena, i)?.dash.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if arena.actors[i].motion.is_none() {
                return arena.interrupt(i, now);
            }
            let target = arena.find(cast.target);
            let valid = target.is_some_and(|t| {
                arena.actors[t].alive() && arena.actors[t].generation == cast.target_generation
            });
            if !arena.actors[i].alive()
                || !valid
                || arena.skill_sealed(i, 2, now)?
                || arena.base_blocked(i, Action::Attack, now)?
            {
                return arena.interrupt(i, now);
            }
            let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
            let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
            let mut packets = Vec::new();
            let raw = cast.power.mul(&dec("2.66"), &CTX)?;
            let enemies: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for enemy in enemies {
                let Some(enemy) = arena.find(enemy) else { continue };
                let actor = &arena.actors[enemy];
                let key = (actor.id, actor.generation);
                if !actor.alive() || actor.camp == camp {
                    continue;
                }
                let hits = state(arena, i)?.dash.as_ref().map_or(&cast.hits, |dash| &dash.hits);
                if hits.contains(&key) {
                    continue;
                }
                if arena.actor_contact(start, end, enemy, cast.previous, now, 36.0).is_none() {
                    continue;
                }
                // The cast dictionary keeps its hits after the flight ends.
                if let Some(dash) = &mut state_mut(arena, i)?.dash {
                    dash.hits.push(key);
                }
                packets.extend(arena.damage(i, &raw, now, enemy, School::Physical, false, None)?.0);
                packets.extend(arena.buff(i, 347_312, now, Some(key.0), None, None)?);
                let still = state(arena, i)?.dash.as_ref().is_some_and(|dash| dash.token == token);
                if !still || !arena.actors[i].alive() {
                    return Ok(packets);
                }
                if arena.actors[i].motion.is_none() {
                    packets.extend(arena.interrupt(i, now)?);
                    return Ok(packets);
                }
            }
            let dest = arena.position_at(target, now);
            if dist(end, dest) <= 1.0 {
                let cast = state(arena, i)?
                    .dash
                    .clone()
                    .ok_or_else(|| ArenaError::Failure("no flight".into()))?;
                packets.extend(arrive(arena, i, cast, target, now)?);
                return Ok(packets);
            }
            if arena.actors[i].motion.is_some_and(|motion| motion.dest != dest) {
                let duration = arena.set_motion(i, end, dest, 720, now, 3)?;
                arena.actors[i].forced_until = now + duration;
                let to = arena.actors[i]
                    .motion
                    .map(|motion| motion.dest)
                    .ok_or_else(|| ArenaError::Failure("a flight without a motion".into()))?;
                packets.push(move_scene(to, 720, 3, id)?);
            }
            if let Some(dash) = &mut state_mut(arena, i)?.dash {
                dash.previous = now;
            }
            let forced = arena.actors[i].forced_until;
            let due = (now + 20).min((now + 1).max(forced));
            arena.queue_actor(id, due, ActorEvent::Kit(Box::new(BaymaxEvent::Dash { token, target: cast.target })));
            Ok(packets)
        }
        BaymaxEvent::Form { token } => {
            let Some(form) = state(arena, i)?.form.clone().filter(|form| form.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != form.generation {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(347_321, pos, pos, id, id, 0)?],
                ..Default::default()
            })?];
            let raw = form.power.mul(&dec(".5"), &CTX)?;
            let targets: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for target in targets {
                let Some(target) = arena.find(target) else { continue };
                let actor = &arena.actors[target];
                if !(actor.alive() && actor.camp != camp && dist(pos, arena.position_at(target, now)) <= 144.0) {
                    continue;
                }
                packets.extend(arena.damage(i, &raw, now, target, School::Physical, false, None)?.0);
                if arena.pk.finished {
                    break;
                }
                packets.extend(push(arena, i, target, pos, 72.0, 480, now)?);
            }
            if now < form.end {
                arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(BaymaxEvent::Form { token })));
            } else {
                state_mut(arena, i)?.form = None;
            }
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot == 10
        && state(arena, i)?.link.is_some()
        && arena.actors[i].alive()
        && arena.actors[i].cooldown(10).is_some_and(|end| end <= now)
    {
        return end_link(arena, i, now);
    }
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    let (id, camp, generation) = (arena.actors[i].id, arena.actors[i].camp, arena.actors[i].generation);
    let mut target = None;
    if slot == 2 || slot == 10 {
        let Some(position) = arena.find(target_id) else {
            return Ok(Vec::new());
        };
        let actor = &arena.actors[position];
        let range = if slot == 2 { 1200.0 } else { 336.0 };
        if !actor.alive()
            || actor.camp != camp
            || position == i
            || (slot == 2 && actor.id >> 26 != 0)
            || dist(start, arena.position_at(position, now)) > range
        {
            return Ok(Vec::new());
        }
        target = Some(position);
    } else if !arena.map.inside(dest) || (slot == 0 && start == dest) {
        return Ok(Vec::new());
    }
    if (slot == 1 && (state(arena, i)?.e_count == 0 || dist(start, dest) > 600.0)) || (slot == 10 && arena.actors[i].ext.mp < 20) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => arena.skill_cooldown(i, 1250, 1)?,
        2 => arena.skill_cooldown(i, 25000, 2)?,
        _ => 1000,
    };
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 1 {
        state_mut(arena, i)?.e_count -= 1;
        if state(arena, i)?.e_next_charge == 0 {
            let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
            state_mut(arena, i)?.e_next_charge = next;
        }
        let ident = arena.new_id(2);
        let boosted = arena.has(i, 10_400_233, now);
        let duration = if boosted { round_float(500.0 / 1.15) } else { 500 };
        let speed = (if boosted {
            round_float(dist(start, dest) * 2.0 * 1.15)
        } else {
            round_float(dist(start, dest) * 2.0)
        })
        .max(1);
        let raw = power.mul(&Decimal::from(2), &CTX)?;
        let mut flight = Flight::new(FlightKind::Bullet, ident, start, dest, now, duration, raw, generation);
        flight.template = 347_201;
        flight.speed = speed;
        let finish = flight.finish;
        arena.queue_flight(i, finish, flight, now);
        return Ok(vec![
            fire_packet(ident, id, start, dest, speed, 347_201)?,
            cooldown_packet(arena, i, 1)?,
        ]);
    }
    let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
    let token = next_token(arena, i)?;
    let target_id = arena.actors[target].id;
    let mut cast = Cast {
        token,
        target: target_id,
        target_generation: arena.actors[target].generation,
        power,
        max_hp: arena.actors[i].max_hp.clone(),
        dest: arena.position_at(target, now),
        guard_version: None,
        version: None,
        previous: 0,
        hits: Vec::new(),
    };
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 2 {
        arena.actors[i].position = start;
        arena.actors[i].motion = None;
        state_mut(arena, i)?.ready = Some(cast.clone());
        packets.extend(arena.buff(i, 347_303, now, Some(target_id), None, None)?);
        let guard = arena.actors[target].buff_versions.get(&347_303).copied();
        if let Some(ready) = &mut state_mut(arena, i)?.ready {
            ready.guard_version = guard;
        }
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(BaymaxEvent::Ready { token, target: target_id })));
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(347_301, start, cast.dest, target_id, id, 1)?],
            ..Default::default()
        })?);
        packets.extend(arena.sync_speed(i, now)?);
        return Ok(packets);
    }
    packets.extend(resource(arena, i, -20)?);
    packets.extend(arena.buff(i, 347_401, now, Some(target_id), None, None)?);
    packets.extend(arena.buff(i, 347_402, now, None, None, None)?);
    let version = arena.actors[target]
        .buff_versions
        .get(&347_401)
        .copied()
        .ok_or_else(|| ArenaError::Failure("buff 347401 has no version".into()))?;
    cast.version = Some(version);
    state_mut(arena, i)?.link = Some(cast);
    arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(BaymaxEvent::Link { token, target: target_id })));
    packets.extend(link_slot(arena, i)?);
    Ok(packets)
}
