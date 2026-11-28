//! The rules that all tanks have (`TankActions` in `server/battle_runtime.py`), with
//! the stat changes of `crystal_combat.py` and `military_rank.py`: stats, buffs,
//! speed, control, shields, HP, death and respawn. `combat.rs` has damage,
//! projectiles, events and input.
//!
//! The Python methods of an actor are methods of `Arena` here, with the position of
//! the actor in `Arena::actors` as the first argument. A method that a kit can
//! override is `base_<name>` (the `TankActions` method) and `<name>` (the call through
//! the `TankRules` of the actor).

#![allow(dead_code)] // The core API is for the kits; not each kit uses each function.

use std::collections::HashMap;

use crate::combat_math::{self, Shield, ShieldSchool};
use crate::decimal::{Decimal, Rounding};
use crate::geometry::{dist, point_at, py_round, rect_contact, Point, Rect};
use crate::protocol::{self, Scene, Writer};

use super::bots::Difficulty;
use super::dict::Dict;
use super::tanks::{self, Action, Flag};
use super::{
    ceil_decimal, dec, entry, map_objects, pk_rules, round_decimal, round_float, round_point, sum_floats,
    unsupported, Actor, ActorEvent, Arena, Attribute, BotSpec, Ext, Id, Info, Kit, Motion, Ms, Out, PlayerSpec, CTX,
    FOREVER, R,
};

/// `DIRECTIONS` of `battle_runtime.py`: the direction codes of message 501.
pub(crate) const DIRECTIONS: [(f64, f64); 9] = [
    (-1.0, -1.0),
    (0.0, -1.0),
    (1.0, -1.0),
    (1.0, 0.0),
    (1.0, 1.0),
    (0.0, 1.0),
    (-1.0, 1.0),
    (-1.0, 0.0),
    (0.0, 0.0),
];

/// The stat fields that a flat crystal value changes (`crystal_combat.FLAT`).
fn crystal_fields(attr: i64) -> &'static [&'static str] {
    match attr {
        2 => &["iArmor", "iEgArmor"],
        4 => &["iAttack"],
        5 => &["iEgAtk"],
        6 => &["iArmor"],
        7 => &["iEgArmor"],
        8 => &["iCentesis"],
        9 => &["iEgCtsis"],
        12 => &["iHp"],
        _ => &[],
    }
}

/// The stat fields that a flat military value changes (`military_rank.FLAT`).
fn military_fields(attr: i64) -> &'static [&'static str] {
    match attr {
        1 => &["iAttack", "iEgAtk"],
        3 => &["iCentesis", "iEgCtsis"],
        6 => &["iArmor"],
        7 => &["iEgArmor"],
        12 => &["iHp"],
        _ => &[],
    }
}

/// A combat stat and the attributes that change it by a percentage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stat {
    Attack,
    EnergyAttack,
    Armor,
    EnergyArmor,
    Penetration,
    EnergyPenetration,
}

impl Stat {
    pub(crate) fn field(self) -> &'static str {
        match self {
            Stat::Attack => "iAttack",
            Stat::EnergyAttack => "iEgAtk",
            Stat::Armor => "iArmor",
            Stat::EnergyArmor => "iEgArmor",
            Stat::Penetration => "iCentesis",
            Stat::EnergyPenetration => "iEgCtsis",
        }
    }

    pub(crate) fn attributes(self) -> [i64; 2] {
        match self {
            Stat::Attack => [1, 4],
            Stat::EnergyAttack => [1, 5],
            Stat::Armor => [2, 6],
            Stat::EnergyArmor => [2, 7],
            Stat::Penetration => [3, 8],
            Stat::EnergyPenetration => [3, 9],
        }
    }
}

/// Packet 1559: a buff ends.
pub(crate) fn buff_removed(actor: Id, ident: u32) -> Out {
    let mut writer = Writer::new();
    writer.u32(actor).u32(ident);
    Out::new(1559, writer.finish())
}

/// Packet 1558: a buff starts. `duration` is `duration & 0xffffffff`.
pub(crate) fn buff_added(target: Id, template: i64, ident: u32, stacks: i64, source: Id, duration: u32) -> Out {
    let mut writer = Writer::new();
    writer
        .u32(target)
        .u32(template as u32)
        .u32(ident)
        .u8(stacks as u8)
        .u32(source)
        .u32(duration);
    Out::new(1558, writer.finish())
}

/// Packet 1560: the speed (kind 1) or the fire interval (kind 4) of a tank.
pub(crate) fn attribute_packet(acct_id: u32, kind: u8, value: i64) -> Out {
    let mut writer = Writer::new();
    writer.u32(acct_id).u8(kind).i32(value as i32);
    Out::new(1560, writer.finish())
}

pub(crate) fn scene(scene: Scene) -> R<Out> {
    Ok(protocol::scene(&scene)?.into())
}

pub(crate) fn id_bytes(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}


/// Buffs whose value is in `stat_loans` or that show stacks only (`attr_bonus`).
const ATTR_SKIPPED: [i64; 18] = [
    416412, 416413, 416415, 416416, 388112, 336106, 344207, 358923, 305110, 305111, 305112, 305314, 381203, 381204,
    391103, 391104, 391105, 330122,
];

/// `TankActions.defense_buff(template)`: the templates that the list names.
fn defense_template(template: i64) -> bool {
    matches!(
        template,
        350302 | 367406 | 368302 | 314101 | 383323 | 381307
            | 331224 | 363309 | 304302 | 304312 | 307303 | 323122 | 321302 | 322214 | 322305 | 338105 | 338306
            | 364303 | 365403 | 380147 | 380401 | 311312 | 347104 | 347303 | 339204 | 339113 | 318202 | 336401
            | 336503 | 344110 | 344113 | 335315 | 8190103 | 8190421 | 8190422 | 356112
            | 328231..=328235
            | 316311..=316314
            | 316321..=316324
            | 316331..=316334
    )
}

/// The buffs of `restore_hp` that wound (burn and poison).
fn wounds(template: i64) -> bool {
    matches!(
        template,
        343111..=343120
            | 364102
            | 364105
            | 364106
            | 364107
            | 334111
            | 368102
            | 368311
            | 305100
            | 305101
            | 305102
            | 305301
            | 380121..=380125
    )
}

/// `round(duration * factor)` of `_buff`.
fn scaled(duration: i64, factor: f64) -> i64 {
    py_round(duration as f64 * factor) as i64
}

impl Arena {
    /// The clock of the arena (`actor.clock()`).
    pub(crate) fn clock(&self) -> Ms {
        self.clock
    }

    /// `getattr(arena, 'event_now', None) or actor.clock()`.
    pub(crate) fn event_or_clock(&self) -> Ms {
        match self.event_now {
            Some(now) if now != 0 => now,
            _ => self.clock,
        }
    }

    /// `TankActions.__init__` for a human player.
    pub(crate) fn new_tank(&self, player: &PlayerSpec, spawn: Point, spawn_index: usize, now: Ms) -> R<Actor> {
        let mut stats = self
            .tables
            .tank_stats(player.tank_id, player.tank_level, player.tank_strength)?;
        // `apply_flat` of the crystals, then of the military rank.
        for (values, fields) in [
            (&player.crystals, crystal_fields as fn(i64) -> &'static [&'static str]),
            (&player.military, military_fields),
        ] {
            for value in values.iter().filter(|value| value.kind == 1) {
                for field in fields(value.attr) {
                    let total = stats.decimal(field)?.add(&value.value, &CTX)?;
                    stats.set(field, &total.to_string());
                }
            }
        }
        let info = Info {
            acct_id: player.acct_id,
            name: player.name.clone(),
            tank_id: player.tank_id,
            tank_level: player.tank_level,
            tank_strength: player.tank_strength,
            human: true,
            in_room: player.in_room,
            spawn_index,
            npc_template: None,
            map_object: false,
            map_turret: false,
            owner: None,
            military: player.military.clone(),
            crystals: player.crystals.clone(),
            difficulty: Difficulty::Normal,
        };
        self.new_kit_actor(player.object_id, info, player.camp, spawn, stats, now)
    }

    /// `TankActions.__init__` for a bot that has no build (`bot_loadouts.eligible` is
    /// false), with `bot_difficulty.apply_stats`.
    pub(crate) fn new_bot(
        &self,
        bot: &BotSpec,
        difficulty: Difficulty,
        spawn: Point,
        spawn_index: usize,
        now: Ms,
    ) -> R<Actor> {
        let mut stats = self.tables.tank_stats(bot.tank_id, bot.tank_level, bot.tank_strength)?;
        for (field, factor) in difficulty.stat_factors() {
            if stats.get(field).is_some() {
                // `str(int(D(stats[field]) * factor))`.
                let scaled = stats.decimal(field)?.mul(&dec(factor), &CTX)?;
                let whole = scaled.to_integral_value(Rounding::Down).to_i64()?;
                stats.set(field, &whole.to_string());
            }
        }
        let info = Info {
            acct_id: bot.acct_id,
            name: bot.name.clone(),
            tank_id: bot.tank_id,
            tank_level: bot.tank_level,
            tank_strength: bot.tank_strength,
            human: false,
            in_room: true,
            spawn_index,
            npc_template: None,
            map_object: false,
            map_turret: false,
            owner: None,
            military: Vec::new(),
            crystals: Vec::new(),
            difficulty,
        };
        self.new_kit_actor(bot.object_id, info, bot.camp, spawn, stats, now)
    }

    /// `TankActions.__init__`, then the `__init__` of the kit of the tank.
    pub(crate) fn new_kit_actor(
        &self,
        id: Id,
        info: Info,
        camp: u8,
        spawn: Point,
        stats: crate::tables::Row,
        now: Ms,
    ) -> R<Actor> {
        let Some(rules) = tanks::rules_for(info.tank_id) else {
            return unsupported(format!("tank {}", info.tank_id));
        };
        let mut actor = self.new_actor(id, info, camp, spawn, stats, rules, Kit::Tank(Box::new(tanks::NoState)), now)?;
        (rules.init)(self, &mut actor, now)?;
        Ok(actor)
    }

    /// `TankActions.__init__` after the stats.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_actor(
        &self,
        id: Id,
        info: Info,
        camp: u8,
        spawn: Point,
        stats: crate::tables::Row,
        rules: &'static tanks::TankRules,
        kit: Kit,
        now: Ms,
    ) -> R<Actor> {
        let hp = stats.decimal("iHp")?;
        Ok(Actor {
            id,
            camp,
            info,
            position: spawn,
            spawn,
            motion: None,
            motion_kind: 0,
            max_hp: hp.clone(),
            hp,
            generation: 0,
            forced_until: 0,
            cooldowns: vec![(0, 0), (1, 0), (2, 0), (10, 0)],
            last_speed: stats.int("iSpeed")?,
            buff_started: Dict::new(),
            buff_stacks: Dict::new(),
            buff_versions: Dict::new(),
            buff_sources: Dict::new(),
            shields: Vec::new(),
            last_interval: stats.int("iFireInterv")?,
            last_attack: None,
            crystal_crits: HashMap::new(),
            crystal_heal_at: now + 5000,
            pk_safe_until: 0,
            respawn_at: 0,
            repair_ready_at: 0,
            map_ammo: None,
            map_shield_hits: 0,
            map_ammo_shot: None,
            damage_credit: None,
            ext: Ext::default(),
            stats,
            rules,
            kit,
        })
    }

    /// `actor.enemy`: the nearest enemy, living and targetable first.
    pub(crate) fn enemy(&self, i: usize) -> R<Option<usize>> {
        let now = self.event_or_clock();
        let camp = self.actors[i].camp;
        let pos = self.position_at(i, now);
        let mut best: Option<((bool, bool, f64, Id), usize)> = None;
        for (j, actor) in self.actors.iter().enumerate() {
            if actor.camp == camp {
                continue;
            }
            let key = (!actor.alive(), self.is_untargetable(j)?, dist(pos, self.position_at(j, now)), actor.id);
            if best.as_ref().is_none_or(|(least, _)| key.partial_cmp(least) == Some(std::cmp::Ordering::Less)) {
                best = Some((key, j));
            }
        }
        Ok(best.map(|(_, j)| j))
    }

    /// `actor.has_buff(template, now)`.
    pub(crate) fn has_buff(&self, actor: Id, template: i64, now: Ms) -> bool {
        self.active_buffs
            .get(&(actor, template))
            .is_some_and(|(_, end)| *end > now)
    }

    /// `has_buff` of the actor at a position.
    pub(crate) fn has(&self, i: usize, template: i64, now: Ms) -> bool {
        self.has_buff(self.actors[i].id, template, now)
    }

    /// `actor.buff_sources.get(template) == source`.
    pub(crate) fn buff_from(&self, i: usize, template: i64, source: Id) -> bool {
        self.actors[i].buff_sources.get(&template) == Some(&source)
    }

    /// `actor.buff_stacks.get(template, 1)`.
    pub(crate) fn stacks(&self, i: usize, template: i64) -> i64 {
        self.actors[i].buff_stacks.get(&template).copied().unwrap_or(1)
    }

    /// `actor.body_present(now)`: a tank body that takes part in walking collision.
    /// The second part is `missile_target_present(actor, now)` for the kits of this engine.
    pub(crate) fn body_present(&self, i: usize, now: Ms) -> R<bool> {
        let actor = &self.actors[i];
        if actor.id >> 26 != 0 || actor.is_npc() || !actor.alive() {
            return Ok(false);
        }
        let types = self.buff_types(i, now)?;
        Ok(!types.contains(&33)
            && !self.in_stasis(i)
            && !(actor.ext.untargetable && actor.ext.damage_immune)
            && !(self.is_untargetable(i)? && !types.contains(&26)))
    }

    /// `actor.walk_blocked(start, end, now)`: an enemy tank body stops a walking step.
    pub(crate) fn walk_blocked(&self, i: usize, start: Point, end: Point, now: Ms) -> R<bool> {
        let inside =
            |point: Point, center: Point| (point.0 - center.0).abs() < 72.0 && (point.1 - center.1).abs() < 72.0;
        let mut bodies = Vec::new();
        for other in 0..self.actors.len() {
            if self.actors[other].camp == self.actors[i].camp || self.actors[other].id >> 26 != 0 {
                continue;
            }
            let body = self.position_at(other, now);
            if inside(end, body) && self.body_present(other, now)? {
                bodies.push(body);
            }
        }
        if bodies.is_empty() || !self.body_present(i, now)? {
            return Ok(false);
        }
        Ok(bodies
            .iter()
            .any(|&body| !inside(start, body) || dist(end, body) <= dist(start, body)))
    }

    /// `actor.position_at(now)`.
    pub(crate) fn position_at(&self, i: usize, now: Ms) -> Point {
        let actor = &self.actors[i];
        let Some(motion) = actor.motion else {
            return actor.position;
        };
        let fraction = (now - motion.begin) as f64 / (motion.end - motion.begin).max(1) as f64;
        // `min(1, max(0, f))`.
        let fraction = if fraction > 0.0 { fraction } else { 0.0 };
        let fraction = if fraction < 1.0 { fraction } else { 1.0 };
        round_point(point_at(motion.start, motion.dest, fraction))
    }

    /// `crystal_combat.bonus(actor, attributes, value_type)`.
    pub(crate) fn crystal_bonus(&self, i: usize, attributes: &[i64], kind: i64) -> R<Decimal> {
        let mut total = Decimal::zero();
        let actor = &self.actors[i];
        if actor.is_npc() || !actor.info.human {
            return Ok(total);
        }
        for value in &actor.info.crystals {
            if value.kind == kind && attributes.contains(&value.attr) {
                total = total.add(&value.value, &CTX)?;
            }
        }
        Ok(total)
    }

    /// `military_rank.cooldown_rate(actor)`.
    fn military_cooldown_rate(&self, i: usize) -> R<Decimal> {
        let mut total = Decimal::zero();
        let actor = &self.actors[i];
        if actor.is_npc() || !actor.info.human {
            return Ok(total);
        }
        for Attribute { attr, kind, value } in &actor.info.military {
            if *attr == 14 && *kind == 2 {
                total = total.add(value, &CTX)?;
            }
        }
        Ok(total)
    }

    /// `actor.skill_cooldown(duration, slot)` (`crystal_combat.cooldown`).
    pub(crate) fn skill_cooldown(&self, i: usize, duration: i64, slot: u8) -> R<i64> {
        let rate = self
            .crystal_bonus(i, &[16], 2)?
            .add(&self.military_cooldown_rate(i)?, &CTX)?;
        // `battle_levels.cooldown` changes nothing outside the base maps.
        if rate.is_zero() || slot == 0 || self.actors[i].rules.charge_slots.contains(&slot) {
            return Ok(duration);
        }
        let one = Decimal::one();
        let factor = one.sub(&Decimal::zero(), &CTX)?.add(&rate, &CTX)?;
        let zero = Decimal::zero();
        let factor = Decimal::py_max(&zero, &factor);
        Ok(round_decimal(&Decimal::from(duration).mul(factor, &CTX)?)?.max(0))
    }

    /// The buffs of the actor that are active, in the order of `active_buffs`.
    pub(crate) fn own_buffs(&self, actor: Id, now: Ms) -> impl Iterator<Item = i64> + '_ {
        self.active_buffs
            .iter()
            .filter(move |((owner, _), (_, end))| *owner == actor && *end > now)
            .map(|((_, template), _)| *template)
    }

    /// `actor.buff_types(now)`.
    pub(crate) fn buff_types(&self, i: usize, now: Ms) -> R<Vec<i64>> {
        let templates: Vec<i64> = self.own_buffs(self.actors[i].id, now).collect();
        Ok(self.tables.buff_effect_types(&templates)?)
    }

    /// `getattr(actor, 'dracula_ritual', None) or getattr(actor, 'caocao_hostage', None)`.
    pub(crate) fn held(&self, i: usize) -> bool {
        let ext = &self.actors[i].ext;
        ext.dracula_ritual || ext.caocao_hostage.is_some()
    }

    /// `actor.in_stasis()`.
    pub(crate) fn in_stasis(&self, i: usize) -> bool {
        let ext = &self.actors[i].ext;
        ext.noel_box.is_some() || ext.dora_travel || self.has(i, 357402, self.event_or_clock())
    }

    /// `actor.effect_blocked()`.
    pub(crate) fn effect_blocked(&self, i: usize) -> bool {
        self.in_stasis(i)
    }

    pub(crate) fn base_is_untargetable(&self, i: usize, _now: Ms) -> R<bool> {
        let now = self.event_or_clock();
        Ok(self.in_stasis(i)
            || self.actors[i].ext.untargetable
            || (self.has(i, 358902, now) && !self.buff_types(i, now)?.contains(&32)))
    }

    /// `actor.is_untargetable()`.
    pub(crate) fn is_untargetable(&self, i: usize) -> R<bool> {
        (self.actors[i].rules.is_untargetable)(self, i, self.event_or_clock())
    }

    pub(crate) fn base_cc_immune(&self, i: usize, now: Ms, slow: bool) -> R<bool> {
        Ok(self.actors[i].ext.dora_travel
            || self.has(i, 311313, now)
            || self.has(i, 510711, now)
            || (!slow && self.buff_types(i, now)?.contains(&54)))
    }

    /// `actor.cc_immune(now, slow=...)`.
    pub(crate) fn cc_immune(&self, i: usize, now: Ms, slow: bool) -> R<bool> {
        (self.actors[i].rules.cc_immune)(self, i, now, slow)
    }

    pub(crate) fn base_is_area_targetable(&self, i: usize, _now: Ms) -> R<bool> {
        Ok(!self.is_untargetable(i)?)
    }

    /// `actor.is_area_targetable()`.
    pub(crate) fn is_area_targetable(&self, i: usize) -> R<bool> {
        (self.actors[i].rules.is_area_targetable)(self, i, self.event_or_clock())
    }

    pub(crate) fn base_attr_bonus(&self, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
        let mut value = self.crystal_bonus(i, attributes, 2)?;
        let actor = &self.actors[i];
        for ((owner, template), (_, end)) in self.active_buffs.iter() {
            let template = *template;
            // Frozen guild passives are in the base stats.
            if (500101..=508109).contains(&template) || (510801..=510839).contains(&template) {
                continue;
            }
            if *owner != actor.id || *end <= now || ATTR_SKIPPED.contains(&template) {
                continue;
            }
            let row = self.buff_row(template)?;
            let attribute = if template == 358607 { 10 } else { row.int_or("nTypeParam", 0)? };
            if row.get("nEffectType") != Some("201") || !attributes.contains(&attribute) {
                continue;
            }
            let stacks = actor.buff_stacks.get(&template).copied().unwrap_or(1);
            let base = row.get("fEffectValA").unwrap_or("0").parse::<Decimal>()?;
            let step = row.get("iStackAdd").unwrap_or("0").parse::<Decimal>()?;
            let mut amount = base.add(&step.mul(&Decimal::from(stacks - 1), &CTX)?, &CTX)?;
            if let Some(time_value) = row.get("fTimeEffectValA") {
                let period = row.int_or("iCoolTime", 0)?;
                if period > 0 {
                    let started = actor.buff_started.get(&template).copied().ok_or_else(|| {
                        super::ArenaError::Failure(format!("buff {template} has no start time"))
                    })?;
                    let steps = Decimal::from((now - started).div_euclid(period));
                    let changed = amount.add(&time_value.parse::<Decimal>()?.mul(&steps, &CTX)?, &CTX)?;
                    let zero = Decimal::zero();
                    amount = if amount > zero {
                        Decimal::py_max(&zero, &changed).clone()
                    } else {
                        Decimal::py_min(&zero, &changed).clone()
                    };
                }
            }
            value = value.add(&amount, &CTX)?;
        }
        Ok(value)
    }

    /// `actor.attr_bonus(attributes, now)`.
    pub(crate) fn attr_bonus(&self, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
        (self.actors[i].rules.attr_bonus)(self, i, attributes, now)
    }

    /// `guild_combat.weaken_factor(actor, attributes, now)`: no guild weakening.
    pub(crate) fn weaken_factor(&self, _i: usize, _attributes: &[i64], _now: Ms) -> R<Decimal> {
        Ok(Decimal::one())
    }

    /// `actor.combat_stat(key, now)`.
    pub(crate) fn combat_stat(&self, i: usize, stat: Stat, now: Ms) -> R<Decimal> {
        let one = Decimal::one();
        let bonus = one.add(&self.attr_bonus(i, &stat.attributes(), now)?, &CTX)?;
        let mut value = self.actors[i].stat_decimal(stat.field())?.mul(&bonus, &CTX)?;
        let armor = matches!(stat, Stat::Armor | Stat::EnergyArmor);
        // `sum(loans, D(0))`.
        let mut loans = Decimal::zero();
        for loan in self.actors[i].ext.stat_loans.values() {
            let buff = if armor { loan.armor_buff } else { loan.attack_buff };
            if loan.end > now && self.has(i, buff, now) {
                let part = loan
                    .values
                    .iter()
                    .find(|(field, _)| *field == stat.field())
                    .map_or_else(Decimal::zero, |(_, amount)| amount.clone());
                loans = loans.add(&part, &CTX)?;
            }
        }
        value = value.add(&loans, &CTX)?;
        value = value.mul(&self.weaken_factor(i, &stat.attributes(), now)?, &CTX)?;
        if armor {
            return Ok(value);
        }
        let zero = Decimal::zero();
        Ok(Decimal::py_max(&zero, &value).clone())
    }

    /// `actor.fire_interval(now)`.
    pub(crate) fn fire_interval(&self, i: usize, now: Ms) -> R<i64> {
        let one = Decimal::one();
        let factor = one
            .add(&self.attr_bonus(i, &[10], now)?, &CTX)?
            .mul(&self.weaken_factor(i, &[10], now)?, &CTX)?;
        let least = dec(".01");
        let base = Decimal::from(self.actors[i].stat_int("iFireInterv")?);
        let interval = base.div(Decimal::py_max(&least, &factor), &CTX)?;
        Ok(round_decimal(&interval)?.max(1))
    }

    /// `actor.projectile_blocked(target, now)` of the shooter (`i`).
    pub(crate) fn projectile_blocked(&mut self, _i: usize, target: usize, now: Ms) -> R<bool> {
        let tank = self.actors[target].info.tank_id;
        if tank == 10_000_115 && (self.actors[target].rules.dodge_projectile)(self, target, now)? {
            return Ok(true);
        }
        if self.has(target, 332206, now) && self.current_flight.as_ref().is_some_and(|flight| flight.basic) {
            return Ok(true);
        }
        if (tank == 10_000_111 || tank == 10_000_055) && self.has(target, 386111, now) {
            if let Some(flight) = self.current_flight.clone() {
                if (self.actors[target].rules.reflect_projectile)(self, target, &flight, now)? {
                    return Ok(true);
                }
            }
        }
        if self.has(target, 351401, now) {
            if let Some(flight) = self.current_flight.clone() {
                (self.actors[target].rules.reflect_projectile)(self, target, &flight, now)?;
            }
            return Ok(true);
        }
        Ok([323401, 382121, 334212, 341401, 318402]
            .iter()
            .any(|template| self.has(target, *template, now)))
    }

    pub(crate) fn base_projectile_targetable(&self, _i: usize, _flight: &super::Flight, target: usize, _now: Ms) -> R<bool> {
        Ok(!self.is_untargetable(target)?)
    }

    /// `actor.projectile_targetable(flight, target, now)`.
    pub(crate) fn projectile_targetable(&self, i: usize, flight: &super::Flight, target: usize, now: Ms) -> R<bool> {
        (self.actors[i].rules.projectile_targetable)(self, i, flight, target, now)
    }

    pub(crate) fn base_cleanse(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        let id = self.actors[i].id;
        let keys: Vec<(Id, i64)> = self.active_buffs.keys().copied().collect();
        for (owner, template) in keys {
            if owner != id {
                continue;
            }
            let negative = self.buff_row(template)?.get("iAspect") == Some("-1");
            let foreign = matches!(template, 344207 | 344211 | 368305 | 368405) && !self.buff_from(i, template, id);
            if negative || foreign {
                packets.extend(self.remove_buff(i, template, now)?);
            }
        }
        for j in 0..self.actors.len() {
            // Summons keep the tank ID of their owner, but not its kit.
            if self.actors[j].info.npc_template.is_some() {
                continue;
            }
            packets.extend((self.actors[j].rules.on_cleanse)(self, j, i, now)?);
        }
        Ok(packets)
    }

    /// `actor.cleanse(now)`.
    pub(crate) fn cleanse(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.cleanse)(self, i, now)
    }

    /// `actor.add_object(template, position)`: the ID and packet 1556.
    pub(crate) fn add_object(&mut self, i: usize, template: i64, position: Point) -> R<(u32, Out)> {
        let ident = self.new_id(4);
        let actor = &self.actors[i];
        let mut writer = Writer::new();
        writer
            .u32(ident)
            .u32(template as u32)
            .position(round_point(position))?
            .i32(0)
            .u8(actor.camp)
            .i32(0)
            .u32(actor.id)
            .i32(0)
            .u16(0);
        let body = writer.finish();
        self.objects.insert(ident, body.clone());
        let mut packet = self.scene_id.to_le_bytes().to_vec();
        packet.extend_from_slice(&body);
        Ok((ident, Out::new(1556, packet)))
    }

    /// `actor.remove_object(ident, destroyed=...)`.
    pub(crate) fn remove_object(&mut self, ident: u32, destroyed: bool) -> R<Vec<Out>> {
        if self.objects.remove(&ident).is_none() {
            return Ok(Vec::new());
        }
        Ok(vec![if destroyed {
            removed_packet(ident)?
        } else {
            expired_bullet(ident)?
        }])
    }

    /// `TankActions.defense_buff(template)`.
    pub(crate) fn defense_buff(&self, template: i64) -> R<bool> {
        if defense_template(template) {
            return Ok(true);
        }
        let row = self.buff_row(template)?;
        Ok(row.get("nEffectType") == Some("201")
            && matches!(row.int_or("nTypeParam", 0)?, 2 | 6 | 7)
            && row.get("fEffectValA").unwrap_or("0").parse::<Decimal>()? > Decimal::zero())
    }

    /// `actor.strip_defenses(now)`.
    pub(crate) fn strip_defenses(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        let id = self.actors[i].id;
        let keys: Vec<(Id, i64)> = self.active_buffs.keys().copied().collect();
        for (owner, template) in keys {
            if owner == id && self.defense_buff(template)? {
                packets.extend(self.remove_buff(i, template, now)?);
            }
        }
        Ok(packets)
    }

    pub(crate) fn base_speed(&self, i: usize, now: Ms) -> R<i64> {
        let actor = &self.actors[i];
        if self.in_stasis(i) || self.held(i) || self.buff_types(i, now)?.contains(&36) {
            return Ok(0);
        }
        let mut bonuses = vec![self.crystal_bonus(i, &[11], 2)?.to_f64()];
        let mut slows: Vec<f64> = Vec::new();
        let mut flat = 0.0;
        for template in self.own_buffs(actor.id, now) {
            if (500101..=508109).contains(&template) || (510801..=510839).contains(&template) {
                continue;
            }
            let row = self.buff_row(template)?;
            if template == 30106 {
                // The pickup adds a fixed speed, not 7200 %.
                flat += 72.0;
                continue;
            }
            if template == 50347 || template == 247 || template == 50311 {
                // Slows of PvE NPCs (`pve_dooku`, shield and nuclear NPCs).
                return unsupported(format!("buff {template} of a PvE NPC"));
            }
            if matches!(template, 391103 | 391104 | 391105 | 330122) {
                continue;
            }
            let speed_buff = row.get("nTypeParam") == Some("11") || template == 381203;
            if row.get("nEffectType") != Some("201") || !speed_buff || template == 358607 {
                continue;
            }
            let float = |field: &str| -> R<f64> {
                row.get(field).map_or(Ok(0.0), |text| {
                    text.trim()
                        .parse::<f64>()
                        .map_err(|_| super::ArenaError::Failure(format!("buff {template}: {field} is not a number")))
                })
            };
            let stacks = actor.buff_stacks.get(&template).copied().unwrap_or(1);
            let mut value = float("fEffectValA")?;
            value += float("iStackAdd")? * (stacks - 1) as f64;
            match template {
                310122 => value = -0.4,
                341212 => value = -0.3 * stacks.min(2) as f64,
                384223 | 362107 => value = -0.5,
                350112 => value = 0.05 * stacks as f64,
                _ => {}
            }
            if template != 362107 && template != 384223 && row.get("fTimeEffectValA").is_some() {
                let period = row.int_or("iCoolTime", 0)?;
                if period > 0 {
                    let started = actor.buff_started.get(&template).copied().ok_or_else(|| {
                        super::ArenaError::Failure(format!("buff {template} has no start time"))
                    })?;
                    let changed = value + float("fTimeEffectValA")? * ((now - started).div_euclid(period)) as f64;
                    value = if value > 0.0 {
                        if changed > 0.0 { changed } else { 0.0 }
                    } else if changed < 0.0 {
                        changed
                    } else {
                        0.0
                    };
                }
            }
            if value < 0.0 {
                slows.push(value);
            } else {
                bonuses.push(value);
            }
        }
        // `min(slows, default=0)`.
        let slow = slows.split_first().map_or(0.0, |(first, rest)| {
            rest.iter().fold(*first, |least, &x| if x < least { x } else { least })
        });
        let factor = 1.0 + sum_floats(&bonuses) + slow;
        let factor = if factor > 0.0 { factor } else { 0.0 };
        let speed = actor.stat_int("iSpeed")? as f64 * factor + flat;
        let speed = if speed > 0.0 { speed } else { 0.0 };
        Ok(round_float(speed * self.weaken_factor(i, &[11], now)?.to_f64()))
    }

    /// `actor._speed(now)`.
    pub(crate) fn speed(&self, i: usize, now: Ms) -> R<i64> {
        (self.actors[i].rules.speed)(self, i, now)
    }

    pub(crate) fn base_blocked(&self, i: usize, action: Action, now: Ms) -> R<bool> {
        if !self.actors[i].alive() || self.in_stasis(i) || self.held(i) {
            return Ok(true);
        }
        let types = self.buff_types(i, now)?;
        let id = self.actors[i].id;
        let forced_basic = action == Action::Attack && self.forced_basic_actor == Some(id);
        let charm = if forced_basic {
            let mut charm = false;
            for template in self.actors[i].buff_started.keys() {
                if self.has(i, *template, now)
                    && self.buff_row(*template)?.get("nEffectType") == Some("62")
                    && !(forced_basic && *template == 314304)
                {
                    charm = true;
                    break;
                }
            }
            charm
        } else {
            types.contains(&62)
        };
        if types.contains(&30) || charm {
            return Ok(true);
        }
        if action == Action::Attack && self.has(i, 320311, now) {
            return Ok(true);
        }
        Ok(action == Action::Move && (now < self.actors[i].forced_until || types.contains(&36)))
    }

    /// `actor.blocked(action, now)`.
    pub(crate) fn blocked_action(&self, i: usize, action: Action, now: Ms) -> R<bool> {
        (self.actors[i].rules.blocked)(self, i, action, now)
    }

    /// `actor.blocked('move' if moves else 'attack', now)`.
    pub(crate) fn blocked(&self, i: usize, moves: bool, now: Ms) -> R<bool> {
        self.blocked_action(i, if moves { Action::Move } else { Action::Attack }, now)
    }

    pub(crate) fn base_skill_sealed(&self, i: usize, slot: u8, now: Ms) -> R<bool> {
        if self.in_stasis(i) || self.held(i) {
            return Ok(true);
        }
        let id = self.actors[i].id;
        if self.has(i, 314303, now) && !(slot == 0 && self.forced_basic_actor == Some(id)) {
            return Ok(true);
        }
        let mask: i64 = match slot {
            0 => 1,
            1 => 2,
            2 => 4,
            10 => 8,
            4 => 16,
            _ => 0,
        };
        if mask == 0 {
            return Ok(false);
        }
        for template in self.own_buffs(id, now) {
            let row = self.buff_row(template)?;
            let effect = row.int("nEffectType")?;
            if effect == 66 || (effect == 35 && slot != 0) {
                let bits = row.int_or("fEffectValB", 0)?;
                if bits == 0 || bits & mask != 0 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// `actor.skill_sealed(slot, now)`.
    pub(crate) fn skill_sealed(&self, i: usize, slot: u8, now: Ms) -> R<bool> {
        (self.actors[i].rules.skill_sealed)(self, i, slot, now)
    }

    /// `caster._buff(template, now, owner, duration=..., stacks=...)`.
    pub(crate) fn buff(
        &mut self,
        caster: usize,
        template: i64,
        now: Ms,
        owner: Option<Id>,
        duration: Option<i64>,
        stacks: Option<i64>,
    ) -> R<Vec<Out>> {
        self.buff_full(caster, template, now, owner, duration, stacks, false)
    }

    /// `caster._buff(template, now, owner, duration=, stacks=, refresh=)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn buff_full(
        &mut self,
        caster: usize,
        template: i64,
        now: Ms,
        owner: Option<Id>,
        duration: Option<i64>,
        stacks: Option<i64>,
        refresh: bool,
    ) -> R<Vec<Out>> {
        let target = match owner {
            Some(id) => self.must_find(id)?,
            None => caster,
        };
        if !self.actors[target].alive() || self.in_stasis(target) {
            return Ok(Vec::new());
        }
        let row = self.buff_row(template)?.clone();
        if (self.actors[target].rules.reject_buff)(self, target, template, caster, now)? {
            return Ok(Vec::new());
        }
        let effect = row.int("nEffectType")?;
        let harmful = self.actors[caster].camp != self.actors[target].camp;
        let slow = effect == 201
            && row.get("nTypeParam") == Some("11")
            && row.get("fEffectValA").unwrap_or("0").parse::<Decimal>()? < Decimal::zero();
        let is_cc = matches!(effect, 30 | 35 | 36 | 39 | 62 | 66 | 88) || matches!(template, 357402 | 381203) || slow;
        // Python reads `fEffectValB` only for a silence; other buffs can have a fraction there.
        let bits = if matches!(effect, 35 | 66) { row.int_or("fEffectValB", 0)? } else { 0 };
        let silence_chu_channel = matches!(effect, 35 | 66)
            && (bits == 0 || bits & 8 != 0)
            && self.actors[target].info.tank_id == 10_000_112
            && (self.actors[target].rules.flag)(self, target, Flag::Channel);
        if harmful && is_cc && !silence_chu_channel && self.cc_immune(target, now, effect == 201)? {
            return Ok(Vec::new());
        }
        if self.defense_buff(template)? && (self.has(target, 416315, now) || self.has(target, 416323, now)) {
            return Ok(Vec::new());
        }
        let mut duration = match duration {
            Some(duration) => duration,
            None => row.int("iPersistTime")?,
        };
        if harmful && is_cc {
            for (buff, factor) in [
                (357103, 1.25),
                (323402, 0.5),
                (321304, 0.5),
                (326316, 0.25),
                (365404, 0.7),
                (308603, 0.5),
                (356111, 0.5),
                (318117, 0.75),
                (391308, 0.75),
                (367407, 0.5),
            ] {
                if duration > 0 && self.has(target, buff, now) {
                    duration = scaled(duration, factor);
                }
            }
        }
        let end = if duration >= 0 { now + duration } else { FOREVER };
        let ident = self.new_id(6);
        let (caster_id, target_id) = (self.actors[caster].id, self.actors[target].id);
        let key = (target_id, template);
        let mut packets = Vec::new();
        let active = self.has_buff(target_id, template, now);
        let stacks = match stacks {
            None if active => {
                let limit = if template == 327113 { 6 } else { row.int_or("iStackCount", 1)? };
                limit.min(self.actors[target].buff_stacks.get(&template).copied().unwrap_or(0) + 1)
            }
            None => 1,
            Some(stacks) => row.int_or("iStackCount", 1)?.min(stacks).max(1),
        };
        let reuse = refresh
            && active
            && self.buff_from(target, template, caster_id)
            && self.actors[target].buff_stacks.get(&template) == Some(&stacks);
        let ident = if reuse {
            self.active_buffs.get(&key).map_or(ident, |(old, _)| *old)
        } else {
            if let Some((old, _)) = self.active_buffs.get(&key) {
                packets.push(buff_removed(target_id, *old));
            }
            ident
        };
        let actor = &mut self.actors[target];
        actor.buff_stacks.insert(template, stacks);
        let version = actor.buff_versions.get(&template).copied().unwrap_or(0) + 1;
        actor.buff_versions.insert(template, version);
        actor.buff_started.insert(template, now);
        actor.buff_sources.insert(template, caster_id);
        self.active_buffs.insert(key, (ident, end));
        if duration >= 0 {
            self.queue_actor(caster_id, end, ActorEvent::Unbuff { key, ident });
        }
        if !reuse {
            packets.push(buff_added(target_id, template, ident, stacks, caster_id, duration as u32));
        } else if self.actors[target].human() {
            // S1581 updates only the timer and the stacks of a buff of the client.
            let mut writer = Writer::new();
            writer.u32(ident).u32(duration as u32).u8(stacks as u8);
            packets.push(Out::new(1581, writer.finish()).private(target_id));
        }
        if effect == 30 || effect == 36 || template == 357402 {
            let stop = self.stop_position(target, now);
            self.actors[target].position = stop;
            self.actors[target].motion = None;
            packets.push(scene(Scene {
                moves: vec![protocol::move_event(stop, 0, 5, target_id)?],
                ..Default::default()
            })?);
            if effect == 30 || template == 357402 {
                let stun = effect == 30 && self.actors[target].info.tank_id == 10_000_115;
                packets.extend(self.interrupt_stun(target, now, stun)?);
            }
        }
        packets.extend(self.sync_speed(target, now)?);
        let received_control = effect == 30 || effect == 36 || (matches!(effect, 35 | 66) && (bits == 0 || bits & 8 != 0));
        let silence_reader = matches!(
            self.actors[target].info.tank_id,
            10_000_106 | 10_000_111 | 10_000_054 | 10_000_057 | 10_000_080 | 10_000_091 | 10_000_115 | 10_000_055
        ) && matches!(effect, 35 | 66);
        if harmful && (received_control || silence_reader) {
            packets.extend((self.actors[target].rules.on_control)(self, target, caster, template, now)?);
        }
        Ok(packets)
    }

    /// `actor.interrupt(now)`.
    pub(crate) fn interrupt(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.interrupt)(self, i, now, false)
    }

    /// `actor.interrupt(now, stun=...)`.
    pub(crate) fn interrupt_stun(&mut self, i: usize, now: Ms, stun: bool) -> R<Vec<Out>> {
        (self.actors[i].rules.interrupt)(self, i, now, stun)
    }

    pub(crate) fn base_sync_speed(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        let speed = if self.in_stasis(i) || self.held(i) { 0 } else { self.speed(i, now)? };
        let (id, acct_id) = (self.actors[i].id, self.actors[i].info.acct_id);
        let mut packets = Vec::new();
        if speed != self.actors[i].last_speed {
            self.actors[i].last_speed = speed;
            if speed == 0 && self.actors[i].alive() {
                // A held walk key goes on in 24 px steps at speed 0 unless the client
                // gets the lock buff first.
                if !self.buff_types(i, now)?.contains(&45) {
                    packets.extend(self.buff(i, 50353, now, None, None, None)?);
                    self.actors[i].ext.speed_lock = self.active_buffs.get(&(id, 50353)).map(|(ident, _)| *ident);
                }
                let mut pos = self.position_at(i, now);
                let actor = &self.actors[i];
                if let Some(motion) = actor.motion {
                    if actor.motion_kind == 0 && actor.forced_until > now && motion.end > now {
                        pos = self.stop_position(i, now);
                    }
                }
                packets.push(protocol::stop_move(self.scene_id, id, pos)?.into());
                let actor = &self.actors[i];
                match actor.motion {
                    Some(motion) if actor.motion_kind != 0 && motion.end > now => {
                        let span = (motion.end - motion.begin).max(1) as f64;
                        let velocity = round_float(dist(motion.start, motion.dest) * 1000.0 / span).max(1);
                        packets.push(scene(Scene {
                            moves: vec![protocol::move_event(motion.dest, pack_i16(velocity)?, actor.motion_kind, id)?],
                            ..Default::default()
                        })?);
                    }
                    Some(_) => {
                        self.actors[i].position = pos;
                        self.actors[i].motion = None;
                    }
                    None => {}
                }
            }
            packets.push(attribute_packet(acct_id, 1, speed));
        }
        let actor = &self.actors[i];
        if speed > 0 && actor.ext.speed_lock.is_some() && actor.motion.is_none_or(|motion| motion.end <= now) {
            let ident = self.actors[i].ext.speed_lock.take();
            if self.active_buffs.get(&(id, 50353)).map(|(current, _)| *current) == ident {
                // The client stops a walk when the lock goes, so the speed is positive first.
                packets.extend(self.remove_buff(i, 50353, now)?);
            }
        }
        let interval = self.fire_interval(i, now)?;
        if interval != self.actors[i].last_interval {
            self.actors[i].last_interval = interval;
            packets.push(attribute_packet(acct_id, 4, interval));
        }
        Ok(packets)
    }

    /// `actor.sync_speed(now)`.
    pub(crate) fn sync_speed(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.sync_speed)(self, i, now)
    }

    pub(crate) fn base_remove_buff(&mut self, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
        let id = self.actors[i].id;
        let old = self.active_buffs.remove(&(id, template));
        let actor = &mut self.actors[i];
        if !expired {
            let version = actor.buff_versions.get(&template).copied().unwrap_or(0) + 1;
            actor.buff_versions.insert(template, version);
        }
        actor.buff_started.remove(&template);
        actor.buff_stacks.remove(&template);
        let shield_id = template.to_string();
        actor.shields.retain(|shield| shield.id != shield_id);
        let mut packets: Vec<Out> = old.into_iter().map(|(ident, _)| buff_removed(id, ident)).collect();
        packets.extend(self.sync_speed(i, now)?);
        let dependents: &[i64] = match template {
            323301 => &[323302, 323303],
            311201 => &[311202, 311203, 311204],
            _ => &[],
        };
        for dependent in dependents {
            packets.extend(self.remove_buff(i, *dependent, now)?);
        }
        if template == 359201 {
            self.actors[i].ext.athena_shield = None;
        }
        if template == 30101 {
            self.actors[i].map_shield_hits = 0;
        }
        if template == 30102 {
            for dependent in [30108, 30109] {
                packets.extend(self.remove_buff(i, dependent, now)?);
            }
        }
        Ok(packets)
    }

    /// `actor.remove_buff(template, now)`.
    pub(crate) fn remove_buff(&mut self, i: usize, template: i64, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.remove_buff)(self, i, template, now, false)
    }

    /// `actor.remove_buff(template, now, expired=...)`.
    pub(crate) fn remove_buff_expired(&mut self, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
        (self.actors[i].rules.remove_buff)(self, i, template, now, expired)
    }

    /// `actor._hp_packet(actor.id, hp)`.
    pub(crate) fn hp_packet(&self, i: usize) -> R<Out> {
        let mut writer = Writer::new();
        writer
            .u32(self.actors[i].id)
            .i32(ceil_decimal(&self.actors[i].hp)? as i32);
        scene(Scene {
            hp: vec![writer.finish()],
            ..Default::default()
        })
    }

    /// The sum of the shields of the actor that are active.
    pub(crate) fn shield_amount(&self, i: usize, now: Ms) -> R<i64> {
        let mut amount = Decimal::zero();
        for shield in self.actors[i].shields.iter().filter(|shield| shield.expires_ms > now) {
            amount = amount.add(&shield.remaining, &CTX)?;
        }
        ceil_decimal(&amount)
    }

    /// `actor.shield_packet(now)`.
    pub(crate) fn shield_packet(&self, i: usize, now: Ms) -> R<Out> {
        let mut writer = Writer::new();
        writer.u32(self.actors[i].id).i32(self.shield_amount(i, now)? as i32);
        scene(Scene {
            shields: vec![writer.finish()],
            ..Default::default()
        })
    }

    pub(crate) fn base_add_shield(
        &mut self,
        i: usize,
        template: i64,
        amount: Decimal,
        now: Ms,
        caster: Option<usize>,
        duration: Option<i64>,
    ) -> R<Vec<Out>> {
        if !self.actors[i].alive() || self.in_stasis(i) || self.has(i, 382213, now) {
            return Ok(Vec::new());
        }
        let mut amount = amount;
        for (buff, factor) in [(321114, ".5"), (375309, ".5"), (376421, ".5"), (356322, ".5"), (361112, ".7")] {
            if self.has(i, buff, now) {
                amount = amount.mul(&dec(factor), &CTX)?;
            }
        }
        let previous = self.actors[i].buff_versions.get(&template).copied();
        let id = self.actors[i].id;
        let packets = self.buff(caster.unwrap_or(i), template, now, Some(id), duration, None)?;
        if self.actors[i].buff_versions.get(&template).copied() == previous {
            return Ok(packets);
        }
        let end = self.active_buffs.get(&(id, template)).map_or(FOREVER, |(_, end)| *end);
        let shield_id = template.to_string();
        let shield = Shield {
            id: shield_id.clone(),
            remaining: combat_math::quantize(&amount)?,
            school: ShieldSchool::All,
            expires_ms: end,
        };
        let actor = &mut self.actors[i];
        actor.shields.retain(|shield| shield.id != shield_id);
        actor.shields.push(shield);
        let mut packets = packets;
        packets.push(self.shield_packet(i, now)?);
        Ok(packets)
    }

    /// `actor.add_shield(template, amount, now, caster=, duration=)`.
    pub(crate) fn add_shield(
        &mut self,
        i: usize,
        template: i64,
        amount: Decimal,
        now: Ms,
        caster: Option<usize>,
        duration: Option<i64>,
    ) -> R<Vec<Out>> {
        (self.actors[i].rules.add_shield)(self, i, template, amount, now, caster, duration)
    }

    pub(crate) fn base_restore_hp(&mut self, i: usize, amount: &Decimal, now: Ms) -> R<Vec<Out>> {
        if !self.actors[i].alive() || self.in_stasis(i) || self.has(i, 510610, now) {
            return Ok(Vec::new());
        }
        let mut amount = amount.clone();
        if self.has(i, 510901, now) {
            amount = amount.mul(&dec("1.3"), &CTX)?;
        }
        let id = self.actors[i].id;
        let poisoned = self.own_buffs(id, now).any(wounds);
        let poison_wound = if poisoned { dec(".3") } else { Decimal::zero() };
        let (zero, one) = (Decimal::zero(), Decimal::one());
        let bonus = one.add(&self.attr_bonus(i, &[21], now)?, &CTX)?;
        let raw = amount.mul(Decimal::py_max(&zero, &bonus), &CTX)?;
        let actor = &self.actors[i];
        let result = combat_math::heal(&raw, &actor.hp, &actor.max_hp, &zero, &zero, &[poison_wound])?;
        if let Some(packets) = (self.actors[i].rules.defer_heal)(self, i, &result.potential_heal, now)? {
            return Ok(packets);
        }
        if result.effective_heal.is_zero() {
            return Ok(Vec::new());
        }
        self.commit_hp(i, &result.hp_after, now, false)
    }

    /// `actor.restore_hp(amount, now)`.
    pub(crate) fn restore_hp(&mut self, i: usize, amount: &Decimal, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.restore_hp)(self, i, amount, now)
    }

    pub(crate) fn base_commit_hp(&mut self, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
        if self.pk.finished {
            return Ok(Vec::new());
        }
        let quantized = combat_math::quantize(hp)?;
        let actor = &mut self.actors[i];
        let after = Decimal::py_min(&actor.max_hp, &quantized).clone();
        let before = std::mem::replace(&mut actor.hp, after);
        let delta = ceil_decimal(&actor.hp)? - ceil_decimal(&before)?;
        let (id, credit) = (actor.id, actor.damage_credit);
        let mut packets = Vec::new();
        if delta != 0 {
            packets.push(damage_number(
                id,
                delta,
                critical && delta < 0,
                credit.map_or(id, |(source, _)| source),
            ));
        }
        packets.push(self.hp_packet(i)?);
        pk_rules::record_hp(self, i, &before, now)?;
        let zero = Decimal::zero();
        if before > zero && self.actors[i].hp.is_zero() {
            packets.extend(self.die(i, now)?);
        }
        Ok(packets)
    }

    /// `actor.commit_hp(hp, now, critical=...)`.
    pub(crate) fn commit_hp(&mut self, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
        (self.actors[i].rules.commit_hp)(self, i, hp, now, critical)
    }

    /// The part of `commit_hp` for a tank that has no HP left.
    fn die(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        // `battle_levels.reward_death` gives rewards on the base maps only.
        let mut packets = Vec::new();
        let position = self.position_at(i, now);
        let actor = &mut self.actors[i];
        let id = actor.id;
        actor.map_ammo = None;
        actor.map_shield_hits = 0;
        actor.position = position;
        actor.motion = None;
        packets.extend(self.interrupt(i, now)?);
        let own: Vec<((Id, i64), u32)> = self
            .active_buffs
            .iter()
            .filter(|((owner, _), _)| *owner == id)
            .map(|(key, (ident, _))| (*key, *ident))
            .collect();
        for (key, ident) in own {
            packets.push(buff_removed(id, ident));
            self.active_buffs.remove(&key);
        }
        (self.actors[i].rules.on_death)(self, i)?;
        // A listener can make a new actor; only the actors of now get the death.
        let listeners: Vec<Id> = self.actors.iter().map(|actor| actor.id).collect();
        for listener in listeners {
            let j = self.must_find(listener)?;
            packets.extend((self.actors[j].rules.on_target_death)(self, j, i, now)?);
        }
        let actor = &mut self.actors[i];
        actor.shields.clear();
        actor.ext.athena_shield = None;
        actor.buff_started.clear();
        actor.buff_stacks.clear();
        packets.push(self.shield_packet(i, now)?);
        packets.extend(pk_rules::death(self, i, now)?);
        let npc = self.actors[i].info.npc_template.is_some();
        let delay = if !npc { 5000 } else { 2000 };
        if !self.pk.finished {
            let actor = &mut self.actors[i];
            actor.respawn_at = now + delay;
            let (generation, acct_id) = (actor.generation, actor.info.acct_id);
            self.queue_actor(id, now + delay, ActorEvent::Respawn(generation));
            if !npc {
                let mut writer = Writer::new();
                writer.u32(acct_id).i32(delay as i32);
                packets.push(Out::new(1553, writer.finish()));
            }
        }
        Ok(packets)
    }

    pub(crate) fn base_damage_immune(&self, i: usize, school: combat_math::School, now: Ms, periodic: bool) -> R<bool> {
        use combat_math::School;
        let actor = &self.actors[i];
        let has = |template: i64| self.has(i, template, now);
        Ok(actor.ext.damage_immune
            || has(511202)
            || now < actor.pk_safe_until
            || (school == School::Physical && has(332205))
            || has(330132)
            || (school == School::True && has(330305))
            || [
                303136, 386312, 312111, 320101, 326341, 338103, 348202, 353121, 371111, 336108, 336507, 336301,
                336311, 344103, 327222, 379202, 379207,
            ]
            .into_iter()
            .any(has)
            || (school == School::Energy && has(333301))
            || (!periodic && has(303111)))
    }

    /// `actor.damage_immune(school, now, periodic)`.
    pub(crate) fn damage_immune(&self, i: usize, school: combat_math::School, now: Ms, periodic: bool) -> R<bool> {
        (self.actors[i].rules.damage_immune)(self, i, school, now, periodic)
    }

    pub(crate) fn base_respawn(&mut self, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
        let actor = &self.actors[i];
        if generation != actor.generation || actor.alive() || !actor.info.in_room {
            return Ok(Vec::new());
        }
        let spawn = self.spawn(actor.camp, actor.info.spawn_index, true);
        let last_speed = actor.stat_int("iSpeed")?;
        let mp = actor.stats.int_or("iMp", 0)?;
        let actor = &mut self.actors[i];
        actor.generation += 1;
        actor.respawn_at = 0;
        actor.pk_safe_until = now + 2000;
        actor.ext.mp = mp;
        actor.spawn = spawn;
        actor.hp = actor.max_hp.clone();
        actor.position = spawn;
        actor.motion = None;
        actor.forced_until = 0;
        actor.last_speed = last_speed;
        let id = actor.id;
        let bonuses = map_objects::apply_bonuses(self, i, now)?;
        let mut packets;
        if !self.actors[i].human() {
            // All players get the new tank of a bot. A bot has no packets of its own.
            packets = vec![Out::new(1552, entry::respawn_info(self, i)?)];
        } else {
            // The snapshot reads the clock of the match, not the time of the event.
            let clock = self.clock;
            packets = entry::self_snapshot_packets(self, i, clock)?
                .into_iter()
                .map(|packet| packet.private(id))
                .collect();
            let slots: Vec<u8> = self.actors[i].cooldowns.iter().map(|(slot, _)| *slot).collect();
            for slot in slots {
                packets.push((self.actors[i].rules.cooldown_packet)(self, i, slot)?);
            }
            packets.push(Out::new(1552, entry::actor_info(self, i, now)?).others(id));
        }
        packets.extend(bonuses);
        packets.extend((self.actors[i].rules.on_spawn)(self, i, now)?);
        Ok(packets)
    }

    /// `actor._respawn(now, generation)`.
    pub(crate) fn respawn(&mut self, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
        (self.actors[i].rules.respawn)(self, i, now, generation)
    }

    pub(crate) fn base_update(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        let loans = &mut self.actors[i].ext.stat_loans;
        if loans.iter().any(|(_, loan)| loan.end <= now) {
            let kept: Vec<(super::LoanKey, super::Loan)> = loans
                .iter()
                .filter(|(_, loan)| loan.end > now)
                .map(|(key, loan)| (*key, loan.clone()))
                .collect();
            loans.clear();
            for (key, loan) in kept {
                loans.insert(key, loan);
            }
        }
        let mut packets = self.sync_speed(i, now)?;
        // `crystal_combat.regenerate`.
        let amount = self.crystal_bonus(i, &[26], 1)?;
        if !amount.is_zero() {
            if !self.actors[i].alive() || self.in_stasis(i) {
                self.actors[i].crystal_heal_at = now + 5000;
            } else {
                while self.actors[i].crystal_heal_at <= now {
                    let at = self.actors[i].crystal_heal_at;
                    packets.extend(self.restore_hp(i, &amount, at)?);
                    self.actors[i].crystal_heal_at += 5000;
                }
            }
        }
        // `guild_combat.spawn_passives` needs a guild build, which this engine does not have.
        Ok(packets)
    }

    /// `actor.update(now)`.
    pub(crate) fn update(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.update)(self, i, now)
    }

    /// `arena.water_rects(now)`.
    pub(crate) fn water_rects(&self, now: Ms) -> Vec<Rect> {
        let mut rects = Vec::new();
        for actor in &self.actors {
            if let Some(wall) = &actor.ext.water_wall {
                if wall.end > now {
                    for (x, y) in &wall.blocks {
                        rects.push(Rect::new(x - 36.0, y - 36.0, x + 36.0, y + 36.0));
                    }
                }
            }
        }
        rects
    }

    /// `arena.clip_motion(start, dest, now)`.
    pub(crate) fn clip_motion(&self, start: Point, dest: Point, now: Ms) -> Point {
        let mut dest = self.map.clip_tank_motion(start, dest);
        let water = self.water_rects(now);
        if let Some(hit) = rect_contact(start, dest, &water, 36.0 - 0.001) {
            let fraction = hit - 0.0001;
            dest = round_point(point_at(start, dest, if fraction > 0.0 { fraction } else { 0.0 }));
        }
        self.map
            .clear_tank_landing(self.map.clamp_tank_position(start), dest, &water)
    }

    /// `arena.free_position(pos, now, extra, occupied)`.
    pub(crate) fn free_position(&self, pos: Point, now: Ms, extra: &[Rect], occupied: &[Point]) -> Option<Point> {
        let pos = self.map.clamp_tank_position(pos);
        let mut rects = self.water_rects(now);
        rects.extend_from_slice(extra);
        // `candidates = {pos}` and the edges of each rectangle: a set, so the minimum
        // below decides, not the order.
        let mut candidates = vec![pos];
        for rect in &rects {
            for point in [
                (py_round(rect.left - 36.0), pos.1),
                (py_round(rect.right + 36.0), pos.1),
                (pos.0, py_round(rect.top - 36.0)),
                (pos.0, py_round(rect.bottom + 36.0)),
            ] {
                if !candidates.contains(&point) {
                    candidates.push(point);
                }
            }
        }
        let mut best: Option<(f64, Point)> = None;
        for point in candidates {
            let legal = self.map.clamp_tank_position(point) == point
                && self.map.in_playable_region(point)
                && rect_contact(point, point, &rects, 36.0 - 0.001).is_none()
                && self.map.wall_contact(point, point, 36.0 - 0.001, &[], false).is_none()
                && occupied.iter().all(|other| dist(point, *other) >= 72.0);
            if !legal {
                continue;
            }
            let key = dist(pos, point);
            let better = best.is_none_or(|(least, at)| key < least || (key == least && point < at));
            if better {
                best = Some((key, point));
            }
        }
        best.map(|(_, point)| point)
    }

    pub(crate) fn base_set_motion(&mut self, i: usize, start: Point, dest: Point, speed: i64, now: Ms, kind: u8) -> R<i64> {
        let dest = if self.effect_blocked(i) { start } else { dest };
        let start = self.map.clamp_tank_position(start);
        let dest = self.clip_motion(start, dest, now);
        let duration = round_float(dist(start, dest) * 1000.0 / speed as f64).max(1);
        let actor = &mut self.actors[i];
        actor.position = dest;
        actor.motion = Some(Motion {
            start,
            dest,
            begin: now,
            end: now + duration,
        });
        actor.motion_kind = kind;
        Ok(duration)
    }

    /// `actor._set_motion(start, dest, speed, now, kind)`.
    pub(crate) fn set_motion(&mut self, i: usize, start: Point, dest: Point, speed: i64, now: Ms, kind: u8) -> R<i64> {
        (self.actors[i].rules.set_motion)(self, i, start, dest, speed, now, kind)
    }

    /// `actor.stop_position(now, position)`.
    pub(crate) fn stop_position_at(&self, i: usize, now: Ms, position: Point) -> Point {
        let origin = self.actors[i].motion.map_or(position, |motion| motion.start);
        self.clip_motion(origin, position, now)
    }

    /// `actor.stop_position(now)`.
    pub(crate) fn stop_position(&self, i: usize, now: Ms) -> Point {
        self.stop_position_at(i, now, self.position_at(i, now))
    }

    pub(crate) fn base_move_destination(&self, i: usize, start: Point, dest: Point) -> R<Point> {
        if self.effect_blocked(i) {
            return Ok(start);
        }
        Ok(self.clip_motion(start, dest, self.clock))
    }

    /// `actor.move_destination(start, dest)`.
    pub(crate) fn move_destination(&self, i: usize, start: Point, dest: Point) -> R<Point> {
        (self.actors[i].rules.move_destination)(self, i, start, dest)
    }

    /// `actor.blink_destination(start, dest)`.
    pub(crate) fn blink_destination(&self, i: usize, start: Point, dest: Point) -> Point {
        if self.effect_blocked(i) {
            return start;
        }
        let dest = self.map.clear_tank_landing(
            self.map.clamp_tank_position(start),
            self.map.clip_tank_motion(start, dest),
            &[],
        );
        let water = self.water_rects(self.clock);
        if rect_contact(dest, dest, &water, 36.0 - 0.001).is_none() {
            return dest;
        }
        self.free_position(dest, self.clock, &[], &[]).unwrap_or(start)
    }

    /// `melee_common.prepare_displacement(actor, now, interrupt=False)`.
    pub(crate) fn prepare_displacement(&mut self, i: usize, now: Ms) -> R<(Point, Vec<Out>)> {
        let mut packets = Vec::new();
        let actor = &self.actors[i];
        if let Some(motion) = actor.motion {
            if (actor.motion_kind != 0 || actor.forced_until > now) && motion.end > now {
                let current = self.position_at(i, now);
                let stopped = self.stop_position(i, now);
                if stopped != current {
                    let id = actor.id;
                    self.actors[i].position = stopped;
                    self.actors[i].motion = None;
                    packets.push(protocol::stop_move(self.scene_id, id, stopped)?.into());
                }
            }
        }
        Ok((self.position_at(i, now), packets))
    }
}
pub(crate) fn pack_i16(value: i64) -> R<i16> {
    i16::try_from(value).map_err(|_| super::ArenaError::Failure(format!("{value} does not fit in 16 bits")))
}

/// Packet 1605: the damage or heal number above an actor.
pub(crate) fn damage_number(actor: Id, delta: i64, fury: bool, source: Id) -> Out {
    let mut writer = Writer::new();
    writer
        .u16(1)
        .u32(actor)
        .i32(delta as i32)
        .u8(u8::from(fury))
        .u32(source);
    Out::new(1605, writer.finish())
}

/// The scene update of a new projectile.
pub(crate) fn fire_packet(ident: u32, owner: Id, start: Point, dest: Point, speed: i64, template: i64) -> R<Out> {
    let mut writer = Writer::new();
    writer
        .u32(ident)
        .u32(owner)
        .position(start)?
        .position(dest)?
        .i16(pack_i16(speed)?)
        .u32(template as u32);
    scene(Scene {
        fires: vec![writer.finish()],
        ..Default::default()
    })
}

pub(crate) fn expired_bullet(ident: u32) -> R<Out> {
    scene(Scene {
        expired_bullets: vec![id_bytes(ident)],
        ..Default::default()
    })
}

/// The scene update that removes an object from the client.
pub(crate) fn removed_packet(ident: u32) -> R<Out> {
    scene(Scene {
        removed: vec![id_bytes(ident)],
        ..Default::default()
    })
}
