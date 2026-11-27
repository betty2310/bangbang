//! The combat arithmetic of `server/combat_math.py`.
//!
//! Each function does the same decimal operations in the same order as the Python
//! function with the same name, in the context `combat_math.CTX` (60 digits, half up).
//! The order is important: a different order can change the last digit of a result,
//! and it changes which error a bad input gives.
//!
//! This module has the functions that the battle uses (`quantize`, `damage_amount`,
//! `apply_damage`, `heal`) and the stat and cooldown functions. It does not have
//! `Charges`, `split_total`, the ratio functions and the skin functions of
//! `combat_math.py`, because no server code calls them.

use crate::decimal::{Context, Decimal, DecimalError, Rounding};
use num_traits::ToPrimitive;

const CTX: Context = Context::COMBAT;
/// The exponent of `combat_math.Q` (0.001): HP and damage have three decimal places.
const Q_EXPONENT: i64 = -3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MathError {
    /// An input that `combat_math.py` refuses with `ValueError`.
    Invalid(&'static str),
    /// An error of the decimal arithmetic.
    Decimal(DecimalError),
}

impl From<DecimalError> for MathError {
    fn from(error: DecimalError) -> Self {
        MathError::Decimal(error)
    }
}

pub type MathResult<T> = Result<T, MathError>;

/// The school of a hit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum School {
    Physical,
    Energy,
    True,
}

/// The damage that a shield absorbs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShieldSchool {
    All,
    Only(School),
}

fn is_negative(value: &Decimal) -> bool {
    value.is_sign_negative() && !value.is_zero()
}

/// `positive(value, allow_zero=...)`.
fn positive(value: &Decimal, allow_zero: bool) -> MathResult<&Decimal> {
    if is_negative(value) {
        return Err(MathError::Invalid("Expected a nonnegative number."));
    }
    if !allow_zero && value.is_zero() {
        return Err(MathError::Invalid("Expected a positive number."));
    }
    Ok(value)
}

/// `fraction(value)`: a number in [0, 1].
fn fraction(value: &Decimal) -> MathResult<&Decimal> {
    if is_negative(value) || *value > Decimal::one() {
        return Err(MathError::Invalid("Expected a fraction in [0, 1]."));
    }
    Ok(value)
}

/// `int_ms(n, positive_only=...)`.
fn int_ms(n: i64, positive_only: bool) -> MathResult<i64> {
    if n < i64::from(positive_only) {
        return Err(MathError::Invalid(
            "Time is integer milliseconds with a valid nonnegative range.",
        ));
    }
    Ok(n)
}

/// `sum((D(x) for x in values), ZERO)`.
fn sum(values: &[Decimal]) -> MathResult<Decimal> {
    let mut total = Decimal::zero();
    for value in values {
        total = total.add(value, &CTX)?;
    }
    Ok(total)
}

/// `max(ZERO, ONE + bonus)`.
fn bonus_factor(bonus: &Decimal) -> MathResult<Decimal> {
    let factor = Decimal::one().add(bonus, &CTX)?;
    Ok(Decimal::py_max(&Decimal::zero(), &factor).clone())
}

/// `int(value.to_integral_value(rounding='ROUND_CEILING'))`.
fn ceil_i64(value: &Decimal) -> MathResult<i64> {
    value
        .ceil()?
        .to_i64()
        .ok_or(MathError::Decimal(DecimalError::Unsupported(
            "integer out of the i64 range",
        )))
}

/// `quantize(value)`: three decimal places, half up.
pub fn quantize(value: &Decimal) -> MathResult<Decimal> {
    Ok(value.quantize(Q_EXPONENT, Rounding::HalfUp, &CTX)?)
}

/// `stat(base, flat_pre=..., percent_add=..., independent_multipliers=...,
/// flat_post=..., lower_bound=...)`. Python has the default `lower_bound` 0.
pub fn stat(
    base: &Decimal,
    flat_pre: &[Decimal],
    percent_add: &[Decimal],
    independent_multipliers: &[Decimal],
    flat_post: &[Decimal],
    lower_bound: Option<&Decimal>,
) -> MathResult<Decimal> {
    let mut value = base.add(&sum(flat_pre)?, &CTX)?;
    value = value.mul(&bonus_factor(&sum(percent_add)?)?, &CTX)?;
    for factor in independent_multipliers {
        value = value.mul(positive(factor, true)?, &CTX)?;
    }
    value = value.add(&sum(flat_post)?, &CTX)?;
    if let Some(lower_bound) = lower_bound {
        value = Decimal::py_max(lower_bound, &value).clone();
    }
    Ok(value)
}

/// `effective_armor(armor, reduction_pct=..., reduction_flat=..., penetration_pct=...,
/// penetration_flat=...)`.
pub fn effective_armor(
    armor: &Decimal,
    reduction_pct: &Decimal,
    reduction_flat: &Decimal,
    penetration_pct: &Decimal,
    penetration_flat: &Decimal,
) -> MathResult<Decimal> {
    let (zero, one) = (Decimal::zero(), Decimal::one());
    let reduced = armor.mul(&one.sub(fraction(reduction_pct)?, &CTX)?, &CTX)?;
    let reduced = reduced.sub(positive(reduction_flat, true)?, &CTX)?;
    let penetration_pct = fraction(penetration_pct)?;
    let penetration_flat = positive(penetration_flat, true)?;
    if is_negative(&reduced) {
        // Penetration does not make a negative armor more negative.
        return Ok(reduced);
    }
    let pierced = reduced
        .mul(&one.sub(penetration_pct, &CTX)?, &CTX)?
        .sub(penetration_flat, &CTX)?;
    Ok(Decimal::py_max(&zero, &pierced).clone())
}

/// `armor_multiplier(effective, armor_constant=...)`. Python has the default constant 300.
pub fn armor_multiplier(effective: &Decimal, armor_constant: &Decimal) -> MathResult<Decimal> {
    let k = positive(armor_constant, false)?;
    if is_negative(effective) {
        let part = k.div(&k.sub(effective, &CTX)?, &CTX)?;
        Ok(Decimal::from(2).sub(&part, &CTX)?)
    } else {
        Ok(k.div(&k.add(effective, &CTX)?, &CTX)?)
    }
}

/// The arguments of `damage_amount`. `DamageInput::new` gives the Python defaults.
#[derive(Clone, Debug)]
pub struct DamageInput {
    pub raw: Decimal,
    pub school: School,
    pub armor: Decimal,
    pub reduction_pct: Decimal,
    pub reduction_flat: Decimal,
    pub penetration_pct: Decimal,
    pub penetration_flat: Decimal,
    pub source_condition_multiplier: Decimal,
    pub target_class_multiplier: Decimal,
    pub outgoing_bonus: Decimal,
    pub incoming_bonus: Decimal,
    pub reductions: Vec<Decimal>,
    pub critical: bool,
    pub can_critical: bool,
    pub critical_multiplier: Decimal,
    pub immune: bool,
    pub inverse_armor: bool,
    pub armor_constant: Decimal,
}

impl DamageInput {
    pub fn new(raw: Decimal, school: School) -> Self {
        DamageInput {
            raw,
            school,
            armor: Decimal::zero(),
            reduction_pct: Decimal::zero(),
            reduction_flat: Decimal::zero(),
            penetration_pct: Decimal::zero(),
            penetration_flat: Decimal::zero(),
            source_condition_multiplier: Decimal::one(),
            target_class_multiplier: Decimal::one(),
            outgoing_bonus: Decimal::zero(),
            incoming_bonus: Decimal::zero(),
            reductions: Vec::new(),
            critical: false,
            can_critical: false,
            critical_multiplier: Decimal::from(2),
            immune: false,
            inverse_armor: false,
            armor_constant: Decimal::from(300),
        }
    }
}

/// `damage_amount(...)`: the damage of a hit before shields and HP.
pub fn damage_amount(input: &DamageInput) -> MathResult<Decimal> {
    let (zero, one) = (Decimal::zero(), Decimal::one());
    let raw = positive(&input.raw, true)?;
    let armor_k = positive(&input.armor_constant, false)?;
    let critical_multiplier = positive(&input.critical_multiplier, true)?;
    if *critical_multiplier < one {
        return Err(MathError::Invalid("Critical multiplier must be >=1."));
    }
    if input.critical && (!input.can_critical || input.school == School::True) {
        return Err(MathError::Invalid("This packet is not eligible to critical strike."));
    }
    // Python also validates these inputs when the hit does not use them.
    let armor_value = effective_armor(
        &input.armor,
        &input.reduction_pct,
        &input.reduction_flat,
        &input.penetration_pct,
        &input.penetration_flat,
    )?;
    for reduction in &input.reductions {
        fraction(reduction)?;
    }
    let mut value = raw
        .mul(positive(&input.source_condition_multiplier, true)?, &CTX)?
        .mul(positive(&input.target_class_multiplier, true)?, &CTX)?;
    let out_factor = bonus_factor(&input.outgoing_bonus)?;
    let in_factor = bonus_factor(&input.incoming_bonus)?;
    if input.immune {
        return quantize(&zero);
    }
    if input.school != School::True {
        value = value.mul(if input.critical { critical_multiplier } else { &one }, &CTX)?;
        let armor_factor = if input.inverse_armor {
            // The reduced armor before penetration replaces the armor stage.
            let reduced = effective_armor(&input.armor, &input.reduction_pct, &input.reduction_flat, &zero, &zero)?;
            let armor = Decimal::py_max(&zero, &reduced);
            one.add(&armor.div(&armor_k.add(armor, &CTX)?, &CTX)?, &CTX)?
        } else {
            armor_multiplier(&armor_value, armor_k)?
        };
        value = value.mul(&out_factor.mul(&armor_factor, &CTX)?.mul(&in_factor, &CTX)?, &CTX)?;
        for reduction in &input.reductions {
            value = value.mul(&one.sub(reduction, &CTX)?, &CTX)?;
        }
    }
    quantize(&value)
}

/// `combat_math.Shield`.
#[derive(Clone, Debug, PartialEq)]
pub struct Shield {
    pub id: String,
    pub remaining: Decimal,
    pub school: ShieldSchool,
    pub expires_ms: i64,
}

impl Shield {
    /// The Python default of `expires_ms`: the shield does not expire.
    pub const NO_EXPIRY: i64 = i64::MAX;
}

/// `combat_math.HitResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct HitResult {
    pub potential_damage: Decimal,
    pub shield_absorbed: Decimal,
    pub hp_loss: Decimal,
    pub hp_after: Decimal,
    pub overkill: Decimal,
    pub killed: bool,
    /// The shields that remain, in the order of the input.
    pub shields: Vec<Shield>,
    pub broken_shield_ids: Vec<String>,
}

/// `apply_damage(amount, hp, shields, school=..., now_ms=..., hp_floor=...)`.
pub fn apply_damage(
    amount: &Decimal,
    hp: &Decimal,
    shields: &[Shield],
    school: School,
    now_ms: i64,
    hp_floor: &Decimal,
) -> MathResult<HitResult> {
    let zero = Decimal::zero();
    int_ms(now_ms, false)?;
    let potential = quantize(positive(amount, true)?)?;
    let health = quantize(positive(hp, true)?)?;
    let floor = quantize(positive(hp_floor, true)?)?;
    if health > zero && floor > health {
        return Err(MathError::Invalid("HP floor must not increase current HP."));
    }
    let mut remaining: Vec<Shield> = Vec::with_capacity(shields.len());
    for (position, shield) in shields.iter().enumerate() {
        if shield.id.is_empty() || shields[..position].iter().any(|earlier| earlier.id == shield.id) {
            return Err(MathError::Invalid("Shield IDs must be unique and nonempty."));
        }
        int_ms(shield.expires_ms, false)?;
        let value = quantize(positive(&shield.remaining, true)?)?;
        if shield.expires_ms > now_ms && value > zero {
            remaining.push(Shield {
                remaining: value,
                ..shield.clone()
            });
        }
    }
    let quantized_zero = quantize(&zero)?;
    if health.is_zero() {
        // A dead target stays dead and its shields do not absorb.
        return Ok(HitResult {
            potential_damage: potential,
            shield_absorbed: quantized_zero.clone(),
            hp_loss: quantized_zero.clone(),
            hp_after: health,
            overkill: quantized_zero,
            killed: false,
            shields: remaining,
            broken_shield_ids: Vec::new(),
        });
    }

    // Shields of the school of the hit first, then shields for all schools. In each
    // group, the shield that expires first, then the lower ID.
    let mut order: Vec<(bool, i64, String)> = remaining
        .iter()
        .filter(|shield| shield.school == ShieldSchool::All || shield.school == ShieldSchool::Only(school))
        .map(|shield| (shield.school == ShieldSchool::All, shield.expires_ms, shield.id.clone()))
        .collect();
    order.sort();
    let (mut left, mut absorbed, mut broken) = (potential.clone(), Decimal::zero(), Vec::new());
    for (_, _, id) in order {
        let position = remaining
            .iter()
            .position(|shield| shield.id == id)
            .expect("the shield is in the list");
        let used = Decimal::py_min(&remaining[position].remaining, &left).clone();
        left = left.sub(&used, &CTX)?;
        absorbed = absorbed.add(&used, &CTX)?;
        let new_amount = remaining[position].remaining.sub(&used, &CTX)?;
        if new_amount.is_zero() && used > zero {
            broken.push(remaining.remove(position).id);
        } else {
            remaining[position].remaining = new_amount;
        }
        if left.is_zero() {
            break;
        }
    }
    let above_floor = health.sub(&floor, &CTX)?;
    let lost = Decimal::py_min(&left, Decimal::py_max(&zero, &above_floor)).clone();
    let after = health.sub(&lost, &CTX)?;
    Ok(HitResult {
        potential_damage: potential,
        shield_absorbed: absorbed,
        overkill: left.sub(&lost, &CTX)?,
        killed: after.is_zero() && health > zero,
        hp_loss: lost,
        hp_after: after,
        shields: remaining,
        broken_shield_ids: broken,
    })
}

/// `combat_math.HealResult`.
#[derive(Clone, Debug, PartialEq)]
pub struct HealResult {
    pub potential_heal: Decimal,
    pub effective_heal: Decimal,
    pub hp_after: Decimal,
    pub overheal: Decimal,
}

/// `heal(raw, hp, max_hp, outgoing_bonus=..., incoming_bonus=..., wound_reductions=...)`.
pub fn heal(
    raw: &Decimal,
    hp: &Decimal,
    max_hp: &Decimal,
    outgoing_bonus: &Decimal,
    incoming_bonus: &Decimal,
    wound_reductions: &[Decimal],
) -> MathResult<HealResult> {
    let (zero, one) = (Decimal::zero(), Decimal::one());
    let amount = positive(raw, true)?;
    let current = quantize(positive(hp, true)?)?;
    let maximum = quantize(positive(max_hp, false)?)?;
    if maximum <= zero || current > maximum {
        return Err(MathError::Invalid("Invalid HP state."));
    }
    let mut amount = amount.mul(
        &bonus_factor(outgoing_bonus)?.mul(&bonus_factor(incoming_bonus)?, &CTX)?,
        &CTX,
    )?;
    for reduction in wound_reductions {
        amount = amount.mul(&one.sub(fraction(reduction)?, &CTX)?, &CTX)?;
    }
    let amount = quantize(&amount)?;
    let effective = if current > zero {
        let missing = maximum.sub(&current, &CTX)?;
        Decimal::py_min(&amount, &missing).clone()
    } else {
        // No revival.
        quantize(&zero)?
    };
    Ok(HealResult {
        hp_after: current.add(&effective, &CTX)?,
        overheal: amount.sub(&effective, &CTX)?,
        potential_heal: amount,
        effective_heal: effective,
    })
}

/// `cooldown_ms(base_ms, cdr_add)`.
pub fn cooldown_ms(base_ms: i64, cdr_add: &[Decimal]) -> MathResult<i64> {
    int_ms(base_ms, false)?;
    let (zero, total) = (Decimal::zero(), sum(cdr_add)?);
    let limit = Decimal::literal("0.50");
    let cdr = Decimal::py_min(&limit, Decimal::py_max(&zero, &total));
    let result = Decimal::from(base_ms).mul(&Decimal::one().sub(cdr, &CTX)?, &CTX)?;
    if base_ms == 0 {
        return Ok(0);
    }
    ceil_i64(&result)
}

/// `fire_interval_ms(base_ms, speed_bonus_add)`.
pub fn fire_interval_ms(base_ms: i64, speed_bonus_add: &[Decimal]) -> MathResult<i64> {
    int_ms(base_ms, true)?;
    let speed = Decimal::one().add(&sum(speed_bonus_add)?, &CTX)?;
    let (low, high) = (Decimal::literal("0.25"), Decimal::from(3));
    let factor = Decimal::py_min(&high, Decimal::py_max(&low, &speed));
    Ok(ceil_i64(&Decimal::from(base_ms).div(factor, &CTX)?)?.max(1))
}

/// `reduce_cooldown_flat(remaining_ms, amount_ms)`.
pub fn reduce_cooldown_flat(remaining_ms: i64, amount_ms: i64) -> MathResult<i64> {
    Ok((int_ms(remaining_ms, false)? - int_ms(amount_ms, false)?).max(0))
}

/// The time that a percent cooldown reduction is a part of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CooldownBasis {
    Remaining,
    Base(i64),
}

/// `reduce_cooldown_percent(remaining_ms, ratio, basis=..., base_ms=...)`.
pub fn reduce_cooldown_percent(remaining_ms: i64, ratio: &Decimal, basis: CooldownBasis) -> MathResult<i64> {
    int_ms(remaining_ms, false)?;
    let ratio = fraction(ratio)?;
    let basis = match basis {
        CooldownBasis::Remaining => remaining_ms,
        CooldownBasis::Base(base_ms) => int_ms(base_ms, false)?,
    };
    let reduced = Decimal::from(remaining_ms).sub(&Decimal::from(basis).mul(ratio, &CTX)?, &CTX)?;
    ceil_i64(Decimal::py_max(&Decimal::zero(), &reduced))
}

#[cfg(feature = "python")]
pub mod py {
    use super::{CooldownBasis, DamageInput, MathError, School, Shield, ShieldSchool};
    use crate::decimal::py::parse;
    use crate::decimal::Decimal;
    use pyo3::exceptions::PyValueError;
    use pyo3::prelude::*;

    /// The Python exception class that `combat_math.py` raises for the same error.
    pub fn error(error: MathError) -> PyErr {
        match error {
            MathError::Invalid(message) => PyValueError::new_err(message),
            MathError::Decimal(error) => crate::decimal::py::error(error),
        }
    }

    fn parse_all(texts: &[String]) -> PyResult<Vec<Decimal>> {
        texts.iter().map(|text| parse(text)).collect()
    }

    fn school(name: &str) -> PyResult<School> {
        Ok(match name {
            "physical" => School::Physical,
            "energy" => School::Energy,
            "true" => School::True,
            _ => return Err(PyValueError::new_err("School must be physical, energy, or true.")),
        })
    }

    fn school_name(school: ShieldSchool) -> &'static str {
        match school {
            ShieldSchool::All => "all",
            ShieldSchool::Only(School::Physical) => "physical",
            ShieldSchool::Only(School::Energy) => "energy",
            ShieldSchool::Only(School::True) => "true",
        }
    }

    /// A shield as `(shield_id, remaining, school, expires_ms)`.
    type ShieldTuple = (String, String, String, i64);

    #[pyfunction]
    fn cm_quantize(value: &str) -> PyResult<String> {
        Ok(super::quantize(&parse(value)?).map_err(error)?.to_string())
    }

    #[pyfunction]
    #[pyo3(signature = (base, *, flat_pre=Vec::new(), percent_add=Vec::new(), independent_multipliers=Vec::new(),
                        flat_post=Vec::new(), lower_bound=Some("0")))]
    fn cm_stat(
        base: &str,
        flat_pre: Vec<String>,
        percent_add: Vec<String>,
        independent_multipliers: Vec<String>,
        flat_post: Vec<String>,
        lower_bound: Option<&str>,
    ) -> PyResult<String> {
        let lower_bound = lower_bound.map(parse).transpose()?;
        let result = super::stat(
            &parse(base)?,
            &parse_all(&flat_pre)?,
            &parse_all(&percent_add)?,
            &parse_all(&independent_multipliers)?,
            &parse_all(&flat_post)?,
            lower_bound.as_ref(),
        );
        Ok(result.map_err(error)?.to_string())
    }

    #[pyfunction]
    #[pyo3(signature = (armor, *, reduction_pct="0", reduction_flat="0", penetration_pct="0", penetration_flat="0"))]
    fn cm_effective_armor(
        armor: &str,
        reduction_pct: &str,
        reduction_flat: &str,
        penetration_pct: &str,
        penetration_flat: &str,
    ) -> PyResult<String> {
        let result = super::effective_armor(
            &parse(armor)?,
            &parse(reduction_pct)?,
            &parse(reduction_flat)?,
            &parse(penetration_pct)?,
            &parse(penetration_flat)?,
        );
        Ok(result.map_err(error)?.to_string())
    }

    #[pyfunction]
    #[pyo3(signature = (effective, *, armor_constant="300"))]
    fn cm_armor_multiplier(effective: &str, armor_constant: &str) -> PyResult<String> {
        let result = super::armor_multiplier(&parse(effective)?, &parse(armor_constant)?);
        Ok(result.map_err(error)?.to_string())
    }

    #[pyfunction]
    #[pyo3(signature = (raw, *, school, armor="0", reduction_pct="0", reduction_flat="0", penetration_pct="0",
                        penetration_flat="0", source_condition_multiplier="1", target_class_multiplier="1",
                        outgoing_bonus="0", incoming_bonus="0", reductions=Vec::new(), critical=false,
                        can_critical=false, critical_multiplier="2", immune=false, inverse_armor=false,
                        armor_constant="300"))]
    #[allow(clippy::too_many_arguments)]
    fn cm_damage_amount(
        raw: &str,
        school: &str,
        armor: &str,
        reduction_pct: &str,
        reduction_flat: &str,
        penetration_pct: &str,
        penetration_flat: &str,
        source_condition_multiplier: &str,
        target_class_multiplier: &str,
        outgoing_bonus: &str,
        incoming_bonus: &str,
        reductions: Vec<String>,
        critical: bool,
        can_critical: bool,
        critical_multiplier: &str,
        immune: bool,
        inverse_armor: bool,
        armor_constant: &str,
    ) -> PyResult<String> {
        let input = DamageInput {
            raw: parse(raw)?,
            school: self::school(school)?,
            armor: parse(armor)?,
            reduction_pct: parse(reduction_pct)?,
            reduction_flat: parse(reduction_flat)?,
            penetration_pct: parse(penetration_pct)?,
            penetration_flat: parse(penetration_flat)?,
            source_condition_multiplier: parse(source_condition_multiplier)?,
            target_class_multiplier: parse(target_class_multiplier)?,
            outgoing_bonus: parse(outgoing_bonus)?,
            incoming_bonus: parse(incoming_bonus)?,
            reductions: parse_all(&reductions)?,
            critical,
            can_critical,
            critical_multiplier: parse(critical_multiplier)?,
            immune,
            inverse_armor,
            armor_constant: parse(armor_constant)?,
        };
        Ok(super::damage_amount(&input).map_err(error)?.to_string())
    }

    /// Returns `(potential_damage, shield_absorbed, hp_loss, hp_after, overkill, killed,
    /// shields, broken_shield_ids)`.
    #[pyfunction]
    #[pyo3(signature = (amount, hp, shields=Vec::new(), *, school, now_ms=0, hp_floor="0"))]
    #[allow(clippy::type_complexity)]
    fn cm_apply_damage(
        amount: &str,
        hp: &str,
        shields: Vec<ShieldTuple>,
        school: &str,
        now_ms: i64,
        hp_floor: &str,
    ) -> PyResult<(
        String,
        String,
        String,
        String,
        String,
        bool,
        Vec<ShieldTuple>,
        Vec<String>,
    )> {
        let school = self::school(school)?;
        let shields = shields
            .into_iter()
            .map(|(id, remaining, shield_school, expires_ms)| {
                let school = match shield_school.as_str() {
                    "all" => ShieldSchool::All,
                    name => ShieldSchool::Only(self::school(name)?),
                };
                Ok(Shield {
                    id,
                    remaining: parse(&remaining)?,
                    school,
                    expires_ms,
                })
            })
            .collect::<PyResult<Vec<Shield>>>()?;
        let hit = super::apply_damage(
            &parse(amount)?,
            &parse(hp)?,
            &shields,
            school,
            now_ms,
            &parse(hp_floor)?,
        )
        .map_err(error)?;
        let shields = hit
            .shields
            .into_iter()
            .map(|shield| {
                (
                    shield.id,
                    shield.remaining.to_string(),
                    school_name(shield.school).to_string(),
                    shield.expires_ms,
                )
            })
            .collect();
        Ok((
            hit.potential_damage.to_string(),
            hit.shield_absorbed.to_string(),
            hit.hp_loss.to_string(),
            hit.hp_after.to_string(),
            hit.overkill.to_string(),
            hit.killed,
            shields,
            hit.broken_shield_ids,
        ))
    }

    /// Returns `(potential_heal, effective_heal, hp_after, overheal)`.
    #[pyfunction]
    #[pyo3(signature = (raw, hp, max_hp, *, outgoing_bonus="0", incoming_bonus="0", wound_reductions=Vec::new()))]
    fn cm_heal(
        raw: &str,
        hp: &str,
        max_hp: &str,
        outgoing_bonus: &str,
        incoming_bonus: &str,
        wound_reductions: Vec<String>,
    ) -> PyResult<(String, String, String, String)> {
        let result = super::heal(
            &parse(raw)?,
            &parse(hp)?,
            &parse(max_hp)?,
            &parse(outgoing_bonus)?,
            &parse(incoming_bonus)?,
            &parse_all(&wound_reductions)?,
        )
        .map_err(error)?;
        Ok((
            result.potential_heal.to_string(),
            result.effective_heal.to_string(),
            result.hp_after.to_string(),
            result.overheal.to_string(),
        ))
    }

    #[pyfunction]
    #[pyo3(signature = (base_ms, cdr_add=Vec::new()))]
    fn cm_cooldown_ms(base_ms: i64, cdr_add: Vec<String>) -> PyResult<i64> {
        super::cooldown_ms(base_ms, &parse_all(&cdr_add)?).map_err(error)
    }

    #[pyfunction]
    #[pyo3(signature = (base_ms, speed_bonus_add=Vec::new()))]
    fn cm_fire_interval_ms(base_ms: i64, speed_bonus_add: Vec<String>) -> PyResult<i64> {
        super::fire_interval_ms(base_ms, &parse_all(&speed_bonus_add)?).map_err(error)
    }

    #[pyfunction]
    fn cm_reduce_cooldown_flat(remaining_ms: i64, amount_ms: i64) -> PyResult<i64> {
        super::reduce_cooldown_flat(remaining_ms, amount_ms).map_err(error)
    }

    #[pyfunction]
    #[pyo3(signature = (remaining_ms, ratio, *, basis, base_ms=None))]
    fn cm_reduce_cooldown_percent(remaining_ms: i64, ratio: &str, basis: &str, base_ms: Option<i64>) -> PyResult<i64> {
        let basis = match (basis, base_ms) {
            ("remaining", _) => CooldownBasis::Remaining,
            ("base", Some(base_ms)) => CooldownBasis::Base(base_ms),
            _ => {
                return Err(PyValueError::new_err(
                    "A percent cooldown reduction requires explicit base/remaining basis.",
                ))
            }
        };
        super::reduce_cooldown_percent(remaining_ms, &parse(ratio)?, basis).map_err(error)
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_function(wrap_pyfunction!(cm_quantize, m)?)?;
        m.add_function(wrap_pyfunction!(cm_stat, m)?)?;
        m.add_function(wrap_pyfunction!(cm_effective_armor, m)?)?;
        m.add_function(wrap_pyfunction!(cm_armor_multiplier, m)?)?;
        m.add_function(wrap_pyfunction!(cm_damage_amount, m)?)?;
        m.add_function(wrap_pyfunction!(cm_apply_damage, m)?)?;
        m.add_function(wrap_pyfunction!(cm_heal, m)?)?;
        m.add_function(wrap_pyfunction!(cm_cooldown_ms, m)?)?;
        m.add_function(wrap_pyfunction!(cm_fire_interval_ms, m)?)?;
        m.add_function(wrap_pyfunction!(cm_reduce_cooldown_flat, m)?)?;
        m.add_function(wrap_pyfunction!(cm_reduce_cooldown_percent, m)?)?;
        Ok(())
    }
}
