//! The skills of Spider Man (`server/spider_actions.py`): webs, a dash, a field and
//! a web shot that pulls the tank and its target together.

use crate::combat_math::School;
use crate::decimal::Decimal;
use crate::geometry::{circle_contact, dist, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene};

use super::super::actor::{expired_bullet, scene, Stat};
use super::super::{dec, round_point, ActorEvent, Arena, ArenaError, Dict, Flight, Id, Ms, Out, CTX, R};
use super::athena::mp_packet;
use super::batch05::{blown, move_packet, skill_packet};
use super::{Action, DamageOpts, Resume, ShootOpts, TankRules, TankState, DEFAULT};
use crate::tank_state;

/// The tank ID of Spider Man.
pub(crate) const TANK: i64 = 10_000_008;

/// `NO_SLOT`: `skill_cooldown(duration)` without a slot.
const NO_SLOT: u8 = u8::MAX;

/// A web on the ground (`webs[ident]`).
#[derive(Clone, Debug)]
pub(crate) struct Web {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub end: Ms,
}

/// A field of the Space (`fields[token]`).
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub id: u32,
    pub pos: Point,
    pub power: Decimal,
    pub begin: Ms,
    pub end: Ms,
    pub previous: Ms,
}

/// The damage over time of a web on a target (`web_dots[key]`).
#[derive(Clone, Debug)]
pub(crate) struct Dot {
    /// Python compares the identity of the dictionary; this number replaces it.
    pub token: u32,
    pub end: Ms,
    pub power: Decimal,
    pub version: u32,
}

/// The dash of the E (`dash`).
#[derive(Clone, Debug)]
pub(crate) struct Dash {
    pub token: u32,
    pub power: Decimal,
    pub previous: Ms,
    pub end: Ms,
    pub hits: Vec<(Id, u32)>,
}

/// The state of a Spider Man (`SpiderActions`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Spider {
    pub r_count: i64,
    pub r_next_charge: Ms,
    pub webs: Dict<u32, Web>,
    pub fields: Dict<u32, Field>,
    pub web_dots: Dict<(Id, u32), Dot>,
    pub dash: Option<Dash>,
    pub serial: u32,
}
tank_state!(Spider, |state, shift| {
    shift(&mut state.r_next_charge);
    for web in state.webs.values_mut() {
        shift(&mut web.end);
    }
    for field in state.fields.values_mut() {
        shift(&mut field.begin);
        shift(&mut field.end);
        shift(&mut field.previous);
    }
    for dot in state.web_dots.values_mut() {
        shift(&mut dot.end);
    }
    if let Some(dash) = &mut state.dash {
        shift(&mut dash.previous);
        shift(&mut dash.end);
    }
});

/// The pull of the web shot on its target (`pull`).
#[derive(Clone, Debug)]
pub(crate) struct Pull {
    pub target: Id,
    pub generation: u32,
    pub previous: Ms,
    pub end: Ms,
}

/// The timed events of a Spider Man.
#[derive(Clone, Debug)]
pub(crate) enum SpiderEvent {
    /// `pull_web`.
    PullWeb(Pull),
    /// `spider_regen`.
    Regen { generation: u32 },
    /// `spider_shot`: the shot of the R or the web shot of the basic attack.
    Shot {
        generation: u32,
        template: i64,
        start: Point,
        dest: Point,
        power: Decimal,
    },
    /// `spider_dash`.
    Dash { token: u32 },
    /// `web_tick`.
    WebTick { token: u32 },
    /// `web_dot`: the dot of `web_dots[key]` with this token.
    WebDot { key: (Id, u32), token: u32 },
    /// `spider_field_open`, `_presence`, `_damage`, `_clock` and `_end`.
    FieldOpen { token: u32 },
    FieldPresence { token: u32 },
    FieldDamage { token: u32 },
    FieldClock { token: u32 },
    FieldEnd { token: u32 },
}
tank_state!(SpiderEvent, |event, shift| {
    if let SpiderEvent::PullWeb(pull) = event {
        shift(&mut pull.previous);
        shift(&mut pull.end);
    }
});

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
    remove_buff,
    damage,
    charge_slots: &[10],
    mp: true,
    resume_cooldown,
    resume_actor,
    ..DEFAULT
};

/// `SLOTS`.
fn slot_skill(slot: u8) -> Option<i64> {
    match slot {
        0 => Some(303_100),
        1 => Some(303_201),
        2 => Some(303_301),
        10 => Some(303_401),
        _ => None,
    }
}

fn init(_: &Arena, actor: &mut super::super::Actor, _: Ms) -> R<()> {
    actor.ext.mp = actor.stat_int("iMp")?;
    actor.kit = super::super::Kit::Tank(Box::new(Spider {
        r_count: 3,
        ..Default::default()
    }));
    Ok(())
}

fn state(arena: &Arena, i: usize) -> R<&Spider> {
    arena.actors[i].state::<Spider>()
}

fn state_mut(arena: &mut Arena, i: usize) -> R<&mut Spider> {
    arena.actors[i].state_mut::<Spider>()
}

fn next_serial(arena: &mut Arena, i: usize) -> R<u32> {
    let state = state_mut(arena, i)?;
    state.serial += 1;
    Ok(state.serial)
}

fn queue(arena: &mut Arena, i: usize, due: Ms, event: SpiderEvent) {
    let id = arena.actors[i].id;
    arena.queue_actor(id, due, ActorEvent::Kit(Box::new(event)));
}

/// The body of `_cooldown(slot)`: the web shot has its own skill.
fn cooldown_body(arena: &Arena, i: usize, slot: u8) -> R<Vec<u8>> {
    let actor = &arena.actors[i];
    let (Some(skill), Some(end)) = (slot_skill(slot), actor.cooldown(slot)) else {
        return Err(ArenaError::Failure(format!("no skill slot {slot}")));
    };
    let skill = if slot == 0 && arena.has(i, 303_113, arena.clock()) { 303_131 } else { skill };
    let state = state(arena, i)?;
    let (count, next_charge) = if slot == 10 { (state.r_count, state.r_next_charge) } else { (-1, 0) };
    Ok(protocol::props(skill as u32, slot, count as i8, end as u64, next_charge as u64))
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

/// The cooldowns of `resume_packets`: the viewer gets `_cooldown(0, True)` first.
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, viewer: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if viewer && slot == 0 {
        packets.push(changed_packet(arena, i, slot)?);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// The resource after the speed.
fn resume_actor(arena: &Arena, i: usize, _viewer: usize, _now: Ms, stage: Resume) -> R<Vec<Out>> {
    let actor = &arena.actors[i];
    match stage {
        Resume::AfterSpeed => Ok(vec![mp_packet(actor.id, actor.ext.mp)?]),
        _ => Ok(Vec::new()),
    }
}

/// `_resource(amount)`.
fn resource(arena: &mut Arena, i: usize, amount: i64) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    if actor.ext.noel_box.is_some() {
        return Ok(Vec::new()); // Stasis suppresses resource effects too.
    }
    let most = actor.stat_int("iMp")?;
    let old = actor.ext.mp;
    actor.ext.mp = 0.max(most.min(old + amount));
    if old == actor.ext.mp {
        return Ok(Vec::new());
    }
    Ok(vec![mp_packet(actor.id, actor.ext.mp)?])
}

fn on_spawn(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let actor = &mut arena.actors[i];
    actor.ext.mp = actor.stat_int("iMp")?;
    let (id, generation, mp) = (actor.id, actor.generation, actor.ext.mp);
    queue(arena, i, now + 1000, SpiderEvent::Regen { generation });
    let mut packets = vec![mp_packet(id, mp)?];
    for template in [303_101, 303_102] {
        packets.extend(arena.buff(i, template, now, None, None, None)?);
    }
    Ok(packets)
}

fn remove_buff(arena: &mut Arena, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
    let mut packets = arena.base_remove_buff(i, template, now, expired)?;
    if template == 303_113 {
        packets.push(changed_packet(arena, i, 0)?);
        packets.push(cooldown_packet(arena, i, 0)?);
    }
    Ok(packets)
}

/// `damage(raw, now, ...)`: a skill hit that takes HP gives two buffs.
fn damage(arena: &mut Arena, i: usize, raw: Decimal, now: Ms, opts: DamageOpts) -> R<(Vec<Out>, bool)> {
    let basic = opts.basic;
    let (mut packets, lost) = arena.base_damage(i, raw, now, opts)?;
    if lost && !basic && arena.actors[i].alive() {
        for template in [303_121, 303_122] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
    }
    Ok((packets, lost))
}

fn update(arena: &mut Arena, i: usize, now: Ms) -> R<Vec<Out>> {
    let mut packets = arena.base_update(i, now)?;
    let next = state(arena, i)?.r_next_charge;
    if next != 0 && now >= next {
        loop {
            let state = state(arena, i)?;
            if !(state.r_count < 3 && now >= state.r_next_charge) {
                break;
            }
            let wait = arena.skill_cooldown(i, 6000, NO_SLOT)?;
            let state = state_mut(arena, i)?;
            state.r_count += 1;
            state.r_next_charge += wait;
        }
        let state = state_mut(arena, i)?;
        if state.r_count == 3 {
            state.r_next_charge = 0;
        }
        packets.push(cooldown_packet(arena, i, 10)?);
    }
    Ok(packets)
}

fn interrupt(arena: &mut Arena, i: usize, now: Ms, _stun: bool) -> R<Vec<Out>> {
    let mut packets = Vec::new();
    if state_mut(arena, i)?.dash.take().is_some() {
        for template in [303_202, 303_203] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    }
    if !arena.actors[i].alive() {
        let state = state(arena, i)?;
        let ids: Vec<u32> = state.webs.values().map(|web| web.id).chain(state.fields.values().map(|field| field.id)).collect();
        for ident in ids {
            packets.extend(arena.remove_object(ident, false)?);
        }
        let state = state_mut(arena, i)?;
        state.webs.clear();
        state.fields.clear();
        state.web_dots.clear();
    }
    Ok(packets)
}

/// `_web(pos, power, now)`.
fn web(arena: &mut Arena, i: usize, pos: Point, power: Decimal, now: Ms) -> R<Vec<Out>> {
    let (ident, packet) = arena.add_object(i, 303_402, pos)?;
    state_mut(arena, i)?.webs.insert(
        ident,
        Web {
            id: ident,
            pos,
            power,
            end: now + 8000,
        },
    );
    queue(arena, i, now, SpiderEvent::WebTick { token: ident });
    Ok(vec![packet])
}

/// `_web_contact(target, web, now)`.
fn web_contact(arena: &mut Arena, i: usize, target: usize, power: &Decimal, now: Ms) -> R<Vec<Out>> {
    if (arena.actors[target].rules.reject_buff)(arena, target, 0, i, now)? {
        return Ok(Vec::new());
    }
    let key = (arena.actors[target].id, arena.actors[target].generation);
    let dot = state(arena, i)?.web_dots.get(&key).cloned();
    let current = arena.actors[target].buff_versions.get(&303_403).copied();
    let valid = dot.as_ref().is_some_and(|dot| dot.end >= now && current == Some(dot.version));
    let mut packets = Vec::new();
    for template in [303_403, 303_404, 303_405] {
        packets.extend(arena.buff(i, template, now, Some(key.0), None, None)?);
    }
    packets.extend(arena.buff(i, 303_406, now, None, None, None)?);
    if !arena.has(target, 303_403, now) || arena.actors[target].buff_sources.get(&303_403) != Some(&arena.actors[i].id) {
        return Ok(packets);
    }
    let version = arena.actors[target].buff_versions.get(&303_403).copied().unwrap_or(0);
    if !valid {
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.web_dots.insert(
            key,
            Dot {
                token,
                end: now + 2000,
                power: power.clone(),
                version,
            },
        );
        queue(arena, i, now + 1000, SpiderEvent::WebDot { key, token });
    }
    if let Some(dot) = state_mut(arena, i)?.web_dots.get_mut(&key) {
        dot.end = now + 2000;
        dot.power = power.clone();
        dot.version = version;
    }
    Ok(packets)
}

/// `_clipped(start, dest)`: the point before the first wall, rounded.
pub(crate) fn clipped(arena: &Arena, start: Point, dest: Point) -> Point {
    let mut dest = arena.map.clamp_tank_position(dest);
    if let Some(wall) = arena.map.wall_contact(start, dest, TANK_CONTACT_RADIUS, &[], false) {
        let fraction = wall - 0.001;
        dest = point_at(start, dest, if fraction > 0.0 { fraction } else { 0.0 });
    }
    round_point(dest)
}

/// `on_bullet_hit(flight, target, now)`: the web shot pulls the tank and its target.
fn on_bullet_hit(arena: &mut Arena, i: usize, flight: &Flight, target: usize, now: Ms) -> R<Vec<Out>> {
    if flight.template != 303_131
        || !arena.actors[i].alive()
        || !arena.actors[target].alive()
        || arena.actors[i].generation != flight.source_generation
    {
        return Ok(Vec::new());
    }
    if arena.pk.finished {
        return Ok(Vec::new());
    }
    // User: this separate SAFE buff protects the caster from ALL damage.
    let mut packets = arena.buff(i, 303_136, now, None, None, None)?;
    let (a, b) = (arena.position_at(i, now), arena.position_at(target, now));
    let distance = dist(a, b);
    if distance <= 72.0 || arena.cc_immune(target, now, false)? {
        return Ok(packets);
    }
    let half = (distance - 72.0) / 2.0;
    let ends = [
        (i, clipped(arena, a, point_at(a, b, half / distance))),
        (target, clipped(arena, b, point_at(b, a, half / distance))),
    ];
    let id = arena.actors[i].id;
    for (actor, dest) in ends {
        let origin = arena.position_at(actor, now);
        let duration = arena.set_motion(actor, origin, dest, 720, now, 3)?;
        let dest = arena.actors[actor].motion.map_or(dest, |motion| motion.dest);
        arena.actors[actor].forced_until = now + duration;
        packets.extend(arena.interrupt(actor, now)?);
        let actor_id = arena.actors[actor].id;
        packets.push(move_packet(dest, 720, 3, actor_id)?);
        if actor == target {
            for template in [303_132, 303_133, 303_134, 303_135] {
                packets.extend(arena.buff(i, template, now, Some(actor_id), Some(duration), None)?);
            }
            let pull = Pull {
                target: actor_id,
                generation: arena.actors[target].generation,
                previous: now,
                end: now + duration,
            };
            arena.queue_actor(id, now + duration.min(20), ActorEvent::Kit(Box::new(SpiderEvent::PullWeb(pull))));
        }
    }
    Ok(packets)
}

fn event(arena: &mut Arena, i: usize, now: Ms, event: Box<dyn TankState>) -> R<Vec<Out>> {
    let Some(event) = event.as_any().downcast_ref::<SpiderEvent>() else {
        return Err(ArenaError::Failure(format!("not a Spider Man event: {event:?}")));
    };
    match event.clone() {
        SpiderEvent::PullWeb(pull) => pull_web(arena, i, now, pull),
        SpiderEvent::Regen { generation } => {
            if !arena.actors[i].alive() || arena.actors[i].generation != generation {
                return Ok(Vec::new());
            }
            queue(arena, i, now + 1000, SpiderEvent::Regen { generation });
            let amount = arena.actors[i].stat_int("iMpRecover")?;
            resource(arena, i, amount)
        }
        SpiderEvent::Shot {
            generation,
            template,
            start,
            dest,
            power,
        } => {
            if !arena.actors[i].alive()
                || generation != arena.actors[i].generation
                || arena.blocked_action(i, Action::Attack, now)?
            {
                return Ok(Vec::new());
            }
            let factor = if template == 303_401 { dec("1.05") } else { dec("1.5") };
            let raw = power.mul(&factor, &CTX)?;
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = template == 303_131;
            opts.power = Some(power);
            arena.shoot_with(i, template, start, dest, now, raw, opts)
        }
        SpiderEvent::Dash { token } => dash_step(arena, i, now, token),
        SpiderEvent::WebTick { token } => web_tick(arena, i, now, token),
        SpiderEvent::WebDot { key, token } => web_dot(arena, i, now, key, token),
        SpiderEvent::FieldOpen { token } => field_open(arena, i, now, token),
        SpiderEvent::FieldPresence { token } => field_presence(arena, i, now, token),
        SpiderEvent::FieldDamage { token } => field_damage(arena, i, now, token),
        SpiderEvent::FieldClock { token } => field_clock(arena, i, now, token),
        SpiderEvent::FieldEnd { token } => {
            let mut packets = field_clock(arena, i, now, token)?;
            if let Some(field) = state_mut(arena, i)?.fields.remove(&token) {
                packets.extend(arena.remove_object(field.id, true)?);
            }
            Ok(packets)
        }
    }
}

/// `pull_web`: a pulled target that crosses a web is rooted.
fn pull_web(arena: &mut Arena, i: usize, now: Ms, mut pull: Pull) -> R<Vec<Out>> {
    let target = arena.must_find(pull.target)?;
    if !arena.actors[target].alive() || arena.actors[target].generation != pull.generation {
        return Ok(Vec::new());
    }
    let (start, end) = (arena.position_at(target, pull.previous), arena.position_at(target, now));
    let webs: Vec<Point> = state(arena, i)?.webs.values().map(|web| web.pos).collect();
    for pos in webs {
        if circle_contact(start, end, pos, pos, 72.0).is_some() {
            return arena.buff(i, 303_141, now, Some(pull.target), None, None);
        }
    }
    pull.previous = now;
    if now < pull.end {
        let due = (now + 20).min(pull.end);
        queue(arena, i, due, SpiderEvent::PullWeb(pull));
    }
    Ok(Vec::new())
}

/// `spider_dash`: one step of the dash of the E.
fn dash_step(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(mut dash) = state(arena, i)?.dash.clone().filter(|dash| dash.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[i].alive() {
        return Ok(Vec::new());
    }
    let (start, end) = (arena.position_at(i, dash.previous), arena.position_at(i, now));
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    for target in 0..arena.actors.len() {
        let key = (arena.actors[target].id, arena.actors[target].generation);
        if !arena.actors[target].alive() || arena.actors[target].camp == camp || dash.hits.contains(&key) {
            continue;
        }
        if arena.actor_contact(start, end, target, dash.previous, now, 72.0).is_none() {
            continue;
        }
        dash.hits.push(key);
        if let Some(live) = state_mut(arena, i)?.dash.as_mut().filter(|live| live.token == token) {
            live.hits.push(key);
        }
        let raw = dash.power.mul(&dec("2.46"), &CTX)?;
        packets.extend(arena.damage_with(i, raw, now, DamageOpts::new(target, School::Energy))?.0);
        for template in [303_213, 303_214, 303_215] {
            packets.extend(arena.buff(i, template, now, Some(key.0), None, None)?);
        }
        packets.extend(resource(arena, i, 25)?);
        let heal = dash.power.mul(&dec(".75"), &CTX)?;
        packets.extend(arena.restore_hp(i, &heal, now)?);
    }
    let webs: Vec<(u32, Web)> = state(arena, i)?.webs.iter().map(|(k, v)| (*k, v.clone())).collect();
    for (key, web) in webs {
        if circle_contact(start, end, web.pos, web.pos, 144.0).is_some() {
            state_mut(arena, i)?.webs.remove(&key);
            packets.extend(arena.remove_object(web.id, true)?);
            arena.actors[i].set_cooldown(1, now);
            packets.push(cooldown_packet(arena, i, 1)?);
        }
    }
    if now >= dash.end {
        state_mut(arena, i)?.dash = None;
        for template in [303_202, 303_203] {
            packets.extend(arena.remove_buff(i, template, now)?);
        }
    } else {
        if let Some(live) = state_mut(arena, i)?.dash.as_mut().filter(|live| live.token == token) {
            live.previous = now;
        }
        queue(arena, i, (now + 20).min(dash.end), SpiderEvent::Dash { token });
    }
    Ok(packets)
}

/// `web_tick`: the enemies on a web get its buffs.
fn web_tick(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(web) = state(arena, i)?.webs.get(&token).cloned() else {
        return Ok(Vec::new());
    };
    if now >= web.end {
        state_mut(arena, i)?.webs.remove(&token);
        return arena.remove_object(web.id, false);
    }
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    for target in 0..arena.actors.len() {
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && dist(web.pos, arena.position_at(target, now)) <= 72.0
        {
            packets.extend(web_contact(arena, i, target, &web.power, now)?);
        }
    }
    queue(arena, i, (now + 100).min(web.end), SpiderEvent::WebTick { token });
    Ok(packets)
}

/// `web_dot`: one tick of the damage of a web.
fn web_dot(arena: &mut Arena, i: usize, now: Ms, key: (Id, u32), token: u32) -> R<Vec<Out>> {
    let target = arena.must_find(key.0)?;
    let Some(dot) = state(arena, i)?.web_dots.get(&key).cloned().filter(|dot| dot.token == token) else {
        return Ok(Vec::new());
    };
    if !arena.actors[target].alive()
        || arena.actors[target].generation != key.1
        || now > dot.end
        || arena.actors[target].buff_versions.get(&303_403) != Some(&dot.version)
    {
        return Ok(Vec::new());
    }
    queue(arena, i, now + 1000, SpiderEvent::WebDot { key, token });
    let mut opts = DamageOpts::new(target, School::Energy);
    opts.periodic = true;
    Ok(arena.damage_with(i, dot.power.mul(&dec(".5"), &CTX)?, now, opts)?.0)
}

fn field_open(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(field) = state(arena, i)?.fields.get(&token).cloned() else {
        return Ok(Vec::new());
    };
    let mut packets = arena.remove_object(field.id, true)?;
    let (ident, packet) = arena.add_object(i, 303_301, field.pos)?;
    if let Some(field) = state_mut(arena, i)?.fields.get_mut(&token) {
        field.id = ident;
        field.previous = now;
    }
    packets.push(packet);
    for offset in (1000..=6000).step_by(1000) {
        queue(arena, i, now + offset, SpiderEvent::FieldDamage { token });
    }
    queue(arena, i, now + 20, SpiderEvent::FieldClock { token });
    queue(arena, i, now, SpiderEvent::FieldPresence { token });
    queue(arena, i, now + 6000, SpiderEvent::FieldEnd { token });
    Ok(packets)
}

fn field_presence(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(field) = state(arena, i)?.fields.get(&token).cloned() else {
        return Ok(Vec::new());
    };
    if now >= field.end {
        return Ok(Vec::new());
    }
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    for target in 0..arena.actors.len() {
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && dist(field.pos, arena.position_at(target, now)) <= 300.0
        {
            let target_id = arena.actors[target].id;
            for template in [303_303, 303_305] {
                packets.extend(arena.buff(i, template, now, Some(target_id), None, None)?);
            }
        }
    }
    queue(arena, i, now + 500, SpiderEvent::FieldPresence { token });
    Ok(packets)
}

fn field_damage(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(field) = state(arena, i)?.fields.get(&token).cloned() else {
        return Ok(Vec::new());
    };
    let camp = arena.actors[i].camp;
    let mut packets = Vec::new();
    for target in 0..arena.actors.len() {
        if arena.actors[target].alive()
            && arena.actors[target].camp != camp
            && dist(field.pos, arena.position_at(target, now)) <= 300.0
        {
            let mut opts = DamageOpts::new(target, School::Energy);
            opts.periodic = true;
            packets.extend(arena.damage_with(i, field.power.mul(&dec(".6"), &CTX)?, now, opts)?.0);
        }
    }
    if dist(field.pos, arena.position_at(i, now)) <= 300.0 {
        packets.extend(resource(arena, i, 20)?);
    }
    Ok(packets)
}

/// `spider_field_clock`: the cooldowns run three times as fast in the own field.
fn field_clock(arena: &mut Arena, i: usize, now: Ms, token: u32) -> R<Vec<Out>> {
    let Some(field) = state(arena, i)?.fields.get(&token).cloned() else {
        return Ok(Vec::new());
    };
    let mut packets = Vec::new();
    // Two extra ms per elapsed ms while the caster is inside its field.
    if dist(field.pos, arena.position_at(i, now)) <= 300.0 {
        let extra = (now - field.previous) * 2;
        for slot in [1, 10] {
            let end = arena.actors[i].cooldown(slot).unwrap_or(0);
            if end > now {
                arena.actors[i].set_cooldown(slot, now.max(end - extra));
            }
        }
        let state = state_mut(arena, i)?;
        if state.r_next_charge != 0 {
            state.r_next_charge -= extra;
        }
        packets.extend(arena.update(i, now)?);
        if (now - field.begin).rem_euclid(500) == 0 {
            packets.push(cooldown_packet(arena, i, 1)?);
            packets.push(cooldown_packet(arena, i, 10)?);
        }
    }
    if let Some(field) = state_mut(arena, i)?.fields.get_mut(&token) {
        field.previous = now;
    }
    if now < field.end {
        queue(arena, i, (now + 20).min(field.end), SpiderEvent::FieldClock { token });
    }
    Ok(packets)
}

/// `_flight(flight, now)`: the shot of the R leaves a web where it stops.
fn flight(arena: &mut Arena, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
    if flight.template != 303_401 {
        return arena.base_flight(i, flight, now);
    }
    let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
    let span = (finish - begin) as f64;
    let start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
    let fraction = (now - begin) as f64 / span;
    let end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
    let wall = arena.map.wall_contact(start, end, 0.0, &[], false);
    let camp = arena.actors[i].camp;
    let mut contact: Option<(f64, Id)> = None;
    for target in 0..arena.actors.len() {
        if !arena.actors[target].alive() || arena.actors[target].camp == camp {
            continue;
        }
        let Some(hit) = arena.actor_contact(start, end, target, previous, now, TANK_CONTACT_RADIUS) else {
            continue;
        };
        if wall.is_some_and(|wall| hit >= wall) {
            continue;
        }
        let id = arena.actors[target].id;
        if contact.is_none_or(|(least, ident)| hit < least || (hit == least && id < ident)) {
            contact = Some((hit, id));
        }
    }
    let mut packets = Vec::new();
    if let Some((_, ident)) = contact {
        let target = arena.must_find(ident)?;
        if arena.projectile_blocked(i, target, now)? {
            return Ok(vec![expired_bullet(flight.id)?]);
        }
        packets.extend(arena.damage_with(i, flight.raw.clone(), now, DamageOpts::new(target, School::Energy))?.0);
    }
    if contact.is_some() || wall.is_some() || now >= finish {
        let fraction = match (contact, wall) {
            (Some((hit, _)), _) => hit,
            (None, Some(wall)) => wall,
            (None, None) => 1.0,
        };
        let pos = round_point(point_at(start, end, fraction));
        packets.push(blown(flight.id)?);
        if arena.actors[i].alive() && arena.actors[i].generation == flight.source_generation {
            packets.extend(web(arena, i, pos, flight.power.clone(), now)?);
        }
        return Ok(packets);
    }
    flight.previous = now;
    arena.queue_flight(i, (now + 20).min(finish), *flight, now);
    Ok(packets)
}

/// `cast(slot, start, dest, target_id, now)`.
fn cast(arena: &mut Arena, i: usize, slot: u8, start: Point, dest: Point, _target: Id, now: Ms) -> R<Vec<Out>> {
    if slot_skill(slot).is_none()
        || arena.blocked_action(i, Action::Attack, now)?
        || arena.skill_sealed(i, slot, now)?
        || arena.actors[i].cooldown(slot).is_some_and(|end| end > now)
    {
        return Ok(Vec::new());
    }
    if slot != 2 && (!arena.map.inside(dest) || start == dest) {
        return Ok(Vec::new());
    }
    let mp = arena.actors[i].ext.mp;
    let (dashing, r_count) = {
        let state = state(arena, i)?;
        (state.dash.is_some(), state.r_count)
    };
    if (slot == 1 && (mp < 25 || dashing)) || (slot == 10 && r_count == 0) {
        return Ok(Vec::new());
    }
    if slot == 0 && arena.has(i, 303_112, now) {
        return Ok(Vec::new());
    }
    let power = arena.combat_stat(i, Stat::EnergyAttack, now)?;
    let interval = arena.fire_interval(i, now)?;
    let wait = match slot {
        0 => interval,
        1 => 8000,
        2 => 25000,
        _ => 1500,
    };
    let wait = arena.skill_cooldown(i, wait, slot)?;
    arena.actors[i].set_cooldown(slot, now + wait);
    let mut packets = if slot != 0 {
        arena.buff(i, 303_111, now, None, None, None)?
    } else {
        Vec::new()
    };
    let (id, generation) = (arena.actors[i].id, arena.actors[i].generation);
    if slot == 0 {
        if arena.has(i, 303_113, now) {
            packets.extend(arena.remove_buff(i, 303_113, now)?);
            let shot = SpiderEvent::Shot {
                generation,
                template: 303_131,
                start,
                dest,
                power,
            };
            queue(arena, i, now + 100, shot);
        } else {
            let mut opts = ShootOpts::new(School::Energy);
            opts.basic = true;
            packets.extend(arena.shoot_with(i, 303_100, start, dest, now, power, opts)?);
        }
    } else if slot == 10 {
        let wait = arena.skill_cooldown(i, 6000, NO_SLOT)?;
        let state = state_mut(arena, i)?;
        state.r_count -= 1;
        if state.r_next_charge == 0 {
            state.r_next_charge = now + wait;
        }
        for template in [303_112, 303_113] {
            packets.extend(arena.buff(i, template, now, None, None, None)?);
        }
        packets.push(changed_packet(arena, i, 0)?);
        packets.push(cooldown_packet(arena, i, 0)?);
        let shot = SpiderEvent::Shot {
            generation,
            template: 303_401,
            start,
            dest,
            power,
        };
        queue(arena, i, now + 100, shot);
    } else if slot == 1 {
        packets.extend(resource(arena, i, -25)?);
        let dest = clipped(arena, start, point_at(start, dest, 360.0 / dist(start, dest)));
        // MOVE_DASH (3), not MOVE_TRANSFER (2): the native/HTML5 self consumer ignores
        // transfer as a walking update.
        let duration = arena.set_motion(i, start, dest, 720, now, 3)?;
        let dest = arena.actors[i].motion.map_or(dest, |motion| motion.dest);
        arena.actors[i].forced_until = now + duration;
        let token = next_serial(arena, i)?;
        state_mut(arena, i)?.dash = Some(Dash {
            token,
            power,
            previous: now,
            end: now + duration,
            hits: Vec::new(),
        });
        for template in [303_202, 303_203] {
            packets.extend(arena.buff(i, template, now, None, Some(duration), None)?);
        }
        packets.push(scene(Scene {
            moves: vec![protocol::move_event(dest, 720, 3, id)?],
            skills: vec![protocol::skill_event(303_201, start, dest, 0, id, 0)?],
            ..Default::default()
        })?);
        queue(arena, i, now + duration.min(20), SpiderEvent::Dash { token });
    } else {
        let (ident, packet) = arena.add_object(i, 303_311, start)?;
        state_mut(arena, i)?.fields.insert(
            ident,
            Field {
                id: ident,
                pos: start,
                power,
                begin: now + 500,
                end: now + 6500,
                previous: now + 500,
            },
        );
        queue(arena, i, now + 500, SpiderEvent::FieldOpen { token: ident });
        packets.push(skill_packet(303_301, start, start, id, id, 0)?);
        packets.push(packet);
    }
    packets.push(cooldown_packet(arena, i, slot)?);
    Ok(packets)
}

/// `actor.dash` (for the bot kit).
pub(crate) fn dashing(arena: &Arena, i: usize) -> R<bool> {
    Ok(state(arena, i)?.dash.is_some())
}

/// `actor.fields`: the position and the end of each field (for the bot kit).
pub(crate) fn fields(arena: &Arena, i: usize) -> R<Vec<(Point, Ms)>> {
    Ok(state(arena, i)?.fields.values().map(|field| (field.pos, field.end)).collect())
}
