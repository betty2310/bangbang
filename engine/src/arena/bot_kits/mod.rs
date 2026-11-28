//! The bot kits: one file for each `server/bot_aiNN.py`.
//!
//! `bot_ai.py` asks the kit of the tank of a bot at fixed points of `decide`,
//! `_native_combat`, `support`, `perform`, `useful_last_stand`, `observe` and `walk`.
//! Each Python kit module has a set `TANKS`, and the sets do not overlap, so each tank
//! has one `BotKit` table here: one function for each point. The `DEFAULT` table is the
//! code of `bot_ai.py` for a tank that is in no kit (Gundam, Iron Man, Quan Vu, Captain
//! and Mermaid).
//!
//! To add a kit: write `bot_kits/<name>.rs` with `pub(crate) static KIT: BotKit`, give
//! the tanks of the kit in `tanks`, and add it to `ALL`.

#![allow(dead_code)] // The API is for the kits; not each kit uses each function.

pub(crate) mod ai01;
pub(crate) mod ai02;
pub(crate) mod ai03;
pub(crate) mod ai04;
pub(crate) mod ai05;
pub(crate) mod ai06;
pub(crate) mod ai07;
pub(crate) mod ai08;

use crate::geometry::{dist, Point};

use super::bots::{perform, Brain, Observation};
use super::tanks::{ironman, quanvu, Flag, TankState};
use super::{Arena, Id, Ms, Out, CTX, R};

/// One skill that a kit tries: `(slot, point, ident)` of the Python kit.
pub type Choice = (u8, Point, Id);

/// The values of `_native_combat(arena, actor, brain, seen, nearby, allies, target, dest,
/// retreat, blocked, recovering, now)` that the kits read.
pub struct Fight<'a> {
    /// The tanks of the camp in 600 px, with the bot (`allies`).
    pub allies: &'a [usize],
    pub target: &'a Observation,
    /// The rows that the bot can select (`nearby` after the obstacle filter).
    pub nearby: &'a [&'a Observation],
    /// All rows of the last observation (`seen`).
    pub seen: &'a [&'a Observation],
    pub dest: Point,
    pub retreat: bool,
    pub blocked: bool,
    pub recovering: bool,
    pub now: Ms,
}

type Choices = R<Vec<Choice>>;

/// The points of `bot_ai.py` that read the kit of the tank. See the module comment.
#[derive(Clone, Copy)]
pub struct BotKit {
    pub tanks: &'static [i64],
    /// `observation(actor, target, now)`: the keys that the kit adds to a row of
    /// `observe` (`Observation::kit`). `None`: the kit adds no keys.
    pub observation: Option<fn(&Arena, usize, usize, Ms) -> R<Box<dyn TankState>>>,
    /// `desired_range(actor, now)`: the distance that the bot keeps to its target.
    pub desired_range: fn(&Arena, usize, Ms) -> R<f64>,
    /// The exceptions of `decide` to the step back when `distance < desired - 70`:
    /// true when the bot does not step back at this desired range.
    pub holds_close: fn(&Arena, usize, f64) -> bool,
    /// `basic_range(actor, now)` of `_native_combat`: the range of the basic attack.
    /// The default is `int(actor.stats['nFireRange'])`.
    pub basic_range: fn(&Arena, usize, Ms) -> R<f64>,
    /// `structure_range(actor, now)`: the `reach` of `base_mode.firing_position`.
    /// `None` is `int(actor.stats['nFireRange'])`.
    pub structure_range: Option<fn(&Arena, usize, Ms) -> R<f64>>,
    /// `can_recover(actor[, now])`: false when the bot does not go to a repair box.
    pub can_recover: fn(&Arena, usize, Ms) -> R<bool>,
    /// `bot_ai10.soul(actor)`: true when a bot with few HP does not retreat.
    pub soul: fn(&Arena, usize) -> R<bool>,
    /// `LAST_STAND[tank]`: the slots that make a fight with few HP useful.
    pub last_stand: fn(i64) -> &'static [u8],
    /// The part of `perform` before the checks: false when the bot does not cast
    /// (`tank == 10000079 and actor.ice`).
    pub can_perform: fn(&Arena, usize, Ms) -> R<bool>,
    /// `recast(actor, slot, now)`: the cast skips the seal and the cooldown checks.
    pub recast: fn(&Arena, usize, u8, Ms) -> R<bool>,
    /// `cleanse(actor, slot, now)`: the cast skips the seal check.
    pub cleanse: fn(&Arena, usize, u8, Ms) -> R<bool>,
    /// `adjust_goal(actor, brain, seen, now, recovering)` of `support` when it has a
    /// brain. `seen` is the list that `support` gets.
    pub adjust_goal: fn(&mut Arena, usize, &mut Brain, &[&Observation], Ms, bool) -> R<()>,
    /// `support_choices(actor, allies, seen, now, brain, recovering)`. `brain` is
    /// `None` when `support` has no brain.
    pub support_choices: fn(&mut Arena, usize, &[usize], &[&Observation], Ms, Option<&mut Brain>, bool) -> Choices,
    /// A kit that has its own `decide` in `_native_combat` (`bot_ai19.decide`).
    pub decide: Option<fn(&mut Arena, usize, &mut Brain, &Fight) -> R<Vec<Out>>>,
    /// `steer(actor, brain, dest, ...)` at the start of `_native_combat`.
    pub steer: fn(&mut Arena, usize, &mut Brain, &Fight) -> R<()>,
    /// `_native_combat` when the actor has a `channel`: `None` continues the combat.
    pub channel: fn(&mut Arena, usize, &Fight) -> R<Option<Vec<Out>>>,
    /// The skills that the kit uses before the check `actor.blocked('attack', now)`
    /// (Thach Sanh R, Edwina R, the ready skill of tank 10000099).
    pub before_attack_check: fn(&mut Arena, usize, &mut Brain, &Fight) -> R<Vec<Out>>,
    /// `hold_stealth`, `hold_fog`, `hold_flight`: true when the bot does not attack.
    pub hold: fn(&Arena, usize, &Fight) -> R<bool>,
    /// `structure_choices(...)`: the skills on an obstacle in line, before the basic
    /// attack. The call is only when the bot does not retreat.
    pub structure_choices: fn(&mut Arena, usize, &mut Brain, &Fight) -> Choices,
    /// `choices(actor, brain, target, nearby, dest, retreat, blocked, now)`.
    pub choices: fn(&mut Arena, usize, &mut Brain, &Fight) -> Choices,
    /// `bot_ai08.basic_allowed(actor, brain, target, now)`.
    pub basic_allowed: fn(&mut Arena, usize, &mut Brain, &Fight) -> R<bool>,
    /// `actor._activity(now)` at a walk step (Pea).
    pub activity: fn(&mut Arena, usize, Ms) -> R<Vec<Out>>,
}

impl std::fmt::Debug for BotKit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BotKit({:?})", self.tanks)
    }
}

/// Tries the choices in order with `perform`: the first cast that sends packets wins.
pub(crate) fn try_choices(arena: &mut Arena, i: usize, choices: Vec<Choice>, now: Ms) -> R<Vec<Out>> {
    for (slot, point, ident) in choices {
        let packets = perform(arena, i, slot, point, ident, now)?;
        if !packets.is_empty() {
            return Ok(packets);
        }
    }
    Ok(Vec::new())
}

fn generic_desired_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    Ok(match arena.actors[i].info.tank_id {
        10000056 => 125.0,
        10000031 => 340.0,
        _ => 420.0,
    })
}
fn generic_holds_close(arena: &Arena, i: usize, _: f64) -> bool {
    matches!(arena.actors[i].info.tank_id, 10000056 | 10000003)
}
pub(crate) fn fire_range(arena: &Arena, i: usize, _: Ms) -> R<f64> {
    Ok(arena.actors[i].stat_int("nFireRange")? as f64)
}
fn yes(_: &Arena, _: usize, _: Ms) -> R<bool> {
    Ok(true)
}
fn no_soul(_: &Arena, _: usize) -> R<bool> {
    Ok(false)
}
/// `useful_last_stand` for a tank in no kit.
fn generic_last_stand(tank: i64) -> &'static [u8] {
    match tank {
        10000056 => &[10, 1],
        10000031 | 10000065 => &[10, 2],
        _ => &[],
    }
}
fn no_slot(_: &Arena, _: usize, _: u8, _: Ms) -> R<bool> {
    Ok(false)
}
fn no_goal(_: &mut Arena, _: usize, _: &mut Brain, _: &[&Observation], _: Ms, _: bool) -> R<()> {
    Ok(())
}
fn no_support(_: &mut Arena, _: usize, _: &[usize], _: &[&Observation], _: Ms, _: Option<&mut Brain>, _: bool) -> Choices {
    Ok(Vec::new())
}
fn no_steer(_: &mut Arena, _: usize, _: &mut Brain, _: &Fight) -> R<()> {
    Ok(())
}
/// `_native_combat` with a `channel` for a kit that is not in the list of the kits
/// that continue: the channel aims at `dest`, and the bot does nothing else.
pub(crate) fn hold_channel(arena: &mut Arena, i: usize, fight: &Fight) -> R<Option<Vec<Out>>> {
    if !(arena.actors[i].rules.flag)(arena, i, Flag::Channel) {
        return Ok(None);
    }
    (arena.actors[i].rules.channel_dest)(arena, i, fight.dest)?;
    Ok(Some(Vec::new()))
}
/// `_native_combat` with a `channel` for a kit of the list (bot_ai04, 06, 07, 09, 10).
pub(crate) fn continue_channel(_: &mut Arena, _: usize, _: &Fight) -> R<Option<Vec<Out>>> {
    Ok(None)
}
fn no_packets(_: &mut Arena, _: usize, _: &mut Brain, _: &Fight) -> R<Vec<Out>> {
    Ok(Vec::new())
}
fn no_hold(_: &Arena, _: usize, _: &Fight) -> R<bool> {
    Ok(false)
}
fn no_choices(_: &mut Arena, _: usize, _: &mut Brain, _: &Fight) -> Choices {
    Ok(Vec::new())
}
fn basic_allowed(_: &mut Arena, _: usize, _: &mut Brain, _: &Fight) -> R<bool> {
    Ok(true)
}
fn no_activity(_: &mut Arena, _: usize, _: Ms) -> R<Vec<Out>> {
    Ok(Vec::new())
}

/// `_native_combat` for a tank in no kit: the skill slots in order of the tank.
fn generic_choices(arena: &mut Arena, i: usize, _: &mut Brain, fight: &Fight) -> Choices {
    let pos = arena.position_at(i, fight.now);
    let target = fight.target;
    let distance = dist(pos, target.pos);
    let (dest, ident) = (fight.dest, target.id);
    let mut slots: Vec<(u8, Id)> = Vec::new();
    match arena.actors[i].info.tank_id {
        10000019 => {
            if distance < 270.0 || fight.retreat {
                slots.push((10, ident));
            }
            if distance < 560.0 {
                slots.push((1, ident));
            }
            if distance < 650.0 && (fight.nearby.len() > 1 || target.hp < 0.65) {
                slots.push((2, ident));
            }
        }
        10000001 => {
            if distance < 600.0 {
                slots.push((1, ident));
            }
            if distance < 650.0 {
                slots.push((10, ident));
            }
            if distance < 550.0 && !fight.retreat && fight.allies.len() >= 2 {
                slots.push((2, ident));
            }
        }
        10000056 => {
            if distance <= 288.0 && target.hp < 0.30 {
                slots.push((2, ident));
            }
            if distance <= 216.0 {
                slots.push((10, ident));
            }
            if (quanvu::e_second_until(arena, i) > fight.now && distance < 480.0) || (distance > 200.0 && !fight.retreat) {
                slots.push((1, ident));
            }
        }
        10000031 => {
            // `min(allies, key=ratio)`: the first ally with the least part of its HP.
            let mut weak: Option<(f64, usize)> = None;
            for &ally in fight.allies {
                let actor = &arena.actors[ally];
                let ratio = actor.hp.div(&actor.max_hp, &CTX)?.to_f64();
                if weak.is_none_or(|(least, _)| ratio < least) {
                    weak = Some((ratio, ally));
                }
            }
            if let Some((ratio, ally)) = weak {
                if ratio < 0.6 {
                    slots.push((10, arena.actors[ally].id));
                }
            }
            let own = {
                let actor = &arena.actors[i];
                actor.hp.div(&actor.max_hp, &CTX)?.to_f64()
            };
            if fight.allies.len() > 1 && (own < 0.65 || fight.nearby.len() >= 2) {
                slots.push((2, arena.actors[i].id));
            }
            if distance < 560.0 {
                slots.push((1, ident));
            }
        }
        10000065 => {
            if distance < 600.0 {
                slots.push((1, ident));
            }
            if distance < 620.0 {
                slots.push((10, ident));
            }
            if distance < 750.0 && (fight.nearby.len() >= 2 || fight.retreat) {
                slots.push((2, ident));
            }
        }
        _ => {}
    }
    Ok(slots.into_iter().map(|(slot, ident)| (slot, dest, ident)).collect())
}

/// `_native_combat` with a `channel`: Iron Man turns its beam to `dest`
/// (`actor.aim_bot_channel(dest, now)`); another tank aims its channel.
fn generic_channel(arena: &mut Arena, i: usize, fight: &Fight) -> R<Option<Vec<Out>>> {
    if arena.actors[i].info.tank_id == ironman::TANK {
        if !(arena.actors[i].rules.flag)(arena, i, Flag::Channel) {
            return Ok(None);
        }
        return Ok(Some(ironman::aim_bot_channel(arena, i, fight.dest, fight.now)?));
    }
    hold_channel(arena, i, fight)
}

/// The bot rules of a tank in no kit.
pub(crate) const DEFAULT: BotKit = BotKit {
    tanks: &[],
    observation: None,
    desired_range: generic_desired_range,
    holds_close: generic_holds_close,
    basic_range: fire_range,
    structure_range: None,
    can_recover: yes,
    soul: no_soul,
    last_stand: generic_last_stand,
    can_perform: yes,
    recast: no_slot,
    cleanse: no_slot,
    adjust_goal: no_goal,
    support_choices: no_support,
    decide: None,
    steer: no_steer,
    channel: generic_channel,
    before_attack_check: no_packets,
    hold: no_hold,
    structure_choices: no_choices,
    choices: generic_choices,
    basic_allowed,
    activity: no_activity,
};

/// The kits of the engine.
pub(crate) static ALL: &[&BotKit] = &[&ai01::KIT, &ai02::KIT, &ai03::KIT, &ai04::KIT, &ai05::KIT, &ai06::KIT, &ai07::KIT, &ai08::KIT];

/// The bot rules of a tank.
pub(crate) fn kit_for(tank_id: i64) -> &'static BotKit {
    ALL.iter()
        .copied()
        .find(|kit| kit.tanks.contains(&tank_id))
        .unwrap_or(&DEFAULT)
}
