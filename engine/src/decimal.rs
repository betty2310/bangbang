//! Decimal arithmetic with the results of the Python `decimal` module (libmpdec 2.5.1).
//!
//! The Python server does all HP, damage and cooldown arithmetic with `Decimal`, and
//! the results go into packets and saved battles. Thus each operation here must give
//! the same digits, the same exponent and the same sign of zero as Python.
//!
//! The server uses two contexts, and the caller must pass the correct one:
//! - `Context::COMBAT` (60 digits, half up) inside the functions of `combat_math.py`.
//! - `Context::DEFAULT` (28 digits, half even) for all other battle code, because
//!   that code runs in the default context of Python.
//!
//! Limits: only finite numbers. Python returns `Infinity` or a subnormal number in
//! some cases (`0 ** -1`, results below 1E-999999); this module returns
//! `DecimalError::Unsupported` there. Powers take an integer exponent only.
//!
//! The algorithms follow `Lib/_pydecimal.py`, and `mpdecimal.c` for powers, because
//! libmpdec does not round integer powers the same way as `_pydecimal.py`.

use num_bigint::{BigInt, BigUint, Sign};
use num_integer::Integer;
use num_traits::{One, ToPrimitive, Zero};
use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::sync::OnceLock;

pub const EMAX: i64 = 999_999;
pub const EMIN: i64 = -999_999;
/// Exponents of parsed numbers above this limit are refused, so that sums of
/// exponents cannot overflow.
const EXPONENT_LIMIT: i64 = 1_000_000_000;
const POW10_TABLE_SIZE: usize = 320;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rounding {
    Down,
    HalfUp,
    HalfEven,
    Ceiling,
    Floor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Context {
    pub prec: u32,
    pub rounding: Rounding,
}

impl Context {
    /// The default context of Python, which battle code outside `combat_math.py` uses.
    pub const DEFAULT: Context = Context {
        prec: 28,
        rounding: Rounding::HalfEven,
    };
    /// `combat_math.CTX`.
    pub const COMBAT: Context = Context {
        prec: 60,
        rounding: Rounding::HalfUp,
    };

    fn etiny(&self) -> i64 {
        EMIN - i64::from(self.prec) + 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecimalError {
    /// The text is not a finite decimal number.
    Syntax,
    /// `x / 0` for a nonzero `x`.
    DivisionByZero,
    /// `0 / 0`, `0 ** 0`, or a `quantize` result with more digits than the precision.
    InvalidOperation,
    /// The result is above 9.99...E+999999.
    Overflow,
    /// Python gives a result here, but this module does not support it.
    Unsupported(&'static str),
}

/// A finite decimal number: `(-1)^negative * coefficient * 10^exponent`.
#[derive(Clone, Debug)]
pub struct Decimal {
    negative: bool,
    coefficient: BigUint,
    exponent: i64,
}

fn pow10(n: i64) -> Cow<'static, BigUint> {
    static TABLE: OnceLock<Vec<BigUint>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = Vec::with_capacity(POW10_TABLE_SIZE);
        let mut power = BigUint::one();
        for _ in 0..POW10_TABLE_SIZE {
            table.push(power.clone());
            power *= 10u32;
        }
        table
    });
    match table.get(n as usize) {
        Some(power) => Cow::Borrowed(power),
        None => Cow::Owned(BigUint::from(10u32).pow(n as u32)),
    }
}

/// The number of decimal digits. Zero has one digit, as in Python.
fn digit_count(value: &BigUint) -> i64 {
    // 1233 / 4096 is a little below log10(2), so the estimate is never too high.
    let mut count = ((value.bits() * 1233) >> 12) as i64;
    while *value >= *pow10(count) {
        count += 1;
    }
    count.max(1)
}

/// Divides by `10^drop` and tells if the rounding mode adds one to the quotient.
fn round_drop(coefficient: &BigUint, drop: i64, negative: bool, rounding: Rounding) -> (BigUint, bool) {
    if coefficient.is_zero() {
        return (BigUint::zero(), false);
    }
    if drop > digit_count(coefficient) {
        // A nonzero value that is less than half of the last digit.
        let away = match rounding {
            Rounding::Ceiling => !negative,
            Rounding::Floor => negative,
            _ => false,
        };
        return (BigUint::zero(), away);
    }
    let (quotient, remainder) = coefficient.div_rem(&pow10(drop));
    let up = match rounding {
        Rounding::Down => false,
        Rounding::Ceiling => !negative && !remainder.is_zero(),
        Rounding::Floor => negative && !remainder.is_zero(),
        Rounding::HalfUp => remainder >= &*pow10(drop - 1) * 5u32,
        Rounding::HalfEven => match remainder.cmp(&(&*pow10(drop - 1) * 5u32)) {
            Ordering::Greater => true,
            Ordering::Less => false,
            Ordering::Equal => quotient.is_odd(),
        },
    };
    (quotient, up)
}

/// `Decimal._fix`: rounds to the precision of the context.
fn finish(negative: bool, mut coefficient: BigUint, mut exponent: i64, ctx: &Context) -> Result<Decimal, DecimalError> {
    if coefficient.is_zero() {
        let exponent = exponent.clamp(ctx.etiny(), EMAX);
        return Ok(Decimal {
            negative,
            coefficient,
            exponent,
        });
    }
    let prec = i64::from(ctx.prec);
    let mut digits = digit_count(&coefficient);
    if exponent + digits - 1 < EMIN {
        return Err(DecimalError::Unsupported("subnormal result"));
    }
    if digits > prec {
        let drop = digits - prec;
        let (quotient, up) = round_drop(&coefficient, drop, negative, ctx.rounding);
        coefficient = quotient;
        exponent += drop;
        digits = prec;
        if up {
            coefficient += 1u32;
            if coefficient == *pow10(prec) {
                coefficient = pow10(prec - 1).into_owned();
                exponent += 1;
            }
        }
    }
    if exponent + digits - 1 > EMAX {
        return Err(DecimalError::Overflow);
    }
    Ok(Decimal {
        negative,
        coefficient,
        exponent,
    })
}

impl Decimal {
    pub fn zero() -> Self {
        Decimal {
            negative: false,
            coefficient: BigUint::zero(),
            exponent: 0,
        }
    }

    pub fn one() -> Self {
        Decimal {
            negative: false,
            coefficient: BigUint::one(),
            exponent: 0,
        }
    }

    /// `Decimal(text)` for text that this module wrote or that is known to be valid.
    pub fn literal(text: &str) -> Self {
        text.parse().expect("a valid decimal literal")
    }

    pub fn is_zero(&self) -> bool {
        self.coefficient.is_zero()
    }

    /// True for negative numbers and for `-0`.
    pub fn is_sign_negative(&self) -> bool {
        self.negative
    }

    pub fn exponent(&self) -> i64 {
        self.exponent
    }

    fn signum(&self) -> i8 {
        match (self.is_zero(), self.negative) {
            (true, _) => 0,
            (false, true) => -1,
            (false, false) => 1,
        }
    }

    fn adjusted(&self) -> i64 {
        self.exponent + digit_count(&self.coefficient) - 1
    }

    fn compare_magnitude(&self, other: &Self) -> Ordering {
        let adjusted = self.adjusted().cmp(&other.adjusted());
        if adjusted != Ordering::Equal {
            return adjusted;
        }
        // Equal adjusted exponents: the exponents differ by less than the digit count.
        if self.exponent >= other.exponent {
            (&self.coefficient * &*pow10(self.exponent - other.exponent)).cmp(&other.coefficient)
        } else {
            self.coefficient
                .cmp(&(&other.coefficient * &*pow10(other.exponent - self.exponent)))
        }
    }

    /// The numeric comparison of Python: `1.0 == 1` and `-0 == 0`.
    pub fn compare(&self, other: &Self) -> Ordering {
        let (a, b) = (self.signum(), other.signum());
        if a != b || a == 0 {
            return a.cmp(&b);
        }
        let magnitude = self.compare_magnitude(other);
        if a < 0 {
            magnitude.reverse()
        } else {
            magnitude
        }
    }

    /// The builtin `max(a, b)` of Python: `a` when the two are equal.
    pub fn py_max<'a>(a: &'a Self, b: &'a Self) -> &'a Self {
        if b > a {
            b
        } else {
            a
        }
    }

    /// The builtin `min(a, b)` of Python: `a` when the two are equal.
    pub fn py_min<'a>(a: &'a Self, b: &'a Self) -> &'a Self {
        if b < a {
            b
        } else {
            a
        }
    }

    /// `Decimal.copy_negate()`: no rounding, and `0` becomes `-0`.
    pub fn copy_negate(&self) -> Self {
        Decimal {
            negative: !self.negative,
            ..self.clone()
        }
    }

    /// `-self`.
    pub fn neg(&self, ctx: &Context) -> Result<Self, DecimalError> {
        let negative = if self.is_zero() && ctx.rounding != Rounding::Floor {
            false
        } else {
            !self.negative
        };
        finish(negative, self.coefficient.clone(), self.exponent, ctx)
    }

    /// `self + other`.
    pub fn add(&self, other: &Self, ctx: &Context) -> Result<Self, DecimalError> {
        let prec = i64::from(ctx.prec);
        let exponent = self.exponent.min(other.exponent);
        let negative_zero = ctx.rounding == Rounding::Floor && self.negative != other.negative;
        if self.is_zero() && other.is_zero() {
            let negative = (self.negative && other.negative) || negative_zero;
            return finish(negative, BigUint::zero(), exponent, ctx);
        }
        if self.is_zero() || other.is_zero() {
            let value = if self.is_zero() { other } else { self };
            let exponent = exponent.max(value.exponent - prec - 1);
            let coefficient = &value.coefficient * &*pow10(value.exponent - exponent);
            return finish(value.negative, coefficient, exponent, ctx);
        }

        // `_normalize`: gives the two numbers one exponent. When one number is too
        // small to change a digit of the result, a 1 in a low position replaces it,
        // so that the coefficients stay short and the rounding stays correct.
        let (mut a, mut b) = (self.coefficient.clone(), other.coefficient.clone());
        let aligned_exponent;
        {
            let (high, high_exponent, low, low_exponent) = if self.exponent < other.exponent {
                (&mut b, other.exponent, &mut a, self.exponent)
            } else {
                (&mut a, self.exponent, &mut b, other.exponent)
            };
            let limit = high_exponent + (digit_count(high) - prec - 2).min(-1);
            let mut low_exponent = low_exponent;
            if digit_count(low) + low_exponent - 1 < limit {
                *low = BigUint::one();
                low_exponent = limit;
            }
            *high *= &*pow10(high_exponent - low_exponent);
            aligned_exponent = low_exponent;
        }
        let (negative, coefficient) = if self.negative != other.negative {
            match a.cmp(&b) {
                Ordering::Equal => return finish(negative_zero, BigUint::zero(), exponent, ctx),
                Ordering::Greater => (self.negative, a - b),
                Ordering::Less => (other.negative, b - a),
            }
        } else {
            (self.negative, a + b)
        };
        finish(negative, coefficient, aligned_exponent, ctx)
    }

    /// `self - other`.
    pub fn sub(&self, other: &Self, ctx: &Context) -> Result<Self, DecimalError> {
        self.add(&other.copy_negate(), ctx)
    }

    /// `self * other`.
    pub fn mul(&self, other: &Self, ctx: &Context) -> Result<Self, DecimalError> {
        finish(
            self.negative != other.negative,
            &self.coefficient * &other.coefficient,
            self.exponent + other.exponent,
            ctx,
        )
    }

    /// `self / other`.
    pub fn div(&self, other: &Self, ctx: &Context) -> Result<Self, DecimalError> {
        if other.is_zero() {
            return Err(if self.is_zero() {
                DecimalError::InvalidOperation
            } else {
                DecimalError::DivisionByZero
            });
        }
        let negative = self.negative != other.negative;
        let ideal = self.exponent - other.exponent;
        if self.is_zero() {
            return finish(negative, BigUint::zero(), ideal, ctx);
        }
        let shift = digit_count(&other.coefficient) - digit_count(&self.coefficient) + i64::from(ctx.prec) + 1;
        let mut exponent = ideal - shift;
        let (mut coefficient, remainder) = if shift >= 0 {
            (&self.coefficient * &*pow10(shift)).div_rem(&other.coefficient)
        } else {
            self.coefficient.div_rem(&(&other.coefficient * &*pow10(-shift)))
        };
        if !remainder.is_zero() {
            // Not exact: a last digit of 0 or 5 must not look like an exact half.
            if (&coefficient % 5u32).is_zero() {
                coefficient += 1u32;
            }
        } else {
            // Exact: go as near to the ideal exponent as possible.
            while exponent < ideal && (&coefficient % 10u32).is_zero() {
                coefficient /= 10u32;
                exponent += 1;
            }
        }
        finish(negative, coefficient, exponent, ctx)
    }

    /// `self ** n` for an integer `n` (`mpd_qpow` with an integer exponent).
    pub fn powi(&self, n: i64, ctx: &Context) -> Result<Self, DecimalError> {
        let negative = self.negative && n & 1 == 1;
        if self.is_zero() {
            return match n {
                0 => Err(DecimalError::InvalidOperation),
                i64::MIN..=-1 => Err(DecimalError::Unsupported("infinite result")),
                _ => Ok(Decimal {
                    negative,
                    coefficient: BigUint::zero(),
                    exponent: 0,
                }),
            };
        }
        if n == 0 {
            return Ok(Decimal::one());
        }
        if self.compare_magnitude(&Decimal::one()) == Ordering::Equal {
            // `_qcheck_pow_one`: 1.00 ** 3 is 1.000000, with at most `prec` digits.
            if n < 0 {
                return Ok(Decimal {
                    negative,
                    coefficient: BigUint::one(),
                    exponent: 0,
                });
            }
            let shift = (i128::from(n) * i128::from(-self.exponent)).min(i128::from(ctx.prec) - 1) as i64;
            return Ok(Decimal {
                negative,
                coefficient: pow10(shift).into_owned(),
                exponent: -shift,
            });
        }

        // `_mpd_qpow_int`: square and multiply with some more digits and half-even
        // rounding, then one rounding to the context. The result of libmpdec is not
        // always the correctly rounded power, so the steps must be the same.
        let magnitude = n.unsigned_abs();
        let exponent_digits = magnitude.to_string().len() as u32;
        let mut work = Context {
            prec: ctx.prec + exponent_digits + 2,
            rounding: Rounding::HalfEven,
        };
        let base = if n < 0 {
            work.prec += 1;
            Decimal::one().div(self, &work)?
        } else {
            self.clone()
        };
        let mut result = base.clone();
        let mut bit = 1u64 << (63 - magnitude.leading_zeros());
        loop {
            bit >>= 1;
            if bit == 0 {
                break;
            }
            result = result.mul(&result, &work)?;
            if magnitude & bit != 0 {
                result = result.mul(&base, &work)?;
            }
        }
        finish(negative, result.coefficient, result.exponent, ctx)
    }

    /// `Decimal._rescale`: changes the exponent, with rounding when digits are lost.
    fn rescale(&self, exponent: i64, rounding: Rounding) -> Self {
        let coefficient = if self.is_zero() {
            BigUint::zero()
        } else if self.exponent >= exponent {
            &self.coefficient * &*pow10(self.exponent - exponent)
        } else {
            let (quotient, up) = round_drop(&self.coefficient, exponent - self.exponent, self.negative, rounding);
            if up {
                quotient + 1u32
            } else {
                quotient
            }
        };
        Decimal {
            negative: self.negative,
            coefficient,
            exponent,
        }
    }

    /// `self.quantize(Decimal((0, (1,), exponent)), rounding=rounding)`.
    pub fn quantize(&self, exponent: i64, rounding: Rounding, ctx: &Context) -> Result<Self, DecimalError> {
        let prec = i64::from(ctx.prec);
        if !(ctx.etiny()..=EMAX).contains(&exponent) {
            return Err(DecimalError::InvalidOperation);
        }
        if self.is_zero() {
            return finish(self.negative, BigUint::zero(), exponent, ctx);
        }
        let adjusted = self.adjusted();
        if adjusted > EMAX || adjusted - exponent + 1 > prec {
            return Err(DecimalError::InvalidOperation);
        }
        let result = self.rescale(exponent, rounding);
        if result.adjusted() > EMAX || digit_count(&result.coefficient) > prec {
            return Err(DecimalError::InvalidOperation);
        }
        finish(result.negative, result.coefficient, result.exponent, ctx)
    }

    /// `self.to_integral_value(rounding=rounding)`. It does not use the context.
    pub fn to_integral_value(&self, rounding: Rounding) -> Self {
        if self.exponent >= 0 {
            self.clone()
        } else {
            self.rescale(0, rounding)
        }
    }

    fn integer(&self, rounding: Rounding) -> Result<BigInt, DecimalError> {
        if self.exponent > i64::from(u16::MAX) {
            return Err(DecimalError::Unsupported("integer with too many digits"));
        }
        let whole = self.rescale(0, rounding);
        let sign = if whole.coefficient.is_zero() {
            Sign::NoSign
        } else if whole.negative {
            Sign::Minus
        } else {
            Sign::Plus
        };
        Ok(BigInt::from_biguint(sign, whole.coefficient))
    }

    /// `int(self)`: toward zero.
    pub fn to_bigint(&self) -> Result<BigInt, DecimalError> {
        self.integer(Rounding::Down)
    }

    /// `math.ceil(self)`.
    pub fn ceil(&self) -> Result<BigInt, DecimalError> {
        self.integer(Rounding::Ceiling)
    }

    /// `math.floor(self)`.
    pub fn floor(&self) -> Result<BigInt, DecimalError> {
        self.integer(Rounding::Floor)
    }

    /// `int(self)` when the result is in the range of `i64`.
    pub fn to_i64(&self) -> Result<i64, DecimalError> {
        self.to_bigint()?
            .to_i64()
            .ok_or(DecimalError::Unsupported("integer out of the i64 range"))
    }

    /// `float(self)`: the nearest float, as Python gives.
    pub fn to_f64(&self) -> f64 {
        self.to_string()
            .parse()
            .expect("the text of a decimal is a valid float")
    }
}

impl From<i64> for Decimal {
    fn from(value: i64) -> Self {
        Decimal {
            negative: value < 0,
            coefficient: BigUint::from(value.unsigned_abs()),
            exponent: 0,
        }
    }
}

impl PartialEq for Decimal {
    fn eq(&self, other: &Self) -> bool {
        self.compare(other) == Ordering::Equal
    }
}

impl PartialOrd for Decimal {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.compare(other))
    }
}

/// `Decimal(text)`. The conversion is exact: it does not round to a context.
impl FromStr for Decimal {
    type Err = DecimalError;

    fn from_str(text: &str) -> Result<Self, DecimalError> {
        let text = text.trim();
        let (negative, rest) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        let (number, exponent_text) = match rest.find(['e', 'E']) {
            Some(position) => (&rest[..position], Some(&rest[position + 1..])),
            None => (rest, None),
        };
        let (whole, fraction) = number.split_once('.').unwrap_or((number, ""));
        let all_digits = |part: &str| part.bytes().all(|byte| byte.is_ascii_digit());
        if (whole.is_empty() && fraction.is_empty()) || !all_digits(whole) || !all_digits(fraction) {
            return Err(DecimalError::Syntax);
        }
        let mut exponent = 0i64;
        if let Some(exponent_text) = exponent_text {
            let digits = exponent_text.strip_prefix(['+', '-']).unwrap_or(exponent_text);
            if digits.is_empty() || !all_digits(digits) {
                return Err(DecimalError::Syntax);
            }
            exponent = exponent_text
                .parse()
                .ok()
                .filter(|value: &i64| value.abs() <= EXPONENT_LIMIT)
                .ok_or(DecimalError::Unsupported("exponent out of range"))?;
        }
        let digits = [whole, fraction].concat();
        let coefficient = BigUint::parse_bytes(digits.as_bytes(), 10).ok_or(DecimalError::Syntax)?;
        Ok(Decimal {
            negative,
            coefficient,
            exponent: exponent - fraction.len() as i64,
        })
    }
}

/// `str(decimal)`.
impl fmt::Display for Decimal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let digits = self.coefficient.to_string();
        let length = digits.len() as i64;
        let left = self.exponent + length;
        let point = if self.exponent <= 0 && left > -6 { left } else { 1 };
        if self.negative {
            f.write_str("-")?;
        }
        if point <= 0 {
            write!(f, "0.{}{}", "0".repeat(-point as usize), digits)?;
        } else if point >= length {
            write!(f, "{}{}", digits, "0".repeat((point - length) as usize))?;
        } else {
            write!(f, "{}.{}", &digits[..point as usize], &digits[point as usize..])?;
        }
        if left != point {
            write!(f, "E{:+}", left - point)?;
        }
        Ok(())
    }
}

/// `repr(x)` of a Python float. Battle code makes decimals with `D(str(x))`.
pub fn float_repr(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf" } else { "-inf" }.into();
    }
    // Rust and Python use the same number of digits: the fewest that read back as `x`.
    // When two such numbers are equally near to `x`, Python takes the even last digit
    // and the shortest format of Rust does not. The format with a given number of
    // digits rounds the exact value half to even, as Python does.
    let shortest = format!("{:e}", x.abs());
    let digit_total = shortest
        .bytes()
        .take_while(|byte| *byte != b'e')
        .filter(u8::is_ascii_digit)
        .count();
    let scientific = format!("{:.*e}", digit_total - 1, x.abs());
    let (mantissa, exponent) = scientific.split_once('e').expect("an exponent");
    let exponent: i32 = exponent.parse().expect("an integer exponent");
    let digits: String = mantissa.chars().filter(|character| *character != '.').collect();
    let body = if (-4..16).contains(&exponent) {
        let point = (exponent + 1).max(0) as usize;
        if exponent < 0 {
            format!("0.{}{}", "0".repeat((-exponent - 1) as usize), digits)
        } else if digits.len() <= point {
            format!("{}{}.0", digits, "0".repeat(point - digits.len()))
        } else {
            format!("{}.{}", &digits[..point], &digits[point..])
        }
    } else {
        let sign = if exponent < 0 { '-' } else { '+' };
        if digits.len() == 1 {
            format!("{}e{}{:02}", digits, sign, exponent.abs())
        } else {
            format!("{}.{}e{}{:02}", &digits[..1], &digits[1..], sign, exponent.abs())
        }
    };
    if x.is_sign_negative() {
        format!("-{body}")
    } else {
        body
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::{Context, Decimal, DecimalError, Rounding};
    use pyo3::exceptions::{PyArithmeticError, PyNotImplementedError, PyValueError, PyZeroDivisionError};
    use pyo3::prelude::*;

    /// The Python exception class that `decimal` raises for the same error.
    pub fn error(error: DecimalError) -> PyErr {
        match error {
            DecimalError::Syntax => PyArithmeticError::new_err("invalid decimal text"),
            DecimalError::DivisionByZero => PyZeroDivisionError::new_err("decimal division by zero"),
            DecimalError::InvalidOperation => PyArithmeticError::new_err("invalid decimal operation"),
            DecimalError::Overflow => PyArithmeticError::new_err("decimal overflow"),
            DecimalError::Unsupported(what) => PyNotImplementedError::new_err(what),
        }
    }

    pub fn parse(text: &str) -> PyResult<Decimal> {
        text.parse().map_err(error)
    }

    pub fn rounding(name: &str) -> PyResult<Rounding> {
        Ok(match name {
            "ROUND_DOWN" => Rounding::Down,
            "ROUND_HALF_UP" => Rounding::HalfUp,
            "ROUND_HALF_EVEN" => Rounding::HalfEven,
            "ROUND_CEILING" => Rounding::Ceiling,
            "ROUND_FLOOR" => Rounding::Floor,
            _ => return Err(PyValueError::new_err("unknown rounding mode")),
        })
    }

    fn context(prec: u32, mode: &str) -> PyResult<Context> {
        Ok(Context {
            prec,
            rounding: rounding(mode)?,
        })
    }

    /// `str(Decimal(a))`.
    #[pyfunction]
    fn dec_parse(a: &str) -> PyResult<String> {
        Ok(parse(a)?.to_string())
    }

    /// `str(Decimal(a) <op> Decimal(b))` for `add`, `sub`, `mul` and `div`.
    #[pyfunction]
    fn dec_binary(op: &str, a: &str, b: &str, prec: u32, mode: &str) -> PyResult<String> {
        let (a, b, ctx) = (parse(a)?, parse(b)?, context(prec, mode)?);
        let result = match op {
            "add" => a.add(&b, &ctx),
            "sub" => a.sub(&b, &ctx),
            "mul" => a.mul(&b, &ctx),
            "div" => a.div(&b, &ctx),
            _ => return Err(PyValueError::new_err("unknown operation")),
        };
        Ok(result.map_err(error)?.to_string())
    }

    /// `str(-Decimal(a))`.
    #[pyfunction]
    fn dec_neg(a: &str, prec: u32, mode: &str) -> PyResult<String> {
        Ok(parse(a)?.neg(&context(prec, mode)?).map_err(error)?.to_string())
    }

    /// `str(Decimal(a) ** n)`.
    #[pyfunction]
    fn dec_pow(a: &str, n: i64, prec: u32, mode: &str) -> PyResult<String> {
        Ok(parse(a)?.powi(n, &context(prec, mode)?).map_err(error)?.to_string())
    }

    /// `str(Decimal(a).quantize(Decimal((0, (1,), exponent)), rounding=quantize_mode))`.
    #[pyfunction]
    fn dec_quantize(a: &str, exponent: i64, quantize_mode: &str, prec: u32, mode: &str) -> PyResult<String> {
        let result = parse(a)?.quantize(exponent, rounding(quantize_mode)?, &context(prec, mode)?);
        Ok(result.map_err(error)?.to_string())
    }

    /// `str(Decimal(a).to_integral_value(rounding=mode))`.
    #[pyfunction]
    fn dec_to_integral(a: &str, mode: &str) -> PyResult<String> {
        Ok(parse(a)?.to_integral_value(rounding(mode)?).to_string())
    }

    /// -1, 0 or 1 for `Decimal(a)` less than, equal to or greater than `Decimal(b)`.
    #[pyfunction]
    fn dec_compare(a: &str, b: &str) -> PyResult<i8> {
        Ok(parse(a)?.compare(&parse(b)?) as i8)
    }

    /// The text of `int(Decimal(a))`, `math.ceil(...)` or `math.floor(...)`.
    #[pyfunction]
    fn dec_int(a: &str, how: &str) -> PyResult<String> {
        let a = parse(a)?;
        let result = match how {
            "int" => a.to_bigint(),
            "ceil" => a.ceil(),
            "floor" => a.floor(),
            _ => return Err(PyValueError::new_err("unknown conversion")),
        };
        Ok(result.map_err(error)?.to_string())
    }

    /// `float(Decimal(a))`.
    #[pyfunction]
    fn dec_float(a: &str) -> PyResult<f64> {
        Ok(parse(a)?.to_f64())
    }

    /// `(str(max(a, b)), str(min(a, b)))` with the builtin functions of Python.
    #[pyfunction]
    fn dec_max_min(a: &str, b: &str) -> PyResult<(String, String)> {
        let (a, b) = (parse(a)?, parse(b)?);
        Ok((Decimal::py_max(&a, &b).to_string(), Decimal::py_min(&a, &b).to_string()))
    }

    /// `repr(x)` of a Python float.
    #[pyfunction]
    fn float_repr(x: f64) -> String {
        super::float_repr(x)
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_function(wrap_pyfunction!(dec_parse, m)?)?;
        m.add_function(wrap_pyfunction!(dec_binary, m)?)?;
        m.add_function(wrap_pyfunction!(dec_neg, m)?)?;
        m.add_function(wrap_pyfunction!(dec_pow, m)?)?;
        m.add_function(wrap_pyfunction!(dec_quantize, m)?)?;
        m.add_function(wrap_pyfunction!(dec_to_integral, m)?)?;
        m.add_function(wrap_pyfunction!(dec_compare, m)?)?;
        m.add_function(wrap_pyfunction!(dec_int, m)?)?;
        m.add_function(wrap_pyfunction!(dec_float, m)?)?;
        m.add_function(wrap_pyfunction!(dec_max_min, m)?)?;
        m.add_function(wrap_pyfunction!(float_repr, m)?)?;
        Ok(())
    }
}
