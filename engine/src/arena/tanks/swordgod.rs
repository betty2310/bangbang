//! The skills of the Sword God tank (Kiem Than, `server/swordgod_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol;

use super::super::actor::Stat;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{decimal_of, displace, key_hits, move_packet, skill_packet};
use super::common::{aimed, enemies, piercing_step};
use super::{DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of the Sword God.
pub(crate) const TANK: i64 = 10_000_081;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the blade of slot 1, also the `context` of its projectile.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub speed: f64,
}
tank_state!(Ready);

/// `walk`: the walk that gives energy.
#[derive(Clone, Debug)]
pub(crate) struct Walk {
    pub pos: Point,
    pub previous: Ms,
    pub end: Ms,
    pub next_stack_at: Ms,
    pub distance: f64,
}

/// The state of a Sword God (`SwordGodActions`). The energy is `Ext::mp`.
#[derive(Clone, Debug)]
pub(crate) struct SwordGod {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Ready>,
    pub nearby: bool,
    pub walk: Walk,
    pub serial: u32,
}
tank_state!(SwordGod, |state, shift| {
    shift(&mut state.e_next_charge);
    shift(&mut state.walk.previous);
    shift(&mut state.walk.end);
    shift(&mut state.walk.next_stack_at);
});

/// The timed events of a Sword God.
#[derive(Clone, Debug)]
pub(crate) enum SwordEvent {
    /// `sword_aura`.
    Aura { generation: u32 },
    /// `sword_refund`.
    Refund { generation: u32, version: Option<u32>, index: u8 },
    /// `sword_fire`.
    Fire { token: u32 },
    /// `sword_space`.
    Space {
        target: Id,
        target_generation: u32,
        power: Decimal,
        version: u32,
    },
}
tank_state!(SwordEvent);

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
    speed,
    cleanse,
    flag,
    resource: resource_now,
    mp: true,
    charge_slots: &[1],
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(355_100),
        1 => Some(355_201),
        2 => Some(355_301),
        10 => Some(355_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, now: Ms) -> R<()> {
    actor.ext.mp = 0;
    actor.kit = super::super::Kit::Tank(Box::new(SwordGod {
        e_count: 3,
        e_next_charge: 0,
        ready: None,
        nearby: false,
        walk: Walk {
            pos: actor.position,
            previous: now,
            end: now + 2000,
            next_stack_at: 0,
            distance: 0.0,
        },
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&SwordGod> {
    arena.actors[i].state::<SwordGod>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut SwordGod> {
    arena.actors[i].state_mut::<SwordGod>()
}

/// `_cooldown(slot)`: the E has three charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next_charge) = if slot == 1 { (state.e_count, state.e_next_charge) } else { (-1, 0) };
    let mut body = protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_resource(delta, now)`: energy from 0 to 100; a gain keeps the walk going.
fn resource(arena: &mut Arena, i: usize, delta: i64, now: Ms) -> R<Vec<Out>> {
    if arena.actors[i].ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let old = arena.actors[i].ext.mp;
    let mp = 0.max(100.min(old + delta));
    arena.actors[i].ext.mp = mp;
    if delta > 0 {
        state_mut(arena, i)?.walk.end = now + 2000;
    }
    if old == mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(arena.actors[i].id, mp)?])
}

/// `_resource(delta)` without `now` (Medusa drains it): `now` is the clock.
fn resource_now(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let now = arena.clock();
    resource(arena, i, delta, now)
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    arena.actors[i].ext.mp = 0;
    let (id, generation, position) = (arena.actors[i].id, arena.actors[i].generation, arena.actors[i].position);
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.nearby = false;
    state.walk = Walk {
        pos: position,
        previous: now,
        end: now + 2000,
        next_stack_at: 0,
        distance: 0.0,
    };
    arena.queue_actor(id, now, ActorEvent::Kit(Box::new(SwordEvent::Aura { generation })));
    Ok(vec![mp_packet(id, 0)?])
}

/// `_speed(now)`: an enemy near gives speed.
fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let base = arena.base_speed(i, now)?;
    if state(arena, i)?.nearby && !arena.buff_types(i, now)?.contains(&36) {
        let bonus = round_float(arena.actors[i].stat_int("iSpeed")? as f64 * 0.25);
        return Ok(base + bonus);
    }
    Ok(base)
}

/// `cleanse(now)`: also the hard controls of the other camp.
fn cleanse(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_cleanse(i, now)?;
    let id = arena.actors[i].id;
    let camp = arena.actors[i].camp;
    let keys: Vec<(Id, i64)> = arena.active_buffs.keys().copied().collect();
    for (owner, template) in keys {
        if owner != id {
            continue;
        }
        let Some(source) = arena.actors[i].buff_sources.get(&template).and_then(|source| arena.find(*source)) else {
            continue;
        };
        if arena.actors[source].camp != camp
            && matches!(arena.buff_row(template)?.int("nEffectType")?, 30 | 35 | 36 | 39 | 62 | 66)
        {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, _now: Ms, _stun: bool) -> R<Vec<Out>> {
    state_mut(arena, i)?.ready = None;
    Ok(Vec::new())
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// The energy after the speed, and the `ready` part of the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![skill_packet(355_201, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    loop {
        let next_charge = state(arena, i)?.e_next_charge;
        if next_charge == 0 || next_charge > now {
            break;
        }
        let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        state.e_count = 3.min(state.e_count + 1);
        state.e_next_charge = if state.e_count < 3 { next_charge + recharge } else { 0 };
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    let pos = arena.position_at(i, now);
    // Only the actual kind0 walking path contributes, never forced motion,
    // coordinate reconciliation, blink or a jump in a client C501 origin.
    let mut distance = 0.0;
    let alive = arena.actors[i].alive();
    let previous = state(arena, i)?.walk.previous;
    if let Some(motion) = arena.actors[i].motion.filter(|_| alive && arena.actors[i].motion_kind == 0) {
        let start = motion.begin.max(previous);
        let finish = now.min(motion.end);
        if finish > start {
            distance = dist(motion.start, motion.dest) * (finish - start) as f64 / (motion.end - motion.begin) as f64;
        }
    }
    if distance != 0.0 {
        let walk = &mut state_mut(arena, i)?.walk;
        walk.distance += distance;
        walk.end = now + 2000;
        if walk.distance >= 120.0 && now >= walk.next_stack_at {
            walk.distance -= 120.0;
            walk.next_stack_at = now + 1000;
            packets.extend(resource(arena, i, 5, now)?);
        }
    } else if alive && now >= state(arena, i)?.walk.end {
        state_mut(arena, i)?.walk.distance = 0.0;
        packets.extend(resource(arena, i, -100, now)?);
    }
    let walk = &mut state_mut(arena, i)?.walk;
    walk.pos = pos;
    walk.previous = now;
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_blade(flight, target, now)`: more damage from farther away; a hit gives energy later.
fn blade(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = flight.context.as_ref().and_then(|context| context.as_any().downcast_ref::<Ready>()) else {
        return Err(ArenaError::Failure("a Sword God blade without its cast".into()));
    };
    let far = dist(flight.start, arena.position_at(target, now));
    // `min(840, distance)` is the int 840 unless the distance is less.
    let part = if far < 840.0 { decimal_of(far, false)? } else { Decimal::from(840) };
    let factor = Decimal::one().add(&part.div(&Decimal::from(840), &CTX)?, &CTX)?;
    let raw = cast.power.mul(&factor, &CTX)?;
    let mut opts = DamageOpts::new(target, School::Physical);
    opts.ignore_armor = true;
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    if arena.pk.finished {
        return Ok(packets);
    }
    if !arena.actors[target].is_npc() {
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 355_202, now, Some(target_id), None, None)?);
    }
    let actor = &arena.actors[i];
    if lost && actor.alive() && actor.generation == flight.source_generation {
        let previous = actor.buff_versions.get(&355_204).copied();
        packets.extend(arena.buff(i, 355_204, now, None, None, None)?);
        let actor = &arena.actors[i];
        let version = actor.buff_versions.get(&355_204).copied();
        // Stasis may reject this grant while an older version still exists.
        if version != previous && arena.has(i, 355_204, now) && arena.buff_from(i, 355_204, actor.id) {
            let (id, generation) = (actor.id, actor.generation);
            arena.queue_actor(
                id,
                now + 300,
                ActorEvent::Kit(Box::new(SwordEvent::Refund {
                    generation,
                    version,
                    index: 0,
                })),
            );
        }
    }
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 355_201 {
        return arena.base_flight(i, flight, now);
    }
    key_hits(&mut flight);
    piercing_step(arena, i, flight, now, false, 36.0, |arena, flight, target, now| {
        blade(arena, i, flight, target, now)
    })
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<SwordEvent>() else {
        return Err(ArenaError::Failure(format!("not a Sword God event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        SwordEvent::Aura { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            let mut nearby = false;
            for a in enemies(arena, i, false)? {
                if dist(pos, arena.position_at(a, now)) <= 360.0 {
                    nearby = true;
                    break;
                }
            }
            state_mut(arena, i)?.nearby = nearby;
            arena.queue_actor(id, now + 1000, ActorEvent::Kit(Box::new(SwordEvent::Aura { generation })));
            arena.sync_speed(i, now)
        }
        SwordEvent::Refund {
            generation,
            version,
            index,
        } => {
            let actor = &arena.actors[i];
            if !actor.alive() || actor.generation != generation || actor.buff_versions.get(&355_204).copied() != version {
                return Ok(Vec::new());
            }
            if index < 4 {
                let next = SwordEvent::Refund {
                    generation,
                    version,
                    index: index + 1,
                };
                arena.queue_actor(id, now + 300, ActorEvent::Kit(Box::new(next)));
            }
            resource(arena, i, 5, now)
        }
        SwordEvent::Fire { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let mut opts = ShootOpts::new(School::Physical);
            opts.through_walls = true;
            opts.speed_multiplier = cast.speed;
            let dest = cast.dest;
            opts.context = Some(Box::new(cast));
            arena.shoot_with(i, 355_201, start, dest, now, Decimal::zero(), opts)
        }
        SwordEvent::Space {
            target,
            target_generation,
            power,
            version,
        } => {
            let Some(target) = arena.find(target) else {
                return Ok(Vec::new());
            };
            let victim = &arena.actors[target];
            if !victim.alive()
                || victim.generation != target_generation
                || victim.buff_versions.get(&355_301) != Some(&version)
            {
                return Ok(Vec::new());
            }
            let marked = arena.has(target, 355_202, now) && arena.buff_from(target, 355_202, id);
            let missing = victim.max_hp.sub(&victim.hp, &CTX)?;
            let mut packets = arena.remove_buff(target, 355_301, now)?;
            if marked {
                packets.extend(arena.remove_buff(target, 355_202, now)?);
            }
            let raw = power.mul(&Decimal::from(if marked { 3 } else { 1 }), &CTX)?;
            packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
            let raw = missing.mul(&dec(".15"), &CTX)?;
            packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::True))?.0);
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 355_305, now, Some(target_id), None, None)?);
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || !arena.actors[i].alive()
        || (slot != 10 && (arena.blocked(i, false, now)? || arena.skill_sealed(i, slot, now)?))
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    {
        let state = state(arena, i)?;
        if ((slot == 0 || slot == 1) && start == dest) || (slot == 1 && (state.e_count == 0 || state.ready.is_some())) {
            return Ok(Vec::new());
        }
    }
    let id = arena.actors[i].id;
    let energy = arena.actors[i].ext.mp;
    let attack = arena.combat_stat(i, Stat::Attack, now)?;
    let scale = |part: &str| -> R<Decimal> {
        let share = dec(part).mul(&Decimal::from(energy), &CTX)?.div(&Decimal::from(100), &CTX)?;
        Ok(Decimal::one().add(&share, &CTX)?)
    };
    let power = attack.mul(&scale(".25")?, &CTX)?;
    if slot == 0 {
        let interval = arena.fire_interval(i, now)?;
        arena.actors[i].set_cooldown(0, now + interval);
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, 355_100, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 1 {
        let recharge = arena.skill_cooldown(i, 6000, NO_SLOT)?;
        let wait = arena.skill_cooldown(i, 2000, 1)?;
        let blade_power = arena.combat_stat(i, Stat::Attack, now)?.mul(&scale(".5")?, &CTX)?;
        let state = state_mut(arena, i)?;
        state.e_count -= 1;
        if state.e_next_charge == 0 {
            state.e_next_charge = now + recharge;
        }
        state.serial += 1;
        let token = state.serial;
        state.ready = Some(Ready {
            token,
            dest,
            power: blade_power,
            speed: 1.0 + 0.5 * energy as f64 / 100.0,
        });
        arena.actors[i].set_cooldown(1, now + wait);
        arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(SwordEvent::Fire { token })));
        let mut packets = resource(arena, i, -100, now)?;
        packets.extend(arena.buff(i, 355_211, now, None, None, None)?);
        packets.push(cooldown_packet(arena, i, 1)?);
        return Ok(packets);
    }
    let wait = arena.skill_cooldown(i, if slot == 2 { 25000 } else { 10000 }, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if slot == 2 {
        for target in enemies(arena, i, true)? {
            if arena.actors[target].is_npc()
                || dist(start, arena.position_at(target, now)) > 1200.0
                || arena.has(target, 355_301, now)
            {
                continue;
            }
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 355_301, now, Some(target_id), None, None)?);
            if !arena.has(target, 355_301, now) || !arena.buff_from(target, 355_301, id) {
                continue;
            }
            let victim = &arena.actors[target];
            let space = SwordEvent::Space {
                target: target_id,
                target_generation: victim.generation,
                power: power.clone(),
                version: victim.buff_versions.get(&355_301).copied().unwrap_or(0),
            };
            arena.queue_actor(id, now + 1500, ActorEvent::Kit(Box::new(space)));
        }
        return Ok(packets);
    }
    packets.extend(arena.cleanse(i, now)?);
    packets.extend(resource(arena, i, 50, now)?);
    packets.extend(arena.buff(i, 355_403, now, None, None, None)?);
    packets.push(skill_packet(355_401, start, start, 0, id, 0)?);
    for target in enemies(arena, i, true)? {
        let origin = arena.position_at(target, now);
        if dist(start, origin) > 196.0 {
            continue;
        }
        packets.extend(arena.damage_with(i, power.clone(), now, DamageOpts::new(target, School::Physical))?.0);
        if arena.pk.finished {
            return Ok(packets);
        }
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 355_406, now, Some(target_id), None, None)?);
        if arena.actors[target].alive() && !arena.cc_immune(target, now, false)? {
            let (origin, stopped) = displace(arena, target, now)?;
            packets.extend(stopped);
            let toward = if origin != start { origin } else { (start.0 + 1.0, start.1) };
            let dest = aimed(start, toward, dist(start, origin) + 240.0, true);
            let duration = arena.set_motion(target, origin, dest, 720, now, 1)?;
            arena.actors[target].forced_until = now + duration;
            let to = arena.actors[target].motion.map_or(origin, |motion| motion.dest);
            packets.push(move_packet(to, 720, 1, target_id)?);
        }
    }
    Ok(packets)
}

/// `actor.mp` of a Sword God (for the bot kit).
pub(crate) fn energy(arena: &Arena, i: usize) -> i64 {
    arena.actors[i].ext.mp
}
