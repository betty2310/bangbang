//! The skills of the Fire God tank (`server/firegod_actions.py`).

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};

use super::super::actor::Stat;
use super::super::{dec, round_float, ActorEvent, Arena, ArenaError, Id, Motion, Ms, Out, CTX, R};
use super::batch05::{decimal_of, end_skill, move_packet, skill_packet};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Fire God.
pub(crate) const TANK: i64 = 10_000_105;

/// `BURNS`.
const BURNS: [i64; 5] = [380_121, 380_122, 380_123, 380_124, 380_125];

/// The burn on one target (`marks[target.id]`).
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub target: Id,
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub template: i64,
    pub stacks: i64,
    pub version: u32,
    pub end: Ms,
    pub next_stack_at: Ms,
    pub power: Decimal,
    pub source_generation: u32,
    pub target_generation: u32,
}

/// The prepared leap of the E (`ready`, then `jump`).
#[derive(Clone, Debug)]
pub(crate) struct Leap {
    pub token: u32,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The lava trail of a skill (`trail`).
#[derive(Clone, Debug)]
pub(crate) struct Trail {
    pub token: u32,
    pub end: Ms,
    pub previous: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The state of a Fire God (`FireGodActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct FireGod {
    pub marks: Vec<Mark>,
    pub ready: Option<Leap>,
    pub jump: Option<Leap>,
    pub trail: Option<Trail>,
    pub serial: u32,
}
tank_state!(FireGod, |state, shift| {
    for mark in &mut state.marks {
        shift(&mut mark.end);
        shift(&mut mark.next_stack_at);
    }
    if let Some(trail) = &mut state.trail {
        shift(&mut trail.end);
    }
});

/// The timed events of a Fire God.
#[derive(Clone, Debug)]
pub(crate) enum FireGodEvent {
    /// `fire_dot`: one tick of a burn.
    Dot { target: Id, token: u32 },
    /// `fire_confuse_end`: the confusion of five burns ends.
    ConfuseEnd { target: Id, generation: u32, version: u32 },
    /// `fire_death_blast`: a burning target died.
    DeathBlast { pos: Point, power: Decimal, stacks: i64, ident: u32 },
    /// `fire_trail`: a step of the lava trail.
    Trail { token: u32 },
    /// `fire_lava`: one tick of a piece of lava (the area dictionary).
    Lava { pos: Point, power: Decimal, generation: u32, id: u32, end: Ms },
    /// `fire_takeoff`: the prepared leap starts.
    Takeoff { token: u32 },
    /// `fire_land`: the leap lands.
    Land { token: u32 },
    /// `fire_slow`: the slow of the landing turns into a root.
    Slow { target: Id, generation: u32, version: u32 },
    /// `fire_space`: the eruption of the Space.
    Space { power: Decimal, generation: u32 },
}
tank_state!(FireGodEvent, |event, shift| {
    if let FireGodEvent::Lava { end, .. } = event {
        shift(end);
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
    attr_bonus,
    remove_buff,
    on_target_death,
    burning_count,
    flag,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(380_100),
        1 => Some(380_201),
        2 => Some(380_301),
        10 => Some(380_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.kit = super::super::Kit::Tank(Box::new(FireGod::default()));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&FireGod> {
    arena.actors[i].state::<FireGod>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut FireGod> {
    arena.actors[i].state_mut::<FireGod>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: FireGodEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// `_melee(now)`: the stage of the melee basic attack of the R, or `None`.
pub(crate) fn melee(arena: &Arena, i: usize, now: Ms) -> Option<i64> {
    (0..3).find(|stage| arena.has(i, 380_402 + stage, now))
}

/// The body of `_cooldown(slot)`; slot 0 shows the melee stage of the clock.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let stage = if slot == 0 { melee(arena, i, arena.clock()) } else { None };
    let skill = stage.map_or(skill, |stage| 380_141 + stage);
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

/// `_basic_slot()`.
fn basic_slot(arena: &Arena, i: usize) -> R<Vec<Out>> {
    Ok(vec![changed_packet(arena, i, 0)?, cooldown_packet(arena, i, 0)?])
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

/// The `ready` part of the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    if stage != Resume::Presentation {
        return Ok(Vec::new());
    }
    let Some(ready) = state(arena, i)?.ready.as_ref() else {
        return Ok(Vec::new());
    };
    let start = arena.position_at(i, now);
    Ok(vec![skill_packet(380_201, start, ready.dest, 0, arena.actors[i].id, 1)?])
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.buff(i, 380_101, now, None, None, None)?;
    packets.extend(arena.buff(i, 380_102, now, None, None, None)?);
    packets.extend(basic_slot(arena, i)?);
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let existed = arena.active_buffs.get(&(arena.actors[i].id, template)).is_some();
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if existed && matches!(template, 380_402..=380_404) {
        packets.extend(basic_slot(arena, i)?);
    }
    Ok(packets)
}

/// `_valid(target, mark, now, final)`.
fn valid(arena: &Arena, i: usize, target: usize, mark: &Mark, now: Ms, last: bool) -> R<bool> {
    let victim = &arena.actors[target];
    let current = state(arena, i)?.marks.iter().any(|m| m.target == victim.id && m.token == mark.token);
    Ok(current
        && victim.alive()
        && victim.generation == mark.target_generation
        && victim.buff_versions.get(&mark.template) == Some(&mark.version)
        && (if last { now <= mark.end } else { now < mark.end })
        && (last || arena.has(target, mark.template, now)))
}

/// `burning_count(now)`: the targets that burn with a burn of this life.
fn burning_count(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if !arena.actors[i].alive() {
        return Ok(0);
    }
    let generation = arena.actors[i].generation;
    let mut count = 0;
    for mark in &state(arena, i)?.marks {
        let target = arena.must_find(mark.target)?;
        if valid(arena, i, target, mark, now, false)? && mark.source_generation == generation {
            count += 1;
        }
    }
    Ok(count)
}

fn attr_bonus(arena: &Arena, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
    let value = arena.base_attr_bonus(i, attributes, now)?;
    // V1 defines total damage, not a second +EN bonus from the display buff.
    if attributes.contains(&5) && arena.has(i, 380_146, now) {
        return Ok(value.sub(&dec(".1"), &CTX)?);
    }
    Ok(value)
}

/// `_enemies(pos, radius, now)`.
fn area_enemies(arena: &Arena, i: usize, pos: Point, radius: f64, now: Ms) -> R<Vec<usize>> {
    let camp = arena.actors[i].camp;
    let mut found = Vec::new();
    for j in 0..arena.actors.len() {
        let other = &arena.actors[j];
        if other.alive() && other.camp != camp && arena.is_area_targetable(j)? && dist(pos, arena.position_at(j, now)) <= radius {
            found.push(j);
        }
    }
    Ok(found)
}

/// `_burn(target, power, generation, now)`: one more burn stack (at most one each 100 ms).
fn burn(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    // Stone God's burrow remains area-targetable, but that override must
    // not turn a simultaneous Doraemon/Noel stasis into a buff grant.
    if !arena.actors[target].alive()
        || arena.in_stasis(target)
        || arena.pk.finished
        || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)?
    {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let old = state(arena, i)?.marks.iter().find(|mark| mark.target == target_id).cloned();
    let is_valid = match &old {
        Some(old) => old.source_generation == generation && valid(arena, i, target, old, now, false)?,
        None => false,
    };
    let (mut stacks, mut next_stack) = match (&old, is_valid) {
        (Some(old), true) => (old.stacks, old.next_stack_at),
        _ => (0, 0),
    };
    if now >= next_stack {
        stacks = 5.min(stacks + 1);
        next_stack = now + 100;
    }
    let mut packets = Vec::new();
    for template in BURNS {
        if arena.has(target, template, now) {
            packets.extend(arena.remove_buff(target, template, now)?);
        }
    }
    let template = BURNS[(stacks - 1) as usize];
    let previous_version = arena.actors[target].buff_versions.get(&template).copied();
    packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
    let version = arena.actors[target].buff_versions.get(&template).copied();
    let id = arena.actors[i].id;
    if version == previous_version || !arena.has(target, template, now) || !arena.buff_from(target, template, id) {
        return Ok(packets);
    }
    let token = match (&old, is_valid) {
        (Some(old), true) => old.token,
        _ => next_token(arena, i)?,
    };
    let mark = Mark {
        target: target_id,
        token,
        template,
        stacks,
        version: version.unwrap_or(0),
        end: now + 3000,
        next_stack_at: next_stack,
        power: power.clone(),
        source_generation: generation,
        target_generation: arena.actors[target].generation,
    };
    let marks = &mut state_mut(arena, i)?.marks;
    match marks.iter_mut().find(|m| m.target == target_id) {
        Some(slot) => *slot = mark,
        None => marks.push(mark),
    }
    if !is_valid {
        queue(arena, i, now + 1000, FireGodEvent::Dot { target: target_id, token });
    }
    if stacks == 5 && !arena.has(target, 380_126, now) && !arena.has(target, 380_127, now) {
        packets.extend(arena.buff(i, 380_126, now, Some(target_id), None, None)?);
        if arena.has(target, 380_126, now) {
            let end = arena.active_buffs.get(&(target_id, 380_126)).map_or(now, |(_, end)| *end);
            let event = FireGodEvent::ConfuseEnd {
                target: target_id,
                generation: arena.actors[target].generation,
                version: arena.actors[target].buff_versions.get(&380_126).copied().unwrap_or(0),
            };
            queue(arena, i, end, event);
        }
    }
    if arena.actors[i].alive() && generation == arena.actors[i].generation {
        packets.extend(arena.buff(i, 380_146, now, None, None, None)?);
        packets.extend(arena.buff(i, 380_147, now, None, None, None)?);
    }
    Ok(packets)
}

/// `_hit(target, raw, power, generation, now)`.
fn hit(arena: &mut Arena, i: usize, target: usize, raw: Decimal, power: &Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    let (mut packets, lost) = arena.damage_with(i, raw, now, DamageOpts::new(target, School::Energy))?;
    if lost {
        packets.extend(burn(arena, i, target, power, generation, now)?);
    }
    Ok(packets)
}

fn on_target_death(arena: &mut Arena, i: usize, target: usize, now: Ms) -> R<Vec<Out>> {
    let target_id = arena.actors[target].id;
    let marks = &mut state_mut(arena, i)?.marks;
    let Some(position) = marks.iter().position(|mark| mark.target == target_id) else {
        return Ok(Vec::new());
    };
    let mark = marks.remove(position);
    let victim = &arena.actors[target];
    if victim.generation != mark.target_generation
        || now > mark.end
        || victim.buff_versions.get(&mark.template) != Some(&mark.version)
    {
        return Ok(Vec::new());
    }
    let pos = arena.position_at(target, now);
    let (ident, packet) = arena.add_object(i, 380_160 + mark.stacks, pos)?;
    let event = FireGodEvent::DeathBlast {
        pos,
        power: mark.power,
        stacks: mark.stacks,
        ident,
    };
    queue(arena, i, now + 300, event);
    Ok(vec![packet])
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    let state = state(arena, i)?;
    if state.ready.is_some() || state.jump.is_some() {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.jump.is_some() || arena.base_blocked(i, action, now)?)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = if state(arena, i)?.ready.is_some() && arena.skill_sealed(i, 1, now)? {
        interrupt(arena, i, now, false)?
    } else {
        Vec::new()
    };
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    let id = arena.actors[i].id;
    if state(arena, i)?.ready.is_some() {
        state_mut(arena, i)?.ready = None;
        packets.push(end_skill(id, 380_201));
    }
    if state(arena, i)?.jump.is_some() {
        state_mut(arena, i)?.jump = None;
        let position = arena.position_at(i, now);
        let actor = &mut arena.actors[i];
        actor.position = position;
        actor.motion = None;
        actor.forced_until = now;
        packets.push(move_packet(position, 0, 5, id)?);
    }
    if !arena.actors[i].alive() {
        state_mut(arena, i)?.trail = None;
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_object(template, pos, lifetime, now)`.
fn object(arena: &mut Arena, i: usize, template: i64, pos: Point, lifetime: Ms, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, template, pos)?;
    let id = arena.actors[i].id;
    arena.queue_actor(id, now + lifetime, ActorEvent::ObjectExpire(ident));
    Ok(vec![packet])
}

/// `_begin_trail(now, power)`.
fn begin_trail(arena: &mut Arena, i: usize, now: Ms, power: &Decimal) -> R<Vec<Out>> {
    let token = next_token(arena, i)?;
    let previous = arena.position_at(i, now);
    let generation = arena.actors[i].generation;
    state_mut(arena, i)?.trail = Some(Trail {
        token,
        end: now + 2000,
        previous,
        power: power.clone(),
        generation,
    });
    queue(arena, i, now + 300, FireGodEvent::Trail { token });
    arena.buff(i, 380_111, now, None, None, None)
}

/// `_radial(pos, maximum, cast, now, space=)`: damage that falls with the distance.
fn radial(arena: &mut Arena, i: usize, pos: Point, maximum: &Decimal, power: &Decimal, generation: u32, now: Ms, space: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for target in area_enemies(arena, i, pos, 192.0, now)? {
        let d = decimal_of(dist(pos, arena.position_at(target, now)), false)?;
        let fall = Decimal::one().sub(&d.div(&Decimal::from(384), &CTX)?, &CTX)?;
        let raw = power.mul(maximum, &CTX)?.mul(&fall, &CTX)?;
        packets.extend(hit(arena, i, target, raw, power, generation, now)?);
        if arena.pk.finished {
            return Ok(packets);
        }
        let target_id = arena.actors[target].id;
        if space {
            if d <= Decimal::from(96) {
                packets.extend(arena.buff(i, 380_312, now, Some(target_id), None, None)?);
            }
        } else {
            packets.extend(arena.buff(i, 380_212, now, Some(target_id), None, None)?);
            if arena.has(target, 380_212, now) {
                let end = arena.active_buffs.get(&(target_id, 380_212)).map_or(now, |(_, end)| *end);
                let event = FireGodEvent::Slow {
                    target: target_id,
                    generation: arena.actors[target].generation,
                    version: arena.actors[target].buff_versions.get(&380_212).copied().unwrap_or(0),
                };
                queue(arena, i, end, event);
            }
        }
    }
    Ok(packets)
}

/// `_set_motion(start, dest, speed, now, kind)` with a speed that is a float.
fn set_motion(arena: &mut Arena, i: usize, start: Point, dest: Point, speed: f64, now: Ms, kind: u8) -> Ms {
    let dest = if arena.effect_blocked(i) { start } else { dest };
    let start = arena.map.clamp_tank_position(start);
    let dest = arena.clip_motion(start, dest, now);
    let duration = round_float(dist(start, dest) * 1000.0 / speed).max(1);
    let actor = &mut arena.actors[i];
    actor.position = dest;
    actor.motion = Some(Motion {
        start,
        dest,
        begin: now,
        end: now + duration,
    });
    actor.motion_kind = kind;
    duration
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<FireGodEvent>() else {
        return Err(ArenaError::Failure(format!("not a Fire God event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        FireGodEvent::Dot { target: target_id, token } => {
            let target = arena.must_find(target_id)?;
            let mark = state(arena, i)?.marks.iter().find(|m| m.target == target_id && m.token == token).cloned();
            let Some(mark) = mark else {
                return Ok(Vec::new());
            };
            if !valid(arena, i, target, &mark, now, true)? {
                state_mut(arena, i)?.marks.retain(|m| !(m.target == target_id && m.token == token));
                return Ok(Vec::new());
            }
            let raw = mark.power.mul(&dec(".25"), &CTX)?.mul(&Decimal::from(mark.stacks), &CTX)?;
            let mut opts = DamageOpts::new(target, School::True);
            opts.periodic = true;
            let mut packets = arena.damage_with(i, raw, now, opts)?.0;
            if arena.pk.finished {
                return Ok(packets);
            }
            if arena.actors[i].alive() && mark.source_generation == arena.actors[i].generation && now < mark.end {
                packets.extend(arena.buff(i, 380_146, now, None, None, None)?);
                packets.extend(arena.buff(i, 380_147, now, None, None, None)?);
            }
            // The mark can change in the damage (a new burn of this life keeps the mark).
            let current = state(arena, i)?.marks.iter().find(|m| m.target == target_id && m.token == token).cloned();
            if let Some(current) = current {
                if now < current.end {
                    queue(arena, i, now + 1000, FireGodEvent::Dot { target: target_id, token });
                } else {
                    state_mut(arena, i)?.marks.retain(|m| !(m.target == target_id && m.token == token));
                }
            }
            Ok(packets)
        }
        FireGodEvent::ConfuseEnd {
            target: target_id,
            generation,
            version,
        } => {
            let target = arena.must_find(target_id)?;
            let victim = &arena.actors[target];
            if victim.alive() && victim.generation == generation && victim.buff_versions.get(&380_126) == Some(&version) {
                return arena.buff(i, 380_127, now, Some(target_id), None, None);
            }
            Ok(Vec::new())
        }
        FireGodEvent::DeathBlast { pos, power, stacks, ident } => {
            let mut packets = arena.remove_object(ident, false)?;
            let bonus = Decimal::one().add(&dec(".25").mul(&Decimal::from(stacks - 1), &CTX)?, &CTX)?;
            let raw = power.mul(&bonus, &CTX)?;
            for target in area_enemies(arena, i, pos, 168.0, now)? {
                packets.extend(arena.damage_with(i, raw.clone(), now, DamageOpts::new(target, School::True))?.0);
            }
            Ok(packets)
        }
        FireGodEvent::Trail { token } => {
            let Some(cast) = state(arena, i)?.trail.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation || now > cast.end {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            let mut packets = Vec::new();
            if dist(pos, cast.previous) > 0.0 {
                let (ident, packet) = arena.add_object(i, 380_144, pos)?;
                packets.push(packet);
                let area = FireGodEvent::Lava {
                    pos,
                    power: cast.power.clone(),
                    generation: cast.generation,
                    id: ident,
                    end: now + 6000,
                };
                queue(arena, i, now + 1000, area);
                if let Some(trail) = state_mut(arena, i)?.trail.as_mut() {
                    trail.previous = pos;
                }
            }
            queue(arena, i, now + 300, FireGodEvent::Trail { token });
            Ok(packets)
        }
        FireGodEvent::Lava {
            pos,
            power,
            generation,
            id: ident,
            end,
        } => {
            let mut packets = Vec::new();
            for target in area_enemies(arena, i, pos, 72.0, now)? {
                packets.extend(burn(arena, i, target, &power, generation, now)?);
            }
            if now < end {
                let area = FireGodEvent::Lava {
                    pos,
                    power,
                    generation,
                    id: ident,
                    end,
                };
                queue(arena, i, now + 1000, area);
            } else {
                packets.extend(arena.remove_object(ident, false)?);
            }
            Ok(packets)
        }
        FireGodEvent::Takeoff { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            if arena.skill_sealed(i, 1, now)? {
                return interrupt(arena, i, now, false);
            }
            {
                let state = state_mut(arena, i)?;
                state.ready = None;
                state.jump = Some(cast.clone());
            }
            let start = arena.position_at(i, now);
            let dest = arena.move_destination(i, start, cast.dest)?;
            let distance = dist(start, dest) * 2.0;
            let speed = if 1.0 < distance { distance } else { 1.0 };
            let duration = set_motion(arena, i, start, dest, speed, now, 4);
            arena.actors[i].forced_until = now + duration;
            queue(arena, i, now + 550, FireGodEvent::Land { token });
            let mut packets = object(arena, i, 380_202, dest, 200, now)?;
            packets.extend(arena.buff(i, 380_203, now, None, None, None)?);
            let end = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
            packets.push(move_packet(end, round_float(speed), 4, id)?);
            Ok(packets)
        }
        FireGodEvent::Land { token } => {
            let Some(cast) = state(arena, i)?.jump.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            state_mut(arena, i)?.jump = None;
            let actor = &mut arena.actors[i];
            actor.position = pos;
            actor.motion = None;
            actor.forced_until = now;
            let mut packets = vec![skill_packet(380_211, pos, pos, id, id, 0)?];
            packets.extend(radial(arena, i, pos, &dec("2.29"), &cast.power, cast.generation, now, false)?);
            if arena.pk.finished {
                return Ok(packets);
            }
            packets.extend(arena.buff(i, 380_214, now, None, Some(2000), None)?);
            packets.extend(arena.buff(i, 380_215, now, None, Some(2000), None)?);
            packets.extend(arena.sync_speed(i, now)?);
            Ok(packets)
        }
        FireGodEvent::Slow {
            target: target_id,
            generation,
            version,
        } => {
            let target = arena.must_find(target_id)?;
            let victim = &arena.actors[target];
            if victim.alive() && victim.generation == generation && victim.buff_versions.get(&380_212) == Some(&version) {
                return arena.buff(i, 380_213, now, Some(target_id), Some(1500), None);
            }
            Ok(Vec::new())
        }
        FireGodEvent::Space { power, generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            let pos = arena.position_at(i, now);
            let mut packets = vec![skill_packet(380_311, pos, pos, id, id, 0)?];
            packets.extend(radial(arena, i, pos, &dec("7.25"), &power, generation, now, true)?);
            Ok(packets)
        }
    }
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if matches!(slot, 0 | 1) && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 8000,
        2 => 20000,
        _ => 8000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let mut packets = if slot != 0 { begin_trail(arena, i, now, &power)? } else { Vec::new() };
    let mut handoff = Vec::new();
    if slot == 0 {
        let Some(stage) = melee(arena, i, now) else {
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            let mut packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
            packets.push(cooldown_packet(arena, i, 0)?);
            return Ok(packets);
        };
        packets.push(skill_packet(380_141 + stage, start, dest, 0, id, 0)?);
        let direction = (dest.0 - start.0, dest.1 - start.1);
        let mut struck = false;
        let raw = power.mul(&dec("1.5"), &CTX)?;
        for target in area_enemies(arena, i, start, if stage == 2 { 216.0 } else { 192.0 }, now)? {
            let pos = arena.position_at(target, now);
            let delta = (pos.0 - start.0, pos.1 - start.1);
            if stage < 2 && delta.0 * direction.0 + delta.1 * direction.1 < 0.0 {
                continue;
            }
            let mut opts = DamageOpts::new(target, School::Energy).basic(true);
            opts.lifesteal = dec(".75");
            let (more, lost) = arena.damage_with(i, raw.clone(), now, opts)?;
            packets.extend(more);
            struck = struck || lost;
        }
        packets.extend(arena.remove_buff(i, 380_402 + stage, now)?);
        if stage < 2 {
            packets.extend(arena.buff(i, 380_403 + stage, now, None, None, None)?);
        } else {
            packets.extend(arena.remove_buff(i, 380_411, now)?);
        }
        if struck {
            let left = 0.max(arena.actors[i].cooldown(1).unwrap_or(0) - now);
            arena.actors[i].set_cooldown(1, now + round_float(left as f64 * 0.9));
            packets.push(cooldown_packet(arena, i, 1)?);
        }
        packets.extend(basic_slot(arena, i)?);
    } else if slot == 1 {
        let length = dist(start, dest);
        let fraction = 480.0 / length;
        let dest = point_at(start, dest, if 1.0 < fraction { 1.0 } else { fraction });
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        let body = if stopped.is_empty() { start } else { body };
        handoff = stopped;
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.ready = Some(Leap {
            token,
            dest,
            power,
            generation,
        });
        arena.actors[i].position = body;
        arena.actors[i].motion = None;
        packets.extend(object(arena, i, 380_221, start, 300, now)?);
        packets.push(skill_packet(380_201, start, dest, 0, id, 1)?);
        queue(arena, i, now + 300, FireGodEvent::Takeoff { token });
        packets.extend(arena.sync_speed(i, now)?);
    } else if slot == 2 {
        packets.extend(arena.buff(i, 380_301, now, None, None, None)?);
        packets.extend(arena.buff(i, 380_302, now, None, None, None)?);
        queue(arena, i, now + 2000, FireGodEvent::Space { power, generation });
    } else {
        for template in [380_402, 380_403, 380_404] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
        packets.extend(arena.buff(i, 380_401, now, None, None, None)?);
        packets.extend(arena.buff(i, 380_402, now, None, None, None)?);
        packets.extend(arena.buff(i, 380_411, now, None, None, None)?);
        let amount = power.mul(&dec("1.5"), &CTX)?;
        packets.extend(arena.add_shield(i, 380_413, amount, now, None, None)?);
        packets.extend(basic_slot(arena, i)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    packets.extend(handoff);
    Ok(packets)
}
