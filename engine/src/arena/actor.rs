//! The rules that all tanks have (`TankActions` in `server/battle_runtime.py`), with
//! the stat changes of `crystal_combat.py` and `military_rank.py`.
//!
//! The Python methods of an actor are methods of `Arena` here, with the position of
//! the actor in `Arena::actors` as the first argument.

use std::collections::HashMap;

use crate::combat_math::{self, DamageInput, School};
use crate::decimal::{Decimal, Rounding};
use crate::geometry::{circle_contact, dist, map_object_contact, point_at, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::bots::Difficulty;
use super::dict::Dict;
use super::{
    ceil_decimal, dec, entry, gundam, map_objects, pk_rules, round_decimal, round_float, round_point, sum_floats,
    unsupported, Actor, ActorEvent, Arena, AttackKey, Attribute, BotSpec, Flight, Id, Info, Kit, LastAttack, Motion,
    Ms, Out, PlayerSpec, CTX, FOREVER, R,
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
    fn field(self) -> &'static str {
        match self {
            Stat::Attack => "iAttack",
            Stat::EnergyAttack => "iEgAtk",
            Stat::Armor => "iArmor",
            Stat::EnergyArmor => "iEgArmor",
            Stat::Penetration => "iCentesis",
            Stat::EnergyPenetration => "iEgCtsis",
        }
    }

    fn attributes(self) -> [i64; 2] {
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

fn id_bytes(id: u32) -> Vec<u8> {
    id.to_le_bytes().to_vec()
}

impl Arena {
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
            military: player.military.clone(),
            crystals: player.crystals.clone(),
            difficulty: Difficulty::Normal,
        };
        let kit = Kit::Gundam(Default::default());
        self.new_actor(player.object_id, info, player.camp, spawn, stats, kit, now)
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
            military: Vec::new(),
            crystals: Vec::new(),
            difficulty,
        };
        let kit = Kit::Gundam(Default::default());
        self.new_actor(bot.object_id, info, bot.camp, spawn, stats, kit, now)
    }

    /// The part of `TankActions.__init__` after the stats.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_actor(
        &self,
        id: Id,
        info: Info,
        camp: u8,
        spawn: Point,
        stats: crate::tables::Row,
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
            stats,
            kit,
        })
    }

    /// `actor.has_buff(template, now)`.
    pub(crate) fn has_buff(&self, actor: Id, template: i64, now: Ms) -> bool {
        self.active_buffs
            .get(&(actor, template))
            .is_some_and(|(_, end)| *end > now)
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
        if rate.is_zero() || slot == 0 {
            return Ok(duration);
        }
        let one = Decimal::one();
        let factor = one.sub(&Decimal::zero(), &CTX)?.add(&rate, &CTX)?;
        let zero = Decimal::zero();
        let factor = Decimal::py_max(&zero, &factor);
        Ok(round_decimal(&Decimal::from(duration).mul(factor, &CTX)?)?.max(0))
    }

    /// The buffs of the actor that are active, in the order of `active_buffs`.
    fn own_buffs(&self, actor: Id, now: Ms) -> impl Iterator<Item = i64> + '_ {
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

    /// `actor.attr_bonus(attributes, now)`.
    pub(crate) fn attr_bonus(&self, i: usize, attributes: &[i64], now: Ms) -> R<Decimal> {
        let mut value = self.crystal_bonus(i, attributes, 2)?;
        let actor = &self.actors[i];
        for template in self.own_buffs(actor.id, now) {
            let row = self.buff_row(template)?;
            if row.get("nEffectType") != Some("201") || !attributes.contains(&row.int_or("nTypeParam", 0)?) {
                continue;
            }
            if row.get("fTimeEffectValA").is_some() && row.int_or("iCoolTime", 0)? > 0 {
                return unsupported(format!("buff {template} with a value that changes with time"));
            }
            let stacks = actor.buff_stacks.get(&template).copied().unwrap_or(1);
            let base = row.get("fEffectValA").unwrap_or("0").parse::<Decimal>()?;
            let step = row.get("iStackAdd").unwrap_or("0").parse::<Decimal>()?;
            let amount = base.add(&step.mul(&Decimal::from(stacks - 1), &CTX)?, &CTX)?;
            value = value.add(&amount, &CTX)?;
        }
        Ok(value)
    }

    /// `actor.combat_stat(key, now)`.
    pub(crate) fn combat_stat(&self, i: usize, stat: Stat, now: Ms) -> R<Decimal> {
        let one = Decimal::one();
        let bonus = one.add(&self.attr_bonus(i, &stat.attributes(), now)?, &CTX)?;
        let value = self.actors[i].stat_decimal(stat.field())?.mul(&bonus, &CTX)?;
        // The loans of other tanks (none here), then `guild_combat.weaken_factor` (1).
        let value = value.add(&Decimal::zero(), &CTX)?.mul(&one, &CTX)?;
        if matches!(stat, Stat::Armor | Stat::EnergyArmor) {
            return Ok(value);
        }
        let zero = Decimal::zero();
        Ok(Decimal::py_max(&zero, &value).clone())
    }

    /// `actor.fire_interval(now)`.
    pub(crate) fn fire_interval(&self, i: usize, now: Ms) -> R<i64> {
        let one = Decimal::one();
        let factor = one.add(&self.attr_bonus(i, &[10], now)?, &CTX)?.mul(&one, &CTX)?;
        let least = dec(".01");
        let base = Decimal::from(self.actors[i].stat_int("iFireInterv")?);
        let interval = base.div(Decimal::py_max(&least, &factor), &CTX)?;
        Ok(round_decimal(&interval)?.max(1))
    }

    /// `actor._speed(now)`.
    pub(crate) fn speed(&self, i: usize, now: Ms) -> R<i64> {
        let actor = &self.actors[i];
        if self.buff_types(i, now)?.contains(&36) {
            return Ok(0);
        }
        let mut bonuses = vec![self.crystal_bonus(i, &[11], 2)?.to_f64()];
        let mut slows: Vec<f64> = Vec::new();
        let mut flat = 0.0;
        for template in self.own_buffs(actor.id, now) {
            if template == 30106 {
                // The pickup adds a fixed speed, not 7200 %.
                flat += 72.0;
                continue;
            }
            let row = self.buff_row(template)?;
            if row.get("nEffectType") != Some("201") || row.get("nTypeParam") != Some("11") {
                continue;
            }
            if row.get("fTimeEffectValA").is_some() && row.int_or("iCoolTime", 0)? > 0 {
                return unsupported(format!("buff {template} with a speed that changes with time"));
            }
            let float = |field: &str| -> R<f64> {
                row.get(field).map_or(Ok(0.0), |text| {
                    text.trim()
                        .parse::<f64>()
                        .map_err(|_| super::ArenaError::Failure(format!("buff {template}: {field} is not a number")))
                })
            };
            let stacks = actor.buff_stacks.get(&template).copied().unwrap_or(1);
            let value = float("fEffectValA")? + float("iStackAdd")? * (stacks - 1) as f64;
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
        Ok(round_float(speed * 1.0))
    }

    /// `actor.sync_speed(now)`.
    pub(crate) fn sync_speed(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        if self.actors[i].map_object().is_some() {
            return Ok(Vec::new());
        }
        let speed = self.speed(i, now)?;
        let acct_id = self.actors[i].info.acct_id;
        let mut packets = Vec::new();
        if speed != self.actors[i].last_speed {
            if speed == 0 && self.actors[i].alive() {
                return unsupported("a buff that stops a tank");
            }
            self.actors[i].last_speed = speed;
            packets.push(attribute_packet(acct_id, 1, speed));
        }
        let interval = self.fire_interval(i, now)?;
        if interval != self.actors[i].last_interval {
            self.actors[i].last_interval = interval;
            packets.push(attribute_packet(acct_id, 4, interval));
        }
        Ok(packets)
    }

    /// `actor.blocked(action, now)` of `TankActions`.
    pub(crate) fn base_blocked(&self, i: usize, moves: bool, now: Ms) -> R<bool> {
        if !self.actors[i].alive() {
            return Ok(true);
        }
        let types = self.buff_types(i, now)?;
        if types.contains(&30) || types.contains(&62) {
            return Ok(true);
        }
        Ok(moves && (now < self.actors[i].forced_until || types.contains(&36)))
    }

    /// `actor.blocked(action, now)`.
    pub(crate) fn blocked(&self, i: usize, moves: bool, now: Ms) -> R<bool> {
        Ok(self.base_blocked(i, moves, now)? || self.actors[i].gundam().is_some_and(|state| state.ready.is_some()))
    }

    /// `actor.skill_sealed(slot, now)`.
    pub(crate) fn skill_sealed(&self, i: usize, now: Ms) -> R<bool> {
        let types = self.buff_types(i, now)?;
        if types.contains(&66) || types.contains(&35) {
            return unsupported("a buff that seals skills");
        }
        Ok(false)
    }

    /// `arena.clip_motion(start, dest, now)`.
    pub(crate) fn clip_motion(&self, start: Point, dest: Point) -> Point {
        let dest = self.map.clip_tank_motion(start, dest);
        self.map
            .clear_tank_landing(self.map.clamp_tank_position(start), dest, &[])
    }

    /// `actor._set_motion(start, dest, speed, now, kind)`.
    pub(crate) fn set_motion(&mut self, i: usize, start: Point, dest: Point, speed: i64, now: Ms, kind: u8) -> i64 {
        let start = self.map.clamp_tank_position(start);
        let dest = self.clip_motion(start, dest);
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
        duration
    }

    /// `actor.stop_position(now)`.
    pub(crate) fn stop_position(&self, i: usize, now: Ms) -> Point {
        let position = self.position_at(i, now);
        let origin = self.actors[i].motion.map_or(position, |motion| motion.start);
        self.clip_motion(origin, position)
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
        let target = match owner {
            Some(id) => self.must_find(id)?,
            None => caster,
        };
        if !self.actors[target].alive() {
            return Ok(Vec::new());
        }
        // `MapObject.reject_buff`: a map object takes only its own repair mark.
        if let Some(object) = self.actors[target].map_object() {
            if !(object.repair_box && target == caster && template == 40001) {
                return Ok(Vec::new());
            }
        }
        let row = self.buff_row(template)?;
        let effect = row.int("nEffectType")?;
        if matches!(effect, 30 | 35 | 36 | 39 | 62 | 66 | 88) {
            return unsupported(format!("buff {template} with the control effect {effect}"));
        }
        let limit = row.int_or("iStackCount", 1)?;
        let duration = match duration {
            Some(duration) => duration,
            None => row.int("iPersistTime")?,
        };
        // A slow is a control effect. No buff of this engine makes a tank immune to it.
        let end = if duration >= 0 { now + duration } else { FOREVER };
        let ident = self.new_id(6);
        let (caster_id, target_id) = (self.actors[caster].id, self.actors[target].id);
        let key = (target_id, template);
        let mut packets = Vec::new();
        let stacks = match stacks {
            None if self.has_buff(target_id, template, now) => {
                limit.min(self.actors[target].buff_stacks.get(&template).copied().unwrap_or(0) + 1)
            }
            None => 1,
            Some(stacks) => limit.min(stacks).max(1),
        };
        if let Some((old, _)) = self.active_buffs.get(&key) {
            packets.push(buff_removed(target_id, *old));
        }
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
        packets.push(buff_added(
            target_id,
            template,
            ident,
            stacks,
            caster_id,
            duration as u32,
        ));
        packets.extend(self.sync_speed(target, now)?);
        Ok(packets)
    }

    /// `actor.remove_buff(template, now, expired=...)`.
    pub(crate) fn remove_buff(&mut self, i: usize, template: i64, now: Ms, expired: bool) -> R<Vec<Out>> {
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
        if template == 30101 {
            self.actors[i].map_shield_hits = 0;
        }
        if template == 30102 {
            for dependent in [30108, 30109] {
                packets.extend(self.remove_buff(i, dependent, now, false)?);
            }
        }
        Ok(packets)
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

    /// `actor.restore_hp(amount, now)`.
    pub(crate) fn restore_hp(&mut self, i: usize, amount: &Decimal, now: Ms) -> R<Vec<Out>> {
        if self.actors[i].map_object().is_some() || !self.actors[i].alive() {
            return Ok(Vec::new());
        }
        let (zero, one) = (Decimal::zero(), Decimal::one());
        let bonus = one.add(&self.attr_bonus(i, &[21], now)?, &CTX)?;
        let raw = amount.mul(Decimal::py_max(&zero, &bonus), &CTX)?;
        let actor = &self.actors[i];
        // No buff of this engine wounds a tank.
        let result = combat_math::heal(&raw, &actor.hp, &actor.max_hp, &zero, &zero, &[Decimal::zero()])?;
        if result.effective_heal.is_zero() {
            return Ok(Vec::new());
        }
        self.commit_hp(i, &result.hp_after, now, false)
    }

    /// `actor.commit_hp(hp, now, critical=...)`.
    pub(crate) fn commit_hp(&mut self, i: usize, hp: &Decimal, now: Ms, critical: bool) -> R<Vec<Out>> {
        if self.actors[i].map_object().is_some() {
            return map_objects::commit_hp(self, i, hp, now, critical);
        }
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

    /// The part of `commit_hp` for a tank that has no HP left.
    fn die(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        let position = self.position_at(i, now);
        let actor = &mut self.actors[i];
        let id = actor.id;
        actor.map_ammo = None;
        actor.map_shield_hits = 0;
        actor.position = position;
        actor.motion = None;
        packets.extend(gundam::interrupt(self, i, now)?);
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
        gundam::on_death(self, i);
        let actor = &mut self.actors[i];
        actor.shields.clear();
        actor.buff_started.clear();
        actor.buff_stacks.clear();
        packets.push(self.shield_packet(i, now)?);
        packets.extend(pk_rules::death(self, i, now)?);
        if !self.pk.finished {
            let delay = 5000;
            let actor = &mut self.actors[i];
            actor.respawn_at = now + delay;
            let (generation, acct_id) = (actor.generation, actor.info.acct_id);
            self.queue_actor(id, now + delay, ActorEvent::Respawn(generation));
            let mut writer = Writer::new();
            writer.u32(acct_id).i32(delay as i32);
            packets.push(Out::new(1553, writer.finish()));
        }
        Ok(packets)
    }

    /// `actor.damage_immune(school, now)`.
    fn damage_immune(&self, i: usize, now: Ms) -> bool {
        now < self.actors[i].pk_safe_until
    }

    /// `crystal_combat.critical(actor, key, basic=..., school=...)`.
    fn critical(&mut self, i: usize, key: &AttackKey, basic: bool, school: School) -> R<bool> {
        let rate = self.crystal_bonus(i, &[27], 2)?;
        let zero = Decimal::zero();
        if !basic || school == School::True || rate <= zero {
            return Ok(false);
        }
        if let Some(known) = self.actors[i].crystal_crits.get(key) {
            return Ok(*known);
        }
        let one = Decimal::one();
        let chance = Decimal::py_min(&one, &rate).to_f64();
        let critical = self.rng.random() < chance;
        self.actors[i].crystal_crits.insert(key.clone(), critical);
        Ok(critical)
    }

    /// `actor.damage(raw, now, target=..., school=..., basic=..., attacker_ap=...,
    /// source_generation=...)`. The result is the packets and "the target lost HP".
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn damage(
        &mut self,
        i: usize,
        raw: &Decimal,
        now: Ms,
        target: usize,
        school: School,
        basic: bool,
        source_generation: Option<u32>,
    ) -> R<(Vec<Out>, bool)> {
        if self.pk.finished {
            return Ok((Vec::new(), false));
        }
        if self.actors[target].info.map_object && self.actors[target].camp == self.actors[i].camp {
            return Ok((Vec::new(), false));
        }
        if !self.actors[target].alive() {
            return Ok((Vec::new(), false));
        }
        let (armor, penetration) = if school == School::Physical {
            (Stat::Armor, Stat::Penetration)
        } else {
            (Stat::EnergyArmor, Stat::EnergyPenetration)
        };
        let (id, target_id) = (self.actors[i].id, self.actors[target].id);
        let key = match &self.damage_context {
            Some(key) if key.owner() == id => key.clone(),
            _ => AttackKey::Fresh(id, self.new_id(2)),
        };
        let critical = self.critical(i, &key, basic, school)?;
        let zero = Decimal::zero();
        let mut input = DamageInput::new(raw.clone(), school);
        input.armor = self.combat_stat(target, armor, now)?;
        input.critical = critical;
        input.can_critical = basic && school != School::True;
        input.penetration_flat = self.combat_stat(i, penetration, now)?;
        let penetration_pct = self.attr_bonus(i, &[34], now)?.sub(&zero, &CTX)?.add(&zero, &CTX)?;
        input.penetration_pct = Decimal::py_max(&zero, &penetration_pct).clone();
        input.immune = self.damage_immune(target, now);
        let amount = combat_math::damage_amount(&input)?;
        let amount = amount.sub(&zero, &CTX)?;
        let mut amount = Decimal::py_max(&zero, &amount).clone();
        let ordinary = self.actors[target]
            .map_object()
            .is_some_and(|object| object.ordinary_obstacle);
        if amount > zero && ordinary {
            amount = self.actors[target].max_hp.div(&Decimal::from(4), &CTX)?;
        }
        if amount > zero
            && basic
            && self.has_buff(target_id, 30101, now)
            && self.actors[target].map_shield_hits > 0
            && !self.has_buff(id, 30102, now)
        {
            self.actors[target].map_shield_hits -= 1;
            let packets = if self.actors[target].map_shield_hits == 0 {
                self.remove_buff(target, 30101, now, false)?
            } else {
                Vec::new()
            };
            return Ok((packets, false));
        }
        let victim = &self.actors[target];
        let floor = Decimal::py_min(&victim.hp, &zero).clone();
        let hit = combat_math::apply_damage(&amount, &victim.hp, &victim.shields, school, now, &floor)?;
        let shields_changed = hit.shields != victim.shields;
        if !hit.broken_shield_ids.is_empty() {
            return unsupported("a shield that breaks");
        }
        let lost = hit.hp_loss > zero;
        let generation = source_generation.unwrap_or(self.actors[i].generation);
        self.actors[target].shields = hit.shields.clone();
        self.actors[target].damage_credit = lost.then_some((id, generation));
        let committed = self.commit_hp(target, &hit.hp_after, now, critical && school != School::True);
        self.actors[target].damage_credit = None;
        let mut packets = committed?;
        if shields_changed {
            packets.push(self.shield_packet(target, now)?);
        }
        // `crystal_combat.vamp`.
        let lifesteal = if self.actors[target].camp == self.actors[i].camp {
            Decimal::zero()
        } else {
            self.crystal_bonus(i, &[if basic { 28 } else { 29 }], 2)?
        };
        let lifesteal = zero.add(&lifesteal, &CTX)?;
        if !lifesteal.is_zero() {
            let heal = hit.hp_loss.mul(&lifesteal, &CTX)?;
            packets.extend(self.restore_hp(i, &heal, now)?);
        }
        Ok((packets, lost))
    }

    /// `actor._respawn(now, generation)`.
    fn respawn(&mut self, i: usize, now: Ms, generation: u32) -> R<Vec<Out>> {
        let actor = &self.actors[i];
        if generation != actor.generation || actor.alive() || !actor.info.in_room {
            return Ok(Vec::new());
        }
        let spawn = self.spawn(actor.camp, actor.info.spawn_index, true);
        let last_speed = actor.stat_int("iSpeed")?;
        let actor = &mut self.actors[i];
        actor.generation += 1;
        actor.respawn_at = 0;
        actor.pk_safe_until = now + 2000;
        actor.spawn = spawn;
        actor.hp = actor.max_hp.clone();
        actor.position = spawn;
        actor.motion = None;
        actor.forced_until = 0;
        actor.last_speed = last_speed;
        let id = actor.id;
        let bonuses = map_objects::apply_bonuses(self, i, now)?;
        if !self.actors[i].human() {
            // All players get the new tank of a bot. A bot has no packets of its own.
            let mut packets = vec![Out::new(1552, entry::respawn_info(self, i)?)];
            packets.extend(bonuses);
            return Ok(packets);
        }
        // The snapshot reads the clock of the match, not the time of the event.
        let clock = self.clock;
        let mut packets: Vec<Out> = entry::self_snapshot_packets(self, i, clock)?
            .into_iter()
            .map(|packet| packet.private(id))
            .collect();
        let slots: Vec<u8> = self.actors[i].cooldowns.iter().map(|(slot, _)| *slot).collect();
        for slot in slots {
            packets.push(gundam::cooldown_packet(self, i, slot)?);
        }
        packets.push(Out::new(1552, entry::actor_info(self, i, now)?).others(id));
        packets.extend(bonuses);
        Ok(packets)
    }

    /// `actor.shoot(template, start, dest, now, raw, school=..., basic=..., target=...,
    /// speed_multiplier=..., proc=..., power=...)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn shoot(
        &mut self,
        i: usize,
        template: i64,
        start: Point,
        dest: Point,
        now: Ms,
        raw: Decimal,
        school: School,
        basic: bool,
        target: Option<usize>,
        speed_multiplier: f64,
        proc: bool,
        power: Decimal,
    ) -> R<Vec<Out>> {
        let row = self.skill_row(template)?;
        let mut duration = row.int("iLifeTime")?;
        let fly_range = row.int("iFlyRange")?;
        let one = Decimal::one();
        let factor = one
            .add(&self.attr_bonus(i, &[if basic { 23 } else { 37 }], now)?, &CTX)?
            .to_f64();
        let launch_speed_factor = if factor > 0.01 { factor } else { 0.01 };
        let speed_multiplier = speed_multiplier * launch_speed_factor;
        let speed = round_float((fly_range * 1000) as f64 / duration as f64 * speed_multiplier).max(1);
        let mut dest = dest;
        if target.is_some() {
            duration = round_float(duration as f64 / launch_speed_factor).max(1);
        } else {
            let distance = Decimal::from(fly_range).mul(&one, &CTX)?.to_f64();
            let aim_length = dist(start, dest);
            if aim_length == 0.0 {
                return Ok(Vec::new());
            }
            dest = point_at(start, dest, distance / aim_length);
            duration = round_float(distance * 1000.0 / speed as f64).max(1);
        }
        let dest = round_point(dest);
        let ident = self.new_id(2);
        let (id, generation) = (self.actors[i].id, self.actors[i].generation);
        let packet = fire_packet(ident, id, start, dest, speed, template)?;
        let attack_id = if proc {
            ident
        } else {
            let actor = &mut self.actors[i];
            let fresh = actor
                .last_attack
                .as_ref()
                .is_none_or(|attack| attack.begin != now || attack.template != template);
            if fresh {
                actor.last_attack = Some(LastAttack {
                    begin: now,
                    template,
                    id: ident,
                });
            }
            actor.last_attack.as_ref().map_or(ident, |attack| attack.id)
        };
        let flight = Flight {
            id: ident,
            start,
            end: dest,
            begin: now,
            finish: now + duration,
            previous: now,
            raw,
            school,
            basic,
            template,
            proc,
            source_generation: generation,
            target: target.map(|position| self.actors[position].id),
            target_generation: target.map(|position| self.actors[position].generation),
            pos: start,
            speed,
            attacker_ap: self.combat_stat(i, Stat::Attack, now)?,
            power,
            attack_key: AttackKey::Attack(id, generation, template, attack_id),
        };
        self.queue_actor(id, now + duration.min(20), ActorEvent::Flight(Box::new(flight.clone())));
        let mut packets = vec![packet];
        // `guild_combat.extra_shots` needs a guild buff, which this engine does not have.
        packets.extend(map_objects::enhance_shot(self, i, &flight, now)?);
        Ok(packets)
    }

    /// `actor._flight(flight, now)` for a bullet.
    fn flight(&mut self, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
        let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
        let mut packets = Vec::new();
        let homing = flight.target.and_then(|id| self.find(id));
        let (start, end);
        if let Some(target) = homing {
            if !self.actors[target].alive() || Some(self.actors[target].generation) != flight.target_generation {
                return Ok(vec![expired_bullet(flight.id)?]);
            }
            start = flight.pos;
            let dest = self.position_at(target, now);
            let distance = dist(start, dest);
            let reach =
                flight.speed as f64 * (now - previous) as f64 / 1000.0 / if distance > 1.0 { distance } else { 1.0 };
            end = point_at(start, dest, if reach < 1.0 { reach } else { 1.0 });
            if dest != flight.end {
                let mut writer = Writer::new();
                writer.u32(flight.id).position(start)?.position(dest)?;
                packets.push(Out::new(1562, writer.finish()));
                flight.end = dest;
            }
            flight.pos = end;
        } else {
            let span = (finish - begin) as f64;
            start = point_at(flight.start, flight.end, (previous - begin) as f64 / span);
            let fraction = (now - begin) as f64 / span;
            end = point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 });
        }
        let camp = self.actors[i].camp;
        let candidates: Vec<usize> = match homing {
            Some(target) => vec![target],
            None => (0..self.actors.len())
                .filter(|position| self.actors[*position].camp != camp)
                .collect(),
        };
        // `min(contacts, key=lambda item: item[:2])`: the first contact, then the lowest ID.
        let mut first: Option<(f64, Id, usize)> = None;
        for position in candidates {
            let actor = &self.actors[position];
            if !actor.alive() {
                continue;
            }
            let hit = match actor.map_object() {
                Some(object) => map_object_contact(start, end, &object.map_rect, TANK_CONTACT_RADIUS),
                None => circle_contact(
                    start,
                    end,
                    self.position_at(position, previous),
                    self.position_at(position, now),
                    TANK_CONTACT_RADIUS,
                ),
            };
            let Some(hit) = hit else { continue };
            if first.is_none_or(|(least, id, _)| hit < least || (hit == least && actor.id < id)) {
                first = Some((hit, actor.id, position));
            }
        }
        let wall = self.map.wall_contact(start, end, 0.0, &[], false);
        let contact = first.filter(|(hit, ..)| wall.is_none_or(|wall| *hit < wall));
        if let Some((_, _, target)) = contact {
            let (hits, _) = self.damage(
                i,
                &flight.raw.clone(),
                now,
                target,
                flight.school,
                flight.basic,
                Some(flight.source_generation),
            )?;
            packets.extend(hits);
            packets.extend(gundam::on_bullet_hit(self, i, &flight, target, now)?);
        }
        let stopped = contact.is_some() || wall.is_some() || now >= finish;
        if stopped {
            packets.push(if contact.is_some() || wall.is_some() {
                scene(Scene {
                    blown_bullets: vec![id_bytes(flight.id)],
                    ..Default::default()
                })?
            } else {
                expired_bullet(flight.id)?
            });
        } else {
            flight.previous = now;
            let id = self.actors[i].id;
            self.queue_actor(id, (now + 20).min(finish), ActorEvent::Flight(flight));
        }
        Ok(packets)
    }

    /// `actor._event(now, kind, data)`.
    pub(crate) fn actor_event(&mut self, i: usize, now: Ms, event: ActorEvent) -> R<Vec<Out>> {
        match event {
            ActorEvent::Missile {
                generation,
                target,
                target_generation,
                power,
            } => gundam::missile(self, i, now, generation, target, target_generation, &power),
            ActorEvent::Laser {
                token,
                generation,
                start,
                dest,
                power,
            } => gundam::laser(self, i, now, token, generation, start, dest, &power),
            ActorEvent::MapRepair { token, count } => map_objects::repair_event(self, i, now, token, count),
            ActorEvent::MapAmmoShot(flight) => map_objects::launch_extra(self, i, flight, now),
            ActorEvent::Flight(flight) => self.flight(i, flight, now),
            ActorEvent::Respawn(generation) => self.respawn(i, now, generation),
            ActorEvent::Unbuff { key, ident } => {
                if !self
                    .active_buffs
                    .get(&key)
                    .is_some_and(|(current, end)| *current == ident && *end <= now)
                {
                    return Ok(Vec::new());
                }
                let target = self.must_find(key.0)?;
                let shield_id = key.1.to_string();
                let shield = self.actors[target].shields.iter().any(|shield| shield.id == shield_id);
                let mut packets = self.remove_buff(target, key.1, now, true)?;
                if shield {
                    packets.push(self.shield_packet(target, now)?);
                }
                Ok(packets)
            }
        }
    }

    /// `actor.update(now)`.
    pub(crate) fn update(&mut self, i: usize, now: Ms) -> R<Vec<Out>> {
        if self.actors[i].map_object().is_some() {
            return Ok(Vec::new());
        }
        if let Some(state) = self.actors[i].gundam_mut() {
            if now >= state.combo_until {
                state.combo_target = None;
                state.combo_count = 0;
            }
        }
        let mut packets = self.sync_speed(i, now)?;
        // `crystal_combat.regenerate`.
        let amount = self.crystal_bonus(i, &[26], 1)?;
        if !amount.is_zero() {
            if !self.actors[i].alive() {
                self.actors[i].crystal_heal_at = now + 5000;
            } else {
                while self.actors[i].crystal_heal_at <= now {
                    let at = self.actors[i].crystal_heal_at;
                    packets.extend(self.restore_hp(i, &amount, at)?);
                    self.actors[i].crystal_heal_at += 5000;
                }
            }
        }
        Ok(packets)
    }

    /// `actor.handle(message, payload)` after the checks of `handle_for`.
    pub(crate) fn handle(&mut self, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        let id = self.actors[i].id;
        let u16_at = |at: usize| f64::from(u16::from_le_bytes([payload[at], payload[at + 1]]));
        let i16_at = |at: usize| f64::from(i16::from_le_bytes([payload[at], payload[at + 1]]));
        let u32_at = |at: usize| u32::from_le_bytes([payload[at], payload[at + 1], payload[at + 2], payload[at + 3]]);
        let (scene_id, target, slot, start, aim);
        if message == 501 && payload.len() >= 9 {
            let (x, y, direction) = (u16_at(0), u16_at(2), payload[4]);
            if u32_at(5) != self.scene_id || direction > 8 || !self.map.inside((x, y)) || self.blocked(i, true, now)? {
                return Ok(packets);
            }
            let (dx, dy) = DIRECTIONS[usize::from(direction)];
            let dest = (x + 24.0 * dx, y + 24.0 * dy);
            let speed = self.speed(i, now)?;
            if speed > 0 {
                let start = (x, y);
                if !self.map.can_walk_to(start) {
                    // The message can name a position that is not valid now. Keep the
                    // position of the server, and the client tries again from there.
                    let mut current = self.position_at(i, now);
                    if !self.map.can_walk_to(current) {
                        let occupied: Vec<Point> = (0..self.actors.len())
                            .filter(|other| {
                                *other != i && self.actors[*other].alive() && !self.actors[*other].info.map_object
                            })
                            .map(|other| self.position_at(other, now))
                            .collect();
                        current = self
                            .map
                            .recover_walk_position(current, &[], &occupied)
                            .unwrap_or(current);
                    }
                    self.actors[i].position = current;
                    self.actors[i].motion = None;
                    packets.push(protocol::stop_move(self.scene_id, id, current)?.into());
                    return Ok(packets);
                }
                let mut end = self.map.walk_end(start, dest, &[]);
                if end == dest {
                    let duration = round_float(dist(start, end) * 1000.0 / speed as f64).max(1);
                    let actor = &mut self.actors[i];
                    actor.position = end;
                    actor.motion = Some(Motion {
                        start,
                        dest: end,
                        begin: now,
                        end: now + duration,
                    });
                    actor.motion_kind = 0;
                    let packet: Out = if direction == 8 {
                        protocol::stop_move(self.scene_id, id, end)?.into()
                    } else {
                        let mut writer = Writer::new();
                        writer
                            .u32(id)
                            .position(start)?
                            .i16(pack_i16(speed)?)
                            .u8(direction)
                            .u8(0);
                        scene(Scene {
                            moves: vec![writer.finish()],
                            ..Default::default()
                        })?
                    };
                    packets.push(packet.others(id));
                } else {
                    if !self.map.can_walk_to(end) {
                        end = self.clip_motion(start, end);
                    }
                    self.actors[i].position = end;
                    self.actors[i].motion = None;
                    packets.push(scene(Scene {
                        moves: vec![protocol::move_event(end, 0, 5, id)?],
                        ..Default::default()
                    })?);
                }
            }
            return Ok(packets);
        } else if message == 503 && payload.len() >= 13 {
            scene_id = u32_at(0);
            target = u32_at(4);
            slot = payload[8];
            aim = (i16_at(9), i16_at(11));
            start = self.position_at(i, now);
        } else if message == 510 && payload.len() >= 12 {
            scene_id = u32_at(0);
            let origin = (i16_at(4), i16_at(6));
            aim = (i16_at(8), i16_at(10));
            if !self.map.inside(origin) {
                return Ok(packets);
            }
            start = self.map.clamp_tank_position(origin);
            target = 0;
            slot = 0;
            if scene_id == self.scene_id && !self.blocked(i, false, now)? {
                let actor = &self.actors[i];
                let crossing = actor
                    .motion
                    .is_some_and(|motion| actor.motion_kind != 0 && motion.end > now);
                if crossing && !self.map.in_playable_region(start) {
                    return Ok(packets);
                }
                if !crossing && !self.map.can_walk_to(start) {
                    let current = self.position_at(i, now);
                    if self.map.can_walk_to(current) {
                        // A late attack can name a position before a stop. Do not move
                        // the tank back into a wall, and do not use the attack.
                        self.actors[i].position = current;
                        self.actors[i].motion = None;
                        packets.push(protocol::stop_move(self.scene_id, id, current)?.into());
                        return Ok(packets);
                    }
                }
            }
        } else {
            return Ok(packets);
        }
        let known = slot == 4 || self.actors[i].cooldown(slot).is_some();
        if scene_id == self.scene_id && known && (slot == 4 || !self.skill_sealed(i, now)?) {
            let generation = self.actors[i].generation;
            let command = self.new_id(2);
            self.damage_context = Some(AttackKey::Attack(id, generation, 0, command));
            // Slot 4 is the guild skill. A player of this engine has no guild build.
            let cast = if slot == 4 {
                Ok(Vec::new())
            } else {
                gundam::cast(self, i, slot, start, aim, target, now)
            };
            self.damage_context = None;
            let cast = cast?;
            if !cast.is_empty() {
                self.actors[i].pk_safe_until = 0;
                if self.has_buff(id, 30105, now) {
                    packets.extend(self.remove_buff(i, 30105, now, false)?);
                }
            }
            packets.extend(cast);
        }
        Ok(packets)
    }
}

/// `struct.pack('<h', value)`, which fails when the value does not fit.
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
