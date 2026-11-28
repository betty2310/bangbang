//! Damage, projectiles, timed events and input of all tanks (`TankActions.damage`,
//! `shoot`, `_launch`, `_flight`, `_event` and `handle` in `server/battle_runtime.py`,
//! with `crystal_combat.critical` and `vamp`, and the projectile checks of
//! `BattleArena.tick`).

#![allow(dead_code)] // The core API is for the kits; not each kit uses each function.

use crate::combat_math::{self, DamageInput, HitResult, School};
use crate::decimal::Decimal;
use crate::geometry::{circle_contact, dist, map_object_contact, point_at, rect_contact, Point, TANK_CONTACT_RADIUS};
use crate::protocol::{self, Scene, Writer};

use super::actor::{expired_bullet, fire_packet, id_bytes, pack_i16, scene, Stat, DIRECTIONS};
use super::tanks::{Action, DamageOpts, Flag, ShootOpts};
use super::{
    dec, map_objects, round_float, round_point, ActorEvent, Arena, AttackKey, Flight, FlightKind,
    HitSet, Id, LastAttack, Motion, Ms, Out, CTX, R,
};

/// `D(text)` of a buff that adds a part of the damage to the list of reductions.
fn part(text: &str) -> Decimal {
    dec(text)
}

impl Arena {
    /// `combat_geometry.actor_contact(start, end, actor, previous, now, radius)`.
    pub(crate) fn actor_contact(&self, start: Point, end: Point, j: usize, previous: Ms, now: Ms, radius: f64) -> Option<f64> {
        match self.actors[j].map_object() {
            Some(object) => map_object_contact(start, end, &object.map_rect, radius),
            None => circle_contact(start, end, self.position_at(j, previous), self.position_at(j, now), radius),
        }
    }

    /// `crystal_combat.critical(actor, key, basic=, school=, handled=, reflected=, resolved=)`.
    #[allow(clippy::too_many_arguments)]
    fn critical(
        &mut self,
        i: usize,
        key: &AttackKey,
        basic: bool,
        school: School,
        handled: bool,
        reflected: bool,
        resolved: bool,
    ) -> R<bool> {
        let rate = self.crystal_bonus(i, &[27], 2)?;
        let zero = Decimal::zero();
        if !basic || school == School::True || handled || reflected || resolved || rate <= zero {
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

    /// `crystal_combat.vamp(actor, target, basic=, reflected=, resolved=, allowed=)`.
    fn vamp(&self, i: usize, target: usize, basic: bool, reflected: bool, resolved: bool, allowed: bool) -> R<Decimal> {
        if !allowed || reflected || resolved || self.actors[target].camp == self.actors[i].camp {
            return Ok(Decimal::zero());
        }
        self.crystal_bonus(i, &[if basic { 28 } else { 29 }], 2)
    }

    /// The `reductions` list of `TankActions.damage`, in the order of the Python code.
    fn reductions(&self, i: usize, target: usize, school: School, basic: bool, now: Ms) -> R<Vec<Decimal>> {
        let mut list = Vec::new();
        let t = |template: i64| self.has(target, template, now);
        let s = |template: i64| self.has(i, template, now);
        let (id, target_id) = (self.actors[i].id, self.actors[target].id);
        let from_target = |template: i64| s(template) && self.buff_from(i, template, target_id);
        let one = Decimal::one();
        let target_actor = &self.actors[target];
        let missing = || -> R<Decimal> { Ok(one.sub(&target_actor.hp.div(&target_actor.max_hp, &CTX)?, &CTX)?) };
        if !basic && t(331224) {
            list.push(part(".5"));
        }
        if !basic && t(510720) {
            list.push(part(".5"));
        }
        // `bomb_cart` and `escorted`: the escort mode, which this engine does not have.
        if !basic {
            if let Some(multiplier) = &target_actor.ext.skill_damage_multiplier {
                list.push(one.sub(&multiplier.parse::<Decimal>()?, &CTX)?);
            }
        }
        if t(330305) {
            list.push(part(".99"));
        }
        if s(381204) {
            list.push(part(".25"));
        }
        if t(381307) {
            list.push(part(".25"));
        }
        if !basic && t(384101) {
            list.push(part(".6").mul(&missing()?, &CTX)?);
        }
        if t(384205) {
            list.push(part(".25"));
        }
        if basic && t(314101) {
            list.push(part(".6").mul(&missing()?, &CTX)?);
        }
        if t(383323) {
            list.push(part(".1").mul(&Decimal::from(self.stacks(target, 383323)), &CTX)?);
        }
        if from_target(383404) {
            list.push(part(".25"));
        }
        if basic && t(358915) {
            list.push(part(".15"));
        }
        if s(358923) {
            list.push(part(".3"));
        }
        if school == School::Energy && t(363309) {
            list.push(part(".5"));
        }
        if t(304302) {
            list.push(part(".5"));
        }
        if !basic && t(304312) {
            list.push(part(".25"));
        }
        if t(307303) {
            list.push(part(".25"));
        }
        if basic && t(323122) {
            list.push(part(".25"));
        }
        if t(321302) {
            list.push(part(".5"));
        }
        if t(322214) {
            list.push(part(".25"));
        }
        if t(322305) {
            list.push(part(".5"));
        }
        if !basic && t(325202) {
            list.push(part(".5"));
        }
        if t(325605) {
            list.push(part(".5"));
        }
        if t(334252) {
            list.push(part(".5"));
        }
        if t(310203) {
            list.push(part(".5"));
        }
        if t(341313) {
            list.push(part(".3"));
        }
        if !basic && t(342403) {
            list.push(part(".5"));
        }
        if !basic && t(352504) {
            list.push(part(".5"));
        }
        if [374126, 374207, 374315, 374412].into_iter().any(t) {
            list.push(part(".75"));
        }
        if t(377122) || t(377325) {
            list.push(part(".5"));
        }
        if t(339204) {
            list.push(part(".25"));
        }
        if !basic && t(339113) {
            list.push(part(".15").mul(&Decimal::from(self.stacks(target, 339113)), &CTX)?);
        }
        if t(335315) {
            list.push(part(".25"));
        }
        if t(8190103) {
            // `D('.5') * getattr(target, 'mp', 0) / 200`.
            let value = part(".5").mul(&Decimal::from(target_actor.ext.mp), &CTX)?;
            list.push(value.div(&Decimal::from(200), &CTX)?);
        }
        if t(8190421) {
            list.push(part(".5"));
        } else if t(8190422) {
            list.push(part(".25"));
        }
        if !basic && t(356112) {
            list.push(part(".5"));
        }
        if t(318202) {
            list.push(part(".5"));
        }
        if t(336401) || t(336503) {
            list.push(part(".25"));
        }
        if t(344110) {
            list.push(part(".5"));
        }
        if t(344113) {
            list.push(part(".15").mul(&Decimal::from(self.stacks(target, 344113)), &CTX)?);
        }
        if s(344207) {
            list.push(part(".5"));
        }
        if t(367406) {
            list.push(part(".5"));
        }
        if t(368302) {
            list.push(part(".25"));
        }
        if from_target(367102) {
            list.push(part(".3"));
        }
        for (template, amount) in (316321..316325).zip([".1", ".2", ".4", ".6"]) {
            if t(template) {
                list.push(part(amount));
            }
        }
        if from_target(355406) {
            list.push(part(".25"));
        }
        if from_target(351113) {
            list.push(part(".25"));
        }
        for template in 328231..328236 {
            if t(template) {
                list.push(part(".15").mul(&Decimal::from((template - 328230).min(4)), &CTX)?);
            }
        }
        if from_target(360203) {
            list.push(part(".3"));
        }
        if from_target(334313) {
            list.push(part(".5"));
        }
        if !basic && t(338105) {
            list.push(part(".5"));
        }
        if t(338306) {
            list.push(part(".25"));
        }
        if from_target(321213) {
            list.push(part(".5"));
        }
        if (343111..343121).any(from_target) {
            list.push(part(".2"));
        }
        if from_target(343304) {
            list.push(part(".25"));
        }
        if t(364303) {
            list.push(part(".25"));
        }
        if t(365403) {
            list.push(part(".3"));
        }
        if t(311312) {
            list.push(part(".25"));
        }
        if t(347104) || t(347303) {
            list.push(part(".5"));
        }
        if from_target(340104) {
            list.push(part(".25"));
        }
        if !basic && s(378302) {
            list.push(part(".5"));
        }
        if from_target(388411) {
            list.push(part(".25"));
        }
        if school == School::Physical && s(388112) {
            let stacks = self.actors[i].buff_stacks.get(&388112).copied().ok_or_else(|| {
                super::ArenaError::Failure(format!("actor {id} has buff 388112 without stacks"))
            })?;
            list.push(part(".05").mul(&Decimal::from(stacks), &CTX)?);
        }
        if basic && t(380401) {
            list.push(part(".5"));
        }
        if target_actor.info.tank_id == 10_000_105 && t(380147) {
            let burning = (target_actor.rules.burning_count)(self, target, now)?;
            let value = part(".1").mul(&Decimal::from(burning), &CTX)?;
            list.push(Decimal::py_min(&one, &value).clone());
        }
        if t(387302) {
            list.push(part(".25"));
        }
        if t(387314) {
            list.push(part(".05").mul(&Decimal::from(self.stacks(target, 387314)), &CTX)?);
        }
        if !basic && t(389305) {
            list.push(part(".25"));
        }
        Ok(list)
    }

    /// `incoming_bonus` of `TankActions.damage`.
    fn incoming_bonus(&self, target: usize, basic: bool, now: Ms) -> R<Decimal> {
        let t = |template: i64| self.has(target, template, now);
        let terms = [
            (t(303305), ".3"),
            (t(510841), ".15"),
            ((t(381131) && t(381132)) || (t(381412) && t(381415)), ".1"),
            (t(321113), ".25"),
            (basic && t(379412), ".25"),
            (t(358505), ".15"),
            (basic && t(384337), ".5"),
        ];
        let mut total = Decimal::zero();
        for (index, (active, amount)) in terms.into_iter().enumerate() {
            let value = if active { dec(amount) } else { Decimal::zero() };
            // `(D(a) if x else D(0)) + (...)`: the first term is the start value.
            total = if index == 0 { value } else { total.add(&value, &CTX)? };
        }
        Ok(total)
    }

    /// `TankActions.damage(raw, now, ...)` of the attacker `i`.
    pub(crate) fn base_damage(&mut self, i: usize, raw: Decimal, now: Ms, opts: DamageOpts) -> R<(Vec<Out>, bool)> {
        let none = || Ok((Vec::new(), false));
        if self.pk.finished {
            return none();
        }
        let target = match opts.target {
            Some(target) => target,
            None => match self.enemy(i)? {
                Some(target) => target,
                None => return none(),
            },
        };
        let school = opts.school;
        let basic = opts.basic;
        if !opts.allow_friendly && self.actors[target].info.map_object && self.actors[target].camp == self.actors[i].camp {
            return none();
        }
        if !self.actors[target].alive() || self.in_stasis(target) {
            return none();
        }
        let (armor, penetration) = if school == School::Physical {
            (Stat::Armor, Stat::Penetration)
        } else {
            (Stat::EnergyArmor, Stat::EnergyPenetration)
        };
        let mut reductions = self.reductions(i, target, school, basic, now)?;
        if self.has(target, 306341, now) || opts.ignore_reductions {
            reductions.clear();
        }
        // `sum(D('.2') or D('.4') for each armor break)`, which starts with the int 0.
        let breaks: [i64; 2] = if school == School::Physical { [306101, 306311] } else { [306102, 306321] };
        let mut armor_reduction = Decimal::zero();
        for template in breaks {
            if self.has(target, template, now) {
                let value = if template == 306101 || template == 306102 { dec(".2") } else { dec(".4") };
                armor_reduction = armor_reduction.add(&value, &CTX)?;
            }
        }
        let id = self.actors[i].id;
        let key = match &self.damage_context {
            Some(key) if !opts.reflected && key.owner() == id => key.clone(),
            _ => AttackKey::Fresh(id, self.new_id(2)),
        };
        let resolved = opts.resolved_damage.is_some();
        let crit = self.critical(i, &key, basic, school, opts.critical_handled, opts.reflected, resolved)?;
        let zero = Decimal::zero();
        let one = Decimal::one();
        let mut input = DamageInput::new(raw, school);
        input.armor = if opts.ignore_armor { zero.clone() } else { self.combat_stat(target, armor, now)? };
        input.critical = crit;
        input.can_critical = basic && school != School::True;
        input.reduction_pct = armor_reduction;
        input.penetration_flat = self.combat_stat(i, penetration, now)?;
        let physical = school == School::Physical;
        let less = if physical && self.has(i, 358913, now) { dec(".15") } else { zero.clone() };
        let more = if physical && self.has(i, 377121, now) { dec(".5") } else { zero.clone() };
        let penetration_pct = self.attr_bonus(i, &[34], now)?.sub(&less, &CTX)?.add(&more, &CTX)?;
        input.penetration_pct = Decimal::py_max(&zero, &penetration_pct).clone();
        input.inverse_armor = opts.inverse_armor;
        let bonus = (self.actors[i].rules.damage_bonus)(self, i, target)?;
        input.source_condition_multiplier = if self.actors[i].info.tank_id == 10_000_105 {
            let burning = (self.actors[i].rules.burning_count)(self, i, now)?;
            let factor = one.add(&dec(".1").mul(&Decimal::from(burning), &CTX)?, &CTX)?;
            bonus.mul(&factor, &CTX)?
        } else {
            bonus.mul(&one, &CTX)?
        };
        input.incoming_bonus = self.incoming_bonus(target, basic, now)?;
        input.reductions = reductions;
        input.immune = self.damage_immune(target, school, now, opts.periodic)?;
        let amount = combat_math::damage_amount(&input)?;
        // The physical minimum counts one time; only the part after the HP swap is damage.
        let amount = amount.sub(&opts.hp_swap_loss, &CTX)?;
        let mut amount = Decimal::py_max(&zero, &amount).clone();
        if let Some(resolved) = &opts.resolved_damage {
            amount = if self.damage_immune(target, school, now, opts.periodic)? {
                zero.clone()
            } else {
                resolved.clone()
            };
        }
        if !resolved && !basic && self.has(target, 416313, now) {
            return Ok((self.restore_hp(target, &amount, now)?, false));
        }
        if !resolved {
            amount = (self.actors[target].rules.limit_hit)(self, target, &key, amount, now)?;
        }
        let ordinary = self.actors[target]
            .map_object()
            .is_some_and(|object| object.ordinary_obstacle);
        if amount > zero && ordinary {
            amount = self.actors[target].max_hp.div(&Decimal::from(4), &CTX)?;
        }
        if amount > zero {
            (self.actors[i].rules.on_combat)(self, i, now)?;
        }
        if !resolved {
            let block = self.actors[target].rules.block_hit;
            let (blocked, ward) = block(self, target, &key, &amount, now, basic, opts.periodic, Some(i))?;
            if blocked {
                return Ok((ward, false));
            }
        }
        let target_id = self.actors[target].id;
        if amount > zero
            && basic
            && self.has(target, 30101, now)
            && self.actors[target].map_shield_hits > 0
            && !self.has(i, 30102, now)
        {
            self.actors[target].map_shield_hits -= 1;
            let packets = if self.actors[target].map_shield_hits == 0 {
                self.remove_buff(target, 30101, now)?
            } else {
                Vec::new()
            };
            return Ok((packets, false));
        }
        let mut transfer = Vec::new();
        if !resolved {
            if let Some((redirected, packets)) = (self.actors[target].rules.redirect_damage)(self, target, amount.clone(), school, now)? {
                amount = redirected;
                transfer = packets;
            }
        }
        let old_shields = self.actors[target].shields.clone();
        let victim = &self.actors[target];
        let floor_value = victim.ext.death_floor.clone().unwrap_or_else(Decimal::zero);
        let lowest = if self.has(target, 359301, now) { one.clone() } else { zero.clone() };
        let floor = Decimal::py_min(&victim.hp, Decimal::py_max(&floor_value, &lowest)).clone();
        let mut hit = combat_math::apply_damage(&amount, &victim.hp, &victim.shields, school, now, &floor)?;
        let defer = self.actors[target].rules.defer_hit;
        if let Some(deferred) = defer(self, target, &hit, now, i, school, opts.source_generation, resolved, opts.credit_override)? {
            hit = deferred;
        }
        if let Some(protected) = (self.actors[target].rules.prevent_lethal_hit)(self, target, &hit, now)? {
            transfer.extend(protected);
            return Ok((transfer, false));
        }
        self.actors[target].shields = hit.shields.clone();
        // Athena gives back only what her own shield absorbed.
        let mut shield_packets = Vec::new();
        if self.actors[target].ext.athena_shield.is_some() && self.has(target, 359201, now) {
            shield_packets = self.athena_refund(target, &old_shields, &hit, now)?;
        }
        let generation = opts.source_generation.unwrap_or(self.actors[i].generation);
        let mut credit = opts.credit_override.unwrap_or((id, generation));
        if let Some(hold) = &self.actors[target].ext.caocao_hostage {
            if hold.end > now {
                credit = (hold.owner, hold.generation);
            }
        }
        let lost = hit.hp_loss > zero;
        self.actors[target].damage_credit = lost.then_some(credit);
        let display = (crit || opts.critical_display) && school != School::True && !opts.reflected && !resolved;
        let committed = self.commit_hp(target, &hit.hp_after, now, display);
        self.actors[target].damage_credit = None;
        let mut packets = transfer;
        packets.extend(committed?);
        if lost && self.has(target, 358902, now) {
            packets.extend(self.remove_buff(target, 358902, now)?);
        }
        if hit.potential_damage > zero && self.has(target, 389202, now) {
            let started = self.actors[target].buff_started.get(&389202).copied().unwrap_or(now);
            if now - started >= 1000 {
                packets.extend(self.remove_buff(target, 389202, now)?);
                packets.extend(self.remove_buff(target, 389203, now)?);
            }
        }
        packets.extend(shield_packets);
        if old_shields != self.actors[target].shields {
            packets.push(self.shield_packet(target, now)?);
        }
        for ident in &hit.broken_shield_ids {
            let template: i64 = ident
                .parse()
                .map_err(|_| super::ArenaError::Failure(format!("shield {ident} is not a buff")))?;
            packets.extend(self.remove_buff(target, template, now)?);
            packets.extend((self.actors[target].rules.on_shield_break)(self, target, template, now)?);
        }
        let vamp = self.vamp(i, target, basic, opts.reflected, resolved, opts.crystal_vamp)?;
        let lifesteal = opts.lifesteal.add(&vamp, &CTX)?;
        if !lifesteal.is_zero() {
            let heal = hit.hp_loss.mul(&lifesteal, &CTX)?;
            packets.extend(self.restore_hp(i, &heal, now)?);
        }
        if resolved {
            return Ok((packets, lost));
        }
        let attacker_ap = match &opts.attacker_ap {
            Some(value) => value.clone(),
            None => self.combat_stat(i, Stat::Attack, now)?,
        };
        let reply = self.actors[target].rules.on_damage;
        packets.extend(reply(self, target, i, &hit, now, school, opts.reflected, &attacker_ap)?);
        if basic && lost && !(opts.reflected && self.actors[target].info.tank_id == 10_000_040) {
            packets.extend((self.actors[target].rules.on_basic_damage)(self, target, i, &hit, now)?);
        }
        if !basic && hit.potential_damage > zero {
            packets.extend((self.actors[target].rules.on_skill_damage)(self, target, i, &hit, now)?);
        }
        for j in 0..self.actors.len() {
            if self.actors[j].info.tank_id == 10_000_073 {
                packets.extend((self.actors[j].rules.emergency)(self, j, now)?);
            }
        }
        let _ = target_id;
        Ok((packets, lost))
    }

    /// The Athena part of `damage`: the caster gets resource for the absorbed shield.
    fn athena_refund(&mut self, target: usize, old: &[combat_math::Shield], hit: &HitResult, now: Ms) -> R<Vec<Out>> {
        let mut before = Decimal::zero();
        for shield in old.iter().filter(|shield| shield.id == "359201" && shield.expires_ms > now) {
            before = before.add(&shield.remaining, &CTX)?;
        }
        let mut after = Decimal::zero();
        for shield in hit.shields.iter().filter(|shield| shield.id == "359201") {
            after = after.add(&shield.remaining, &CTX)?;
        }
        let used = before.sub(&after, &CTX)?;
        let Some(grant) = self.actors[target].ext.athena_shield.clone() else {
            return Ok(Vec::new());
        };
        let Some(caster) = self.find(grant.owner) else {
            return Ok(Vec::new());
        };
        if used <= Decimal::zero() || !self.actors[caster].alive() || self.actors[caster].generation != grant.generation {
            return Ok(Vec::new());
        }
        let absorbed = grant.absorbed.add(&used, &CTX)?;
        // `absorbed // step` of two positive decimals: the exact whole quotient.
        let mut count = absorbed.div(&grant.step, &CTX)?.to_integral_value(crate::decimal::Rounding::Down);
        while count.mul(&grant.step, &CTX)? > absorbed {
            count = count.sub(&Decimal::one(), &CTX)?;
        }
        while count.add(&Decimal::one(), &CTX)?.mul(&grant.step, &CTX)? <= absorbed {
            count = count.add(&Decimal::one(), &CTX)?;
        }
        let rest = absorbed.sub(&count.mul(&grant.step, &CTX)?, &CTX)?;
        if let Some(record) = &mut self.actors[target].ext.athena_shield {
            record.absorbed = rest;
        }
        let count = count.to_i64()?;
        if count == 0 {
            return Ok(Vec::new());
        }
        (self.actors[caster].rules.resource)(self, caster, 15 * count)
    }

    /// `actor.damage(raw, now, ...)` through the kit of the attacker.
    pub(crate) fn damage_with(&mut self, i: usize, raw: Decimal, now: Ms, opts: DamageOpts) -> R<(Vec<Out>, bool)> {
        (self.actors[i].rules.damage)(self, i, raw, now, opts)
    }

    /// `actor.damage(raw, now, target=, school=, basic=, source_generation=)`.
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
        let mut opts = DamageOpts::new(target, school).basic(basic);
        opts.source_generation = source_generation;
        self.damage_with(i, raw.clone(), now, opts)
    }

    /// `actor.shoot(template, start, dest, now, raw, ...)`.
    pub(crate) fn shoot_with(
        &mut self,
        i: usize,
        template: i64,
        start: Point,
        dest: Point,
        now: Ms,
        raw: Decimal,
        opts: ShootOpts,
    ) -> R<Vec<Out>> {
        let row = self.skill_row(template)?;
        let mut duration = row.int("iLifeTime")?;
        let fly_range = row.int("iFlyRange")?;
        let one = Decimal::one();
        let factor = one
            .add(&self.attr_bonus(i, &[if opts.basic { 23 } else { 37 }], now)?, &CTX)?
            .to_f64();
        let launch_speed_factor = if factor > 0.01 { factor } else { 0.01 };
        let speed_multiplier = opts.speed_multiplier * launch_speed_factor;
        let mut speed = round_float((fly_range * 1000) as f64 / duration as f64 * speed_multiplier).max(1);
        let mut dest = dest;
        if opts.fixed_destination {
            speed = round_float(dist(start, dest) * 1000.0 / duration as f64 * launch_speed_factor).max(1);
            duration = round_float(duration as f64 / launch_speed_factor).max(1);
        } else if opts.target.is_some() {
            duration = round_float(duration as f64 / launch_speed_factor).max(1);
        } else {
            let distance = Decimal::from(fly_range).mul(&opts.range_multiplier, &CTX)?.to_f64();
            let aim_length = dist(start, dest);
            if aim_length == 0.0 {
                // No direction to aim: the cast does not shoot.
                return Ok(Vec::new());
            }
            dest = point_at(start, dest, distance / aim_length);
            duration = round_float(distance * 1000.0 / speed as f64).max(1);
        }
        let dest = round_point(dest);
        let ident = self.new_id(2);
        let (id, generation) = (self.actors[i].id, self.actors[i].generation);
        let packet = fire_packet(ident, id, start, dest, speed, template)?;
        let attack_key = match opts.attack_key {
            Some(key) => key,
            None => {
                let attack_id = if !opts.proc && !opts.reflected {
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
                } else {
                    ident
                };
                AttackKey::Attack(id, generation, template, attack_id)
            }
        };
        let power = match opts.power {
            Some(power) => power,
            None => self.combat_stat(i, Stat::EnergyAttack, now)?,
        };
        let shared = opts.shared_hits.is_some();
        let flight = Flight {
            kind: FlightKind::Bullet,
            id: ident,
            start,
            end: dest,
            begin: now,
            finish: now + duration,
            previous: now,
            raw,
            school: opts.school,
            basic: opts.basic,
            template,
            proc: opts.proc,
            source_generation: generation,
            target: opts.target.map(|position| self.actors[position].id),
            target_generation: opts.target.map(|position| self.actors[position].generation),
            pos: start,
            speed,
            attacker_ap: Some(self.combat_stat(i, Stat::Attack, now)?),
            lifesteal: opts.lifesteal,
            reflected: opts.reflected,
            power,
            hits: match opts.shared_hits {
                Some(set) => HitSet::Shared(set),
                None => HitSet::Own(opts.hit_ids),
            },
            through_walls: opts.through_walls,
            critical_display: opts.critical_display,
            hp_fraction: None,
            attack_key: Some(attack_key),
            context: opts.context,
            extra: None,
        };
        let plain = opts.range_multiplier == one && !shared && !opts.fixed_destination;
        self.queue_actor(id, now + duration.min(20), ActorEvent::Flight(Box::new(flight.clone())));
        let mut packets = vec![packet];
        // `guild_combat.extra_shots` needs a guild buff, which this engine does not have.
        if plain {
            packets.extend(map_objects::enhance_shot(self, i, &flight, now)?);
        }
        Ok(packets)
    }

    /// `actor.shoot(template, start, dest, now, raw, school=, basic=, target=,
    /// speed_multiplier=, proc=, power=)`.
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
        let mut opts = ShootOpts::new(school);
        opts.basic = basic;
        opts.target = target;
        opts.speed_multiplier = speed_multiplier;
        opts.proc = proc;
        opts.power = Some(power);
        self.shoot_with(i, template, start, dest, now, raw, opts)
    }

    /// `actor._launch(kind, ident, start, dest, duration, raw, now)`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn launch(
        &mut self,
        i: usize,
        kind: FlightKind,
        ident: u32,
        start: Point,
        dest: Point,
        duration: Ms,
        raw: Decimal,
        now: Ms,
    ) {
        let generation = self.actors[i].generation;
        let flight = Flight {
            kind,
            id: ident,
            start,
            end: dest,
            begin: now,
            finish: now + duration,
            previous: now,
            raw,
            school: School::Physical,
            basic: false,
            template: 0,
            proc: false,
            source_generation: generation,
            target: None,
            target_generation: None,
            pos: start,
            speed: 0,
            attacker_ap: None,
            lifesteal: Decimal::zero(),
            reflected: false,
            power: Decimal::zero(),
            hits: HitSet::Own(Vec::new()),
            through_walls: false,
            critical_display: false,
            hp_fraction: None,
            attack_key: None,
            context: None,
            extra: None,
        };
        self.queue_flight(i, now + duration.min(20), flight, now);
    }

    /// `actor._queue(due, 'flight', flight)`: a bullet without `attacker_ap` gets it.
    pub(crate) fn queue_flight(&mut self, i: usize, due: Ms, mut flight: Flight, _now: Ms) {
        if flight.kind == FlightKind::Bullet && flight.attacker_ap.is_none() {
            // Errors here cannot change the result: the tables were read before.
            flight.attacker_ap = self.combat_stat(i, Stat::Attack, flight.begin).ok();
        }
        let id = self.actors[i].id;
        self.queue_actor(id, due, ActorEvent::Flight(Box::new(flight)));
    }

    /// `TankActions._flight(flight, now)`.
    pub(crate) fn base_flight(&mut self, i: usize, mut flight: Box<Flight>, now: Ms) -> R<Vec<Out>> {
        let dash = flight.kind == FlightKind::Dash;
        if dash && ((self.actors[i].rules.dash_id)(self, i) != Some(flight.id) || !self.actors[i].alive()) {
            return Ok(Vec::new());
        }
        let (previous, begin, finish) = (flight.previous, flight.begin, flight.finish);
        let mut packets = Vec::new();
        let homing = flight.target.and_then(|id| self.find(id));
        let (start, end);
        if dash {
            // A new water wall can shorten a dash: the damage follows the corrected motion.
            start = self.position_at(i, previous);
            end = self.position_at(i, now);
        } else if let Some(target) = homing {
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
                writer.u32(flight.id).position(round_point(start))?.position(round_point(dest))?;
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
            if !self.actors[position].alive() {
                continue;
            }
            let Some(hit) = self.actor_contact(start, end, position, previous, now, TANK_CONTACT_RADIUS) else {
                continue;
            };
            if !self.projectile_targetable(i, &flight, position, now)? {
                continue;
            }
            let actor_id = self.actors[position].id;
            if first.is_none_or(|(least, id, _)| hit < least || (hit == least && actor_id < id)) {
                first = Some((hit, actor_id, position));
            }
        }
        let bullet = flight.kind == FlightKind::Bullet;
        let wall = if bullet && !flight.through_walls {
            // A map gun shoots from its own rectangle.
            let own: Vec<_> = if self.actors[i].info.map_turret {
                self.actors[i].map_object().map(|object| object.map_rect).into_iter().collect()
            } else {
                Vec::new()
            };
            self.map.wall_contact(start, end, 0.0, &own, false)
        } else {
            None
        };
        let contact = first.filter(|(hit, ..)| wall.is_none_or(|wall| *hit < wall));
        if let Some((_, _, target)) = contact {
            if bullet && self.projectile_blocked(i, target, now)? {
                packets.push(expired_bullet(flight.id)?);
                return Ok(packets);
            }
        }
        if let Some((hit, _, target)) = contact {
            let raw = match &flight.hp_fraction {
                Some(fraction) => self.actors[target].max_hp.mul(fraction, &CTX)?,
                None => flight.raw.clone(),
            };
            let mut opts = DamageOpts::new(target, flight.school).basic(flight.basic);
            if flight.source_generation == self.actors[i].generation {
                opts.lifesteal = flight.lifesteal.clone();
            }
            opts.reflected = flight.reflected;
            opts.attacker_ap = flight.attacker_ap.clone();
            opts.source_generation = Some(flight.source_generation);
            let (hits, _) = self.damage_with(i, raw, now, opts)?;
            if dash {
                let pos = round_point(point_at(start, end, hit));
                let mut first = (self.actors[i].rules.on_dash_hit)(self, i, pos, target, now)?;
                first.extend(packets);
                first.extend(hits);
                packets = first;
            } else {
                packets.extend(hits);
                packets.extend((self.actors[i].rules.on_bullet_hit)(self, i, &flight, target, now)?);
            }
        }
        let motion_over = self.actors[i].motion.is_none_or(|motion| now >= motion.end);
        let stopped = contact.is_some() || wall.is_some() || now >= finish || (dash && motion_over);
        if stopped && bullet {
            packets.push(if contact.is_some() || wall.is_some() {
                scene(Scene {
                    blown_bullets: vec![id_bytes(flight.id)],
                    ..Default::default()
                })?
            } else {
                expired_bullet(flight.id)?
            });
        }
        if !stopped {
            flight.previous = now;
            let id = self.actors[i].id;
            self.queue_actor(id, (now + 20).min(finish), ActorEvent::Flight(flight));
        }
        Ok(packets)
    }

    /// `arena._aquaman_absorbs(owner, flight, now)`.
    pub(crate) fn aquaman_absorbs(&self, owner: usize, flight: &Flight, now: Ms) -> R<bool> {
        if flight.kind != FlightKind::Bullet {
            return Ok(false);
        }
        let camp = self.actors[owner].camp;
        let absorbers: Vec<usize> = (0..self.actors.len())
            .filter(|j| {
                let actor = &self.actors[*j];
                actor.info.tank_id == 10_000_110
                    && actor.alive()
                    && actor.camp != camp
                    && (actor.rules.flag)(self, *j, Flag::Dash)
            })
            .collect();
        if absorbers.is_empty() {
            return Ok(false);
        }
        let previous = flight.previous;
        let target = flight.target.and_then(|id| self.find(id));
        let (start, end) = self.flight_segment(flight, target, now);
        for j in absorbers {
            let Some(hit) = self.actor_contact(start, end, j, previous, now, 96.0) else {
                continue;
            };
            let wall = if flight.through_walls {
                None
            } else {
                self.map.wall_contact(start, end, 0.0, &[], false)
            };
            let water = rect_contact(start, end, &self.water_rects(now), 0.0);
            if [wall, water].into_iter().flatten().any(|other| other < hit) {
                continue;
            }
            let mut earlier = false;
            for k in 0..self.actors.len() {
                let other = &self.actors[k];
                if !other.alive() || other.camp == camp || !self.projectile_targetable(owner, flight, k, now)? {
                    continue;
                }
                if self.actors[owner].info.map_turret && target.is_some_and(|t| t != k) {
                    continue;
                }
                if self.actor_contact(start, end, k, previous, now, TANK_CONTACT_RADIUS).is_some_and(|h| h < hit) {
                    earlier = true;
                    break;
                }
            }
            if !earlier {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The part of the path of a projectile in this step (`_aquaman_absorbs` and
    /// `_water_blocked_flight`).
    fn flight_segment(&self, flight: &Flight, target: Option<usize>, now: Ms) -> (Point, Point) {
        let previous = flight.previous;
        match target {
            Some(target) => {
                let start = flight.pos;
                let dest = self.position_at(target, now);
                let distance = dist(start, dest);
                let reach = flight.speed as f64 * (now - previous) as f64 / 1000.0 / if distance > 1.0 { distance } else { 1.0 };
                (start, point_at(start, dest, if reach < 1.0 { reach } else { 1.0 }))
            }
            None => {
                let span = (flight.finish - flight.begin).max(1) as f64;
                let start = point_at(flight.start, flight.end, (previous - flight.begin) as f64 / span);
                let fraction = (now - flight.begin) as f64 / span;
                (start, point_at(flight.start, flight.end, if fraction < 1.0 { fraction } else { 1.0 }))
            }
        }
    }

    /// `arena._water_blocked_flight(flight, due)`: the time at which a water wall stops
    /// the projectile, or `None`.
    pub(crate) fn water_blocked_flight(&self, flight: &Flight, due: Ms) -> Option<Ms> {
        if flight.kind != FlightKind::Bullet || flight.template == 352501 {
            return None;
        }
        let rects = self.water_rects(due);
        if rects.is_empty() {
            return None;
        }
        let target = flight.target.and_then(|id| self.find(id));
        let (start, end) = self.flight_segment(flight, target, due);
        let padding = if flight.template == 386301 { 96.0 } else { 0.0 };
        let hit = rect_contact(start, end, &rects, padding)?;
        let (previous, finish) = (flight.previous, flight.finish);
        let at = previous + ((due - previous) as f64 * hit).floor() as Ms;
        Some(previous.max((finish - 1).min(at)))
    }

    /// `actor._event(now, kind, data)`.
    pub(crate) fn actor_event(&mut self, i: usize, now: Ms, event: ActorEvent) -> R<Vec<Out>> {
        match event {
            ActorEvent::Kit(state) => (self.actors[i].rules.event)(self, i, now, state),
            ActorEvent::MapRepair { token, count } => map_objects::repair_event(self, i, now, token, count),
            ActorEvent::MapAmmoShot(flight) => map_objects::launch_extra(self, i, flight, now),
            ActorEvent::ObjectExpire(ident) => self.remove_object(ident, false),
            ActorEvent::Flight(flight) => (self.actors[i].rules.flight)(self, i, flight, now),
            ActorEvent::Damage {
                generation,
                raw,
                buff_id,
                version,
                target,
                source_generation,
            } => {
                let target = match target {
                    Some(id) => self.find(id),
                    None => self.enemy(i)?,
                };
                // A last tick at the end of the buff counts, but not after a cleanse, a
                // new buff or a respawn of the target.
                let Some(target) = target else { return Ok(Vec::new()) };
                let valid = self.actors[target].generation == generation
                    && self.actors[target].buff_versions.get(&buff_id) == Some(&version);
                if !valid {
                    return Ok(Vec::new());
                }
                let mut opts = DamageOpts::new(target, School::Physical);
                opts.periodic = true;
                opts.source_generation = source_generation;
                Ok(self.damage_with(i, raw, now, opts)?.0)
            }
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
                let mut packets = self.remove_buff_expired(target, key.1, now, true)?;
                if shield {
                    packets.push(self.shield_packet(target, now)?);
                }
                Ok(packets)
            }
        }
    }

    /// `actor.handle(message, payload)` after the checks of `handle_for`.
    pub(crate) fn handle(&mut self, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
        (self.actors[i].rules.handle)(self, i, message, payload, now)
    }

    /// `TankActions.handle(message, payload)` of a shared room.
    pub(crate) fn base_handle(&mut self, i: usize, message: u16, payload: &[u8], now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        let id = self.actors[i].id;
        let u16_at = |at: usize| f64::from(u16::from_le_bytes([payload[at], payload[at + 1]]));
        let i16_at = |at: usize| f64::from(i16::from_le_bytes([payload[at], payload[at + 1]]));
        let u32_at = |at: usize| u32::from_le_bytes([payload[at], payload[at + 1], payload[at + 2], payload[at + 3]]);
        let (scene_id, target, slot, start, aim);
        if message == 501 && payload.len() >= 9 {
            let (x, y, direction) = (u16_at(0), u16_at(2), payload[4]);
            if u32_at(5) != self.scene_id
                || direction > 8
                || !self.map.inside((x, y))
                || self.blocked_action(i, Action::Move, now)?
            {
                return Ok(packets);
            }
            let (dx, dy) = DIRECTIONS[usize::from(direction)];
            let dest = (x + 24.0 * dx, y + 24.0 * dy);
            if self.speed(i, now)? > 0 {
                let start = (x, y);
                let water = self.water_rects(now);
                if !self.map.can_walk_to(start) || rect_contact(start, start, &water, 35.999).is_some() {
                    // The message can name a position that is not valid now. Keep the
                    // position of the server, and the client tries again from there.
                    let mut current = self.position_at(i, now);
                    if rect_contact(current, current, &water, 35.999).is_some() {
                        let occupied: Vec<Point> = (0..self.actors.len())
                            .filter(|other| *other != i && self.actors[*other].alive())
                            .map(|other| self.position_at(other, now))
                            .collect();
                        current = self.free_position(current, now, &[], &occupied).unwrap_or(current);
                    }
                    if !self.map.can_walk_to(current) {
                        let occupied: Vec<Point> = (0..self.actors.len())
                            .filter(|other| {
                                *other != i && self.actors[*other].alive() && !self.actors[*other].info.map_object
                            })
                            .map(|other| self.position_at(other, now))
                            .collect();
                        current = self
                            .map
                            .recover_walk_position(current, &water, &occupied)
                            .unwrap_or(current);
                    }
                    self.actors[i].position = current;
                    self.actors[i].motion = None;
                    packets.push(protocol::stop_move(self.scene_id, id, current)?.into());
                    return Ok(packets);
                }
                let mut end = self.map.walk_end(start, dest, &water);
                if end == dest {
                    let speed = self.speed(i, now)?;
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
                    if self.actors[i].human() {
                        let packet: Out = if direction == 8 {
                            protocol::stop_move(self.scene_id, id, end)?.into()
                        } else {
                            let speed = self.speed(i, now)?;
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
                    }
                } else {
                    // Walking uses the grid rule of the client, not the landing rule of a dash.
                    if !self.map.can_walk_to(end) {
                        end = self.clip_motion(start, end, now);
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
            if scene_id == self.scene_id && !self.blocked_action(i, Action::Attack, now)? {
                let water = self.water_rects(now);
                let actor = &self.actors[i];
                let crossing = actor
                    .motion
                    .is_some_and(|motion| actor.motion_kind != 0 && motion.end > now);
                if crossing && !self.map.in_playable_region(start) {
                    return Ok(packets);
                }
                if !crossing && (!self.map.can_walk_to(start) || rect_contact(start, start, &water, 35.999).is_some()) {
                    let current = self.position_at(i, now);
                    if self.map.can_walk_to(current) && rect_contact(current, current, &water, 35.999).is_none() {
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
        if scene_id == self.scene_id && known && (slot == 4 || !self.skill_sealed(i, slot, now)?) {
            let generation = self.actors[i].generation;
            let command = self.new_id(2);
            self.damage_context = Some(AttackKey::Attack(id, generation, 0, command));
            self.current_slot = Some(slot);
            let cast = self.command(i, slot, start, aim, target, now);
            self.damage_context = None;
            self.current_slot = None;
            packets.extend(cast?);
        }
        Ok(packets)
    }

    /// The cast part of `handle` inside its `try`: the cast and the buffs that it ends.
    fn command(&mut self, i: usize, slot: u8, start: Point, aim: Point, target: Id, now: Ms) -> R<Vec<Out>> {
        let mut packets = Vec::new();
        // Slot 4 is the guild skill. A player of this engine has no guild build.
        let cast = if slot == 4 {
            Vec::new()
        } else {
            (self.actors[i].rules.cast)(self, i, slot, start, aim, target, now)?
        };
        if !cast.is_empty() {
            self.actors[i].pk_safe_until = 0;
            let id = self.actors[i].id;
            if self.has_buff(id, 358902, now) {
                packets.extend(self.remove_buff(i, 358902, now)?);
            }
            if self.has_buff(id, 30105, now) {
                packets.extend(self.remove_buff(i, 30105, now)?);
            }
        }
        packets.extend(cast);
        Ok(packets)
    }
}

