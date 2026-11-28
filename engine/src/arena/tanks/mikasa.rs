//! The skills of Mikasa (`server/mikasa_actions.py`): a hook that pulls the tank to a
//! wall, a spin with stacks, and a reload with a shield.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, rect_contact, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, id_bytes, scene, Stat};
use super::super::{dec, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{end_skill, move_packet, skill_packet};
use super::common::{aimed, enemies};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Mikasa.
pub(crate) const TANK: i64 = 10_000_078;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// `ready`: the R before the reload.
#[derive(Clone, Debug)]
pub(crate) struct Ready {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub dest: Point,
    pub generation: u32,
}

/// `hook`: the hook of the E in flight.
#[derive(Clone, Debug)]
pub(crate) struct Hook {
    pub token: u32,
    pub generation: u32,
    pub power: Decimal,
}

/// `dash`: the pull of the hook.
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub end: Ms,
    pub previous: Ms,
    pub generation: u32,
    pub hits: Vec<(Id, u32)>,
    pub power: Decimal,
    /// `bullet`: the hook projectile, until the pull ends.
    pub bullet: Option<u32>,
}

/// The state of a Mikasa (`MikasaActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Mikasa {
    pub e_count: i64,
    pub space_count: i64,
    pub e_next_charge: Ms,
    pub space_next_charge: Ms,
    pub ready: Option<Ready>,
    pub hook: Option<Hook>,
    pub dash: Option<Dash>,
    /// `reload['end']`.
    pub reload: Option<Ms>,
    pub serial: u32,
}
tank_state!(Mikasa, |state, shift| {
    shift(&mut state.e_next_charge);
    shift(&mut state.space_next_charge);
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.end);
        shift(&mut dash.previous);
    }
    if let Some(end) = &mut state.reload {
        shift(end);
    }
});

/// The context of the hook projectile: the token of its `hook`.
#[derive(Clone, Debug)]
pub(crate) struct HookContext(pub u32);
tank_state!(HookContext);

/// The timed events of a Mikasa.
#[derive(Clone, Debug)]
pub(crate) enum MikasaEvent {
    /// `mikasa_energy`.
    Energy { generation: u32 },
    /// `mikasa_dash`.
    Dash { token: u32 },
    /// `mikasa_reload`.
    Reload { token: u32 },
}
tank_state!(MikasaEvent);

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
    cc_immune,
    remove_buff,
    cleanse,
    damage,
    flag,
    charge_slots: &[1, 2],
    mp: true,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(352_100),
        1 => Some(352_201),
        2 => Some(352_301),
        10 => Some(352_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Mikasa {
        e_count: 3,
        space_count: 3,
        ..Default::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Mikasa> {
    arena.actors[i].state::<Mikasa>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Mikasa> {
    arena.actors[i].state_mut::<Mikasa>()
}

fn next_serial(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: MikasaEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// `_cooldown(slot)`: the E and the Space have three charges.
fn cooldown_packet(arena: &Arena, i: usize, slot: u8) -> R<Out> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let (count, next_charge) = match slot {
        1 => (state.e_count, state.e_next_charge),
        2 => (state.space_count, state.space_next_charge),
        _ => (-1, 0),
    };
    let mut body = protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64);
    body.extend_from_slice(&actor.id.to_le_bytes());
    Ok(Out::new(1572, body))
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

/// The resource after the speed, and the prepared R in the presentations.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        Resume::Presentation => {
            let Some(ready) = state(arena, i)?.ready.as_ref() else {
                return Ok(Vec::new());
            };
            let start = arena.position_at(i, now);
            Ok(vec![skill_packet(352_401, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation, mp) = (actor.id, actor.generation, actor.ext.mp);
    let state = state_mut(arena, i)?;
    state.hook = None;
    state.dash = None;
    state.ready = None;
    state.reload = None;
    queue(arena, i, now + 1000, MikasaEvent::Energy { generation });
    let mut packets = arena.buff(i, 352_101, now, None, None, None)?;
    packets.push(mp_packet(id, mp)?);
    Ok(packets)
}

/// `damage(raw, now, ...)`: a physical hit uses the inverse armor.
fn damage(arena: &mut Arena, i: usize, raw: Decimal, now: Ms, mut opts: DamageOpts) -> R<(Vec<Out>, bool)> {
    if opts.school == School::Physical {
        opts.inverse_armor = true;
    }
    arena.base_damage(i, raw, now, opts)
}

fn held(arena: &Arena, i: usize) -> R<bool> {
    let state = state(arena, i)?;
    Ok(state.ready.is_some() || state.hook.is_some())
}

fn speed(arena: &Arena, i: usize, now: Ms) -> R<i64> {
    if held(arena, i)? {
        return Ok(0);
    }
    arena.base_speed(i, now)
}

fn blocked(arena: &Arena, i: usize, action: Action, now: Ms) -> R<bool> {
    Ok(held(arena, i)? || arena.base_blocked(i, action, now)?)
}

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.dash.is_some() || arena.has(i, 352_404, now) || arena.base_cc_immune(i, now, slow)?)
}

fn flag(arena: &Arena, i: usize, flag: Flag) -> bool {
    flag == Flag::Ready && state(arena, i).is_ok_and(|state| state.ready.is_some())
}

/// `_end_reload(now)`.
fn end_reload(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.reload.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.reload = None;
    let wait = arena.skill_cooldown(i, 7000, 10)?;
    arena.actors[i].set_cooldown(10, now + wait);
    let mut packets = Vec::new();
    for template in [352_404, 352_405, 352_407] {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.push(cooldown_packet(arena, i, 10)?);
    Ok(packets)
}

/// `cleanse(now)`: the R also clears hostile controls.
fn cleanse(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_cleanse(i, now)?;
    // Some native stun rows are labelled positive (iAspect=1). R explicitly clears
    // hostile controls too; never remove the caster's own locks.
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
        if arena.actors[source].camp == camp {
            continue;
        }
        if matches!(arena.buff_row(template)?.int("nEffectType")?, 30 | 35 | 36 | 39 | 62 | 66) {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 352_406 {
        packets.extend(end_reload(arena, i, now)?);
    }
    Ok(packets)
}

/// `_remove_hook_line()`: the rope of the hook stays until the pull ends.
fn remove_hook_line(arena: &mut Arena, i: usize) -> R<Vec<Out>> {
    let ident = state_mut(arena, i)?.dash.as_mut().and_then(|dash| dash.bullet.take());
    match ident {
        Some(ident) => Ok(vec![expired_bullet(ident)?]),
        None => Ok(Vec::new()),
    }
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    if arena.actors[i].alive() && state(arena, i)?.dash.is_some() {
        return Ok(Vec::new()); // Successful hook travel is immune to control.
    }
    let mut packets = Vec::new();
    if state_mut(arena, i)?.ready.take().is_some() {
        packets.push(end_skill(arena.actors[i].id, 352_401));
    }
    packets.extend(remove_hook_line(arena, i)?);
    let state = state_mut(arena, i)?;
    state.hook = None;
    state.dash = None;
    let position = arena.position_at(i, now);
    let actor = &mut arena.actors[i];
    actor.position = position;
    actor.motion = None;
    actor.forced_until = now;
    packets.extend(arena.remove_buff(i, 352_201, now)?);
    packets.extend(arena.remove_buff(i, 352_601, now)?);
    if !arena.actors[i].alive() {
        packets.extend(end_reload(arena, i, now)?);
    }
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    for slot in [1u8, 2] {
        let mut changed = false;
        loop {
            let state = state(arena, i)?;
            let (count, next) = if slot == 1 {
                (state.e_count, state.e_next_charge)
            } else {
                (state.space_count, state.space_next_charge)
            };
            if next == 0 || next > now {
                break;
            }
            let count = 3.min(count + 1);
            let next = if count < 3 { next + arena.skill_cooldown(i, 4000, NO_SLOT)? } else { 0 };
            let state = state_mut(arena, i)?;
            if slot == 1 {
                state.e_count = count;
                state.e_next_charge = next;
            } else {
                state.space_count = count;
                state.space_next_charge = next;
            }
            changed = true;
        }
        if changed {
            packets.push(cooldown_packet(arena, i, slot)?);
        }
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, _target: usize, _now: Ms) -> R<Vec<Out>> {
    if flight.basic && arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation {
        return resource(arena, i, 5);
    }
    Ok(Vec::new())
}

/// `_end_hook(now)`.
fn end_hook(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    state_mut(arena, i)?.hook = None;
    let mut packets = arena.remove_buff(i, 352_201, now)?;
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `_flight(flight, now)`: the hook latches on a wall or a water wall.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 352_501 {
        return arena.base_flight(i, flight, now);
    }
    let token = flight
        .context
        .as_ref()
        .and_then(|context| context.as_any().downcast_ref::<HookContext>())
        .map(|context| context.0);
    let hook = state(arena, i)?.hook.clone().filter(|hook| Some(hook.token) == token);
    let Some(hook) = hook.filter(|_| arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation)
    else {
        return Ok(vec![expired_bullet(flight.id)?]);
    };
    let span = (flight.finish - flight.begin) as f64;
    let start = point_at(flight.start, flight.end, (flight.previous - flight.begin) as f64 / span);
    let fraction = (now - flight.begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let water = arena.water_rects(now);
    let contacts: Vec<f64> = [arena.map.wall_contact(start, end, 0.0, &[], false), rect_contact(start, end, &water, 0.0)]
        .into_iter()
        .flatten()
        .collect();
    if let Some(first) = contacts.iter().copied().reduce(|a, b| if b < a { b } else { a }) {
        let latch = point_at(start, end, first);
        let mut packets = end_hook(arena, i, now)?;
        let origin = arena.position_at(i, now);
        // Stop the body before the surface reached by the thin hook.
        let dest = match arena.map.wall_contact(origin, latch, TANK_CONTACT_RADIUS, &[], false) {
            Some(hit) => {
                let fraction = hit - 0.0001;
                point_at(origin, latch, if fraction > 0.0 { fraction } else { 0.0 })
            }
            None => latch,
        };
        let duration = arena.set_motion(i, origin, dest, 720, now, 3)?;
        arena.actors[i].forced_until = now + duration;
        let dash_token = next_serial(arena, i)?;
        let generation = arena.actors[i].generation;
        state_mut(arena, i)?.dash = Some(Dash {
            token: dash_token,
            end: now + duration,
            previous: now,
            generation,
            hits: Vec::new(),
            power: hook.power,
            bullet: Some(flight.id),
        });
        queue(arena, i, now + duration.min(20), MikasaEvent::Dash { token: dash_token });
        packets.extend(arena.buff(i, 352_502, now, None, None, None)?);
        packets.extend(arena.buff(i, 352_504, now, None, None, None)?);
        packets.extend(arena.buff(i, 352_601, now, None, Some(duration), None)?);
        let id = arena.actors[i].id;
        let moved = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(moved, 720, 3, id)?],
            blown_bullets: vec![id_bytes(flight.id)],
            ..Default::default()
        })?);
        return Ok(packets);
    }
    if now >= flight.finish {
        let mut packets = end_hook(arena, i, now)?;
        packets.push(expired_bullet(flight.id)?);
        return Ok(packets);
    }
    flight.previous = now;
    let due = (now + 20).min(flight.finish);
    arena.queue_flight(i, due, *flight, now);
    Ok(Vec::new())
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<MikasaEvent>() else {
        return Err(ArenaError::Failure(format!("not a Mikasa event: {event:?}")));
    };
    match event.clone() {
        MikasaEvent::Energy { generation } => {
            if generation != arena.actors[i].generation || !arena.actors[i].alive() {
                return Ok(Vec::new());
            }
            queue(arena, i, now + 1000, MikasaEvent::Energy { generation });
            resource(arena, i, 5)
        }
        MikasaEvent::Dash { token } => dash_step(arena, i, now, token),
        MikasaEvent::Reload { token } => reload(arena, i, now, token),
    }
}

/// `mikasa_dash`: one step of the pull; each enemy on the way is hit once.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let (start, end) = (arena.position_at(i, cast.previous), arena.position_at(i, now));
    let mut hits = cast.hits.clone();
    let mut packets = Vec::new();
    for target in enemies(arena, i, false)? {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if hits.contains(&key) || arena.actor_contact(start, end, target, cast.previous, now, TANK_CONTACT_RADIUS).is_none() {
            continue;
        }
        hits.push(key);
        if let Some(live) = state_mut(arena, i)?.dash.as_mut().filter(|live| live.token == token) {
            live.hits.push(key);
        }
        let opts = DamageOpts::new(target, School::Physical);
        packets.extend(arena.damage_with(i, cast.power.clone(), now, opts)?.0);
        packets.extend(arena.buff(i, 352_602, now, Some(key.0), None, None)?);
    }
    let over = arena.actors[i].motion.is_none_or(|motion| now >= motion.end);
    if over || now >= cast.end {
        packets.extend(remove_hook_line(arena, i)?);
        state_mut(arena, i)?.dash = None;
        packets.extend(arena.remove_buff(i, 352_601, now)?);
    } else {
        if let Some(live) = state_mut(arena, i)?.dash.as_mut().filter(|live| live.token == token) {
            live.previous = now;
        }
        queue(arena, i, (now + 20).min(cast.end), MikasaEvent::Dash { token });
    }
    Ok(packets)
}

/// `mikasa_reload`: the tank jumps back, cleanses and gets a shield.
fn reload(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(cast) = state(arena, i)?.ready.clone().filter(|ready| ready.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.ready = None;
    let start = arena.position_at(i, now);
    let dest = aimed(start, cast.dest, 336.0, true);
    let duration = arena.set_motion(i, start, dest, 960, now, 3)?;
    arena.actors[i].forced_until = now + duration;
    state_mut(arena, i)?.reload = Some(now + 4000);
    let mut packets = arena.cleanse(i, now)?;
    packets.extend(resource(arena, i, 75)?);
    for template in [352_404, 352_405, 352_407] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    let amount = arena.actors[i].max_hp.mul(&dec(".25"), &CTX)?;
    packets.extend(arena.add_shield(i, 352_406, amount, now, None, None)?);
    let id = arena.actors[i].id;
    let moved = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
    packets.push(move_packet(moved, 960, 3, id)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || !arena.actors[i].alive()
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    let (reloading, ready, e_count, space_count) = {
        let state = state(arena, i)?;
        (state.reload.is_some(), state.ready.is_some(), state.e_count, state.space_count)
    };
    if (slot != 10 && arena.blocked_action(i, Action::Attack, now)?) || (slot == 10 && (reloading || ready)) {
        return Ok(Vec::new());
    }
    if (matches!(slot, 0 | 1 | 10) && start == dest)
        || (slot == 1 && (e_count == 0 || arena.actors[i].ext.mp < 50))
        || (slot == 2 && space_count == 0)
    {
        return Ok(Vec::new());
    }
    let id = arena.actors[i].id;
    let generation = arena.actors[i].generation;
    let mut packets = Vec::new();
    if slot == 0 {
        let interval = arena.fire_interval(i, now)?;
        arena.actors[i].set_cooldown(0, now + interval);
        let raw = arena.combat_stat(i, Stat::Attack, now)?;
        let mut opts = ShootOpts::new(School::Physical);
        opts.basic = true;
        packets.extend(arena.shoot_with(i, 352_100, start, dest, now, raw, opts)?);
    } else if slot == 1 {
        state_mut(arena, i)?.e_count -= 1;
        if state(arena, i)?.e_next_charge == 0 {
            let wait = arena.skill_cooldown(i, 4000, NO_SLOT)?;
            state_mut(arena, i)?.e_next_charge = now + wait;
        }
        let wait = arena.skill_cooldown(i, 1500, 1)?;
        arena.actors[i].set_cooldown(1, now + wait);
        packets.extend(resource(arena, i, -50)?);
        let power = arena.combat_stat(i, Stat::Attack, now)?;
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.hook = Some(Hook {
            token,
            generation,
            power,
        });
        packets.extend(arena.buff(i, 352_201, now, None, Some(401), None)?);
        let mut opts = ShootOpts::new(School::Physical);
        opts.context = Some(Box::new(HookContext(token)));
        packets.extend(arena.shoot_with(i, 352_501, start, dest, now, Decimal::zero(), opts)?);
    } else if slot == 2 {
        state_mut(arena, i)?.space_count -= 1;
        if state(arena, i)?.space_next_charge == 0 {
            let wait = arena.skill_cooldown(i, 4000, NO_SLOT)?;
            state_mut(arena, i)?.space_next_charge = now + wait;
        }
        let wait = arena.skill_cooldown(i, 1500, 2)?;
        arena.actors[i].set_cooldown(2, now + wait);
        packets.push(skill_packet(352_301, start, start, 0, id, 0)?);
        let critical = arena.has(i, 352_502, now);
        let power = arena
            .combat_stat(i, Stat::Attack, now)?
            .mul(&Decimal::from(if critical { 2 } else { 1 }), &CTX)?;
        for target in enemies(arena, i, true)? {
            if dist(start, arena.position_at(target, now)) > 144.0 {
                continue;
            }
            let stacks = if arena.has(target, 352_302, now) && arena.buff_from(target, 352_302, id) {
                arena.actors[target].buff_stacks.get(&352_302).copied().unwrap_or(0)
            } else {
                0
            };
            let factor = Decimal::one().add(&dec(".25").mul(&Decimal::from(stacks), &CTX)?, &CTX)?;
            let mut opts = DamageOpts::new(target, School::Physical);
            opts.lifesteal = dec(".5");
            opts.critical_display = critical;
            packets.extend(arena.damage_with(i, power.mul(&factor, &CTX)?, now, opts)?.0);
            let target_id = arena.actors[target].id;
            packets.extend(arena.buff(i, 352_302, now, Some(target_id), None, Some(3.min(stacks + 1)))?);
        }
    } else {
        let (origin, stopped) = arena.prepare_displacement(i, now)?;
        packets.extend(remove_hook_line(arena, i)?);
        let state = state_mut(arena, i)?;
        state.hook = None;
        state.dash = None;
        packets.extend(arena.remove_buff(i, 352_201, now)?);
        packets.extend(arena.remove_buff(i, 352_601, now)?);
        packets.extend(arena.cleanse(i, now)?);
        let actor = &mut arena.actors[i];
        actor.position = if stopped.is_empty() { start } else { origin };
        actor.motion = None;
        actor.forced_until = now;
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.ready = Some(Ready { token, dest, generation });
        queue(arena, i, now + 150, MikasaEvent::Reload { token });
        packets.push(skill_packet(352_401, start, dest, 0, id, 1)?);
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(stopped);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// The fields of the kit that the bot kit reads: `ready`, `reload`, `dash`, `hook`,
/// `e_count`.
pub(crate) struct View {
    pub ready: bool,
    pub reload: bool,
    pub dash: bool,
    pub hook: bool,
    pub e_count: i64,
}

pub(crate) fn view(arena: &Arena, i: usize) -> R<View> {
    let state = state(arena, i)?;
    Ok(View {
        ready: state.ready.is_some(),
        reload: state.reload.is_some(),
        dash: state.dash.is_some(),
        hook: state.hook.is_some(),
        e_count: state.e_count,
    })
}
