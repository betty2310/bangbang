//! The skills of the Luffy tank (`server/luffy_actions.py`). Luffy has no slot 10.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, Id, Motion, Ms, Out, CTX, R};
use super::common::{accept_water_reclip, aimed, enemies, in_cone, in_strip};
use super::{fields_refer, Action, DamageOpts, Flag, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Luffy.
pub(crate) const TANK: i64 = 10_000_046;

/// The channel of the punches (slot 2).
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
    pub end: Ms,
}

/// A pair of `(id, generation)` keys, in sorted order.
type Pair = ((Id, u32), (Id, u32));

/// The state of a Luffy (`LuffyActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Luffy {
    pub channel: Option<Channel>,
    pub passive_ready_at: Ms,
    pub serial: u32,
    /// The `pairs` set of each E: the pushes of one cast share it. Python keeps the set
    /// while an event of the cast refers to it; the engine keeps it by cast serial.
    pub pairs: Vec<(u32, Vec<Pair>)>,
}
tank_state!(Luffy, |state, shift| {
    shift(&mut state.passive_ready_at);
    if let Some(channel) = &mut state.channel {
        shift(&mut channel.end);
    }
});

/// The timed events of a Luffy.
#[derive(Clone, Debug)]
pub(crate) enum LuffyEvent {
    /// `luffy_punch`: one punch of the channel.
    Punch { token: u32, index: u8 },
    /// `luffy_push`: one step of a push of the E.
    Push(Push),
}

/// The dictionary of one push.
#[derive(Clone, Debug)]
pub(crate) struct Push {
    pub target: Id,
    pub target_generation: u32,
    pub generation: u32,
    pub start: Point,
    pub end: Ms,
    pub previous: Ms,
    pub motion: Option<Motion>,
    /// The cast serial of the shared `pairs` set.
    pub pairs: u32,
    pub wall: bool,
    /// `water_motion_origin['motion']`: the motion before a water wall cut it.
    pub water_origin: Option<Motion>,
}
tank_state!(LuffyEvent, |event, shift| {
    if let LuffyEvent::Push(push) = event {
        shift(&mut push.end);
        shift(&mut push.previous);
        for motion in [&mut push.motion, &mut push.water_origin].into_iter().flatten() {
            shift(&mut motion.begin);
            shift(&mut motion.end);
        }
    }
});

pub(crate) static RULES: TankRules = TankRules {
    tank_id: TANK,
    init,
    cast,
    cooldown_packet,
    event,
    interrupt,
    update,
    on_spawn,
    blocked,
    speed,
    commit_hp,
    flag,
    refers,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(320_100),
        1 => Some(320_301),
        2 => Some(320_201),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.cooldowns.retain(|(slot, _)| *slot != 10);
    actor.kit = super::super::Kit::Tank(Box::new(Luffy::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Luffy> {
    arena.actors[i].state::<Luffy>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Luffy> {
    arena.actors[i].state_mut::<Luffy>()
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
    arena.buff(i, 320_102, now, None, None, None)
}

/// `commit_hp(hp, now, critical=)`: the passive keeps 1 HP once each 30 s.
fn commit_hp(arena: &mut Arena, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    let trigger = actor.hp > Decimal::zero()
        && *hp < actor.hp
        && *hp < actor.max_hp.mul(&dec(".4"), &CTX)?
        && now >= state(arena, i)?.passive_ready_at;
    if trigger {
        state_mut(arena, i)?.passive_ready_at = now + 30000;
        let one = Decimal::one();
        let kept = Decimal::py_max(&one, hp).clone();
        let mut packets = arena.base_commit_hp(i, &kept, now, critical)?;
        packets.extend(arena.buff(i, 320_101, now, None, None, None)?);
        return Ok(packets);
    }
    arena.base_commit_hp(i, hp, now, critical)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.channel.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(state(arena, i)?.channel.is_some() || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Channel && state(arena, i).is_ok_and(|state| state.channel.is_some())
}

/// `refers(args)` of a summon: the shared `pairs` set of a push is part of its data.
fn refers(arena: &Arena, i: usize, event: &dyn TankState, id: Id) -> bool {
    if fields_refer(arena, i, event, id) {
        return true;
    }
    let Some(LuffyEvent::Push(push)) = event.as_any().downcast_ref::<LuffyEvent>() else {
        return false;
    };
    state(arena, i).is_ok_and(|state| {
        state.pairs.iter().any(|(serial, pairs)| {
            *serial == push.pairs && pairs.iter().any(|(a, b)| a.0 == id || b.0 == id)
        })
    })
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if state(arena, i)?.channel.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.channel = None;
    let mut writer = Writer::new();
    writer.u32(arena.actors[i].id).u32(320_201);
    let mut packets = vec![Out::new(1583, writer.finish())];
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.channel.is_some() && arena.skill_sealed(i, 2, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn move_packet(position: Point, speed: i16, kind: u8, owner: Id) -> R<Out> {
    scene(Scene {
        moves: vec![protocol::move_event(position, speed, kind, owner)?],
        ..Default::default()
    })
}

/// `_push(target, dest, now, pairs)`: the E pushes a target 240 px.
fn push(arena: &mut Arena, i: usize, target: usize, direction: Point, now: Ms, pairs: u32) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let current = arena.position_at(target, now);
    // Keep the old dash origin until its interrupted body has a legal stop.
    let start = arena.stop_position(target, now);
    let mut finish = aimed(start, (start.0 + direction.0, start.1 + direction.1), 240.0, true);
    let wall = arena.map.wall_contact(start, finish, 36.0, &[], false);
    if let Some(wall) = wall {
        let fraction = wall - 0.00001;
        finish = point_at(start, finish, if fraction > 0.0 { fraction } else { 0.0 });
    }
    let requested = finish;
    let target_id = arena.actors[target].id;
    if start != current {
        arena.actors[target].position = start;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    if start != current {
        packets.push(protocol::stop_move(arena.scene_id, target_id, start)?.into());
    }
    let duration = arena.set_motion(target, start, finish, 480, now, 1)?;
    let motion = arena.actors[target].motion;
    let finish = motion.map_or(finish, |motion| motion.dest);
    arena.actors[target].forced_until = now + duration;
    let event = Push {
        target: target_id,
        target_generation: arena.actors[target].generation,
        generation: arena.actors[i].generation,
        start,
        end: now + duration,
        previous: now,
        motion,
        pairs,
        wall: wall.is_some() || dist(finish, requested) > 0.1,
        water_origin: None,
    };
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(LuffyEvent::Push(event))));
    packets.extend(arena.buff(i, 320_311, now, Some(target_id), Some(duration), None)?);
    packets.extend(arena.buff(i, 320_321, now, Some(target_id), Some(duration), None)?);
    packets.push(move_packet(finish, 480, 1, target_id)?);
    Ok(packets)
}

fn pairs_of(arena: &mut Arena, i: usize, serial: u32) -> R<&mut Vec<Pair>> {
    let state = state_mut(arena, i)?;
    let at = state
        .pairs
        .iter()
        .position(|(s, _)| *s == serial)
        .ok_or_else(|| ArenaError::Failure(format!("no pairs of the E {serial}")))?;
    Ok(&mut state.pairs[at].1)
}

/// The event `luffy_push`: one step of a push.
fn push_step(arena: &mut Arena, i: usize, now: Ms, mut cast: Push) -> R<Vec<Out>> {
    let Some(target) = arena.find(cast.target) else {
        return Ok(Vec::new());
    };
    if !arena.actors[target].alive() || arena.actors[target].generation != cast.target_generation {
        return Ok(Vec::new());
    }
    if arena.actors[target].motion != cast.motion {
        // A water wall may truncate an in-progress push. Use its new endpoint and stop
        // time, never continue the old collision path.
        let motion = arena.actors[target].motion;
        let accepted = motion.is_some_and(|motion| {
            arena.actors[target].motion_kind == 1 && motion.end <= cast.end && arena.has(target, 320_311, now)
        }) && accept_water_reclip(arena, target, cast.motion, &mut cast.water_origin);
        match motion.filter(|_| accepted) {
            Some(motion) => {
                cast.motion = Some(motion);
                cast.previous = cast.previous.max(motion.begin);
                cast.end = motion.end;
                cast.wall = true;
            }
            None => {
                let mut packets = arena.remove_buff(target, 320_311, now)?;
                packets.extend(arena.remove_buff(target, 320_321, now)?);
                return Ok(packets);
            }
        }
    }
    let (start, end) = (arena.position_at(target, cast.previous), arena.position_at(target, now));
    let key = (arena.actors[target].id, arena.actors[target].generation);
    let mut contacts: Vec<(f64, Id, usize, Pair)> = Vec::new();
    for other in 0..arena.actors.len() {
        let other_key = (arena.actors[other].id, arena.actors[other].generation);
        let pair = if key <= other_key { (key, other_key) } else { (other_key, key) };
        if other == target
            || !arena.actors[other].alive()
            || arena.is_untargetable(other)?
            || pairs_of(arena, i, cast.pairs)?.contains(&pair)
        {
            continue;
        }
        if let Some(hit) = arena.actor_contact(start, end, other, cast.previous, now, 72.0) {
            contacts.push((hit, other_key.0, other, pair));
        }
    }
    if !contacts.is_empty() || now >= cast.end {
        let mut packets = Vec::new();
        let mut other = None;
        if !contacts.is_empty() {
            // `min(contacts, key=lambda v: v[:2])`: the first of the least.
            let mut best = 0;
            for (at, contact) in contacts.iter().enumerate() {
                let least = &contacts[best];
                if contact.0 < least.0 || (contact.0 == least.0 && contact.1 < least.1) {
                    best = at;
                }
            }
            let (hit, _, found, pair) = contacts[best];
            pairs_of(arena, i, cast.pairs)?.push(pair);
            other = Some(found);
            let position = arena.move_destination(target, start, point_at(start, end, hit))?;
            arena.actors[target].position = position;
        } else {
            arena.actors[target].position = end;
        }
        arena.actors[target].motion = None;
        arena.actors[target].forced_until = now;
        packets.extend(arena.remove_buff(target, 320_311, now)?);
        packets.extend(arena.remove_buff(target, 320_321, now)?);
        let position = arena.actors[target].position;
        packets.push(move_packet(position, 0, 5, cast.target)?);
        if !contacts.is_empty() || cast.wall {
            let amount = arena.actors[target].max_hp.mul(&dec(".05"), &CTX)?;
            let mut victims = vec![target];
            if let Some(other) = other {
                if arena.actors[other].camp != arena.actors[i].camp {
                    victims.push(other);
                }
            }
            for victim in victims {
                let victim_id = arena.actors[victim].id;
                packets.extend(arena.buff(i, 320_411, now, Some(victim_id), None, None)?);
                packets.extend(arena.damage_with(i, amount.clone(), now, DamageOpts::new(victim, School::Physical))?.0);
            }
        }
        return Ok(packets);
    }
    cast.previous = now;
    let due = (now + 20).min(cast.end);
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(LuffyEvent::Push(cast))));
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<LuffyEvent>() else {
        return Err(ArenaError::Failure(format!("not a Luffy event: {event:?}")));
    };
    match event.clone() {
        LuffyEvent::Punch { token, index } => {
            let Some(cast) = state(arena, i)?.channel.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            let id = arena.actors[i].id;
            let mut packets = vec![scene(Scene {
                skills: vec![protocol::skill_event(320_201, cast.start, cast.dest, 0, id, 0)?],
                ..Default::default()
            })?];
            let raw = cast.power.mul(&dec(".91"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if in_cone(arena.position_at(target, now), cast.start, cast.dest, 360.0, 60.0) {
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                    if index < 5 {
                        packets.extend(arena.buff(i, 320_211, now, Some(target_id), Some(200), None)?);
                    }
                }
            }
            if index == 5 {
                state_mut(arena, i)?.channel = None;
                packets.extend(arena.sync_speed(i, now)?);
            }
            Ok(packets)
        }
        LuffyEvent::Push(cast) => push_step(arena, i, now, cast),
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
    if start == dest || !arena.map.inside(dest) {
        return Ok(Vec::new());
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 8000,
        _ => 25000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        packets.extend(arena.shoot_with(i, skill, start, dest, now, power, opts)?);
        return Ok(packets);
    }
    if slot == 1 {
        packets.push(scene(Scene {
            skills: vec![protocol::skill_event(320_301, start, dest, 0, id, 0)?],
            ..Default::default()
        })?);
        let serial = {
            let state = state_mut(arena, i)?;
            state.serial += 1;
            let serial = state.serial;
            state.pairs.push((serial, Vec::new()));
            serial
        };
        let raw = power.mul(&dec("1.24"), &CTX)?;
        for target in enemies(arena, i, true)? {
            if in_strip(arena.position_at(target, now), start, dest, 360.0, 72.0) {
                packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Physical))?.0);
                if arena.pk.finished {
                    return Ok(packets);
                }
                let direction = (dest.0 - start.0, dest.1 - start.1);
                packets.extend(push(arena, i, target, direction, now, serial)?);
            }
        }
        return Ok(packets);
    }
    let (body, handoff) = arena.prepare_displacement(i, now)?;
    let body = if handoff.is_empty() { start } else { body };
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.channel = Some(Channel {
            token: state.serial,
            start,
            dest,
            power,
            generation,
            end: now + 1000,
        });
        state.serial
    };
    for target in enemies(arena, i, true)? {
        if in_cone(arena.position_at(target, now), start, dest, 360.0, 60.0) {
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 320_211, now, Some(target_id), Some(1000), None)?);
        }
    }
    for index in 1..=5u8 {
        let event = LuffyEvent::Punch { token, index };
        arena.queue_actor(id, now + index as Ms * 200, ActorEvent::Kit(Box::new(event)));
    }
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(handoff);
    Ok(packets)
}
