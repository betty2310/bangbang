//! The skills of the Kirito tank (`server/kirito_actions.py`).

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};

use super::super::actor::Stat;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, AttackKey, Flight, Id, Motion, Ms, Out, CTX, R};
use super::batch05::{end_skill, key_hits, move_packet, skill_packet, stop_packet};
use super::common::{aimed, enemies, in_strip, piercing_step};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Kirito.
pub(crate) const TANK: i64 = 10_000_096;

/// `ready`: the blink of slot 10 before Kirito vanishes.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it. The
    /// vanish of the blink is the same dictionary, so it has the same token.
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub visual_object: u32,
}

/// `dash`: the dash of slot 1.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub previous: Ms,
    pub end: Ms,
    pub dest: Point,
    pub hits: Vec<(Id, u32)>,
    pub power: Decimal,
    pub wall: bool,
}

/// `vanish`: Kirito is gone (slot 2, or slot 10 after the blink).
#[derive(Clone, Debug)]
pub(crate) struct Vanish {
    pub token: u32,
    pub slot: u8,
    pub start: Point,
    pub dest: Point,
    pub power: Decimal,
    pub objects: Vec<u32>,
    /// `end` of slot 2 (0 for slot 10).
    pub end: Ms,
    /// `silenced`: `None` for the vanish of slot 10, which has no such key.
    pub silenced: Option<Vec<(Id, u32)>>,
    pub was_untargetable: bool,
    pub was_immune: bool,
}

/// The state of a Kirito (`KiritoActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Kirito {
    pub ready: Option<Ready>,
    pub dash: Option<Dash>,
    pub vanish: Option<Vanish>,
    pub passive_ready_at: Ms,
    pub serial: u32,
}
tank_state!(Kirito, |state, shift| {
    shift(&mut state.passive_ready_at);
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.previous);
        shift(&mut dash.end);
    }
    if let Some(vanish) = &mut state.vanish {
        shift(&mut vanish.end);
    }
});

/// The timed events of a Kirito.
#[derive(Clone, Debug)]
pub(crate) enum KiritoEvent {
    /// `kirito_arrival_visual`.
    ArrivalVisual { token: u32, visual_object: u32 },
    /// `kirito_wall`: a carried target.
    Wall {
        target: Id,
        target_generation: u32,
        source_generation: u32,
        power: Decimal,
        end: Ms,
        motion: Option<Motion>,
        wall: bool,
    },
    /// `kirito_dash`.
    Dash { token: u32 },
    /// `kirito_blink`.
    Blink { token: u32 },
    /// `kirito_land`.
    Land { token: u32 },
    /// `kirito_cut`.
    Cut { token: u32, index: u8 },
    /// `kirito_final`.
    Final { token: u32 },
}
tank_state!(KiritoEvent, |event, shift| {
    if let KiritoEvent::Wall { end, motion, .. } = event {
        shift(end);
        if let Some(motion) = motion {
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
    flight,
    interrupt,
    update,
    on_spawn,
    handle,
    blocked,
    speed,
    cc_immune,
    reject_buff,
    remove_buff,
    prevent_lethal_hit,
    commit_hp,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(371_100),
        1 => Some(371_201),
        2 => Some(371_301),
        10 => Some(371_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(Kirito::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Kirito> {
    arena.actors[i].state::<Kirito>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Kirito> {
    arena.actors[i].state_mut::<Kirito>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

/// `info['untargetable'] = untargetable; info['damage_immune'] = immune`.
fn write_info(arena: &mut Arena, i: usize, untargetable: bool, immune: bool) {
    let ext = &mut arena.actors[i].ext;
    ext.untargetable = untargetable;
    ext.damage_immune = immune;
    ext.info_written = true;
}

/// The body of `_cooldown(slot)`: the empowered basic has its own skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 0 && arena.has(i, 371_121, arena.clock()) { 371_131 } else { skill };
    Ok(crate::protocol::props(skill as u32, slot, -1, end as u64, 0))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(0, True)` after the
/// packet of slot 0.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = vec![cooldown_packet(arena, i, slot)?];
    if viewer && slot == 0 {
        packets.push(changed_packet(arena, i, slot)?);
    }
    Ok(packets)
}

/// The `ready` part of the presentations of `resume_packets`.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    Ok(vec![skill_packet(371_401, arena.position_at(i, now), ready.dest, 0, arena.actors[i].id, 1)?])
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 371_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 371_102, now, None, None, None)?);
    packets.push(changed_packet(arena, i, 0)?);
    Ok(packets)
}

/// `_rescue(now)`: the passive rejects a lethal hit.
fn rescue(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.passive_ready_at = now + 30000;
    arena.actors[i].set_cooldown(1, 0);
    arena.actors[i].set_cooldown(10, 0);
    let mut packets = arena.buff(i, 371_111, now, None, None, None)?;
    packets.extend(arena.buff(i, 371_113, now, None, None, None)?);
    packets.push(cooldown_packet(arena, i, 1)?);
    packets.push(cooldown_packet(arena, i, 10)?);
    packets.push(arena.hp_packet(i)?);
    Ok(packets)
}

fn prevent_lethal_hit(arena: &mut Arena, i: usize, hit: &HitResult, now: Ms) -> R<Option<Vec<Out>>> {
    if arena.actors[i].alive() && hit.hp_after.is_zero() && now >= state(arena, i)?.passive_ready_at {
        return Ok(Some(rescue(arena, i, now)?));
    }
    Ok(None)
}

fn commit_hp(arena: &mut Arena, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
    if arena.actors[i].alive() && hp.is_zero() && now >= state(arena, i)?.passive_ready_at {
        return rescue(arena, i, now);
    }
    arena.base_commit_hp(i, hp, now, critical)
}

/// `_empower(now)`: the next basic attack is a burst.
fn empower(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for template in [371_121, 371_122, 371_123, 371_124] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.push(changed_packet(arena, i, 0)?);
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 371_121 {
        packets.extend(arena.base_remove_buff(i, 371_122, now, false)?);
        packets.push(changed_packet(arena, i, 0)?);
    }
    if template == 371_111 && expired && arena.actors[i].alive() {
        packets.extend(arena.buff(i, 371_114, now, None, None, None)?);
    }
    Ok(packets)
}

/// `_hit(target, raw, now, school=)`: a hit that takes HP empowers the next basic.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: Decimal, now: Ms, school: School) -> R<Vec<Out>> {
    let (mut packets, lost) = arena.damage_with(i, raw, now, DamageOpts::new(target, school))?;
    if lost && arena.actors[i].alive() {
        packets.extend(empower(arena, i, now)?);
    }
    Ok(packets)
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.vanish.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.vanish.is_some() || state.dash.is_some() || arena.base_blocked(i, action, now)?)
}

fn reject_buff(arena: &mut Arena, i: usize, _template: i64, source: usize, _: Ms) -> R<bool> {
    Ok(state(arena, i)?.vanish.is_some() && arena.actors[source].camp != arena.actors[i].camp)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.vanish.is_some() || arena.base_cc_immune(i, now, slow)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    let Ok(state) = state(arena, i) else { return false };
    match flag {
        Flag::Ready => state.ready.is_some(),
        Flag::Dash => state.dash.is_some(),
        _ => false,
    }
}

/// `_end_vanish(now)`: Kirito comes back.
fn end_vanish(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let Some(cast) = state_mut(arena, i)?.vanish.take() else {
        return Ok(Vec::new());
    };
    write_info(arena, i, cast.was_untargetable, cast.was_immune);
    let mut packets = Vec::new();
    for template in [371_306, 371_401, 371_302] {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    // The Space silence lasts only while Kirito is gone, also when he dies early.
    let id = arena.actors[i].id;
    for (ident, generation) in cast.silenced.iter().flatten() {
        let Some(target) = arena.find(*ident) else { continue };
        let victim = &arena.actors[target];
        if victim.alive() && victim.generation == *generation && victim.buff_sources.get(&50_349) == Some(&id) {
            packets.extend(arena.remove_buff(target, 50_349, now)?);
        }
    }
    for ident in cast.objects {
        packets.extend(arena.remove_object(ident, true)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let alive = arena.actors[i].alive();
    if state(arena, i)?.vanish.is_some() && alive {
        return Ok(Vec::new());
    }
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if state_mut(arena, i)?.ready.take().is_some() {
        packets.push(end_skill(id, 371_401));
    }
    if state_mut(arena, i)?.dash.take().is_some() {
        let position = arena.position_at(i, now);
        let actor = &mut arena.actors[i];
        actor.position = position;
        actor.motion = None;
        actor.forced_until = now;
        packets.extend(arena.remove_buff(i, 371_201, now)?);
    }
    if !alive {
        packets.extend(end_vanish(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 10, now)? {
        packets.extend(arena.interrupt(i, now)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `handle(message, payload)`: 514 steers the cuts of the Space.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    let vanished = state(arena, i)?.vanish.as_ref().is_some_and(|vanish| vanish.slot == 2);
    if message == 514 && payload.len() >= 8 && vanished {
        if now >= arena.pk.end {
            return Ok(Vec::new());
        }
        if u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]) == arena.scene_id {
            let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
            let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
            if let Some(vanish) = &mut state_mut(arena, i)?.vanish {
                vanish.dest = (x, y);
            }
        }
        return Ok(Vec::new());
    }
    arena.base_handle(i, message, payload, now)
}

/// `_blade(flight, target, now)`.
fn blade(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    let current = actor.alive() && flight.source_generation == actor.generation;
    let burst = flight.template == 371_131;
    let mut opts = DamageOpts::new(target, School::Physical).basic(true);
    if burst && current {
        opts.lifesteal = dec(".25");
    }
    let (mut packets, lost) = arena.damage_with(i, flight.raw.clone(), now, opts)?;
    if lost && current && burst {
        packets.extend(arena.buff(i, 371_132, now, None, None, None)?);
    }
    Ok(packets)
}

fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    key_hits(&mut flight);
    piercing_step(arena, i, flight, now, false, 36.0, |arena, flight, target, now| {
        blade(arena, i, flight, target, now)
    })
}

/// `_carry(target, cast, now)`: the dash carries a target to its end.
fn carry(arena: &mut Arena, i: usize, target: usize, dest: Point, wall: bool, power: &Decimal, now: Ms) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || arena.cc_immune(target, now, false)? {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let current = arena.position_at(target, now);
    let start = arena.stop_position(target, now);
    let mut dest = dest;
    let contact = arena.map.wall_contact(start, dest, 36.0, &[], false);
    if let Some(contact) = contact {
        let fraction = contact - 0.0001;
        dest = point_at(start, dest, if 0.0 < fraction { fraction } else { 0.0 });
    }
    if start != current {
        arena.actors[target].position = start;
        arena.actors[target].motion = None;
    }
    let mut packets = arena.interrupt(target, now)?;
    if start != current {
        packets.push(stop_packet(arena, target_id, start)?);
    }
    let duration = arena.set_motion(target, start, dest, 1200, now, 1)?;
    arena.actors[target].forced_until = now + duration;
    let carried = KiritoEvent::Wall {
        target: target_id,
        target_generation: arena.actors[target].generation,
        source_generation: arena.actors[i].generation,
        power: power.clone(),
        end: now + duration,
        motion: arena.actors[target].motion,
        wall: wall || contact.is_some(),
    };
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(carried)));
    packets.extend(arena.buff(i, 371_221, now, Some(target_id), None, None)?);
    let to = arena.actors[target].motion.map_or(start, |motion| motion.dest);
    packets.push(move_packet(to, 1200, 1, target_id)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<KiritoEvent>() else {
        return Err(ArenaError::Failure(format!("not a Kirito event: {event:?}")));
    };
    match event.clone() {
        KiritoEvent::ArrivalVisual { token, visual_object } => {
            // 371411's body is intentionally blank: the arrival windup is
            // its native remove movie. Cancelled/dead casts only expire it.
            let current = state(arena, i)?.vanish.as_ref().is_some_and(|vanish| vanish.token == token);
            let destroyed = current && arena.actors[i].alive();
            arena.remove_object(visual_object, destroyed)
        }
        KiritoEvent::Wall {
            target,
            target_generation,
            source_generation,
            power,
            end,
            motion,
            wall,
        } => {
            let target = arena.must_find(target)?;
            if !arena.actors[target].alive() || arena.actors[target].generation != target_generation {
                return Ok(Vec::new());
            }
            if arena.actors[target].motion != motion {
                // `accept_water_reclip` needs the water wall of Thuy Tinh, which this
                // engine does not have: a changed motion ends the carry.
                return arena.remove_buff(target, 371_221, now);
            }
            if now < end {
                let id = arena.actors[i].id;
                let next = KiritoEvent::Wall {
                    target: arena.actors[target].id,
                    target_generation,
                    source_generation,
                    power,
                    end,
                    motion,
                    wall,
                };
                arena.queue_actor(id, (now + 20).min(end), ActorEvent::Kit(Box::new(next)));
                return Ok(Vec::new());
            }
            let mut packets = arena.remove_buff(target, 371_221, now)?;
            if wall {
                let raw = power.mul(&dec("1.45"), &CTX)?;
                packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Physical))?.0);
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 371_232, now, Some(target_id), None, None)?);
                if arena.actors[i].alive() && arena.actors[i].generation == source_generation {
                    packets.extend(arena.restore_hp(i, &power, now)?);
                    packets.extend(empower(arena, i, now)?);
                }
            }
            Ok(packets)
        }
        KiritoEvent::Dash { token } => dash_step(arena, i, now, token),
        KiritoEvent::Blink { token } => blink(arena, i, now, token),
        KiritoEvent::Land { token } => {
            let Some(cast) = state(arena, i)?.vanish.clone().filter(|vanish| vanish.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            let mut packets = end_vanish(arena, i, now)?;
            let raw = cast.power.mul(&dec("1.27"), &CTX)?;
            for target in enemies(arena, i, true)? {
                if dist(cast.dest, arena.position_at(target, now)) <= 144.0 {
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 371_405, now, Some(target_id), None, None)?);
                    packets.extend(hit(arena, i, target, raw.clone(), now, School::Physical)?);
                }
            }
            Ok(packets)
        }
        KiritoEvent::Cut { token, index } => cut(arena, i, now, token, index),
        KiritoEvent::Final { token } => final_cut(arena, i, now, token),
    }
}

/// `kirito_dash`: the dash hits each enemy once and carries it.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let mut packets = Vec::new();
    if let Some(motion) = arena.actors[i].motion {
        if motion.dest != cast.dest {
            cast.dest = motion.dest;
            cast.wall = true;
        }
    }
    let save = |arena: &mut Arena, cast: &Dash| -> R<()> {
        if let Some(dash) = state_mut(arena, i)?.dash.as_mut().filter(|dash| dash.token == token) {
            *dash = cast.clone();
        }
        Ok(())
    };
    save(arena, &cast)?;
    for target in enemies(arena, i, false)? {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if cast.hits.contains(&key) || arena.actor_contact(start, end, target, cast.previous, now, 36.0).is_none() {
            continue;
        }
        cast.hits.push(key);
        save(arena, &cast)?;
        packets.extend(hit(arena, i, target, cast.power.clone(), now, School::Physical)?);
        if arena.pk.finished {
            break;
        }
        packets.extend(carry(arena, i, target, cast.dest, cast.wall, &cast.power, now)?);
    }
    let done = match arena.actors[i].motion {
        None => true,
        Some(motion) => now >= motion.end || now >= cast.end,
    };
    if done {
        state_mut(arena, i)?.dash = None;
        packets.extend(arena.remove_buff(i, 371_201, now)?);
    } else {
        cast.previous = now;
        save(arena, &cast)?;
        arena.queue_actor(id, (now + 20).min(cast.end), ActorEvent::Kit(Box::new(KiritoEvent::Dash { token })));
    }
    Ok(packets)
}

/// `kirito_blink`: Kirito blinks and vanishes before the landing.
fn blink(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let id = arena.actors[i].id;
    let start = arena.position_at(i, now);
    let dest = arena.blink_destination(i, start, cast.dest);
    let actor = &mut arena.actors[i];
    actor.position = dest;
    actor.motion = None;
    actor.forced_until = now;
    let (was_untargetable, was_immune) = (actor.ext.untargetable, actor.ext.damage_immune);
    state_mut(arena, i)?.vanish = Some(Vanish {
        token,
        slot: 10,
        start,
        dest,
        power: cast.power,
        objects: Vec::new(),
        end: 0,
        silenced: None,
        was_untargetable,
        was_immune,
    });
    write_info(arena, i, true, true);
    let mut packets = arena.buff(i, 371_401, now, None, None, None)?;
    packets.push(move_packet(dest, 0, 5, id)?);
    let (ident, packet) = arena.add_object(i, 371_402, start)?;
    packets.push(packet);
    arena.queue_actor(id, now + 700, ActorEvent::ObjectExpire(ident));
    let (ident, packet) = arena.add_object(i, 371_404, dest)?;
    packets.push(packet);
    if let Some(vanish) = &mut state_mut(arena, i)?.vanish {
        vanish.objects.push(ident);
    }
    arena.queue_actor(id, now + 500, ActorEvent::Kit(Box::new(KiritoEvent::Land { token })));
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `kirito_cut`: one of the fifteen cuts of the Space.
fn cut(arena: &mut Arena, i: usize, now: Ms, token: u32, index: u8) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.vanish.clone().filter(|vanish| vanish.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let mut targets = Vec::new();
    for target in enemies(arena, i, true)? {
        if dist(cast.start, arena.position_at(target, now)) <= 216.0 {
            targets.push(target);
        }
    }
    let mut packets = Vec::new();
    let count = Decimal::from(targets.len() as i64);
    for &target in &targets {
        // Turrets and bases take 25% of each cut.
        let building = arena.actors[target].info.map_turret;
        let share = cast.power.mul(&dec(".4"), &CTX)?.div(&count, &CTX)?;
        let raw = share.mul(&if building { dec(".25") } else { Decimal::one() }, &CTX)?;
        packets.extend(hit(arena, i, target, raw, now, School::Physical)?);
        let target_id = arena.actors[target].id;
        for template in [371_312, 371_313, 371_314] {
            packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
        }
        let key = (target_id, arena.actors[target].generation);
        let silenced = state(arena, i)?
            .vanish
            .as_ref()
            .filter(|vanish| vanish.token == token)
            .and_then(|vanish| vanish.silenced.as_ref())
            .is_some_and(|silenced| silenced.contains(&key));
        if !silenced && !arena.actors[target].info.map_object {
            // Generic silence: skills are locked until Kirito returns, basic shots stay free.
            if let Some(list) = state_mut(arena, i)?
                .vanish
                .as_mut()
                .filter(|vanish| vanish.token == token)
                .and_then(|vanish| vanish.silenced.as_mut())
            {
                list.push(key);
            }
            packets.extend(arena.buff(i, 50_349, now, Some(target_id), Some(cast.end - now), None)?);
        }
    }
    if index < 14 {
        let next = KiritoEvent::Cut { token, index: index + 1 };
        arena.queue_actor(id, now + 100, ActorEvent::Kit(Box::new(next)));
    }
    if index == 14 {
        packets.push(skill_packet(371_321, cast.start, cast.dest, 0, id, 1)?);
    }
    Ok(packets)
}

/// `kirito_final`: the last cut of the Space along its line.
fn final_cut(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    if !state(arena, i)?.vanish.as_ref().is_some_and(|vanish| vanish.token == token) || !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    // The dictionary of the cast keeps its last aim; `_end_vanish` drops only the reference.
    let cast = state(arena, i)?.vanish.clone().ok_or_else(|| ArenaError::Failure("no vanish".into()))?;
    let mut packets = end_vanish(arena, i, now)?;
    let (start, dest) = (cast.start, cast.dest);
    let mut targets = Vec::new();
    for target in enemies(arena, i, true)? {
        if in_strip(arena.position_at(target, now), start, dest, 224.0, 300.0) {
            targets.push(target);
        }
    }
    packets.push(skill_packet(371_321, start, dest, 0, id, 0)?);
    let count = Decimal::from(targets.len() as i64);
    for &target in &targets {
        let victim = &arena.actors[target];
        let missing = victim.max_hp.sub(&victim.hp, &CTX)?;
        let raw = cast.power.mul(&dec("1.75"), &CTX)?.div(&count, &CTX)?;
        packets.extend(hit(arena, i, target, raw, now, School::Physical)?);
        let raw = missing.mul(&dec(".2"), &CTX)?.div(&count, &CTX)?;
        packets.extend(hit(arena, i, target, raw, now, School::True)?);
        let target_id = arena.actors[target].id;
        packets.extend(arena.buff(i, 371_305, now, Some(target_id), None, None)?);
        packets.extend(arena.buff(i, 371_307, now, Some(target_id), None, None)?);
    }
    let (ident, packet) = arena.add_object(i, 371_308, start)?;
    arena.queue_actor(id, now + 100, ActorEvent::ObjectExpire(ident));
    packets.push(packet);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked(i, false, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if ((slot == 0 || slot == 1) && start == dest) || (slot == 10 && (!arena.map.inside(dest) || dist(start, dest) > 360.0)) {
        return Ok(Vec::new());
    }
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let power = arena.combat_stat(i, Stat::Attack, now)?;
    let mut packets = Vec::new();
    let mut correction = Vec::new();
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 6000,
        2 => 25000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    if slot == 0 {
        let enhanced = arena.has(i, 371_121, now);
        let key = AttackKey::Attack(id, generation, 371_100, arena.new_id(2));
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        opts.attack_key = Some(key.clone());
        packets.extend(arena.shoot_with(i, 371_100, start, dest, now, power.clone(), opts)?);
        if enhanced {
            let angle = (dest.1 - start.1).atan2(dest.0 - start.0);
            let raw = power.mul(&dec(".75"), &CTX)?;
            for degrees in [-144.0f64, -72.0, 72.0, 144.0] {
                let a = angle + degrees.to_radians();
                let end = (
                    round_float(start.0 + 480.0 * a.cos()) as f64,
                    round_float(start.1 + 480.0 * a.sin()) as f64,
                );
                let mut opts = ShootOpts::new(School::Physical);
                opts.basic = true;
                opts.attack_key = Some(key.clone());
                packets.extend(arena.shoot_with(i, 371_131, start, end, now, raw.clone(), opts)?);
            }
            packets.extend(arena.remove_buff(i, 371_121, now)?);
        }
    } else if slot == 1 {
        let dest = aimed(start, dest, 336.0, true);
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        let mut dest = dest;
        let contact = arena.map.wall_contact(body, dest, 36.0, &[], false);
        if let Some(contact) = contact {
            let fraction = contact - 0.0001;
            dest = point_at(body, dest, if 0.0 < fraction { fraction } else { 0.0 });
        }
        let requested = dest;
        let duration = arena.set_motion(i, body, dest, 1200, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let end = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.dash = Some(Dash {
            token,
            previous: now,
            end: now + duration,
            dest: end,
            hits: Vec::new(),
            power,
            wall: contact.is_some() || dist(requested, end) > 0.1,
        });
        arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(KiritoEvent::Dash { token })));
        packets.extend(arena.buff(i, 371_201, now, None, Some(duration), None)?);
        packets.extend(stopped);
        packets.push(move_packet(end, 1200, 3, id)?);
    } else if slot == 2 {
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        correction = stopped;
        let aim = if dest != start && dest != (0.0, 0.0) { dest } else { (start.0 + 224.0, start.1) };
        let token = next_token(arena, i)?;
        let ext = &arena.actors[i].ext;
        let (was_untargetable, was_immune) = (ext.untargetable, ext.damage_immune);
        state_mut(arena, i)?.vanish = Some(Vanish {
            token,
            slot: 2,
            start,
            dest: aim,
            power,
            objects: Vec::new(),
            end: now + 1500,
            silenced: Some(Vec::new()),
            was_untargetable,
            was_immune,
        });
        write_info(arena, i, true, true);
        packets.extend(arena.buff(i, 371_306, now, None, None, None)?);
        packets.extend(arena.buff(i, 371_302, now, None, Some(1500), None)?);
        let (ident, packet) = arena.add_object(i, 371_301, start)?;
        if let Some(vanish) = &mut state_mut(arena, i)?.vanish {
            vanish.objects.push(ident);
        }
        packets.push(packet);
        arena.queue_actor(id, now, ActorEvent::Kit(Box::new(KiritoEvent::Cut { token, index: 0 })));
        arena.queue_actor(id, now + 1500, ActorEvent::Kit(Box::new(KiritoEvent::Final { token })));
        packets.extend(arena.sync_speed(i, now)?);
    } else {
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        correction = stopped;
        let token = next_token(arena, i)?;
        let (ident, packet) = arena.add_object(i, 371_411, dest)?;
        packets.push(packet);
        state_mut(arena, i)?.ready = Some(Ready {
            token,
            dest,
            power,
            visual_object: ident,
        });
        arena.queue_actor(
            id,
            now + 450,
            ActorEvent::Kit(Box::new(KiritoEvent::ArrivalVisual {
                token,
                visual_object: ident,
            })),
        );
        arena.queue_actor(id, now + 50, ActorEvent::Kit(Box::new(KiritoEvent::Blink { token })));
        packets.push(skill_packet(371_401, start, dest, 0, id, 1)?);
        packets.extend(arena.sync_speed(i, now)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(correction);
    Ok(packets)
}

/// `actor.vanish['slot']` (for the bot kit).
pub(crate) fn vanish_slot(arena: &Arena, i: usize) -> R<Option<u8>> {
    Ok(state(arena, i)?.vanish.as_ref().map(|vanish| vanish.slot))
}

/// `actor.vanish['dest'] = dest` of a bot (`bot_ai05.steer`).
pub(crate) fn steer_vanish(arena: &mut Arena, i: usize, dest: Point) -> R<()> {
    if let Some(vanish) = state_mut(arena, i)?.vanish.as_mut().filter(|vanish| vanish.slot == 2) {
        vanish.dest = dest;
    }
    Ok(())
}
