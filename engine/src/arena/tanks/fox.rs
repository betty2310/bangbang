//! The skills of the Nine-tailed Fox (`server/fox_actions.py`): the decay of each wave
//! on each target and the foxfire.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{expired_bullet, scene, Stat};
use super::super::bots::team_visible;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::{Action, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of the Fox.
pub(crate) const TANK: i64 = 10_000_086;

const NO_SLOT: u8 = u8::MAX;

/// The prepared blink of slot 2 (`ready`).
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The foxfire (`foxfire`). Its hit counts are in `Fox::counts` under the token.
#[derive(Clone, Debug)]
pub(crate) struct Foxfire {
    pub token: u32,
    pub left: i64,
    pub end: Ms,
    pub generation: u32,
}

/// The state of a Fox (`FoxActions`).
#[derive(Clone, Debug)]
pub(crate) struct Fox {
    pub e_count: i64,
    pub space_count: i64,
    pub e_next_charge: Ms,
    pub space_next_charge: Ms,
    pub ready: Option<Ready>,
    pub foxfire: Option<Foxfire>,
    pub fire_count: i64,
    /// `cast['counts']` of each E and each foxfire, by token: the dictionary that the
    /// projectiles of the cast share (`flight['context']`).
    pub counts: Vec<(u32, Vec<((Id, u32), i64)>)>,
    pub serial: u32,
}
tank_state!(Fox, |state, shift| {
    shift(&mut state.e_next_charge);
    shift(&mut state.space_next_charge);
    if let Some(fire) = &mut state.foxfire {
        shift(&mut fire.end);
    }
});

/// `flight['context']`: the token of the shared counts.
#[derive(Clone, Debug)]
pub(crate) struct Counts {
    pub token: u32,
}
tank_state!(Counts);

/// The timed events of a Fox.
#[derive(Clone, Debug)]
pub(crate) enum FoxEvent {
    /// `fox_fire`: one shot of the foxfire.
    Fire { token: u32 },
    /// `fox_blink`: the blink of slot 2.
    Blink { token: u32 },
}
tank_state!(FoxEvent);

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
    on_spawn,
    blocked,
    speed,
    flag,
    resume_actor,
    charge_slots: &[1, 2],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(360_100),
        1 => Some(360_401),
        2 => Some(360_701),
        10 => Some(360_201),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Fox {
        e_count: 3,
        space_count: 3,
        e_next_charge: 0,
        space_next_charge: 0,
        ready: None,
        foxfire: None,
        fire_count: 0,
        counts: Vec::new(),
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Fox> {
    arena.actors[i].state::<Fox>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Fox> {
    arena.actors[i].state_mut::<Fox>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = match slot {
        1 => (state.e_count as i8, state.e_next_charge),
        2 => (state.space_count as i8, state.space_next_charge),
        _ => (-1, 0),
    };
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
    Ok(vec![skill_packet(360_701, start, ready.dest, arena.actors[i].id, 1)?])
}

fn skill_packet(skill: i64, start: Point, dest: Point, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, 0, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    state.foxfire = None;
    state.fire_count = 0;
    arena.buff(i, 360_101, now, None, None, None)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if state(arena, i)?.ready.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(state(arena, i)?.ready.is_some() || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        let mut writer = Writer::new();
        writer.u32(arena.actors[i].id).u32(360_701);
        packets.push(Out::new(1583, writer.finish()));
    }
    if !arena.actors[i].alive() {
        let state = state_mut(arena, i)?;
        state.foxfire = None;
        state.fire_count = 0;
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 2, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    for slot in [1u8, 2] {
        loop {
            let (count, next) = {
                let state = state(arena, i)?;
                if slot == 1 {
                    (state.e_count, state.e_next_charge)
                } else {
                    (state.space_count, state.space_next_charge)
                }
            };
            if next == 0 || next > now {
                break;
            }
            let count = (count + 1).min(3);
            let next = if count < 3 { next + arena.skill_cooldown(i, 6000, NO_SLOT)? } else { 0 };
            let state = state_mut(arena, i)?;
            if slot == 1 {
                state.e_count = count;
                state.e_next_charge = next;
            } else {
                state.space_count = count;
                state.space_next_charge = next;
            }
            packets.push(cooldown_packet(arena, i, slot)?);
        }
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_fire_visual(now, template)`: the buff that shows the fire stacks.
fn fire_visual(arena: &mut Arena, i: usize, now: Ms, template: i64) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for t in 360_102..360_113 {
        packets.extend(arena.remove_buff(i, t, now)?);
    }
    if template != 0 {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    Ok(packets)
}

/// `_stack_fire(now, generation)`: five stacks light the foxfire.
fn stack_fire(arena: &mut Arena, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || generation != arena.actors[i].generation || state(arena, i)?.foxfire.is_some() {
        return Ok(Vec::new());
    }
    let count = state(arena, i)?.fire_count;
    if count != 0 && !arena.has(i, 360_101 + count, now) {
        state_mut(arena, i)?.fire_count = 0;
    }
    state_mut(arena, i)?.fire_count += 1;
    let count = state(arena, i)?.fire_count;
    let packets = fire_visual(arena, i, now, 360_101 + count)?;
    if count == 5 {
        let token = next_token(arena, i)?;
        let generation = arena.actors[i].generation;
        let state = state_mut(arena, i)?;
        state.foxfire = Some(Foxfire {
            token,
            left: 5,
            end: now + 10000,
            generation,
        });
        state.counts.push((token, Vec::new()));
        state.fire_count = 0;
        let id = arena.actors[i].id;
        arena.queue_actor(id, now + 400, ActorEvent::Kit(Box::new(FoxEvent::Fire { token })));
    }
    Ok(packets)
}

/// The token of the shared counts of a projectile.
fn context_token(flight: &Flight) -> R<u32> {
    flight
        .context
        .as_ref()
        .and_then(|context| context.as_any().downcast_ref::<Counts>())
        .map(|counts| counts.token)
        .ok_or_else(|| ArenaError::Failure("a Fox projectile without its counts".into()))
}

/// `counts.get(key, 0)`, then `counts[key] = count + 1`: the count before the hit.
fn count_hit(arena: &mut Arena, i: usize, token: u32, key: (Id, u32)) -> R<i64> {
    let state = state_mut(arena, i)?;
    let Some((_, counts)) = state.counts.iter_mut().find(|(serial, _)| *serial == token) else {
        return Err(ArenaError::Failure(format!("no counts for the cast {token}")));
    };
    Ok(match counts.iter_mut().find(|(owner, _)| *owner == key) {
        Some(item) => {
            item.1 += 1;
            item.1 - 1
        }
        None => {
            counts.push((key, 1));
            0
        }
    })
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    if flight.template == 360_201 {
        let mut packets = arena.buff(i, 360_202, now, Some(target_id), None, None)?;
        packets.extend(arena.buff(i, 360_203, now, Some(target_id), None, None)?);
        packets.extend(stack_fire(arena, i, now, flight.source_generation)?);
        return Ok(packets);
    }
    if flight.template == 360_601 {
        let token = context_token(flight)?;
        let key = (target_id, arena.actors[target].generation);
        let count = count_hit(arena, i, token, key)?;
        let raw = flight.power.mul(&dec(".8").powi(count, &CTX)?, &CTX)?;
        let mut packets = arena.damage(i, &raw, now, target, School::Energy, false, None)?.0;
        if arena.actors[i].alive()
            && flight.source_generation == arena.actors[i].generation
            && !arena.actors[target].is_npc()
        {
            let amount = flight.power.mul(&dec(".5"), &CTX)?;
            packets.extend(arena.restore_hp(i, &amount, now)?);
        }
        return Ok(packets);
    }
    Ok(Vec::new())
}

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
    if flight.template != 360_401 {
        return arena.base_flight(i, flight, now);
    }
    let span = (flight.finish - flight.begin) as f64;
    let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / span);
    let fraction = (now - flight.begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let mut contacts: Vec<(f64, Id, (Id, u32))> = Vec::new();
    for target in 0..arena.actors.len() {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if !arena.actors[target].alive()
            || arena.actors[target].camp == camp
            || hit_keys(&mut flight).contains(&key)
            || arena.is_untargetable(target)?
        {
            continue;
        }
        if let Some(hit) = arena.actor_contact(start, end, target, flight.previous, now, 84.0) {
            contacts.push((hit, key.0, key));
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let token = context_token(&flight)?;
    let mut packets = Vec::new();
    for (_, ident, key) in contacts {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let hits = hit_keys(&mut flight).len() as i64;
        let count = count_hit(arena, i, token, key)?;
        let raw = flight.raw.mul(&dec(".75").powi(hits + count, &CTX)?, &CTX)?;
        hit_keys(&mut flight).push(key);
        packets.extend(arena.damage(i, &raw, now, target, School::Energy, false, None)?.0);
        if arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation {
            let next = state(arena, i)?.e_next_charge;
            if next != 0 {
                state_mut(arena, i)?.e_next_charge = now.max(next - 300);
                packets.push(cooldown_packet(arena, i, 1)?);
            }
            packets.extend(stack_fire(arena, i, now, flight.source_generation)?);
        }
    }
    if now >= flight.finish {
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(packets)
}

/// `_blink_hit(pos, cast, now)`.
fn blink_hit(arena: &mut Arena, i: usize, pos: Point, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let camp = arena.actors[i].camp;
    let id = arena.actors[i].id;
    let ids: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
    for target_id in ids {
        let Some(target) = arena.find(target_id) else { continue };
        if !arena.actors[target].alive()
            || arena.actors[target].camp == camp
            || dist(pos, arena.position_at(target, now)) > 168.0
        {
            continue;
        }
        let repeat = arena.has(target, 360_302, now) && arena.buff_from(target, 360_302, id);
        packets.extend(arena.damage(i, power, now, target, School::Energy, false, None)?.0);
        packets.extend(arena.buff(i, 360_302, now, Some(target_id), None, None)?);
        if repeat {
            packets.extend(arena.buff(i, 360_311, now, Some(target_id), None, None)?);
        }
        packets.extend(stack_fire(arena, i, now, generation)?);
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<FoxEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not a Fox event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event {
        FoxEvent::Fire { token } => {
            let Some(cast) = state(arena, i)?.foxfire.clone().filter(|fire| fire.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || cast.generation != arena.actors[i].generation {
                return Ok(Vec::new());
            }
            if now >= cast.end {
                state_mut(arena, i)?.foxfire = None;
                return fire_visual(arena, i, now, 0);
            }
            let start = arena.position_at(i, now);
            let camp = arena.actors[i].camp;
            let mut best: Option<(f64, Id, usize)> = None;
            for a in 0..arena.actors.len() {
                let actor = &arena.actors[a];
                if actor.alive()
                    && actor.camp != camp
                    && !arena.is_untargetable(a)?
                    && !actor.is_npc()
                    && dist(start, arena.position_at(a, now)) <= 480.0
                    && team_visible(arena, i, a, now)?
                {
                    let key = (dist(start, arena.position_at(a, now)), actor.id);
                    if best.is_none_or(|(d, ident, _)| key.0 < d || (key.0 == d && key.1 < ident)) {
                        best = Some((key.0, key.1, a));
                    }
                }
            }
            let mut packets = Vec::new();
            let mut left = cast.left;
            if let Some((_, _, target)) = best {
                let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
                let mut opts = ShootOpts::new(School::Energy);
                opts.target = Some(target);
                opts.proc = true;
                opts.through_walls = true;
                opts.power = Some(power);
                opts.context = Some(Box::new(Counts { token }));
                let dest = arena.position_at(target, now);
                packets.extend(arena.shoot_with(i, 360_601, start, dest, now, Decimal::zero(), opts)?);
                left -= 1;
                if let Some(fire) = state_mut(arena, i)?.foxfire.as_mut().filter(|fire| fire.token == token) {
                    fire.left = left;
                }
                packets.extend(fire_visual(arena, i, now, if left != 0 { 360_113 - left } else { 0 })?);
            }
            if left != 0 {
                let due = (now + 400).min(cast.end);
                arena.queue_actor(id, due, ActorEvent::Kit(Box::new(FoxEvent::Fire { token })));
            } else {
                state_mut(arena, i)?.foxfire = None;
            }
            Ok(packets)
        }
        FoxEvent::Blink { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let dest = arena.blink_destination(i, start, cast.dest);
            arena.actors[i].position = dest;
            arena.actors[i].motion = None;
            let mut packets = vec![scene(Scene {
                moves: vec![protocol::move_event(dest, 0, 5, id)?],
                skills: vec![protocol::skill_event(360_701, start, dest, 0, id, 0)?],
                ..Default::default()
            })?];
            packets.extend(blink_hit(arena, i, dest, &cast.power, cast.generation, now)?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}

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
    if matches!(slot, 0..=2) && (start == dest || !arena.map.inside(dest)) {
        return Ok(Vec::new());
    }
    {
        let state = state(arena, i)?;
        if (slot == 1 && state.e_count == 0) || (slot == 2 && state.space_count == 0) {
            return Ok(Vec::new());
        }
    }
    let target = arena.find(target_id);
    if slot == 10 {
        let valid = match target {
            Some(target) => {
                arena.actors[target].alive()
                    && arena.actors[target].camp != arena.actors[i].camp
                    && !arena.is_untargetable(target)?
                    && dist(start, arena.position_at(target, now)) <= 480.0
                    && team_visible(arena, i, target, now)?
            }
            None => false,
        };
        if !valid {
            return Ok(Vec::new());
        }
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 | 2 => 1500,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let id = arena.actors[i].id;
    match slot {
        0 => {
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
            packets.push(cooldown_packet(arena, i, 0)?);
            Ok(packets)
        }
        10 => {
            let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.target = Some(target);
            opts.through_walls = true;
            let raw = power.mul(&dec("1.56"), &CTX)?;
            let dest = arena.position_at(target, now);
            let mut packets = arena.shoot_with(i, 360_201, start, dest, now, raw, opts)?;
            packets.push(cooldown_packet(arena, i, 10)?);
            Ok(packets)
        }
        1 => {
            state_mut(arena, i)?.e_count -= 1;
            if state(arena, i)?.e_next_charge == 0 {
                let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
                state_mut(arena, i)?.e_next_charge = next;
            }
            let token = next_token(arena, i)?;
            state_mut(arena, i)?.counts.push((token, Vec::new()));
            let theta = (dest.1 - start.1).atan2(dest.0 - start.0);
            let mut packets = vec![cooldown_packet(arena, i, 1)?];
            let raw = power.mul(&dec("1.65"), &CTX)?;
            for angle in [-15.0f64, 0.0, 15.0] {
                let rad = theta + angle.to_radians();
                let endpoint = (
                    start.0 + round_float(600.0 * rad.cos()) as f64,
                    start.1 + round_float(600.0 * rad.sin()) as f64,
                );
                let mut opts = ShootOpts::new(School::Energy);
                opts.through_walls = true;
                opts.context = Some(Box::new(Counts { token }));
                packets.extend(arena.shoot_with(i, 360_401, start, endpoint, now, raw.clone(), opts)?);
            }
            Ok(packets)
        }
        _ => {
            state_mut(arena, i)?.space_count -= 1;
            if state(arena, i)?.space_next_charge == 0 {
                let next = now + arena.skill_cooldown(i, 6000, NO_SLOT)?;
                state_mut(arena, i)?.space_next_charge = next;
            }
            let distance = dist(start, dest);
            let fraction = 336.0 / distance;
            let dest = point_at(start, dest, if fraction < 1.0 { fraction } else { 1.0 });
            arena.actors[i].position = start;
            arena.actors[i].motion = None;
            let token = next_token(arena, i)?;
            let generation = arena.actors[i].generation;
            state_mut(arena, i)?.ready = Some(Ready {
                token,
                dest,
                power: power.clone(),
                generation,
            });
            let (ident, packet) = arena.add_object(i, 360_303, start)?;
            arena.queue_actor(id, now + 800, ActorEvent::ObjectExpire(ident));
            arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(FoxEvent::Blink { token })));
            let mut packets = vec![cooldown_packet(arena, i, 2)?, packet, skill_packet(360_701, start, dest, id, 1)?];
            packets.extend(blink_hit(arena, i, start, &power, generation, now)?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}
