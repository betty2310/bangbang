//! The skills of Elsa (`server/elsa_actions.py`): marked hits, a cap on each incoming
//! attack and five waves that the tank can cancel.

use crate::combat_math::{quantize, HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, Point};
use crate::protocol::{self, Scene, Writer};

use super::super::actor::{scene, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, AttackKey, Callback, Id, Ms, Out, CTX, R};
use super::common::{aimed, enemies, in_cone};
use super::{Action, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Elsa.
pub(crate) const TANK: i64 = 10_000_106;

const NO_SLOT: u8 = u8::MAX;
const CHANNEL_BUFFS: [i64; 5] = [381_303, 381_305, 381_306, 381_307, 381_308];

/// A cast of slot 1 or 2 (`ready` or `channel`).
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub pos: Point,
    pub dest: Point,
    pub power: Decimal,
    pub begin: Ms,
    pub generation: u32,
    /// `id`: the object of the channel.
    pub id: u32,
}

/// The state of an Elsa (`ElsaActions`).
#[derive(Clone, Debug)]
pub(crate) struct Elsa {
    pub ready: Option<Cast>,
    pub channel: Option<Cast>,
    pub r_count: i64,
    pub r_next_charge: Ms,
    /// `hit_caps`, in the order of the dictionary.
    pub hit_caps: Vec<(AttackKey, Decimal)>,
    pub serial: u32,
}
tank_state!(Elsa, |state, shift| {
    shift(&mut state.r_next_charge);
    for cast in [&mut state.ready, &mut state.channel].into_iter().flatten() {
        shift(&mut cast.begin);
    }
});

/// The timed events of an Elsa.
#[derive(Clone, Debug)]
pub(crate) enum ElsaEvent {
    /// `elsa_e`: the prepared E.
    E { token: u32 },
    /// `elsa_ring`: the ring of the R (the cast dictionary).
    Ring { id: u32, pos: Point, power: Decimal },
    /// `elsa_wave`: one wave of the channel.
    Wave { token: u32, index: i64 },
}
tank_state!(ElsaEvent);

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
    limit_hit,
    on_skill_damage,
    on_control,
    flag,
    resume_cooldown,
    resume_actor,
    charge_slots: &[10],
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(381_100),
        1 => Some(381_201),
        2 => Some(381_301),
        10 => Some(381_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Elsa {
        ready: None,
        channel: None,
        r_count: 2,
        r_next_charge: 0,
        hit_caps: Vec::new(),
        serial: 0,
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Elsa> {
    arena.actors[i].state::<Elsa>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Elsa> {
    arena.actors[i].state_mut::<Elsa>()
}

/// `actor.channel is not None` (for the bot kit).
pub(crate) fn channel(arena: &Arena, i: usize) -> R<Option<(Ms, Point)>> {
    Ok(state(arena, i)?.channel.as_ref().map(|cast| (cast.begin, cast.pos)))
}

/// The body of `_cooldown(slot)`: the Space shows the cancel while the channel is on.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let channel = state.channel.as_ref().filter(|_| slot == 2);
    let skill = if channel.is_some() { 381_501 } else { skill };
    let end = channel.map_or(end, |cast| cast.begin + 1000);
    let (count, next) = if slot == 10 { (state.r_count as i8, state.r_next_charge) } else { (-1, 0) };
    Ok(protocol::props(skill as u32, slot, count, end as u64, next as u64))
}

fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let mut body = cooldown_body(arena, i, slot)?;
    body.extend_from_slice(&arena.actors[i].id.to_le_bytes());
    Ok(Out::new(1572, body))
}

/// `_cooldown(slot, True)`: packet 1579 only for object 1.
fn changed_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    if arena.actors[i].id == 1 {
        return Ok(Out::new(1579, cooldown_body(arena, i, slot)?));
    }
    cooldown_packet(arena, i, slot)
}

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(slot, True)` after
/// each `_cooldown(slot)`.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if viewer {
        packets.push(changed_packet(arena, i, slot)?);
    }
    Ok(packets)
}

/// The `channel` and the `ready` parts of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let state = state(arena, i)?;
    let start = arena.position_at(i, now);
    let id = arena.actors[i].id;
    let mut packets = Vec::new();
    if let Some(channel) = &state.channel {
        packets.push(skill_packet(381_301, start, channel.pos, id, 1)?);
    }
    if let Some(ready) = &state.ready {
        packets.push(skill_packet(381_201, start, ready.dest, id, 1)?);
    }
    Ok(packets)
}

fn skill_packet(skill: i64, start: Point, dest: Point, owner: Id, ready: u8) -> R<Out> {
    scene(Scene {
        skills: vec![protocol::skill_event(skill as u32, start, dest, 0, owner, ready)?],
        ..Default::default()
    })
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let state = state_mut(arena, i)?;
    state.ready = None;
    state.channel = None;
    state.hit_caps.clear();
    let mut packets = vec![changed_packet(arena, i, 2)?];
    for template in 381_101..381_106 {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    Ok(packets)
}

/// `limit_hit(key, amount, now)`: one attack takes at most 15% of the HP.
fn limit_hit(arena: &mut Arena, i: usize, key: &AttackKey, amount: Decimal, _now: Ms) -> R<Decimal> {
    let cap = quantize(&arena.actors[i].max_hp.mul(&dec(".15"), &CTX)?)?;
    let state = state_mut(arena, i)?;
    let remaining = state.hit_caps.iter().find(|(k, _)| k == key).map_or(cap, |(_, v)| v.clone());
    let allowed = Decimal::py_min(&amount, &remaining).clone();
    let left = remaining.sub(&allowed, &CTX)?;
    match state.hit_caps.iter_mut().find(|(k, _)| k == key) {
        Some(item) => item.1 = left,
        None => state.hit_caps.push((key.clone(), left)),
    }
    Ok(allowed)
}

/// `_mark(target, now)`.
fn mark(arena: &mut Arena, i: usize, target: Id, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in 381_111..381_117 {
        packets.extend(arena.buff(i, template, now, Some(target), Some(2000), None)?);
    }
    Ok(packets)
}

fn on_skill_damage(arena: &mut Arena, i: usize, source: usize, hit: &HitResult, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[i].alive() || hit.hp_loss <= Decimal::zero() {
        return Ok(Vec::new());
    }
    let source_id = arena.actors[source].id;
    let mut packets = mark(arena, i, source_id, now)?;
    packets.extend(arena.buff(i, 381_121, now, None, None, None)?);
    packets.extend(arena.buff(i, 381_122, now, None, None, None)?);
    Ok(packets)
}

/// `_hit(target, raw, now)`.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: &Decimal, now: Ms) -> R<Vec<Out>> {
    let id = arena.actors[i].id;
    let target_id = arena.actors[target].id;
    let marked = arena.has(target, 381_114, now) && arena.buff_from(target, 381_114, id);
    let raw = if marked { raw.mul(&dec("1.5"), &CTX)? } else { raw.clone() };
    let (mut packets, lost) = arena.damage(i, &raw, now, target, School::Energy, false, None)?;
    if lost {
        packets.extend(mark(arena, i, target_id, now)?);
        if marked && arena.rng.random() < 0.25 {
            packets.extend(arena.buff(i, 381_131, now, Some(target_id), None, None)?);
            if arena.has(target, 381_131, now) {
                packets.extend(arena.buff(i, 381_132, now, Some(target_id), Some(500), None)?);
            }
        }
    }
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.channel.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.channel.is_some() || arena.base_blocked(i, action, now)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    state(arena, i).is_ok_and(|state| match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Channel => state.channel.is_some(),
        _ => false,
    })
}

fn stop_packet(id: Id, skill: u32) -> Out {
    let mut writer = Writer::new();
    writer.u32(id).u32(skill);
    Out::new(1583, writer.finish())
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if state(arena, i)?.ready.is_some() {
        packets.push(stop_packet(id, 381_201));
        state_mut(arena, i)?.ready = None;
    }
    if let Some(channel) = state(arena, i)?.channel.clone() {
        packets.extend(arena.remove_object(channel.id, false)?);
        state_mut(arena, i)?.channel = None;
        packets.push(stop_packet(id, 381_301));
        for template in CHANNEL_BUFFS {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.push(changed_packet(arena, i, 2)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `int(row.get('fEffectValB', 0))` and `row['nEffectType']` of a buff.
fn control_row(arena: &Arena, template: i64) -> R<(String, Option<i64>)> {
    let row = arena.buff_row(template)?;
    let effect = row.get("nEffectType").unwrap_or("").to_string();
    Ok((effect, row.int_or("fEffectValB", 0).ok()))
}

fn on_control(arena: &mut Arena, i: usize, _source: usize, template: i64, now: Ms) -> R<Vec<Out>> {
    let (effect, mask) = control_row(arena, template)?;
    let mask = mask.ok_or_else(|| ArenaError::Failure(format!("int(fEffectValB) of the buff {template}")))?;
    let state = state(arena, i)?;
    let blocked = (state.ready.is_some() && (mask == 0 || mask & 2 != 0))
        || (state.channel.is_some() && (mask == 0 || mask & 4 != 0));
    if matches!(effect.as_str(), "35" | "66") && blocked {
        return arena.interrupt(i, now);
    }
    Ok(Vec::new())
}

/// `_silences_space(template)`.
fn silences_space(arena: &Arena, template: i64) -> R<bool> {
    let row = arena.buff_row(template)?;
    if !matches!(row.get("nEffectType"), Some("35" | "66")) {
        return Ok(false);
    }
    let mask = row.int_or("fEffectValB", 0)?;
    Ok(mask == 0 || mask & 4 != 0)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    loop {
        let next = state(arena, i)?.r_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = (state(arena, i)?.r_count + 1).min(2);
        state_mut(arena, i)?.r_count = count;
        let next = if count < 2 { next + arena.skill_cooldown(i, 8000, NO_SLOT)? } else { 0 };
        state_mut(arena, i)?.r_next_charge = next;
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 1, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    // The first-second self lock must not cancel the channel itself.
    if state(arena, i)?.channel.is_some() {
        let id = arena.actors[i].id;
        let own: Vec<(i64, Ms)> = arena
            .active_buffs
            .iter()
            .filter(|((owner, _), _)| *owner == id)
            .map(|((_, template), (_, end))| (*template, *end))
            .collect();
        let mut silenced = false;
        for (template, end) in own {
            if end > now && !matches!(template, 381_305 | 381_308) && silences_space(arena, template)? {
                silenced = true;
                break;
            }
        }
        if silenced {
            packets.extend(arena.interrupt(i, now)?);
        }
    }
    let live: Vec<AttackKey> = arena
        .pending
        .events()
        .iter()
        .filter_map(|event| match &event.payload {
            Callback::Actor(_, ActorEvent::Flight(flight)) => flight.attack_key.clone(),
            _ => None,
        })
        .collect();
    state_mut(arena, i)?.hit_caps.retain(|(key, _)| live.contains(key));
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ElsaEvent>().cloned() else {
        return Err(ArenaError::Failure(format!("not an Elsa event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event {
        ElsaEvent::E { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            state_mut(arena, i)?.ready = None;
            let start = arena.position_at(i, now);
            let mut packets = arena.sync_speed(i, now)?;
            packets.push(skill_packet(381_201, start, cast.dest, id, 0)?);
            let raw = cast.power.mul(&dec("1.88"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if !in_cone(arena.position_at(target, now), start, cast.dest, 360.0, 60.0) {
                    continue;
                }
                packets.extend(hit(arena, i, target, &raw, now)?);
                if arena.pk.finished {
                    return Ok(packets);
                }
                if arena.actors[target].alive() {
                    let pos = arena.position_at(target, now);
                    let dest = aimed(start, pos, dist(start, pos) + 216.0, true);
                    let target_id = arena.actors[target].id;
                    if !arena.cc_immune(target, now, false)? {
                        arena.set_motion(target, pos, dest, 480, now, 1)?;
                        let motion = arena.actors[target].motion;
                        if let Some(motion) = motion {
                            arena.actors[target].forced_until = motion.end;
                        }
                        let end = motion.map_or(dest, |motion| motion.dest);
                        packets.push(scene(Scene {
                            moves: vec![protocol::move_event(end, 480, 1, target_id)?],
                            ..Default::default()
                        })?);
                    }
                    packets.extend(arena.buff(i, 381_203, now, Some(target_id), None, None)?);
                    packets.extend(arena.buff(i, 381_204, now, Some(target_id), None, None)?);
                }
            }
            Ok(packets)
        }
        ElsaEvent::Ring { id: object, pos, power } => {
            let mut packets = arena.remove_object(object, false)?;
            let (ident, packet) = arena.add_object(i, 381_403, pos)?;
            packets.push(packet);
            arena.queue_actor(id, now + 1000, ActorEvent::ObjectExpire(ident));
            let raw = power.mul(&dec("2.37"), &CTX)?;
            for target in enemies(arena, i, true)? {
                let distance = dist(pos, arena.position_at(target, now));
                if distance > 168.0 {
                    continue;
                }
                let target_id = arena.actors[target].id;
                if distance > 72.0 {
                    packets.extend(arena.buff(i, 381_412, now, Some(target_id), None, None)?);
                }
                packets.extend(hit(arena, i, target, &raw, now)?);
                if distance > 72.0 && arena.has(target, 381_412, now) {
                    packets.extend(arena.buff(i, 381_415, now, Some(target_id), None, None)?);
                }
            }
            Ok(packets)
        }
        ElsaEvent::Wave { token, index } => {
            let Some(cast) = state(arena, i)?.channel.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            let mut packets = Vec::new();
            if index == 1 {
                packets.extend(arena.remove_object(cast.id, false)?);
                let (ident, packet) = arena.add_object(i, 381_302, cast.pos)?;
                if let Some(channel) = state_mut(arena, i)?.channel.as_mut() {
                    channel.id = ident;
                }
                packets.push(packet);
            }
            let raw = cast.power.mul(&dec("1.77"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if dist(cast.pos, arena.position_at(target, now)) > 216.0 {
                    continue;
                }
                let building = matches!(arena.actors[target].info.npc_template, Some(20017 | 20006));
                let raw = if building { raw.mul(&dec(".25"), &CTX)? } else { raw.clone() };
                packets.extend(hit(arena, i, target, &raw, now)?);
            }
            if index == 5 {
                packets.extend(arena.interrupt(i, now)?);
            } else {
                arena.queue_actor(id, now + 750, ActorEvent::Kit(Box::new(ElsaEvent::Wave { token, index: index + 1 })));
            }
            Ok(packets)
        }
    }
}

fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot == 2 {
        if let Some(channel) = &state(arena, i)?.channel {
            if now >= channel.begin + 1000 {
                return arena.interrupt(i, now);
            }
            return Ok(Vec::new());
        }
    }
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| now < end)
    {
        return Ok(Vec::new());
    }
    if (slot == 10 && state(arena, i)?.r_count == 0) || (matches!(slot, 0 | 1) && start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 6000,
        2 => 25000,
        _ => 4000,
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
    let token = {
        let state = state_mut(arena, i)?;
        state.serial += 1;
        state.serial
    };
    let id = arena.actors[i].id;
    let mut cast = Cast {
        token,
        pos: aimed(start, dest, 600.0, false),
        dest,
        power,
        begin: now,
        generation: arena.actors[i].generation,
        id: 0,
    };
    if slot == 10 {
        state_mut(arena, i)?.r_count -= 1;
        if state(arena, i)?.r_next_charge == 0 {
            let next = now + arena.skill_cooldown(i, 8000, NO_SLOT)?;
            state_mut(arena, i)?.r_next_charge = next;
        }
        let (ident, packet) = arena.add_object(i, 381_401, cast.pos)?;
        let event = ElsaEvent::Ring {
            id: ident,
            pos: cast.pos,
            power: cast.power,
        };
        arena.queue_actor(id, now + 650, ActorEvent::Kit(Box::new(event)));
        return Ok(vec![packet, cooldown_packet(arena, i, 10)?]);
    }
    let (body, handoff) = arena.prepare_displacement(i, now)?;
    let body = if handoff.is_empty() { start } else { body };
    arena.actors[i].position = body;
    arena.actors[i].motion = None;
    let mut packets = vec![skill_packet(skill, start, dest, id, 1)?];
    if slot == 1 {
        state_mut(arena, i)?.ready = Some(cast);
        arena.queue_actor(id, now + 200, ActorEvent::Kit(Box::new(ElsaEvent::E { token })));
    } else {
        let (ident, packet) = arena.add_object(i, 381_301, cast.pos)?;
        cast.id = ident;
        state_mut(arena, i)?.channel = Some(cast);
        packets.push(packet);
        for template in CHANNEL_BUFFS {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        arena.queue_actor(id, now + 750, ActorEvent::Kit(Box::new(ElsaEvent::Wave { token, index: 1 })));
    }
    packets.push(if slot == 2 { changed_packet(arena, i, 2)? } else { cooldown_packet(arena, i, slot)? });
    packets.extend(arena.sync_speed(i, now)?);
    packets.extend(handoff);
    Ok(packets)
}
