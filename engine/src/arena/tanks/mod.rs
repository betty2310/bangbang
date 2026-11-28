//! The tank kits: one file for each `server/*_actions.py`.
//!
//! A Python tank class overrides methods of `TankActions`. A Rust tank gives a
//! `TankRules` table: one function for each method that the Python class overrides,
//! and the default (`DEFAULT`, the `TankActions` method) for each other method. The
//! functions take the arena and the position of the actor, as the core functions do,
//! so a kit can call any core function. The state of the kit (the attributes that the
//! Python `__init__` adds) is a `TankState` in `Actor::kit`; a kit reads it with
//! `arena.actors[i].state::<KitState>()`.
//!
//! To add a tank: write `tanks/<name>.rs` with `pub(crate) static RULES: TankRules`,
//! and add it to `ALL`. A tank that is not in `ALL` makes a room use the Python engine.

#![allow(dead_code)] // The core API is for the kits; not each kit uses each function.

use std::any::Any;
use std::fmt::Debug;

use crate::combat_math::{HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::Point;

use super::{Actor, Arena, AttackKey, Flight, Id, Ms, Out, R};

pub(crate) mod aquaman;
pub(crate) mod athena;
pub(crate) mod batch05;
pub(crate) mod baymax;
pub(crate) mod captain;
pub(crate) mod chopper;
pub(crate) mod chudu;
pub(crate) mod edwina;
pub(crate) mod common;
pub(crate) mod diaochan;
pub(crate) mod elsa;
pub(crate) mod firegod;
pub(crate) mod fox;
pub(crate) mod gilgamesh;
pub(crate) mod giong;
pub(crate) mod groot;
pub(crate) mod gundam;
pub(crate) mod hikari;
pub(crate) mod hulk;
pub(crate) mod hulu;
pub(crate) mod ironman;
pub(crate) mod kirito;
pub(crate) mod legolas;
pub(crate) mod lubu;
pub(crate) mod luffy;
pub(crate) mod medusa;
pub(crate) mod mikasa;
pub(crate) mod mermaid;
pub(crate) mod mulan;
pub(crate) mod ox;
pub(crate) mod panther;
pub(crate) mod panda;
pub(crate) mod pikachu;
pub(crate) mod quanvu;
pub(crate) mod scorpion;
pub(crate) mod spider;
pub(crate) mod sponge;
pub(crate) mod starlord;
pub(crate) mod swordgod;
pub(crate) mod teddy;
pub(crate) mod thachsanh;
pub(crate) mod thor;
pub(crate) mod thuytinh;
pub(crate) mod tsubasa;
pub(crate) mod wukong;
pub(crate) mod zhaoyun;
pub(crate) mod zoro;

/// The state of a kit, of a custom event or of the custom keys of a projectile.
///
/// `rebase` moves each time of the state by the shift of `Arena::rebase`. The Python
/// engine moves the values of the keys of `battle_persistence.TIMES` (and of
/// `cooldowns`, `buff_started`, `motion`), so a kit moves the same fields.
pub trait TankState: Any + Debug + Send + Sync {
    fn clone_box(&self) -> Box<dyn TankState>;
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
    fn rebase(&mut self, _shift: &dyn Fn(&mut Ms)) {}
}

impl Clone for Box<dyn TankState> {
    fn clone(&self) -> Self {
        self.clone_box()
    }
}

/// Implements the boilerplate of `TankState` for a `Clone + Debug` type. Give a
/// rebase function when the state has times: `tank_state!(MyState, |s, shift| ...)`.
#[macro_export]
macro_rules! tank_state {
    ($type:ty) => {
        impl $crate::arena::tanks::TankState for $type {
            fn clone_box(&self) -> Box<dyn $crate::arena::tanks::TankState> {
                Box::new(self.clone())
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }
        }
    };
    ($type:ty, $rebase:expr) => {
        impl $crate::arena::tanks::TankState for $type {
            fn clone_box(&self) -> Box<dyn $crate::arena::tanks::TankState> {
                Box::new(self.clone())
            }
            fn as_any(&self) -> &dyn std::any::Any {
                self
            }
            fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
                self
            }
            fn rebase(&mut self, shift: &dyn Fn(&mut $crate::arena::Ms)) {
                let rebase: fn(&mut Self, &dyn Fn(&mut $crate::arena::Ms)) = $rebase;
                rebase(self, shift)
            }
        }
    };
}

/// The state of a tank whose kit adds no attributes.
#[derive(Clone, Debug, Default)]
pub struct NoState;
tank_state!(NoState);

/// `action` of `actor.blocked(action, now)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Move,
    Attack,
    /// Another text: only the common checks apply.
    Other,
}

/// The keyword arguments of `actor.damage(raw, now, ...)`.
#[derive(Clone, Debug)]
pub struct DamageOpts {
    /// `target`: `None` is `self.enemy`.
    pub target: Option<usize>,
    pub school: School,
    pub basic: bool,
    pub lifesteal: Decimal,
    pub reflected: bool,
    pub attacker_ap: Option<Decimal>,
    pub periodic: bool,
    pub ignore_armor: bool,
    pub inverse_armor: bool,
    pub hp_swap_loss: Decimal,
    pub resolved_damage: Option<Decimal>,
    pub source_generation: Option<u32>,
    pub credit_override: Option<(Id, u32)>,
    pub allow_friendly: bool,
    pub critical_handled: bool,
    pub crystal_vamp: bool,
    pub critical_display: bool,
    pub ignore_reductions: bool,
}

impl DamageOpts {
    pub(crate) fn new(target: usize, school: School) -> Self {
        DamageOpts {
            target: Some(target),
            school,
            basic: false,
            lifesteal: Decimal::zero(),
            reflected: false,
            attacker_ap: None,
            periodic: false,
            ignore_armor: false,
            inverse_armor: false,
            hp_swap_loss: Decimal::zero(),
            resolved_damage: None,
            source_generation: None,
            credit_override: None,
            allow_friendly: false,
            critical_handled: false,
            crystal_vamp: true,
            critical_display: false,
            ignore_reductions: false,
        }
    }

    pub(crate) fn basic(mut self, basic: bool) -> Self {
        self.basic = basic;
        self
    }
}

/// The keyword arguments of `actor.shoot(template, start, dest, now, raw, ...)`.
#[derive(Clone, Debug)]
pub struct ShootOpts {
    pub school: School,
    pub basic: bool,
    pub target: Option<usize>,
    pub speed_multiplier: f64,
    pub proc: bool,
    /// `power`: `None` is `combat_stat('iEgAtk')`.
    pub power: Option<Decimal>,
    pub lifesteal: Decimal,
    pub reflected: bool,
    pub hit_ids: Vec<Id>,
    /// `range_multiplier`, as a decimal (`D(range_multiplier)`).
    pub range_multiplier: Decimal,
    pub through_walls: bool,
    /// `shared_hits`: the set of another projectile (`Arena::hit_sets`).
    pub shared_hits: Option<u32>,
    pub context: Option<Box<dyn TankState>>,
    pub attack_key: Option<AttackKey>,
    pub fixed_destination: bool,
    pub critical_display: bool,
}

impl ShootOpts {
    pub(crate) fn new(school: School) -> Self {
        ShootOpts {
            school,
            basic: false,
            target: None,
            speed_multiplier: 1.0,
            proc: false,
            power: None,
            lifesteal: Decimal::zero(),
            reflected: false,
            hit_ids: Vec::new(),
            range_multiplier: Decimal::one(),
            through_walls: false,
            shared_hits: None,
            context: None,
            attack_key: None,
            fixed_destination: false,
            critical_display: false,
        }
    }
}

type Packets = R<Vec<Out>>;

/// The methods of `TankActions` that a kit can override. See the module comment.
#[derive(Clone, Copy)]
pub struct TankRules {
    pub tank_id: i64,
    /// The part of `__init__` after `TankActions.__init__`: the kit state, and other
    /// skill slots in `actor.cooldowns` when the kit changes them.
    pub init: fn(&Arena, &mut Actor, Ms) -> R<()>,
    pub cast: fn(&mut Arena, usize, u8, Point, Point, Id, Ms) -> Packets,
    /// `_cooldown(slot)`: the packet with the end of the cooldown of a slot.
    pub cooldown_packet: fn(&Arena, usize, u8) -> R<Out>,
    /// `_event(now, kind, data)` for the kinds of the kit (`ActorEvent::Kit`).
    pub event: fn(&mut Arena, usize, Ms, Box<dyn TankState>) -> Packets,
    pub flight: fn(&mut Arena, usize, Box<Flight>, Ms) -> Packets,
    pub on_bullet_hit: fn(&mut Arena, usize, &Flight, usize, Ms) -> Packets,
    pub on_dash_hit: fn(&mut Arena, usize, Point, usize, Ms) -> Packets,
    /// `interrupt(now)`; the flag is `stun=True` (Daredevil only).
    pub interrupt: fn(&mut Arena, usize, Ms, bool) -> Packets,
    pub on_death: fn(&mut Arena, usize) -> R<()>,
    pub update: fn(&mut Arena, usize, Ms) -> Packets,
    pub on_spawn: fn(&mut Arena, usize, Ms) -> Packets,
    pub handle: fn(&mut Arena, usize, u16, &[u8], Ms) -> Packets,
    pub blocked: fn(&Arena, usize, Action, Ms) -> R<bool>,
    pub skill_sealed: fn(&Arena, usize, u8, Ms) -> R<bool>,
    pub speed: fn(&Arena, usize, Ms) -> R<i64>,
    pub sync_speed: fn(&mut Arena, usize, Ms) -> Packets,
    pub attr_bonus: fn(&Arena, usize, &[i64], Ms) -> R<Decimal>,
    pub cc_immune: fn(&Arena, usize, Ms, bool) -> R<bool>,
    pub is_untargetable: fn(&Arena, usize, Ms) -> R<bool>,
    pub is_area_targetable: fn(&Arena, usize, Ms) -> R<bool>,
    pub projectile_targetable: fn(&Arena, usize, &Flight, usize, Ms) -> R<bool>,
    /// `reject_buff(row, source, now)` of the target, with the template of the row.
    pub reject_buff: fn(&mut Arena, usize, i64, usize, Ms) -> R<bool>,
    pub remove_buff: fn(&mut Arena, usize, i64, Ms, bool) -> Packets,
    pub cleanse: fn(&mut Arena, usize, Ms) -> Packets,
    /// The part of `cleanse` of another actor that reads this kit (Naruto marks,
    /// Kakashi views, Dracula links): `(arena, kit owner, cleansed actor, now)`.
    pub on_cleanse: fn(&mut Arena, usize, usize, Ms) -> Packets,
    pub on_control: fn(&mut Arena, usize, usize, i64, Ms) -> Packets,
    /// `damage(raw, now, ...)` of the attacker.
    pub damage: fn(&mut Arena, usize, Decimal, Ms, DamageOpts) -> R<(Vec<Out>, bool)>,
    pub damage_bonus: fn(&Arena, usize, usize) -> R<Decimal>,
    /// `block_hit(key, amount, now, basic=, periodic=, source=)` of the target.
    pub block_hit: fn(&mut Arena, usize, &AttackKey, &Decimal, Ms, bool, bool, Option<usize>) -> R<(bool, Vec<Out>)>,
    pub limit_hit: fn(&mut Arena, usize, &AttackKey, Decimal, Ms) -> R<Decimal>,
    pub prevent_lethal_hit: fn(&mut Arena, usize, &HitResult, Ms) -> R<Option<Vec<Out>>>,
    pub on_combat: fn(&mut Arena, usize, Ms) -> R<()>,
    /// `on_damage(source, hit, now, school, reflected, attacker_ap)` of the target.
    pub on_damage: fn(&mut Arena, usize, usize, &HitResult, Ms, School, bool, &Decimal) -> Packets,
    pub on_basic_damage: fn(&mut Arena, usize, usize, &HitResult, Ms) -> Packets,
    pub on_skill_damage: fn(&mut Arena, usize, usize, &HitResult, Ms) -> Packets,
    pub on_shield_break: fn(&mut Arena, usize, i64, Ms) -> Packets,
    pub on_target_death: fn(&mut Arena, usize, usize, Ms) -> Packets,
    pub commit_hp: fn(&mut Arena, usize, &Decimal, Ms, bool) -> Packets,
    pub restore_hp: fn(&mut Arena, usize, &Decimal, Ms) -> Packets,
    pub respawn: fn(&mut Arena, usize, Ms, u32) -> Packets,
    /// The checks of `projectile_blocked` that read the kit of the target:
    /// `dodge_projectile` (Daredevil) and `reflect_projectile` (Tsubasa, Kakashi).
    pub dodge_projectile: fn(&mut Arena, usize, Ms) -> R<bool>,
    pub reflect_projectile: fn(&mut Arena, usize, &Flight, Ms) -> R<bool>,
    /// `burning_count(now)` (Fire God); 0 for other kits.
    pub burning_count: fn(&Arena, usize, Ms) -> R<i64>,
    /// `_emergency(now)` (Baymax): the core calls it for each actor after each hit.
    pub emergency: fn(&mut Arena, usize, Ms) -> Packets,
    /// `damage_immune(school, now, periodic)` of the target.
    pub damage_immune: fn(&Arena, usize, School, Ms, bool) -> R<bool>,
    /// `add_shield(template, amount, now, caster=, duration=)` of the target.
    pub add_shield: fn(&mut Arena, usize, i64, Decimal, Ms, Option<usize>, Option<i64>) -> Packets,
    /// `_set_motion(start, dest, speed, now, kind)`; the result is the duration.
    pub set_motion: fn(&mut Arena, usize, Point, Point, i64, Ms, u8) -> R<i64>,
    pub move_destination: fn(&Arena, usize, Point, Point) -> R<Point>,
    /// `defer_hit(hit, now, source, ...)` of a target with a `ledger` (Daredevil):
    /// `None` when the kit has no ledger now.
    pub defer_hit: fn(&mut Arena, usize, &HitResult, Ms, usize, School, Option<u32>, bool, Option<(Id, u32)>) -> R<Option<HitResult>>,
    /// `defer_heal(potential_heal, now)` of a target with a `ledger`.
    pub defer_heal: fn(&mut Arena, usize, &Decimal, Ms) -> R<Option<Vec<Out>>>,
    /// `redirect_damage(amount, school, now)` of a target with a `hostage` (Cao Cao).
    pub redirect_damage: fn(&mut Arena, usize, Decimal, School, Ms) -> R<Option<(Decimal, Vec<Out>)>>,
    /// The fields of the kit that other code reads with `getattr` (see `Flag`).
    pub flag: fn(&Arena, usize, Flag) -> bool,
    /// The packets of `resume_packets` for an event of the kit in `arena.pending`:
    /// `(arena, owner, event, now)`.
    pub resume_event: fn(&Arena, usize, &dyn TankState, Ms) -> Packets,
    /// `dash_id`: the dash that the kit does now (a `dash` projectile with another
    /// ID stops).
    pub dash_id: fn(&Arena, usize) -> Option<u32>,
    /// `_resource(amount)` (Athena): the core gives resource for an absorbed shield.
    pub resource: fn(&mut Arena, usize, i64) -> Packets,
    /// `actor.channel['dest'] = dest`: a bot aims the channel of the kit (see `Flag::Channel`).
    pub channel_dest: fn(&mut Arena, usize, Point) -> R<()>,
    /// The skill slots that have a charge attribute (`e_next_charge`, `space_next_charge`,
    /// `r_next_charge`); `crystal_combat.cooldown` does not shorten them.
    pub charge_slots: &'static [u8],
    /// The kit has the attribute `mp` (`Ext::mp`) from the start: `actor_info` reads
    /// `getattr(actor, 'mp', int(actor.stats['iMp']))`.
    pub mp: bool,
    /// The cooldown packets of one slot in `resume_packets`: `(arena, actor, slot, the
    /// viewer is the actor)`. The default is `[actor._cooldown(slot)]`; some kits add
    /// `_cooldown(slot, True)` for the viewer.
    pub resume_cooldown: fn(&Arena, usize, u8, bool) -> Packets,
    /// The packets of the kit of an actor in `resume_packets` at a stage of the loop:
    /// `(arena, actor, viewer, now, stage)`.
    pub resume_actor: fn(&Arena, usize, usize, Ms, Resume) -> Packets,
    /// `refers(args)` of `HuluTurret._respawn` for an event of the kit: true when the
    /// data of the event names the actor `id` (`(arena, owner, event, id)`). The default
    /// looks for the number in the fields of the event; a kit whose Python event data
    /// holds more (a shared dictionary) gives its own function.
    pub refers: fn(&Arena, usize, &dyn TankState, Id) -> bool,
}

/// A stage of `resume_packets` at which a kit can add packets for its actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    /// The loop before all others: the snapshot 1556 of a living summon.
    Snapshot,
    /// After the cooldowns, before the buffs of the actor.
    BeforeBuffs,
    /// After the buffs of the actor, before its speed.
    AfterBuffs,
    /// After the speed of the actor, before its motion (the resource `mp`).
    AfterSpeed,
    /// The loop of the presentations after the projectiles (`channel`, `ready`).
    Presentation,
}

/// A field of a kit that the core or a bot reads with `getattr(actor, name, None)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    /// `channel` (Chu Du).
    Channel,
    /// `dash` (Aquaman).
    Dash,
    /// `ready` (Gundam and other kits that prepare a skill).
    Ready,
    /// `roll` (a kit that rolls).
    Roll,
}

fn no_cast(_: &mut Arena, _: usize, _: u8, _: Point, _: Point, _: Id, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_init(_: &Arena, actor: &mut Actor, _: Ms) -> R<()> {
    actor.kit = super::Kit::Tank(Box::new(NoState));
    Ok(())
}
fn no_cooldown_packet(_: &Arena, _: usize, slot: u8) -> R<Out> {
    Err(super::ArenaError::Failure(format!("no skill slot {slot}")))
}
fn no_event(_: &mut Arena, _: usize, _: Ms, event: Box<dyn TankState>) -> Packets {
    Err(super::ArenaError::Failure(format!("no kit for the event {event:?}")))
}
fn no_hit(_: &mut Arena, _: usize, _: &Flight, _: usize, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_dash_hit(_: &mut Arena, _: usize, _: Point, _: usize, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_interrupt(_: &mut Arena, _: usize, _: Ms, _: bool) -> Packets {
    Ok(Vec::new())
}
fn no_death(_: &mut Arena, _: usize) -> R<()> {
    Ok(())
}
fn no_packets(_: &mut Arena, _: usize, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_reject(_: &mut Arena, _: usize, _: i64, _: usize, _: Ms) -> R<bool> {
    Ok(false)
}
fn no_other(_: &mut Arena, _: usize, _: usize, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_control(_: &mut Arena, _: usize, _: usize, _: i64, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn one_bonus(_: &Arena, _: usize, _: usize) -> R<Decimal> {
    Ok(Decimal::one())
}
#[allow(clippy::too_many_arguments)]
fn no_block(
    _: &mut Arena,
    _: usize,
    _: &AttackKey,
    _: &Decimal,
    _: Ms,
    _: bool,
    _: bool,
    _: Option<usize>,
) -> R<(bool, Vec<Out>)> {
    Ok((false, Vec::new()))
}
fn same_hit(_: &mut Arena, _: usize, _: &AttackKey, amount: Decimal, _: Ms) -> R<Decimal> {
    Ok(amount)
}
fn no_protection(_: &mut Arena, _: usize, _: &HitResult, _: Ms) -> R<Option<Vec<Out>>> {
    Ok(None)
}
fn no_combat(_: &mut Arena, _: usize, _: Ms) -> R<()> {
    Ok(())
}
#[allow(clippy::too_many_arguments)]
fn no_damage_reply(_: &mut Arena, _: usize, _: usize, _: &HitResult, _: Ms, _: School, _: bool, _: &Decimal) -> Packets {
    Ok(Vec::new())
}
fn no_hit_reply(_: &mut Arena, _: usize, _: usize, _: &HitResult, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_shield_break(_: &mut Arena, _: usize, _: i64, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn no_dodge(_: &mut Arena, _: usize, _: Ms) -> R<bool> {
    Ok(false)
}
fn no_reflect(_: &mut Arena, _: usize, _: &Flight, _: Ms) -> R<bool> {
    Ok(false)
}
fn no_burning(_: &Arena, _: usize, _: Ms) -> R<i64> {
    Ok(0)
}
#[allow(clippy::too_many_arguments)]
fn no_ledger(
    _: &mut Arena,
    _: usize,
    _: &HitResult,
    _: Ms,
    _: usize,
    _: School,
    _: Option<u32>,
    _: bool,
    _: Option<(Id, u32)>,
) -> R<Option<HitResult>> {
    Ok(None)
}
fn no_heal_ledger(_: &mut Arena, _: usize, _: &Decimal, _: Ms) -> R<Option<Vec<Out>>> {
    Ok(None)
}
fn no_redirect(_: &mut Arena, _: usize, _: Decimal, _: School, _: Ms) -> R<Option<(Decimal, Vec<Out>)>> {
    Ok(None)
}
fn no_flag(_: &Arena, _: usize, _: Flag) -> bool {
    false
}
fn no_dash(_: &Arena, _: usize) -> Option<u32> {
    None
}
fn no_resource(_: &mut Arena, i: usize, _: i64) -> Packets {
    Err(super::ArenaError::Failure(format!("actor at {i} has no resource")))
}
fn no_channel(_: &mut Arena, i: usize, _: Point) -> R<()> {
    Err(super::ArenaError::Failure(format!("actor at {i} has no channel")))
}
fn no_resume(_: &Arena, _: usize, _: &dyn TankState, _: Ms) -> Packets {
    Ok(Vec::new())
}
fn resume_cooldown(arena: &Arena, i: usize, slot: u8, _: bool) -> Packets {
    Ok(vec![(arena.actors[i].rules.cooldown_packet)(arena, i, slot)?])
}
fn no_resume_actor(_: &Arena, _: usize, _: usize, _: Ms, _: Resume) -> Packets {
    Ok(Vec::new())
}
/// The default `refers`: a field of the event (in its `Debug` text) is the number `id`.
pub(crate) fn fields_refer(_: &Arena, _: usize, event: &dyn TankState, id: Id) -> bool {
    let text = format!("{event:?}");
    let number = id.to_string();
    text.match_indices(&number).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + number.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_digit()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

impl Debug for TankRules {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TankRules({})", self.tank_id)
    }
}

/// The methods of `TankActions` without overrides.
pub(crate) const DEFAULT: TankRules = TankRules {
    tank_id: 0,
    init: no_init,
    cast: no_cast,
    cooldown_packet: no_cooldown_packet,
    event: no_event,
    flight: Arena::base_flight,
    on_bullet_hit: no_hit,
    on_dash_hit: no_dash_hit,
    interrupt: no_interrupt,
    on_death: no_death,
    update: Arena::base_update,
    on_spawn: no_packets,
    handle: Arena::base_handle,
    blocked: Arena::base_blocked,
    skill_sealed: Arena::base_skill_sealed,
    speed: Arena::base_speed,
    sync_speed: Arena::base_sync_speed,
    attr_bonus: Arena::base_attr_bonus,
    cc_immune: Arena::base_cc_immune,
    is_untargetable: Arena::base_is_untargetable,
    is_area_targetable: Arena::base_is_area_targetable,
    projectile_targetable: Arena::base_projectile_targetable,
    reject_buff: no_reject,
    remove_buff: Arena::base_remove_buff,
    cleanse: Arena::base_cleanse,
    on_cleanse: no_other,
    on_control: no_control,
    damage: Arena::base_damage,
    damage_bonus: one_bonus,
    block_hit: no_block,
    limit_hit: same_hit,
    prevent_lethal_hit: no_protection,
    on_combat: no_combat,
    on_damage: no_damage_reply,
    on_basic_damage: no_hit_reply,
    on_skill_damage: no_hit_reply,
    on_shield_break: no_shield_break,
    on_target_death: no_other,
    commit_hp: Arena::base_commit_hp,
    restore_hp: Arena::base_restore_hp,
    respawn: Arena::base_respawn,
    dodge_projectile: no_dodge,
    reflect_projectile: no_reflect,
    burning_count: no_burning,
    emergency: no_packets,
    damage_immune: Arena::base_damage_immune,
    add_shield: Arena::base_add_shield,
    set_motion: Arena::base_set_motion,
    move_destination: Arena::base_move_destination,
    defer_hit: no_ledger,
    defer_heal: no_heal_ledger,
    redirect_damage: no_redirect,
    flag: no_flag,
    resume_event: no_resume,
    dash_id: no_dash,
    resource: no_resource,
    channel_dest: no_channel,
    charge_slots: &[],
    mp: false,
    resume_cooldown,
    resume_actor: no_resume_actor,
    refers: fields_refer,
};

/// The kits of the engine.
pub(crate) static ALL: &[&TankRules] = &[
    &gundam::RULES,
    &ironman::RULES,
    &quanvu::RULES,
    &captain::RULES,
    &mermaid::RULES,
    &panda::RULES,
    &chopper::RULES,
    &teddy::RULES,
    &legolas::RULES,
    &thachsanh::RULES,
    &athena::RULES,
    &groot::RULES,
    &baymax::RULES,
    &hulu::RULES,
    &thor::RULES,
    &giong::RULES,
    &pikachu::RULES,
    &scorpion::RULES,
    &starlord::RULES,
    &hulk::RULES,
    &wukong::RULES,
    &luffy::RULES,
    &edwina::RULES,
    &ox::RULES,
    &zhaoyun::RULES,
    &lubu::RULES,
    &zoro::RULES,
    &swordgod::RULES,
    &kirito::RULES,
    &mulan::RULES,
    &sponge::RULES,
    &diaochan::RULES,
    &thuytinh::RULES,
    &fox::RULES,
    &elsa::RULES,
    &hikari::RULES,
    &medusa::RULES,
    &gilgamesh::RULES,
    &firegod::RULES,
    &chudu::RULES,
    &spider::RULES,
    &mikasa::RULES,
    &panther::RULES,
    &aquaman::RULES,
    &tsubasa::RULES,
];

/// The kit of a tank, or `None` when the engine does not have it.
pub(crate) fn rules_for(tank_id: i64) -> Option<&'static TankRules> {
    ALL.iter().copied().find(|rules| rules.tank_id == tank_id)
}

/// The tank IDs of `ALL`, for the adapter.
pub(crate) fn tank_ids() -> Vec<i64> {
    ALL.iter().map(|rules| rules.tank_id).collect()
}

impl Actor {
    /// The state of the kit of this actor. It fails when the kit has another type.
    pub(crate) fn state<T: 'static>(&self) -> R<&T> {
        match &self.kit {
            super::Kit::Tank(state) => state.as_any().downcast_ref::<T>(),
            super::Kit::MapObject(_) => None,
        }
        .ok_or_else(|| super::ArenaError::Failure(format!("actor {} has another kit", self.id)))
    }

    pub(crate) fn state_mut<T: 'static>(&mut self) -> R<&mut T> {
        let id = self.id;
        match &mut self.kit {
            super::Kit::Tank(state) => state.as_any_mut().downcast_mut::<T>(),
            super::Kit::MapObject(_) => None,
        }
        .ok_or_else(|| super::ArenaError::Failure(format!("actor {id} has another kit")))
    }
}
