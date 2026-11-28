//! The skills of the Medusa tank (`server/medusa_actions.py`). The resource is `Ext::mp`.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point, TANK_CONTACT_RADIUS};

use super::super::actor::{expired_bullet, Stat};
use super::super::bots::team_visible;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Flight, HitSet, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{end_skill, key_hits, skill_packet};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Medusa.
pub(crate) const TANK: i64 = 10_000_058;

/// `skill_cooldown(duration)` without a slot: the crystal rate applies.
const NO_SLOT: u8 = u8::MAX;

/// The tanks whose Python class has `_resource` (`hasattr(target, '_resource')`).
/// Pea (10000033) takes `_resource(-amount, now)`; the others `_resource(-amount)`.
pub(crate) const RESOURCE_TANKS: [i64; 24] = [
    10_000_084, 10_000_008, 10_000_111, 10_000_113, 10_000_114, 10_000_081, 10_000_060, 10_000_108, 10_000_102,
    10_000_075, 10_000_055, 10_000_064, 10_000_033, 10_000_062, 10_000_044, 10_000_093, 10_000_073, 10_000_078,
    10_000_058, 10_000_085, 10_000_104, 10_000_066, 10_000_112, 10_000_110,
];

/// The prepared gaze of the R (`ready`).
#[derive(Clone, Debug)]
pub(crate) struct Gaze {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The channel of the Space (`channel`).
#[derive(Clone, Debug)]
pub(crate) struct Channel {
    pub token: u32,
    pub dest: Point,
    pub generation: u32,
}

/// The damage counts of one volley of the channel (`volley['counts']`), shared by its
/// three snakes.
#[derive(Clone, Debug)]
pub(crate) struct Volley {
    pub token: u32,
    pub created: Ms,
    pub counts: Vec<((Id, u32), usize)>,
}

/// The state of a Medusa (`MedusaActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Medusa {
    pub ready: Option<Gaze>,
    pub channel: Option<Channel>,
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub volleys: Vec<Volley>,
    pub serial: u32,
}
tank_state!(Medusa, |state, shift| {
    shift(&mut state.e_next_charge);
    for volley in &mut state.volleys {
        shift(&mut volley.created);
    }
});

/// The `context` of a bouncing snake of the E (`cast`): the targets that it hit.
#[derive(Clone, Debug)]
pub(crate) struct Bounce {
    pub hits: Vec<(Id, u32)>,
    pub power: Decimal,
    pub generation: u32,
}
tank_state!(Bounce);

/// The `context` of a snake of the channel (`volley`).
#[derive(Clone, Debug)]
pub(crate) struct VolleyContext {
    pub token: u32,
    pub generation: u32,
}
tank_state!(VolleyContext);

/// The timed events of a Medusa.
#[derive(Clone, Debug)]
pub(crate) enum MedusaEvent {
    /// `medusa_regen`: the resource each 3 seconds.
    Regen { generation: u32 },
    /// `medusa_channel`: one volley of the Space.
    Channel { token: u32 },
    /// `medusa_gaze`: the prepared R.
    Gaze { token: u32 },
}
tank_state!(MedusaEvent);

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
    handle,
    blocked,
    speed,
    flag,
    resource,
    channel_dest,
    charge_slots: &[1],
    mp: true,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(333_100),
        1 => Some(333_201),
        2 => Some(333_301),
        10 => Some(333_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Medusa {
        e_count: 2,
        ..Medusa::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Medusa> {
    arena.actors[i].state::<Medusa>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Medusa> {
    arena.actors[i].state_mut::<Medusa>()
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
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let most = actor.stat_int("iMp")?;
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(old + delta));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

/// `_cooldown(slot)`.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next) = if slot == 1 { (state.e_count, state.e_next_charge) } else { (-1, 0) };
    let mut body = crate::protocol::props(skill as u32, slot, count as i8, end as u64, next as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation) = (actor.id, actor.generation);
    arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(MedusaEvent::Regen { generation })));
    let mut packets = arena.buff(i, 333_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 333_102, now, None, None, None)?);
    packets.push(mp_packet(id, arena.actors[i].ext.mp)?);
    Ok(packets)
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
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Channel => state.channel.is_some(),
        _ => false,
    })
}

/// `actor.channel['dest'] = dest` (the bot aims the channel).
fn channel_dest(arena: &mut Arena, i: usize, dest: Point) -> R<()> {
    if let Some(channel) = state_mut(arena, i)?.channel.as_mut() {
        channel.dest = dest;
    }
    Ok(())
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
            Ok(vec![skill_packet(333_401, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

/// `_end_channel(now)`.
fn end_channel(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.channel.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.channel = None;
    let wait = arena.skill_cooldown(i, 15000, 2)?;
    arena.actors[i].set_cooldown(2, now + wait);
    let mut packets = Vec::new();
    for template in 333_302..333_306 {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    if arena.has(i, 333_301, now) {
        let id = arena.actors[i].id;
        let end = arena.active_buffs.get(&(id, 333_301)).map_or(now, |(_, end)| *end);
        let remaining = 500.min(end - now);
        packets.extend(arena.buff(i, 333_301, now, None, Some(remaining), None)?);
    }
    packets.push(cooldown_packet(arena, i, 2)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = end_channel(arena, i, now)?;
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        packets.push(end_skill(arena.actors[i].id, 333_401));
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_silence_row(template)`: a silence of all skills or of the basic attack.
fn silence_row(arena: &Arena, template: i64) -> R<bool> {
    let row = arena.buff_row(template)?;
    if !matches!(row.int("nEffectType")?, 35 | 66) {
        return Ok(false);
    }
    let bits = row.int_or("fEffectValB", 0)?;
    Ok(bits == 0 || bits & 4 != 0)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 10, now)? {
        packets.extend(interrupt(arena, i, now, false)?);
    }
    if state(arena, i)?.channel.is_some() {
        // Ignore the channel's own attack/Space ban, not external silence.
        let templates: Vec<i64> = arena.actors[i].buff_started.keys().copied().collect();
        let mut sealed = false;
        for template in templates {
            if arena.has(i, template, now) && template != 333_304 && silence_row(arena, template)? {
                sealed = true;
                break;
            }
        }
        if sealed {
            packets.extend(end_channel(arena, i, now)?);
        }
    }
    loop {
        let next = state(arena, i)?.e_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = 2.min(state(arena, i)?.e_count + 1);
        let next = if count < 2 { next + arena.skill_cooldown(i, 8000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.e_count = count;
        state.e_next_charge = next;
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_curse(target, now)`: one more curse; the fifth petrifies.
pub(crate) fn curse(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    if (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let target_id = arena.actors[target].id;
    // The petrification sequence and stacking penetration penalty are separate
    // native buffs. Reaching five curses must not erase -50% pen.
    let mut count = 0;
    for template in 333_121..333_125 {
        if arena.has(target, template, now) && arena.buff_from(target, template, id) {
            count = count.max(template - 333_120);
        }
    }
    let penalty = if arena.has(target, 333_112, now) && arena.buff_from(target, 333_112, id) {
        arena.actors[target].buff_stacks.get(&333_112).copied().unwrap_or(0)
    } else {
        0
    };
    let mut packets = Vec::new();
    for template in 333_121..333_125 {
        if arena.buff_from(target, template, id) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    count += 1;
    packets.extend(arena.buff(i, 333_112, now, Some(target_id), Some(2000), Some(5.min(penalty + 1)))?);
    if count >= 5 {
        packets.extend(arena.buff(i, 333_125, now, Some(target_id), None, None)?);
    } else {
        packets.extend(arena.buff(i, 333_120 + count, now, Some(target_id), Some(2000), None)?);
    }
    packets.extend(drain_mp(arena, target, 5, now)?);
    packets.extend(resource(arena, i, 5)?);
    Ok(packets)
}

/// `_drain_mp(target, amount, now)`: a target with a resource loses it.
pub(crate) fn drain_mp(arena: &mut Arena, target: usize, amount: i64, _now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[target];
    if actor.is_npc() || actor.info.map_object || !RESOURCE_TANKS.contains(&actor.info.tank_id) {
        return Ok(Vec::new());
    }
    // Pea's Gatling may end at this exact event time when MP reaches zero
    // (`_resource(-amount, now)`): Pea is not in this engine, its kit fails here.
    (arena.actors[target].rules.resource)(arena, target, -amount)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let current = arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation;
    if current {
        packets.extend(curse(arena, i, target, now)?);
    }
    if !matches!(flight.template, 333_201 | 333_211) {
        return Ok(packets);
    }
    packets.extend(drain_mp(arena, target, 10, now)?);
    if current && state(arena, i)?.e_next_charge != 0 {
        let state = state_mut(arena, i)?;
        state.e_next_charge = now.max(state.e_next_charge - 800);
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    let Some(mut cast) = flight.context.as_ref().and_then(|context| context.as_any().downcast_ref::<Bounce>()).cloned()
    else {
        return Err(ArenaError::Failure("a Medusa snake without its cast".into()));
    };
    let key = (arena.actors[target].id, arena.actors[target].generation);
    if !cast.hits.contains(&key) {
        cast.hits.push(key);
    }
    if cast.hits.len() >= 5 {
        return Ok(packets);
    }
    let camp = arena.actors[i].camp;
    let pos = arena.position_at(target, now);
    let mut best: Option<((f64, Id), usize)> = None;
    for j in 0..arena.actors.len() {
        let other = &arena.actors[j];
        if !other.alive() || other.camp == camp || arena.is_untargetable(j)? {
            continue;
        }
        if cast.hits.contains(&(other.id, other.generation)) {
            continue;
        }
        let distance = dist(pos, arena.position_at(j, now));
        if distance > 336.0 || !team_visible(arena, i, j, now)? {
            continue;
        }
        let order = (distance, other.id);
        if best.is_none_or(|(least, _)| order.partial_cmp(&least) == Some(std::cmp::Ordering::Less)) {
            best = Some((order, j));
        }
    }
    let Some((_, next)) = best else {
        return Ok(packets);
    };
    let bonus = Decimal::one().add(&dec(".1").mul(&Decimal::from(cast.hits.len() as i64), &CTX)?, &CTX)?;
    let raw = cast.power.mul(&dec("1.51"), &CTX)?.mul(&bonus, &CTX)?;
    let mut opts = ShootOpts::new(School::Energy);
    opts.target = Some(next);
    opts.through_walls = true;
    opts.attack_key = flight.attack_key.clone();
    opts.context = Some(Box::new(cast));
    let dest = arena.position_at(next, now);
    packets.extend(arena.shoot_with(i, 333_211, pos, dest, now, raw, opts)?);
    Ok(packets)
}

/// `_flight(flight, now)`: the snakes of the channel hit each enemy once; the other
/// projectiles take the generation of their cast.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 333_311 {
        if let Some(cast) = flight.context.as_ref().and_then(|context| context.as_any().downcast_ref::<Bounce>()) {
            flight.source_generation = cast.generation;
        }
        return arena.base_flight(i, flight, now);
    }
    key_hits(&mut flight);
    let span = (flight.finish - flight.begin) as f64;
    let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / span);
    let fraction = (now - flight.begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let camp = arena.actors[i].camp;
    let hits: Vec<(Id, u32)> = match &flight.hits {
        HitSet::Keys(keys) => keys.clone(),
        _ => Vec::new(),
    };
    let mut contacts: Vec<(f64, Id, usize)> = Vec::new();
    for target in 0..arena.actors.len() {
        let other = &arena.actors[target];
        let key = (other.id, other.generation);
        if !other.alive() || other.camp == camp || hits.contains(&key) || arena.is_untargetable(target)? {
            continue;
        }
        if let Some(hit) = arena.actor_contact(start, end, target, flight.previous, now, TANK_CONTACT_RADIUS) {
            contacts.push((hit, key.0, target));
        }
    }
    contacts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let volley = flight
        .context
        .as_ref()
        .and_then(|context| context.as_any().downcast_ref::<VolleyContext>())
        .map(|context| context.token)
        .ok_or_else(|| ArenaError::Failure("a Medusa volley without its context".into()))?;
    let mut packets = Vec::new();
    for (_, _, target) in contacts {
        if arena.projectile_blocked(i, target, now)? {
            packets.push(expired_bullet(flight.id)?);
            return Ok(packets);
        }
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if let HitSet::Keys(keys) = &mut flight.hits {
            keys.push(key);
        }
        let count = {
            let state = state_mut(arena, i)?;
            let Some(entry) = state.volleys.iter_mut().find(|entry| entry.token == volley) else {
                return Err(ArenaError::Failure(format!("no Medusa volley {volley}")));
            };
            let count = match entry.counts.iter_mut().find(|(k, _)| *k == key) {
                Some((_, count)) => {
                    *count += 1;
                    *count - 1
                }
                None => {
                    entry.counts.push((key, 1));
                    0
                }
            };
            count
        };
        let mut raw = flight.raw.clone();
        let mut factor = Decimal::one();
        for _ in 0..count {
            factor = factor.mul(&dec(".75"), &CTX)?;
        }
        raw = raw.mul(&factor, &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Energy))?.0);
        if arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation {
            packets.extend(curse(arena, i, target, now)?);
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

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<MedusaEvent>() else {
        return Err(ArenaError::Failure(format!("not a Medusa event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        MedusaEvent::Regen { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            arena.queue_actor(id, now + 3000, ActorEvent::Kit(Box::new(MedusaEvent::Regen { generation })));
            resource(arena, i, 10)
        }
        MedusaEvent::Channel { token } => {
            let Some(cast) = state(arena, i)?.channel.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            if arena.actors[i].ext.mp < 25 {
                return end_channel(arena, i, now);
            }
            let mut packets = resource(arena, i, -25)?;
            packets.extend(arena.buff(i, 333_301, now, None, Some(500), None)?);
            let (start, dest) = (arena.position_at(i, now), cast.dest);
            let theta = (dest.1 - start.1).atan2(dest.0 - start.0);
            let volley = next_token(arena, i)?;
            {
                let state = state_mut(arena, i)?;
                // The counts of a volley live as long as its snakes (a few seconds).
                state.volleys.retain(|entry| entry.created + 60_000 > now);
                state.volleys.push(Volley {
                    token: volley,
                    created: now,
                    counts: Vec::new(),
                });
            }
            let generation = arena.actors[i].generation;
            let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
            for angle in [-15.0_f64, 0.0, 15.0] {
                let rad = theta + angle.to_radians();
                let end = (
                    start.0 + round_float(600.0 * rad.cos()) as f64,
                    start.1 + round_float(600.0 * rad.sin()) as f64,
                );
                let mut opts = ShootOpts::new(School::Energy);
                opts.through_walls = true;
                opts.context = Some(Box::new(VolleyContext { token: volley, generation }));
                packets.extend(arena.shoot_with(i, 333_311, start, end, now, power.clone(), opts)?);
            }
            arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(MedusaEvent::Channel { token })));
            Ok(packets)
        }
        MedusaEvent::Gaze { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let theta = (cast.dest.1 - start.1).atan2(cast.dest.0 - start.0);
            let mut packets = vec![skill_packet(333_401, start, cast.dest, 0, id, 0)?];
            let camp = arena.actors[i].camp;
            let raw = cast.power.mul(&dec("1.87"), &CTX)?;
            let listed: Vec<Id> = arena.actors.iter().map(|actor| actor.id).collect();
            for target_id in listed {
                let target = arena.must_find(target_id)?;
                if !arena.actors[target].alive()
                    || arena.actors[target].camp == camp
                    || dist(start, arena.position_at(target, now)) > 480.0
                {
                    continue;
                }
                let pos = arena.position_at(target, now);
                let angle = (pos.1 - start.1).atan2(pos.0 - start.0) - theta;
                if angle.sin().atan2(angle.cos()).abs() > 30.0_f64.to_radians() {
                    continue;
                }
                packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::Energy))?.0);
                packets.extend(arena.buff(i, 333_402, now, Some(target_id), None, None)?);
                packets.extend(curse(arena, i, target, now)?);
            }
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
    }
}

/// `handle(message, payload)`: C514 aims the channel.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    if message != 514 {
        return arena.base_handle(i, message, payload, now);
    }
    if state(arena, i)?.channel.is_some() && payload.len() == 8 {
        let scene_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
        let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
        if scene_id == arena.scene_id && (x, y) != arena.position_at(i, arena.clock()) {
            channel_dest(arena, i, (x, y))?;
        }
    }
    Ok(Vec::new())
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 10) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let target = arena.find(target_id);
    if slot == 1 {
        let Some(target) = target else {
            return Ok(Vec::new());
        };
        let victim = &arena.actors[target];
        if state(arena, i)?.e_count == 0
            || !victim.alive()
            || victim.camp == arena.actors[i].camp
            || arena.is_untargetable(target)?
            || dist(start, arena.position_at(target, now)) > 600.0
            || !team_visible(arena, i, target, now)?
        {
            return Ok(Vec::new());
        }
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 3000,
        2 => 0,
        _ => 10000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
        packets.push(cooldown_packet(arena, i, 0)?);
        return Ok(packets);
    }
    if slot == 1 {
        let target = target.ok_or_else(|| ArenaError::Failure("no target".into()))?;
        let recharge = if state(arena, i)?.e_next_charge == 0 {
            Some(now + arena.skill_cooldown(i, 8000, NO_SLOT)?)
        } else {
            None
        };
        let state = state_mut(arena, i)?;
        state.e_count -= 1;
        if let Some(next) = recharge {
            state.e_next_charge = next;
        }
        let raw = power.mul(&dec("1.51"), &CTX)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.target = Some(target);
        opts.through_walls = true;
        opts.context = Some(Box::new(Bounce {
            hits: Vec::new(),
            power,
            generation,
        }));
        let dest = arena.position_at(target, now);
        let mut packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
        packets.push(cooldown_packet(arena, i, 1)?);
        return Ok(packets);
    }
    if slot == 2 {
        let token = next_token(arena, i)?;
        let dest = if dest != start { dest } else { (start.0 + 600.0, start.1) };
        state_mut(arena, i)?.channel = Some(Channel { token, dest, generation });
        arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(MedusaEvent::Channel { token })));
        let mut packets = vec![skill_packet(333_301, start, start, id, id, 0)?];
        for template in 333_301..333_306 {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        packets.push(cooldown_packet(arena, i, 2)?);
        packets.extend(arena.sync_speed(i, now)?);
        return Ok(packets);
    }
    let (origin, stopped) = arena.prepare_displacement(i, now)?;
    arena.actors[i].position = if stopped.is_empty() { start } else { origin };
    arena.actors[i].motion = None;
    let token = next_token(arena, i)?;
    state_mut(arena, i)?.ready = Some(Gaze {
        token,
        dest,
        power,
        generation,
    });
    arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(MedusaEvent::Gaze { token })));
    let mut packets = vec![cooldown_packet(arena, i, 10)?, skill_packet(333_401, start, dest, 0, id, 1)?];
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(stopped);
    Ok(packets)
}

/// `actor.channel is not None` (for the bot kit).
pub(crate) fn channel(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.channel.is_some())
}
