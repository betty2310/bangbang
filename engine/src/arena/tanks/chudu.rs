//! The skills of the Chu Du tank (`server/chudu_actions.py`). The resource is `Ext::mp`.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{dist, point_at, Point};
use crate::protocol::Writer;

use super::super::actor::Stat;
use super::super::bots::team_visible;
use super::super::{dec, round_float, sum_floats, ActorEvent, Arena, ArenaError, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{blown, decimal_of, end_skill, move_packet, skill_packet};
use super::{Action, DamageOpts, Flag, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Chu Du.
pub(crate) const TANK: i64 = 10_000_112;

/// `skill_cooldown(duration)` without a slot: the crystal rate applies.
const NO_SLOT: u8 = u8::MAX;

/// `CHANNEL_BUFFS`.
const CHANNEL_BUFFS: [i64; 7] = [388_401, 388_402, 388_403, 388_404, 388_405, 388_406, 388_421];

/// A prepared skill (`ready`) of slot 2 or 10; the R becomes the `channel`.
#[derive(Clone, Debug)]
pub(crate) struct Cast {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub slot: u8,
    pub dest: Point,
    pub power: Decimal,
    pub generation: u32,
}

/// The burn on one target (`marks[target.id]`).
#[derive(Clone, Debug)]
pub(crate) struct Mark {
    pub target: Id,
    pub token: u32,
    pub version: u32,
    pub end: Ms,
    pub power: Decimal,
    pub source_generation: u32,
    pub target_generation: u32,
}

/// A fire orb of the E (`orbs[ident]`).
#[derive(Clone, Debug)]
pub(crate) struct Orb {
    pub id: u32,
    pub prop: u32,
    pub pos: Point,
    pub power: Decimal,
    pub generation: u32,
    pub end: Ms,
    pub ignited: bool,
}

/// The targets of one contagion (`chain`), shared by the spreads that it queued.
#[derive(Clone, Debug)]
pub(crate) struct Chain {
    pub token: u32,
    pub keys: Vec<(Id, u32)>,
    /// The `chu_spread` events that hold the set; the set goes with the last one.
    pub events: usize,
}

/// The state of a Chu Du (`ChuDuActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ChuDu {
    pub e_count: i64,
    pub e_next_charge: Ms,
    pub ready: Option<Cast>,
    pub channel: Option<Cast>,
    pub marks: Vec<Mark>,
    pub orbs: Vec<Orb>,
    pub rewarded: Vec<(Id, u32)>,
    pub chains: Vec<Chain>,
    pub serial: u32,
}
tank_state!(ChuDu, |state, shift| {
    shift(&mut state.e_next_charge);
    for mark in &mut state.marks {
        shift(&mut mark.end);
    }
    for orb in &mut state.orbs {
        shift(&mut orb.end);
    }
});

/// The timed events of a Chu Du.
#[derive(Clone, Debug)]
pub(crate) enum ChuDuEvent {
    /// `chu_regen`: the resource each 3 seconds.
    Regen { generation: u32 },
    /// `chu_e_mp`: the resource after an E hit.
    EMp { generation: u32 },
    /// `chu_dot`: one tick of a burn.
    Dot { target: Id, token: u32 },
    /// `chu_spread`: the burn spreads to the enemies near the target.
    Spread { target: Id, token: u32, chain: u32 },
    /// `chu_orb`: an orb explodes.
    Orb { id: u32 },
    /// `chu_ground`: one tick of the fire after an orb (the area dictionary).
    Ground { pos: Point, power: Decimal, generation: u32, id: u32, index: i64 },
    /// `chu_ready`: the prepared skill starts.
    Ready { token: u32 },
    /// `chu_warning`: the warning of the Space at a target.
    Warning { pos: Point, power: Decimal, generation: u32 },
    /// `chu_space`: the impact of the Space.
    Space { pos: Point, power: Decimal, generation: u32, id: u32 },
    /// `chu_beam`: one beam of the R channel.
    Beam { token: u32 },
    /// `chu_cost`: the resource cost of the R channel.
    Cost { token: u32 },
}
tank_state!(ChuDuEvent);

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
    cc_immune,
    on_target_death,
    flag,
    resource,
    channel_dest,
    charge_slots: &[1],
    mp: true,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(388_100),
        1 => Some(388_201),
        2 => Some(388_301),
        10 => Some(388_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(ChuDu {
        e_count: 3,
        ..ChuDu::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&ChuDu> {
    arena.actors[i].state::<ChuDu>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut ChuDu> {
    arena.actors[i].state_mut::<ChuDu>()
}

fn next_token(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: ChuDuEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// The body of `_cooldown(slot)`: the R has another skill during the channel.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let state = state(arena, i)?;
    let channel = slot == 10 && state.channel.is_some();
    let (count, next) = if slot == 1 { (state.e_count, state.e_next_charge) } else { (-1, 0) };
    Ok(crate::protocol::props(
        if channel { 388_431 } else { skill as u32 },
        slot,
        count as i8,
        if channel { 0 } else { end as u64 },
        next as u64,
    ))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(10, True)` first.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 10 {
        packets.push(changed_packet(arena, i, slot)?);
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
            let skill = slot_skill(ready.slot).unwrap_or(0);
            let start = arena.position_at(i, now);
            Ok(vec![skill_packet(skill, start, ready.dest, 0, actor.id, 1)?])
        }
        _ => Ok(Vec::new()),
    }
}

/// `_resource(delta)`.
fn resource(arena: &mut Arena, i: usize, delta: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let most = actor.stat_int("iMp")?;
    let before = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(before + delta));
    if before == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation, mp) = (actor.id, actor.generation, actor.ext.mp);
    state_mut(arena, i)?.rewarded.clear();
    queue(arena, i, now + 3000, ChuDuEvent::Regen { generation });
    let mut packets = vec![mp_packet(id, mp)?];
    for template in [388_101, 388_102, 388_103, 388_104, 388_141] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    packets.push(changed_packet(arena, i, 10)?);
    packets.push(cooldown_packet(arena, i, 10)?);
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

fn cc_immune(arena: &Arena, i: usize, now: Ms, slow: bool) -> R<bool> {
    Ok(state(arena, i)?.channel.is_some() || arena.base_cc_immune(i, now, slow)?)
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

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(slot) = state(arena, i)?.ready.as_ref().map(|ready| ready.slot) {
        if arena.skill_sealed(i, slot, now)? {
            packets.extend(interrupt(arena, i, now, false)?);
        }
    }
    if state(arena, i)?.channel.is_some() && silenced(arena, i, now)? {
        packets.extend(end_channel(arena, i, now)?);
    }
    loop {
        let next = state(arena, i)?.e_next_charge;
        if next == 0 || next > now {
            break;
        }
        let count = 3.min(state(arena, i)?.e_count + 1);
        let next = if count < 3 { next + arena.skill_cooldown(i, 8000, NO_SLOT)? } else { 0 };
        let state = state_mut(arena, i)?;
        state.e_count = count;
        state.e_next_charge = next;
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    packets.extend(arena.base_update(i, now)?);
    Ok(packets)
}

/// `_silenced(now)`: a silence from another source (the own R lock 388406 is not one).
fn silenced(arena: &Arena, i: usize, now: Ms) -> R<bool> {
    let id = arena.actors[i].id;
    for ((owner, template), (_, end)) in arena.active_buffs.iter() {
        if *owner != id || *end <= now || arena.buff_from(i, *template, id) {
            continue;
        }
        let row = arena.buff_row(*template)?;
        if matches!(row.get("nEffectType"), Some("35") | Some("66")) {
            let bits = row.int_or("fEffectValB", 0)?;
            if bits == 0 || bits & 8 != 0 {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// `_end_channel(now)`.
fn end_channel(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    if state(arena, i)?.channel.is_none() {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.channel = None;
    let wait = arena.skill_cooldown(i, 6000, 10)?;
    arena.actors[i].set_cooldown(10, now + wait);
    let mut packets = Vec::new();
    for template in CHANNEL_BUFFS {
        packets.extend(arena.remove_buff(i, template, now)?);
    }
    packets.extend(arena.buff(i, 388_435, now, None, None, None)?);
    packets.push(changed_packet(arena, i, 10)?);
    packets.push(cooldown_packet(arena, i, 10)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if let Some(ready) = state(arena, i)?.ready.clone() {
        state_mut(arena, i)?.ready = None;
        if ready.slot == 10 {
            let wait = arena.skill_cooldown(i, 6000, 10)?;
            arena.actors[i].set_cooldown(10, now + wait);
        }
        packets.push(end_skill(arena.actors[i].id, slot_skill(ready.slot).unwrap_or(0)));
        packets.push(cooldown_packet(arena, i, ready.slot)?);
    }
    packets.extend(end_channel(arena, i, now)?);
    packets.extend(arena.sync_speed(i, now)?);
    Ok(packets)
}

/// `handle(message, payload)`: C514 aims the channel.
fn handle(arena: &mut Arena, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
    if message != 514 {
        return arena.base_handle(i, message, payload, now);
    }
    if payload.len() == 8 && state(arena, i)?.channel.is_some() && arena.actors[i].alive() {
        let scene_id = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let x = f64::from(i16::from_le_bytes([payload[4], payload[5]]));
        let y = f64::from(i16::from_le_bytes([payload[6], payload[7]]));
        if scene_id == arena.scene_id && (x, y) != arena.position_at(i, now) {
            channel_dest(arena, i, (x, y))?;
        }
    }
    Ok(Vec::new())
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

/// `_valid(target, mark, now, final)`; `mark` is the current mark of the target.
fn valid(arena: &Arena, target: usize, mark: &Mark, now: Ms, last: bool) -> bool {
    let victim = &arena.actors[target];
    victim.alive()
        && victim.generation == mark.target_generation
        && victim.buff_versions.get(&388_113) == Some(&mark.version)
        && (if last { now <= mark.end } else { now < mark.end })
        && (last || arena.has(target, 388_113, now))
}

/// The mark of a target with the token (`marks.get(target.id) is mark`).
fn mark_of(arena: &Arena, i: usize, target: Id, token: u32) -> R<Option<Mark>> {
    Ok(state(arena, i)?.marks.iter().find(|m| m.target == target && m.token == token).cloned())
}

/// `_burn(target, power, generation, now, chain=)`: the burn; a direct hit also adds
/// stacks. `chain` is the token of the set of a spread.
fn burn(arena: &mut Arena, i: usize, target: usize, power: &Decimal, generation: u32, now: Ms, chain: Option<u32>) -> R<Vec<Out>> {
    if !arena.actors[target].alive() || (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let target_id = arena.actors[target].id;
    let key = (target_id, arena.actors[target].generation);
    let direct = chain.is_none();
    let chain = match chain {
        Some(token) => {
            let state = state_mut(arena, i)?;
            let Some(set) = state.chains.iter_mut().find(|set| set.token == token) else {
                return Err(ArenaError::Failure(format!("no Chu Du chain {token}")));
            };
            if set.keys.contains(&key) {
                return Ok(Vec::new());
            }
            set.keys.push(key);
            token
        }
        None => {
            let token = next_token(arena, i)?;
            state_mut(arena, i)?.chains.push(Chain {
                token,
                keys: vec![key],
                events: 0,
            });
            token
        }
    };
    let old = state(arena, i)?.marks.iter().find(|m| m.target == target_id).cloned();
    let is_valid = old.as_ref().is_some_and(|old| old.source_generation == generation && valid(arena, target, old, now, false));
    let mut packets = arena.buff(i, 388_113, now, Some(target_id), Some(2000), None)?;
    let Some(version) = arena.actors[target].buff_versions.get(&388_113).copied() else {
        return Err(ArenaError::Failure(format!("KeyError: 388113 (actor {target_id})")));
    };
    let token = match (&old, is_valid) {
        (Some(old), true) => old.token,
        _ => next_token(arena, i)?,
    };
    let mark = Mark {
        target: target_id,
        token,
        version,
        end: now + 2000,
        power: power.clone(),
        source_generation: generation,
        target_generation: arena.actors[target].generation,
    };
    let marks = &mut state_mut(arena, i)?.marks;
    match marks.iter_mut().find(|m| m.target == target_id) {
        Some(slot) => *slot = mark,
        None => marks.push(mark),
    }
    if direct {
        packets.extend(arena.buff(i, 388_111, now, Some(target_id), Some(2000), None)?);
        packets.extend(arena.buff(i, 388_112, now, Some(target_id), Some(2000), None)?);
        let stacks = arena.stacks(target, 388_111);
        for template in 388_115..388_120 {
            if arena.has(target, template, now) {
                packets.extend(arena.remove_buff(target, template, now)?);
            }
        }
        packets.extend(arena.buff(i, 388_114 + stacks, now, Some(target_id), Some(2000), None)?);
    }
    if !is_valid {
        queue(arena, i, now + 1000, ChuDuEvent::Dot { target: target_id, token });
    }
    if let Some(set) = state_mut(arena, i)?.chains.iter_mut().find(|set| set.token == chain) {
        set.events += 1;
    }
    queue(arena, i, now + 1000, ChuDuEvent::Spread { target: target_id, token, chain });
    Ok(packets)
}

/// `_reward(target, generation, now)`: a kill of a burning target.
fn reward(arena: &mut Arena, i: usize, target: usize, generation: u32, now: Ms) -> R<Vec<Out>> {
    let key = (arena.actors[target].id, arena.actors[target].generation);
    if !arena.actors[i].alive() || arena.actors[i].generation != generation || state(arena, i)?.rewarded.contains(&key) {
        return Ok(Vec::new());
    }
    state_mut(arena, i)?.rewarded.push(key);
    let mut packets = resource(arena, i, 15)?;
    packets.extend(arena.buff(i, 388_121, now, None, None, None)?);
    let channel = {
        let state = state_mut(arena, i)?;
        if state.e_next_charge != 0 {
            state.e_next_charge = now.max(state.e_next_charge - 400);
        }
        state.channel.is_some()
    };
    for (slot, amount) in [(2, 1500), (10, 300)] {
        if !(slot == 10 && channel) {
            let end = arena.actors[i].cooldown(slot).unwrap_or(0);
            arena.actors[i].set_cooldown(slot, now.max(end - amount));
        }
    }
    for slot in [1, 2, 10] {
        packets.push(cooldown_packet(arena, i, slot)?);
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
    if victim.generation == mark.target_generation && now <= mark.end && victim.buff_versions.get(&388_113) == Some(&mark.version) {
        return reward(arena, i, target, mark.source_generation, now);
    }
    Ok(Vec::new())
}

/// `_hurt(target, raw, power, generation, now, burn=, periodic=, steal=, basic=)`.
#[allow(clippy::too_many_arguments)]
fn hurt(
    arena: &mut Arena,
    i: usize,
    target: usize,
    raw: Decimal,
    power: &Decimal,
    generation: u32,
    now: Ms,
    burns: bool,
    periodic: bool,
    steal: Decimal,
) -> R<(Vec<Out>, bool)> {
    let before_alive = arena.actors[target].alive();
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.periodic = periodic;
    opts.lifesteal = if generation == arena.actors[i].generation { steal } else { Decimal::zero() };
    let (mut packets, lost) = arena.damage_with(i, raw, now, opts)?;
    if before_alive && !arena.actors[target].alive() {
        packets.extend(reward(arena, i, target, generation, now)?);
    }
    if lost && burns {
        packets.extend(burn(arena, i, target, power, generation, now, None)?);
    }
    Ok((packets, lost))
}

fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    // The generic flight has already applied normal damage.
    let mut packets = if flight.source_generation == arena.actors[i].generation {
        arena.remove_buff(i, 388_141, now)?
    } else {
        Vec::new()
    };
    if !arena.actors[target].alive() {
        packets.extend(reward(arena, i, target, flight.source_generation, now)?);
    }
    Ok(packets)
}

/// `_new_orb(pos, power, generation, now)`.
fn new_orb(arena: &mut Arena, i: usize, pos: Point, power: Decimal, generation: u32, now: Ms) -> R<Vec<Out>> {
    let ident = arena.new_id(5);
    let (id, camp) = (arena.actors[i].id, arena.actors[i].camp);
    let mut writer = Writer::new();
    writer
        .u32(ident)
        .u32(388_201)
        .position(pos)?
        .i32(10)
        .u8(camp)
        .i32(10)
        .u32(id)
        .i32(0)
        .u16(2);
    for template in [388_205, 388_206] {
        let buff = arena.new_id(6);
        writer.u32(template).u32(buff).u8(1).u32(id);
    }
    let body = writer.finish();
    arena.objects.insert(ident, body.clone());
    let (prop, packet) = arena.add_object(i, 388_206, pos)?;
    state_mut(arena, i)?.orbs.push(Orb {
        id: ident,
        prop,
        pos,
        power,
        generation,
        end: now + 8000,
        ignited: false,
    });
    queue(arena, i, now + 8000, ChuDuEvent::Orb { id: ident });
    let mut snapshot = arena.scene_id.to_le_bytes().to_vec();
    snapshot.extend_from_slice(&body);
    Ok(vec![Out::new(1556, snapshot), packet])
}

/// `_ignite(orb, now, immediate=)`.
fn ignite(arena: &mut Arena, i: usize, orb: u32, now: Ms, immediate: bool) -> R<Vec<Out>> {
    if !state(arena, i)?.orbs.iter().any(|o| o.id == orb) {
        return Ok(Vec::new());
    }
    if immediate {
        return explode_orb(arena, i, orb, now);
    }
    let fresh = {
        let state = state_mut(arena, i)?;
        let Some(entry) = state.orbs.iter_mut().find(|o| o.id == orb) else {
            return Ok(Vec::new());
        };
        let fresh = !entry.ignited;
        entry.ignited = true;
        fresh
    };
    if fresh {
        queue(arena, i, now + 1000, ChuDuEvent::Orb { id: orb });
    }
    Ok(Vec::new())
}

/// `_explode_orb(orb, now)`.
fn explode_orb(arena: &mut Arena, i: usize, orb: u32, now: Ms) -> R<Vec<Out>> {
    let orbs = &mut state_mut(arena, i)?.orbs;
    let Some(position) = orbs.iter().position(|o| o.id == orb) else {
        return Ok(Vec::new());
    };
    let orb = orbs.remove(position);
    let mut packets = arena.remove_object(orb.id, true)?;
    packets.extend(arena.remove_object(orb.prop, false)?);
    let id = arena.actors[i].id;
    packets.push(skill_packet(388_211, orb.pos, orb.pos, id, id, 0)?);
    let mut struck = false;
    let raw = orb.power.mul(&dec("1.26"), &CTX)?;
    for target in area_enemies(arena, i, orb.pos, 168.0, now)? {
        let target_id = arena.actors[target].id;
        let (more, lost) = hurt(arena, i, target, raw.clone(), &orb.power, orb.generation, now, true, false, Decimal::zero())?;
        packets.extend(more);
        packets.extend(arena.buff(i, 388_212, now, Some(target_id), None, None)?);
        struck = struck || lost;
    }
    if struck && arena.actors[i].alive() && orb.generation == arena.actors[i].generation && state(arena, i)?.e_next_charge != 0 {
        let state = state_mut(arena, i)?;
        let left = 0.max(state.e_next_charge - now);
        state.e_next_charge = now + round_float(left as f64 * 0.75);
        packets.push(cooldown_packet(arena, i, 1)?);
    }
    let (ident, packet) = arena.add_object(i, 388_213, orb.pos)?;
    packets.push(packet);
    let area = ChuDuEvent::Ground {
        pos: orb.pos,
        power: orb.power,
        generation: orb.generation,
        id: ident,
        index: 1,
    };
    queue(arena, i, now + 1000, area);
    Ok(packets)
}

/// `_in_cone(start, dest, pos)`: the cone of the beam of the R.
fn in_cone(start: Point, dest: Point, pos: Point) -> bool {
    let distance = dist(start, pos);
    if distance == 0.0 {
        return true;
    }
    let length = dist(start, dest);
    let dot = sum_floats(&[(dest.0 - start.0) * (pos.0 - start.0), (dest.1 - start.1) * (pos.1 - start.1)]);
    distance <= 456.0 && length > 0.0 && dot / (length * distance) >= 7.5_f64.to_radians().cos()
}

/// `_flight(flight, now)`: an E orb flies to its end and bursts there.
fn flight(arena: &mut Arena, i: usize, flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template == 388_100 {
        return arena.base_flight(i, flight, now);
    }
    if now < flight.finish {
        let finish = flight.finish;
        arena.queue_flight(i, finish, *flight, now);
        return Ok(Vec::new());
    }
    let pos = flight.end;
    let mut packets = vec![blown(flight.id)?];
    let mut struck = false;
    let raw = flight.power.mul(&dec("1.47"), &CTX)?;
    for target in area_enemies(arena, i, pos, 168.0, now)? {
        let target_id = arena.actors[target].id;
        let (more, lost) = hurt(arena, i, target, raw.clone(), &flight.power, flight.source_generation, now, true, false, Decimal::zero())?;
        packets.extend(more);
        if arena.pk.finished {
            return Ok(packets);
        }
        packets.extend(arena.buff(i, 388_203, now, Some(target_id), None, None)?);
        struck = struck || lost;
    }
    if arena.actors[i].alive() && flight.source_generation == arena.actors[i].generation {
        let generation = arena.actors[i].generation;
        if struck {
            packets.extend(arena.buff(i, 388_202, now, None, None, None)?);
            for index in 1..6 {
                queue(arena, i, now + index * 400, ChuDuEvent::EMp { generation });
            }
        }
        let start = arena.position_at(i, now);
        let distance = dist(start, pos);
        if 0.0 < distance && distance <= 168.0 && !arena.cc_immune(i, now, false)? {
            let dest = point_at(pos, start, 1.0 + 240.0 / distance);
            let duration = arena.set_motion(i, start, dest, 720, now, 1)?;
            arena.actors[i].forced_until = now + duration;
            let end = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
            packets.push(move_packet(end, 720, 1, arena.actors[i].id)?);
        }
    }
    packets.extend(new_orb(arena, i, pos, flight.power.clone(), flight.source_generation, now)?);
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<ChuDuEvent>() else {
        return Err(ArenaError::Failure(format!("not a Chu Du event: {event:?}")));
    };
    let id = arena.actors[i].id;
    match event.clone() {
        ChuDuEvent::Regen { generation } | ChuDuEvent::EMp { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            let regen = matches!(event, ChuDuEvent::Regen { .. });
            if regen {
                queue(arena, i, now + 3000, ChuDuEvent::Regen { generation });
            }
            resource(arena, i, if regen { 10 } else { 5 })
        }
        ChuDuEvent::Dot { target: target_id, token } => {
            let target = arena.must_find(target_id)?;
            let Some(mark) = mark_of(arena, i, target_id, token)? else {
                return Ok(Vec::new());
            };
            if !valid(arena, target, &mark, now, true) {
                state_mut(arena, i)?.marks.retain(|m| !(m.target == target_id && m.token == token));
                return Ok(Vec::new());
            }
            let victim = &arena.actors[target];
            let raw = victim.max_hp.sub(&victim.hp, &CTX)?.mul(&dec(".025"), &CTX)?;
            let packets = hurt(arena, i, target, raw, &mark.power, mark.source_generation, now, false, true, Decimal::zero())?.0;
            if let Some(current) = mark_of(arena, i, target_id, token)? {
                if now < current.end {
                    queue(arena, i, now + 1000, ChuDuEvent::Dot { target: target_id, token });
                } else {
                    state_mut(arena, i)?.marks.retain(|m| !(m.target == target_id && m.token == token));
                }
            }
            Ok(packets)
        }
        ChuDuEvent::Spread { target: target_id, token, chain } => {
            // The set of the chain goes with the last event that holds it.
            {
                let chains = &mut state_mut(arena, i)?.chains;
                if let Some(set) = chains.iter_mut().find(|set| set.token == chain) {
                    set.events -= 1;
                }
            }
            let packets = spread(arena, i, now, target_id, token, chain)?;
            state_mut(arena, i)?.chains.retain(|set| set.events > 0);
            Ok(packets)
        }
        ChuDuEvent::Orb { id: orb } => explode_orb(arena, i, orb, now),
        ChuDuEvent::Ground {
            pos,
            power,
            generation,
            id: ident,
            index,
        } => {
            let mut packets = Vec::new();
            let raw = power.mul(&dec(".3"), &CTX)?;
            for target in area_enemies(arena, i, pos, 168.0, now)? {
                packets.extend(hurt(arena, i, target, raw.clone(), &power, generation, now, true, false, Decimal::zero())?.0);
            }
            if index < 3 {
                let area = ChuDuEvent::Ground {
                    pos,
                    power,
                    generation,
                    id: ident,
                    index: index + 1,
                };
                queue(arena, i, now + 1000, area);
            } else {
                packets.extend(arena.remove_object(ident, false)?);
            }
            Ok(packets)
        }
        ChuDuEvent::Ready { token } => {
            let Some(cast) = state(arena, i)?.ready.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            if arena.skill_sealed(i, cast.slot, now)? {
                return interrupt(arena, i, now, false);
            }
            state_mut(arena, i)?.ready = None;
            let pos = arena.position_at(i, now);
            let mut packets = arena.sync_speed(i, now)?;
            packets.push(skill_packet(slot_skill(cast.slot).unwrap_or(0), pos, cast.dest, 0, id, 0)?);
            if cast.slot == 10 {
                state_mut(arena, i)?.channel = Some(cast.clone());
                for template in &CHANNEL_BUFFS[..CHANNEL_BUFFS.len() - 1] {
                    packets.extend(arena.buff(i, *template, now, None, None, None)?);
                }
                queue(arena, i, now + 300, ChuDuEvent::Beam { token });
                queue(arena, i, now + 400, ChuDuEvent::Cost { token });
                packets.push(changed_packet(arena, i, 10)?);
                packets.push(cooldown_packet(arena, i, 10)?);
                return Ok(packets);
            }
            packets.extend(arena.buff(i, 388_302, now, None, None, None)?);
            for target in area_enemies(arena, i, pos, 10000.0, now)? {
                if !team_visible(arena, i, target, now)? {
                    continue;
                }
                let target_id = arena.actors[target].id;
                packets.extend(arena.buff(i, 388_301, now, Some(target_id), None, None)?);
                let warning = ChuDuEvent::Warning {
                    pos: arena.position_at(target, now),
                    power: cast.power.clone(),
                    generation: cast.generation,
                };
                queue(arena, i, now + 100, warning);
            }
            Ok(packets)
        }
        ChuDuEvent::Warning { pos, power, generation } => {
            let (ident, packet) = arena.add_object(i, 388_311, pos)?;
            queue(arena, i, now + 1000, ChuDuEvent::Space { pos, power, generation, id: ident });
            Ok(vec![packet])
        }
        ChuDuEvent::Space {
            pos,
            power,
            generation,
            id: ident,
        } => {
            // Successful delayed field impact: SceneItem388311 carries its native flame
            // movie on removal.
            let mut packets = arena.remove_object(ident, true)?;
            let raw = power.mul(&dec("3.23"), &CTX)?;
            for target in area_enemies(arena, i, pos, 120.0, now)? {
                let target_id = arena.actors[target].id;
                packets.extend(hurt(arena, i, target, raw.clone(), &power, generation, now, true, false, Decimal::zero())?.0);
                packets.extend(arena.buff(i, 388_322, now, Some(target_id), None, None)?);
            }
            let orbs: Vec<(u32, Point)> = state(arena, i)?.orbs.iter().map(|o| (o.id, o.pos)).collect();
            for (orb, orb_pos) in orbs {
                if dist(pos, orb_pos) <= 120.0 {
                    packets.extend(ignite(arena, i, orb, now, true)?);
                }
            }
            Ok(packets)
        }
        ChuDuEvent::Beam { token } | ChuDuEvent::Cost { token } => {
            let cost = matches!(event, ChuDuEvent::Cost { .. });
            let Some(cast) = state(arena, i)?.channel.clone().filter(|cast| cast.token == token) else {
                return Ok(Vec::new());
            };
            if !arena.actors[i].alive() || arena.actors[i].generation != cast.generation {
                return Ok(Vec::new());
            }
            if silenced(arena, i, now)? {
                return end_channel(arena, i, now);
            }
            if cost {
                if arena.actors[i].ext.mp < 10 {
                    return end_channel(arena, i, now);
                }
                let mut packets = resource(arena, i, -10)?;
                packets.extend(arena.buff(i, 388_421, now, None, None, None)?);
                if arena.actors[i].ext.mp == 0 {
                    packets.extend(end_channel(arena, i, now)?);
                    return Ok(packets);
                }
                queue(arena, i, now + 400, ChuDuEvent::Cost { token });
                return Ok(packets);
            }
            let (start, dest) = (arena.position_at(i, now), cast.dest);
            let mut packets = vec![skill_packet(388_411, start, dest, 0, id, 0)?];
            for target in area_enemies(arena, i, start, 456.0, now)? {
                let pos = arena.position_at(target, now);
                if in_cone(start, dest, pos) {
                    let scale = if dist(start, pos) > 408.0 { dec("1.5") } else { Decimal::one() };
                    let target_id = arena.actors[target].id;
                    packets.extend(arena.buff(i, 388_411, now, Some(target_id), None, None)?);
                    let raw = cast.power.mul(&dec(".375"), &CTX)?.mul(&scale, &CTX)?;
                    packets.extend(hurt(arena, i, target, raw, &cast.power, cast.generation, now, true, false, dec(".25"))?.0);
                }
            }
            let orbs: Vec<(u32, Point)> = state(arena, i)?.orbs.iter().map(|o| (o.id, o.pos)).collect();
            for (orb, orb_pos) in orbs {
                if in_cone(start, dest, orb_pos) {
                    packets.extend(ignite(arena, i, orb, now, false)?);
                }
            }
            queue(arena, i, now + 300, ChuDuEvent::Beam { token });
            Ok(packets)
        }
    }
}

/// The event `chu_spread`: the burn spreads from the target to the enemies near it.
fn spread(arena: &mut Arena, i: usize, now: Ms, target_id: Id, token: u32, chain: u32) -> R<Vec<Out>> {
    let target = arena.must_find(target_id)?;
    let Some(mark) = mark_of(arena, i, target_id, token)? else {
        return Ok(Vec::new());
    };
    if !valid(arena, target, &mark, now, false) {
        return Ok(Vec::new());
    }
    let mut packets = Vec::new();
    for victim in area_enemies(arena, i, arena.position_at(target, now), 120.0, now)? {
        // `mark['power']` and `mark['source_generation']`: the mark can change in the loop.
        let (power, generation) = match mark_of(arena, i, target_id, token)? {
            Some(current) => (current.power, current.source_generation),
            None => (mark.power.clone(), mark.source_generation),
        };
        packets.extend(burn(arena, i, victim, &power, generation, now, Some(chain))?);
    }
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target_id: Id, now: Ms) -> R<Vec<Out>> {
    if slot == 10 && state(arena, i)?.channel.is_some() && arena.actors[i].alive() && !arena.skill_sealed(i, slot, now)? {
        return end_channel(arena, i, now);
    }
    let Some(skill) = slot_skill(slot) else {
        return Ok(Vec::new());
    };
    if arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
        || (slot == 1 && state(arena, i)?.e_count == 0)
        || (slot == 10 && arena.actors[i].ext.mp < 10)
    {
        return Ok(Vec::new());
    }
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let wait = match slot {
        0 => arena.fire_interval(i, now)?,
        1 => 2000,
        2 => 30000,
        _ => 6000,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    let mut packets;
    if slot == 0 {
        let mut opts = ShootOpts::new(School::Energy);
        opts.basic = true;
        packets = arena.shoot_with(i, skill, start, dest, now, power, opts)?;
    } else if slot == 1 {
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
        let length = dist(start, dest);
        // `min(480, distance)`: the int 480 unless the distance is shorter.
        let distance = if length < 480.0 { decimal_of(length, false)? } else { Decimal::from(480) };
        let raw = power.mul(&dec("1.47"), &CTX)?;
        let mut opts = ShootOpts::new(School::Energy);
        opts.power = Some(power);
        opts.range_multiplier = distance.div(&Decimal::from(480), &CTX)?;
        opts.through_walls = true;
        packets = arena.shoot_with(i, skill, start, dest, now, raw, opts)?;
    } else {
        // R does not forbid E/Space in the native masks. Their prep is a separate
        // state; the R timer remains the sole damage/MP owner.
        let token = next_token(arena, i)?;
        state_mut(arena, i)?.ready = Some(Cast {
            token,
            slot,
            dest,
            power,
            generation,
        });
        let (body, stopped) = arena.prepare_displacement(i, now)?;
        arena.actors[i].position = if stopped.is_empty() { start } else { body };
        arena.actors[i].motion = None;
        queue(arena, i, now + if slot == 2 { 100 } else { 300 }, ChuDuEvent::Ready { token });
        packets = vec![skill_packet(skill, start, dest, 0, id, 1)?];
        packets.extend(arena.sync_speed(i, now)?);
        packets.extend(stopped);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// `actor.channel is not None` (for the bot kit).
pub(crate) fn channel(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.channel.is_some())
}
