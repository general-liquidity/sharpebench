//! Paired binary comparisons: the exact McNemar tail, the Tango (1998) score
//! test for a difference of paired proportions, and Holm's step-down with a
//! strict acceptance rule.
//!
//! Ported unchanged in arithmetic from SharpeVal's `sharpeval-core`
//! (`src/comparison/exact.rs`, `tango.rs`, `holm.rs` and `params.rs` at
//! commit `efb21eac`), which implements the `paired_binary_v1` comparison
//! policy of its specification SE-14/15. Every expression keeps the operation
//! order of that specification's reference implementation, and
//! `tests/se15_paired_binary_boundaries.rs` checks the results against its
//! reference fixtures.
//!
//! A paired table has `n` evaluable pairs. `wins` counts pairs where only the
//! candidate passed (`n10`) and `losses` pairs where only the baseline passed
//! (`n01`).
//!
//! # Holm here and Holm in `sharpebench-core`
//!
//! [`holm_exact`] and [`holm_z`] accept a member only while its adjusted
//! p-value is strictly below alpha (`p < alpha`), or its statistic strictly
//! above the critical value (`Z > threshold`). The forecast comparison in
//! `sharpebench-core` (`forecast.rs`, `holm_adjust`) accepts at equality
//! (`adjusted <= alpha`). Both count a withheld member in the family size.
//! For exact rationals the two rules differ only when an adjusted p-value
//! equals alpha exactly (fixture H01: `4 x 1/64 = 1/16` at alpha 0.0625). The
//! forecast Holm multiplies in floating point, so rounding there can also move
//! a value across alpha. The strict rule is conservative at that point and makes the
//! p-value rule and the bound rule agree. `sharpebench-core` keeps its `<=`;
//! nothing in this module changes what it reports.

use std::cmp::Ordering;
use std::fmt;

use crate::stats::norm_ppf;
use crate::validation::StatisticalError;

/// The lower end of [`norm_ppf`]'s central branch. A one-sided alpha below it
/// would put the single-claim critical value `norm_ppf(1 - alpha)` in the tail
/// branch. [`holm_z`]'s stricter levels `1 - alpha / k` for `k >= 2` can still
/// fall in the tail branch.
pub const ALPHA_MIN: f64 = 0.02425;
/// The largest one-sided alpha a comparison may declare.
pub const ALPHA_MAX: f64 = 0.2;

/// A one-sided significance level in `[ALPHA_MIN, ALPHA_MAX]`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Alpha(f64);

impl Alpha {
    /// `None` outside `[ALPHA_MIN, ALPHA_MAX]` or for NaN.
    pub fn new(value: f64) -> Option<Self> {
        (ALPHA_MIN..=ALPHA_MAX)
            .contains(&value)
            .then_some(Self(value))
    }

    /// The level.
    pub fn get(self) -> f64 {
        self.0
    }
}

/// A non-inferiority margin in the open interval `(0, 1)`.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
pub struct Margin(f64);

impl Margin {
    /// `None` outside `(0, 1)` or for NaN.
    pub fn new(value: f64) -> Option<Self> {
        (value > 0.0 && value < 1.0).then_some(Self(value))
    }

    /// The margin.
    pub fn get(self) -> f64 {
        self.0
    }
}

/// The largest discordant-pair count the exact tail accepts. Every p-value it
/// yields is at least `2^-1022`, the smallest normal f64, so rounding it for
/// display is a single correctly rounded step.
pub const MAX_EXACT_DISCORDANT: u32 = 1022;

/// A natural number in base 2^32, least significant limb first, with no zero
/// limb at the top (zero is the empty vector).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Natural {
    limbs: Vec<u32>,
}

fn trim(limbs: &mut Vec<u32>) {
    // inv: every limb above the current length was zero.
    // term: the length strictly decreases each pop.
    while limbs.last() == Some(&0) {
        limbs.pop();
    }
}

impl Natural {
    fn from_u64(value: u64) -> Self {
        let mut limbs = vec![value as u32, (value >> 32) as u32];
        trim(&mut limbs);
        Self { limbs }
    }

    fn is_zero(&self) -> bool {
        self.limbs.is_empty()
    }

    /// The number of significant bits; 0 for zero.
    fn bit_len(&self) -> u32 {
        match self.limbs.last() {
            None => 0,
            Some(top) => (self.limbs.len() as u32 - 1) * 32 + (32 - top.leading_zeros()),
        }
    }

    /// The count of trailing zero bits; 0 for zero.
    fn trailing_zeros(&self) -> u32 {
        // inv: limbs[..i] are all zero.
        // term: i increases to at most limbs.len().
        for (i, limb) in self.limbs.iter().enumerate() {
            if *limb != 0 {
                return i as u32 * 32 + limb.trailing_zeros();
            }
        }
        0
    }

    fn add(&self, other: &Self) -> Self {
        let width = self.limbs.len().max(other.limbs.len());
        let mut limbs = Vec::with_capacity(width + 1);
        let mut carry = 0u64;
        // inv: limbs holds the low i limbs of self + other; carry is 0 or 1.
        // term: i increases to width.
        for i in 0..width {
            let a = u64::from(self.limbs.get(i).copied().unwrap_or(0));
            let b = u64::from(other.limbs.get(i).copied().unwrap_or(0));
            let sum = a + b + carry;
            limbs.push(sum as u32);
            carry = sum >> 32;
        }
        limbs.push(carry as u32);
        trim(&mut limbs);
        Self { limbs }
    }

    fn mul_small(&self, factor: u32) -> Self {
        let mut limbs = Vec::with_capacity(self.limbs.len() + 1);
        let mut carry = 0u64;
        // inv: limbs holds the low i limbs of self * factor; carry < 2^32.
        // term: one step per limb.
        for limb in &self.limbs {
            let product = u64::from(*limb) * u64::from(factor) + carry;
            limbs.push(product as u32);
            carry = product >> 32;
        }
        limbs.push(carry as u32);
        trim(&mut limbs);
        Self { limbs }
    }

    /// Quotient and remainder by a non-zero divisor.
    fn div_small(&self, divisor: u32) -> (Self, u32) {
        let mut limbs = vec![0; self.limbs.len()];
        let mut remainder = 0u64;
        // inv: remainder < divisor, and limbs[i..] hold the quotient of the
        // high limbs processed so far.
        // term: i decreases to 0.
        for i in (0..self.limbs.len()).rev() {
            let current = (remainder << 32) | u64::from(self.limbs[i]);
            limbs[i] = (current / u64::from(divisor)) as u32;
            remainder = current % u64::from(divisor);
        }
        trim(&mut limbs);
        (Self { limbs }, remainder as u32)
    }

    fn shl(&self, bits: u32) -> Self {
        if self.is_zero() {
            return self.clone();
        }
        let words = (bits / 32) as usize;
        let rem = bits % 32;
        let mut limbs = vec![0; words];
        if rem == 0 {
            limbs.extend_from_slice(&self.limbs);
        } else {
            let mut carry = 0u32;
            // inv: carry holds the bits shifted out of the previous limb.
            for limb in &self.limbs {
                limbs.push((limb << rem) | carry);
                carry = limb >> (32 - rem);
            }
            limbs.push(carry);
            trim(&mut limbs);
        }
        Self { limbs }
    }

    fn shr(&self, bits: u32) -> Self {
        let words = (bits / 32) as usize;
        let rem = bits % 32;
        let source = self.limbs.get(words..).unwrap_or(&[]);
        let mut limbs = Vec::with_capacity(source.len());
        // inv: limbs[..i] hold bits [32 i, 32 i + 32) of self >> bits.
        for i in 0..source.len() {
            let low = source[i] >> rem;
            let high = match (rem, source.get(i + 1)) {
                (0, _) | (_, None) => 0,
                (_, Some(next)) => next << (32 - rem),
            };
            limbs.push(low | high);
        }
        trim(&mut limbs);
        Self { limbs }
    }

    /// The low 64 bits.
    fn low_u64(&self) -> u64 {
        let low = u64::from(self.limbs.first().copied().unwrap_or(0));
        let high = u64::from(self.limbs.get(1).copied().unwrap_or(0));
        low | (high << 32)
    }

    fn to_decimal(&self) -> String {
        const CHUNK: u32 = 1_000_000_000;
        let mut chunks = Vec::new();
        let mut rest = self.clone();
        // inv: self = rest * CHUNK^len(chunks) + the value of chunks.
        // term: rest strictly decreases (it is divided by CHUNK > 1).
        while !rest.is_zero() {
            let (quotient, remainder) = rest.div_small(CHUNK);
            debug_assert!(quotient < rest, "decimal chunk division must make progress");
            chunks.push(remainder);
            rest = quotient;
        }
        let Some((top, lower)) = chunks.split_last() else {
            return "0".to_string();
        };
        let mut out = top.to_string();
        for chunk in lower.iter().rev() {
            out.push_str(&format!("{chunk:09}"));
        }
        out
    }
}

impl Ord for Natural {
    fn cmp(&self, other: &Self) -> Ordering {
        self.limbs
            .len()
            .cmp(&other.limbs.len())
            .then_with(|| self.limbs.iter().rev().cmp(other.limbs.iter().rev()))
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `2^k` for `k` in `[-1022, 1023]`, built from its bits.
fn pow2(k: i32) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// An exact probability `numerator / 2^exponent`, in lowest terms.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExactProbability {
    numerator: Natural,
    exponent: u32,
}

impl ExactProbability {
    /// The probability 1.
    pub fn one() -> Self {
        Self::reduced(Natural::from_u64(1), 0)
    }

    fn reduced(numerator: Natural, exponent: u32) -> Self {
        // Zero is 0/1, as Python's Fraction writes it.
        let shift = if numerator.is_zero() {
            exponent
        } else {
            numerator.trailing_zeros().min(exponent)
        };
        Self {
            numerator: numerator.shr(shift),
            exponent: exponent - shift,
        }
    }

    /// `k` times this value, in lowest terms.
    ///
    /// Refused with [`ProbabilityAboveOne`] when the product exceeds 1: an
    /// integer multiple of a probability is not a probability, and this type
    /// holds only values in `[0, 1]`. A caller whose formula caps at 1, such
    /// as Holm's `min(1, ...)`, applies the cap itself on the refusal.
    pub fn times(&self, k: u32) -> Result<Self, ProbabilityAboveOne> {
        let product = Self::reduced(self.numerator.mul_small(k), self.exponent);
        if product > Self::one() {
            return Err(ProbabilityAboveOne {
                factor: k,
                value: product.to_wire(),
            });
        }
        Ok(product)
    }

    /// The base-2 logarithm of the reduced denominator.
    pub fn denominator_log2(&self) -> u32 {
        self.exponent
    }

    /// The wire form `"numerator/denominator"` in lowest terms, as Python's
    /// `str(Fraction)` writes it, so `1` is `"1/1"`.
    pub fn to_wire(&self) -> String {
        let denominator = Natural::from_u64(1).shl(self.exponent);
        format!(
            "{}/{}",
            self.numerator.to_decimal(),
            denominator.to_decimal()
        )
    }

    /// The nearest f64, ties to even: one correctly rounded step.
    pub fn to_f64(&self) -> f64 {
        let len = self.numerator.bit_len();
        let scaled = if len <= 64 {
            self.numerator.low_u64() as f64
        } else {
            let dropped = len - 64;
            let mut top = self.numerator.shr(dropped).low_u64();
            // A sticky bit: any dropped one makes a halfway case round up.
            if self.numerator.trailing_zeros() < dropped {
                top |= 1;
            }
            top as f64 * pow2(dropped as i32)
        };
        scaled * pow2(-(self.exponent as i32))
    }

    /// Whether this value is strictly below `alpha`, compared with alpha's
    /// exact binary value.
    pub fn is_below(&self, alpha: Alpha) -> bool {
        let bits = alpha.get().to_bits();
        let mantissa = (bits & ((1 << 52) - 1)) | (1 << 52);
        // alpha = mantissa * 2^power; Alpha guarantees a positive normal.
        let power = ((bits >> 52) & 0x7ff) as i64 - 1075;
        // self < alpha  <=>  numerator < mantissa * 2^(power + exponent).
        let shift = power + i64::from(self.exponent);
        let up = shift.max(0) as u32;
        let down = (-shift).max(0) as u32;
        self.numerator.shl(down) < Natural::from_u64(mantissa).shl(up)
    }
}

impl Ord for ExactProbability {
    fn cmp(&self, other: &Self) -> Ordering {
        let common = self.exponent.max(other.exponent);
        self.numerator
            .shl(common - self.exponent)
            .cmp(&other.numerator.shl(common - other.exponent))
    }
}

impl PartialOrd for ExactProbability {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ExactProbability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_wire())
    }
}

/// [`ExactProbability::times`] was refused: the product exceeds 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbabilityAboveOne {
    /// The factor offered.
    pub factor: u32,
    /// The exact product, in the wire form `"numerator/denominator"`.
    pub value: String,
}

impl fmt::Display for ProbabilityAboveOne {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} times the probability is {}, above 1",
            self.factor, self.value
        )
    }
}

impl std::error::Error for ProbabilityAboveOne {}

/// The discordant count exceeds [`MAX_EXACT_DISCORDANT`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExactLimitExceeded {
    /// The discordant pairs offered.
    pub discordant: u64,
    /// The largest count the exact tail accepts.
    pub limit: u32,
}

impl fmt::Display for ExactLimitExceeded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} discordant pairs exceed the exact McNemar limit of {}",
            self.discordant, self.limit
        )
    }
}

impl std::error::Error for ExactLimitExceeded {}

/// The exact one-sided McNemar p-value for "candidate better":
/// `P(X >= wins)` for `X ~ Binomial(wins + losses, 1/2)`.
///
/// With no discordant pair the value is 1. Refused when `wins + losses`
/// exceeds [`MAX_EXACT_DISCORDANT`].
pub fn mcnemar_exact_upper(wins: u32, losses: u32) -> Result<ExactProbability, ExactLimitExceeded> {
    let discordant = u64::from(wins) + u64::from(losses);
    if discordant > u64::from(MAX_EXACT_DISCORDANT) {
        return Err(ExactLimitExceeded {
            discordant,
            limit: MAX_EXACT_DISCORDANT,
        });
    }
    let n = wins + losses;
    let mut coefficient = Natural::from_u64(1);
    // inv: coefficient = C(n, j) at the top of iteration j.
    // term: j increases to wins.
    for j in 0..wins {
        coefficient = coefficient.mul_small(n - j).div_small(j + 1).0;
    }
    let mut tail = coefficient.clone();
    // inv: at the top of iteration j, coefficient = C(n, j) and
    // tail = sum_{i = wins}^{j} C(n, i).
    // term: j increases to n.
    for j in wins..n {
        coefficient = coefficient.mul_small(n - j).div_small(j + 1).0;
        tail = tail.add(&coefficient);
    }
    Ok(ExactProbability::reduced(tail, n))
}

fn check_table(wins: u32, losses: u32, n: u32) -> Result<(), StatisticalError> {
    if n == 0 {
        return Err(StatisticalError::InsufficientObservations {
            required: 1,
            actual: 0,
        });
    }
    if u64::from(wins) + u64::from(losses) > u64::from(n) {
        return Err(StatisticalError::InvalidParameter {
            name: "wins + losses",
            requirement: "must not exceed n",
        });
    }
    Ok(())
}

fn restricted_p01(wins: f64, losses: f64, n: f64, d0: f64) -> f64 {
    let a = 2.0 * n;
    let b = -(wins + losses) + (2.0 * n - wins + losses) * d0;
    let c = -losses * d0 * (1.0 - d0);
    let disc = b * b - 4.0 * a * c;
    (disc.max(0.0).sqrt() - b) / (2.0 * a)
}

fn statistic(wins: f64, losses: f64, n: f64, d0: f64) -> f64 {
    let q = restricted_p01(wins, losses, n, d0);
    let var = n * (2.0 * q + d0 - d0 * d0);
    let num = wins - losses - n * d0;
    if var <= 0.0 {
        // Only on the boundary of the parameter space: the statistic is then
        // signed infinity, or zero when the numerator vanishes too.
        if num == 0.0 {
            return 0.0;
        }
        return f64::INFINITY.copysign(num);
    }
    num / var.sqrt()
}

/// The Tango score statistic `Z(d0)` for `H0: p10 - p01 = d0`.
///
/// For a null `delta = p10 - p01 = d0`, the restricted maximum likelihood
/// estimate of `p01` is the non-negative root of `2n q^2 + B q + C = 0` with
/// `B = -(w + l) + (2n - w + l) d0` and `C = -l d0 (1 - d0)`, and
/// `Z(d0) = (w - l - n d0) / sqrt(n (2q + d0 - d0^2))`. Non-inferiority at
/// margin `m` reads `Z(-m)` against [`tango_z_critical`].
///
/// Errors when `n` is 0, when `wins + losses > n`, or when `d0` is not a
/// finite value in `(-1, 1)`.
pub fn tango_z(wins: u32, losses: u32, n: u32, d0: f64) -> Result<f64, StatisticalError> {
    check_table(wins, losses, n)?;
    if !(d0 > -1.0 && d0 < 1.0) {
        return Err(StatisticalError::InvalidParameter {
            name: "d0",
            requirement: "must be finite and in (-1, 1)",
        });
    }
    Ok(statistic(
        f64::from(wins),
        f64::from(losses),
        f64::from(n),
        d0,
    ))
}

const BISECTION_STEPS: usize = 200;

fn bound(wins: f64, losses: f64, n: f64, target: f64) -> f64 {
    let (mut lo, mut hi) = (-1.0 + 1e-15, 1.0 - 1e-15);
    // inv: statistic(lo) > target >= statistic(hi), since Z is non-increasing
    // in d0; the bracket [lo, hi] holds the crossing.
    // term: a fixed number of halvings.
    for _ in 0..BISECTION_STEPS {
        let mid = 0.5 * (lo + hi);
        if statistic(wins, losses, n, mid) > target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    0.5 * (lo + hi)
}

/// The score confidence bounds: the `d0` where `Z(d0) = +z` (lower) and
/// `Z(d0) = -z` (upper), by bisection on `(-1, 1)`. For display; a
/// non-inferiority decision compares `Z(-m)` with `z`.
///
/// Errors when `n` is 0, when `wins + losses > n`, or when `z` is not finite
/// and positive.
pub fn tango_bounds(
    wins: u32,
    losses: u32,
    n: u32,
    z: f64,
) -> Result<(f64, f64), StatisticalError> {
    check_table(wins, losses, n)?;
    if !(z > 0.0 && z.is_finite()) {
        return Err(StatisticalError::InvalidParameter {
            name: "z",
            requirement: "must be finite and positive",
        });
    }
    let (w, l, n) = (f64::from(wins), f64::from(losses), f64::from(n));
    Ok((bound(w, l, n, z), bound(w, l, n, -z)))
}

/// The one-sided critical value `norm_ppf(1 - alpha)` from the frozen
/// [`norm_ppf`]. Alpha's range keeps it in the central branch.
pub fn tango_z_critical(alpha: Alpha) -> f64 {
    norm_ppf(1.0 - alpha.get())
}

/// The smallest unit count at which an all-concordant table can pass
/// non-inferiority: `floor(z^2 (1 - m) / m) + 1`.
pub fn noninferiority_design_floor(margin: Margin, alpha: Alpha) -> u64 {
    let z = tango_z_critical(alpha);
    let m = margin.get();
    (z * z * (1.0 - m) / m).floor() as u64 + 1
}

/// Holm over exact p-values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HolmExact {
    /// Adjusted p-values in declaration order; `None` for a withheld member.
    pub adjusted: Vec<Option<ExactProbability>>,
    /// Whether each member's claim is accepted.
    pub rejected: Vec<bool>,
}

/// Holm step-down on exact p-values: adjusted
/// `p_(j) = min(1, max_{i <= j} (K - i) p_(i))` (0-based), accepted in order
/// while adjusted `p < alpha`.
///
/// Every declared member counts in the family size `K`, including one
/// withheld for insufficient data (`None`). Ties keep declaration order.
pub fn holm_exact(pvalues: &[Option<ExactProbability>], alpha: Alpha) -> HolmExact {
    let family = pvalues.len();
    let mut order: Vec<(usize, &ExactProbability)> = pvalues
        .iter()
        .enumerate()
        .filter_map(|(i, p)| p.as_ref().map(|p| (i, p)))
        .collect();
    // Stable: equal p-values keep declaration order.
    order.sort_by(|a, b| a.1.cmp(b.1));
    let mut adjusted = vec![None; family];
    let mut rejected = vec![false; family];
    let mut prior: Option<ExactProbability> = None;
    let mut open = true;
    // inv: prior is the largest adjusted value so far (monotone), and open is
    // true exactly while every earlier member was accepted.
    // term: one step per available member.
    for (rank, (index, p)) in order.into_iter().enumerate() {
        // Holm's min(1, ...) applied to the scaled value: prior is already at
        // most 1, so min(1, max(prior, scaled)) = max(prior, min(1, scaled)).
        let scaled = p
            .times((family - rank) as u32)
            .unwrap_or_else(|_| ExactProbability::one());
        let value = match prior {
            Some(prior) => prior.max(scaled),
            None => scaled,
        };
        open = open && value.is_below(alpha);
        rejected[index] = open;
        adjusted[index] = Some(value.clone());
        prior = Some(value);
    }
    HolmExact { adjusted, rejected }
}

/// Holm for non-inferiority, in Z space.
#[derive(Debug, Clone, PartialEq)]
pub struct HolmZ {
    /// The critical value each member was compared with; `None` if withheld.
    pub thresholds: Vec<Option<f64>>,
    /// Whether each member's claim is accepted.
    pub rejected: Vec<bool>,
}

/// Holm in Z space: sort `Z(-m)` descending; step `j` (0-based) accepts while
/// `Z_(j) > norm_ppf(1 - alpha / (K - j))`. No p-value passes through
/// `norm_cdf`.
///
/// Every declared member counts in the family size `K`, including a withheld
/// one (`None`). Ties keep declaration order. A NaN statistic sorts first,
/// fails its threshold and so rejects nothing in the family: it fails closed,
/// but silently, so callers pass only finite statistics ([`tango_z`] never
/// returns NaN).
///
/// The thresholds use the frozen Acklam [`norm_ppf`], which differs from an
/// exact inverse normal by about 1.5e-9; a statistic inside that gap can be
/// decided differently by an implementation that uses the exact quantile.
pub fn holm_z(z_at_margin: &[Option<f64>], alpha: Alpha) -> HolmZ {
    let family = z_at_margin.len();
    let mut order: Vec<(usize, f64)> = z_at_margin
        .iter()
        .enumerate()
        .filter_map(|(i, z)| z.map(|z| (i, z)))
        .collect();
    // Stable: equal statistics keep declaration order.
    order.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut thresholds = vec![None; family];
    let mut rejected = vec![false; family];
    let mut open = true;
    // inv: open is true exactly while every earlier member was accepted.
    // term: one step per available member.
    for (rank, (index, z)) in order.into_iter().enumerate() {
        let level = 1.0 - alpha.get() / (family - rank) as f64;
        let threshold = norm_ppf(level);
        open = open && z > threshold;
        rejected[index] = open;
        thresholds[index] = Some(threshold);
    }
    HolmZ {
        thresholds,
        rejected,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SplitMix64, for deterministic sweeps in place of property tests.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }

        fn unit(&mut self) -> f64 {
            (self.next() >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    fn natural(value: u128) -> Natural {
        let mut limbs: Vec<u32> = (0..4).map(|i| (value >> (32 * i)) as u32).collect();
        trim(&mut limbs);
        Natural { limbs }
    }

    fn value(n: &Natural) -> u128 {
        n.limbs
            .iter()
            .rev()
            .fold(0u128, |acc, limb| (acc << 32) | u128::from(*limb))
    }

    fn binomial(n: u32, k: u32) -> u128 {
        (0..k).fold(1u128, |c, j| c * u128::from(n - j) / u128::from(j + 1))
    }

    /// The exact tail with u128 arithmetic, for n <= 100.
    fn tail_u128(wins: u32, losses: u32) -> (u128, u32) {
        let n = wins + losses;
        ((wins..=n).map(|j| binomial(n, j)).sum(), n)
    }

    fn alpha(x: f64) -> Alpha {
        Alpha::new(x).expect("alpha in range")
    }

    fn margin(x: f64) -> Margin {
        Margin::new(x).expect("margin")
    }

    fn p(wins: u32, losses: u32) -> ExactProbability {
        mcnemar_exact_upper(wins, losses).expect("exact")
    }

    #[test]
    fn alpha_and_margin_boundaries_admit_exactly_their_ranges() {
        assert_eq!(Alpha::new(ALPHA_MIN).map(Alpha::get), Some(ALPHA_MIN));
        assert_eq!(Alpha::new(ALPHA_MAX).map(Alpha::get), Some(ALPHA_MAX));
        assert_eq!(Alpha::new(0.025).map(Alpha::get), Some(0.025));
        for bad in [
            0.0242499,
            0.2000001,
            0.0,
            -0.05,
            1.0,
            f64::NAN,
            f64::INFINITY,
        ] {
            assert_eq!(Alpha::new(bad), None, "{bad}");
        }
        assert_eq!(Margin::new(0.05).map(Margin::get), Some(0.05));
        assert_eq!(Margin::new(1e-12).map(Margin::get), Some(1e-12));
        assert_eq!(Margin::new(0.999).map(Margin::get), Some(0.999));
        for bad in [0.0, 1.0, -0.1, 1.5, f64::NAN] {
            assert_eq!(Margin::new(bad), None, "{bad}");
        }
    }

    #[test]
    fn natural_arithmetic_matches_u128() {
        let mut rng = Rng(0x5EED_0001);
        for _ in 0..4000 {
            let (a, b) = (rng.next(), rng.next());
            let k = (rng.next() as u32).max(1);
            let s = rng.below(60) as u32;
            let (x, y) = (natural(u128::from(a)), natural(u128::from(b)));
            assert_eq!(value(&x.add(&y)), u128::from(a) + u128::from(b));
            assert_eq!(x.add(&y), natural(u128::from(a) + u128::from(b)));
            assert_eq!(x.mul_small(k), natural(u128::from(a) * u128::from(k)));
            let (q, r) = x.div_small(k);
            assert_eq!(q, natural(u128::from(a / u64::from(k))));
            assert_eq!(r, (a % u64::from(k)) as u32);
            assert_eq!(x.shl(s), natural(u128::from(a) << s));
            assert_eq!(x.shr(s), natural(u128::from(a >> s)));
            assert_eq!(x.bit_len(), 64 - a.leading_zeros());
            assert_eq!(x.low_u64(), a);
            assert_eq!(x.to_decimal(), a.to_string());
            assert_eq!(x.cmp(&y), a.cmp(&b));
            assert_eq!(x.partial_cmp(&y), Some(a.cmp(&b)));
            if a != 0 {
                assert_eq!(x.trailing_zeros(), a.trailing_zeros());
            }
        }
    }

    #[test]
    fn wide_naturals_shift_and_print_like_u128() {
        let mut rng = Rng(0x5EED_0002);
        for _ in 0..4000 {
            let a = (u128::from(rng.next()) << 64) | u128::from(rng.next());
            // Sparse values exercise whole zero limbs.
            let a = if rng.below(4) == 0 {
                a >> rng.below(128)
            } else {
                a
            };
            let s = rng.below(96) as u32;
            let x = natural(a);
            assert_eq!(x.shr(s), natural(a >> s));
            assert_eq!(x.to_decimal(), a.to_string());
            assert_eq!(x.bit_len(), 128 - a.leading_zeros());
            if a != 0 {
                assert_eq!(x.trailing_zeros(), a.trailing_zeros());
            }
            if s < 128 && a.leading_zeros() >= s {
                assert_eq!(x.shl(s), natural(a << s));
            }
        }
    }

    #[test]
    fn to_f64_is_correctly_rounded() {
        let mut rng = Rng(0x5EED_0003);
        for _ in 0..4000 {
            let a = ((u128::from(rng.next()) << 64) | u128::from(rng.next())) >> rng.below(127);
            let a = a.max(1);
            let e = (rng.below(1000) as u32).max(128);
            let value = ExactProbability::reduced(natural(a), e);
            // u128 -> f64 rounds to nearest, ties to even; scaling by a power
            // of two is exact in the normal range.
            assert_eq!(value.to_f64(), a as f64 * pow2(-(e as i32)), "{a} {e}");
        }
    }

    #[test]
    fn the_exact_tail_matches_u128_arithmetic() {
        for wins in 0u32..50 {
            for losses in 0u32..50 {
                let value = p(wins, losses);
                let (numerator, exponent) = tail_u128(wins, losses);
                assert_eq!(
                    value,
                    ExactProbability::reduced(natural(numerator), exponent)
                );
                assert_eq!(
                    value.to_f64(),
                    numerator as f64 / 2f64.powi(exponent as i32)
                );
                assert!(value <= ExactProbability::one());
            }
        }
    }

    #[test]
    fn ordering_and_alpha_comparison_agree_with_rationals() {
        let mut rng = Rng(0x5EED_0004);
        for _ in 0..4000 {
            let a = rng.below((1 << 40) - 1) + 1;
            let b = rng.below((1 << 40) - 1) + 1;
            let (ea, eb) = (rng.below(60) as u32, rng.below(60) as u32);
            let (x, y) = (
                ExactProbability::reduced(natural(u128::from(a)), ea),
                ExactProbability::reduced(natural(u128::from(b)), eb),
            );
            let lhs = u128::from(a) << (60 - ea);
            let rhs = u128::from(b) << (60 - eb);
            assert_eq!(x.cmp(&y), lhs.cmp(&rhs));
            assert_eq!(x.partial_cmp(&y), Some(lhs.cmp(&rhs)));
        }
    }

    #[test]
    fn small_naturals_and_zero_behave() {
        let zero = Natural::from_u64(0);
        assert!(zero.is_zero());
        assert_eq!(zero.limbs, Vec::<u32>::new());
        assert_eq!(zero.bit_len(), 0);
        assert_eq!(zero.trailing_zeros(), 0);
        assert_eq!(zero.shl(40), zero);
        assert_eq!(zero.shr(3), zero);
        assert_eq!(zero.to_decimal(), "0");
        assert_eq!(zero.low_u64(), 0);
        assert_eq!(Natural::from_u64(5).mul_small(0), zero);
        assert_eq!(Natural::from_u64(1 << 40).limbs, vec![0, 256]);
        assert_eq!(natural(1u128 << 100).shr(130), zero);
        assert_eq!(natural(1_000_000_000).to_decimal(), "1000000000");
        assert_eq!(natural(1_000_000_007).to_decimal(), "1000000007");
        assert!(!Natural::from_u64(1).is_zero());
    }

    #[test]
    fn trailing_zeros_count_whole_zero_limbs() {
        assert_eq!(natural(1 << 40).trailing_zeros(), 40);
        assert_eq!(natural(1u128 << 100).trailing_zeros(), 100);
        assert_eq!(natural(3u128 << 64).trailing_zeros(), 64);
        assert_eq!(Natural::from_u64(1).shl(1000).trailing_zeros(), 1000);
    }

    #[test]
    fn a_dropped_one_bit_breaks_a_halfway_tie_upward() {
        // The top 64 bits, 2^63 + 2^10, sit exactly halfway between two
        // doubles and would round to even (down); the dropped low bit puts the
        // true value above halfway, so it must round up.
        let numerator = (((1u128 << 63) + (1 << 10)) << 2) + 1;
        let value = ExactProbability::reduced(natural(numerator), 200);
        assert_eq!(value.to_f64(), numerator as f64 * pow2(-200));
        assert_eq!(
            value.to_f64(),
            ((1u128 << 63) + (1 << 11)) as f64 * 4.0 * pow2(-200)
        );
        // Without the dropped bit the tie rounds to even.
        let even = ExactProbability::reduced(natural(((1u128 << 63) + (1 << 10)) << 2), 200);
        assert_eq!(even.to_f64(), (1u128 << 63) as f64 * 4.0 * pow2(-200));
    }

    #[test]
    fn fixture_pvalues_are_exact() {
        let cases = [
            (5, 0, "1/32", 0.03125),
            (6, 0, "1/64", 0.015625),
            (30, 8, "16217341/68719476736", 0.0002359933714615181),
            (0, 0, "1/1", 1.0),
            (6, 1, "1/16", 0.0625),
            (3, 3, "21/32", 0.65625),
            (0, 5, "1/1", 1.0),
        ];
        for (wins, losses, wire, float) in cases {
            let value = p(wins, losses);
            assert_eq!(value.to_wire(), wire, "{wins} {losses}");
            assert_eq!(value.to_string(), wire);
            assert_eq!(value.to_f64(), float, "{wins} {losses}");
        }
        assert_eq!(p(7, 1).denominator_log2(), 8);
    }

    #[test]
    fn the_largest_tail_is_exact_and_one_more_pair_is_refused_boundary() {
        let value = p(MAX_EXACT_DISCORDANT, 0);
        assert_eq!(value.denominator_log2(), MAX_EXACT_DISCORDANT);
        assert_eq!(value.to_f64(), f64::MIN_POSITIVE);
        let refused = mcnemar_exact_upper(MAX_EXACT_DISCORDANT, 1);
        assert_eq!(
            refused,
            Err(ExactLimitExceeded {
                discordant: 1023,
                limit: MAX_EXACT_DISCORDANT
            })
        );
        assert_eq!(
            refused.unwrap_err().to_string(),
            "1023 discordant pairs exceed the exact McNemar limit of 1022"
        );
        assert_eq!(
            mcnemar_exact_upper(u32::MAX, u32::MAX),
            Err(ExactLimitExceeded {
                discordant: 2 * u64::from(u32::MAX),
                limit: MAX_EXACT_DISCORDANT
            })
        );
        // A wide numerator exercises the sticky rounding path.
        let half = p(500, 500);
        let complement = p(501, 499);
        assert!(complement < half);
        // Python: float(Fraction(sum(comb(1000, j) for j >= 500), 2**1000)).
        assert_eq!(half.to_f64(), 0.5126125090891804);
    }

    #[test]
    fn alpha_comparison_is_strict_and_exact() {
        let value = p(5, 0); // 1/32
        assert!(!value.is_below(alpha(0.03125)));
        assert!(value.is_below(alpha(f64::from_bits(0.03125f64.to_bits() + 1))));
        assert!(!value.is_below(alpha(f64::from_bits(0.03125f64.to_bits() - 1))));
        assert!(value.is_below(alpha(0.2)));
        assert!(!value.is_below(alpha(0.025)));
        let q = p(6, 0); // 1/64
        assert!(q.is_below(alpha(0.025)));
        let tiny = p(40, 0);
        assert!(tiny.is_below(alpha(ALPHA_MIN)));
        assert!(!ExactProbability::one().is_below(alpha(0.2)));
    }

    #[test]
    fn times_scales_and_reduces() {
        let value = p(6, 0); // 1/64
        let times = |k| value.times(k).expect("at most 1");
        assert_eq!(times(4).to_wire(), "1/16");
        assert_eq!(times(3).to_wire(), "3/64");
        assert_eq!(times(64), ExactProbability::one());
        assert_eq!(times(0).to_wire(), "0/1");
        assert_eq!(times(0).to_f64(), 0.0);
        let refused = value.times(65).expect_err("above 1");
        assert_eq!(
            refused,
            ProbabilityAboveOne {
                factor: 65,
                value: "65/64".to_string(),
            }
        );
        assert_eq!(
            refused.to_string(),
            "65 times the probability is 65/64, above 1"
        );
    }

    #[test]
    fn scaling_never_leaves_the_unit_interval() {
        // A tail with no win is exactly 1, so any k above 1 would leave the
        // interval; larger tails cross 1 at k = 2^exponent / numerator.
        for wins in 0u32..12 {
            for losses in 0u32..12 {
                let value = p(wins, losses);
                for k in 0u32..=4100 {
                    let exact =
                        ExactProbability::reduced(value.numerator.mul_small(k), value.exponent);
                    match value.times(k) {
                        Ok(product) => {
                            assert_eq!(product, exact, "{wins} {losses} {k}");
                            assert!(product <= ExactProbability::one());
                        }
                        Err(refused) => {
                            assert!(exact > ExactProbability::one(), "{wins} {losses} {k}");
                            assert_eq!(refused.factor, k);
                            assert_eq!(refused.value, exact.to_wire());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn tango_fixture_values_reproduce_exactly() {
        let z = tango_z_critical(alpha(0.025));
        assert_eq!(z, 1.959963986120195);
        // F01: wins 30, losses 8, n 200, m 0.05.
        assert_eq!(tango_z(30, 8, 200, -0.05), Ok(4.864372183358204));
        let (lo, hi) = tango_bounds(30, 8, 200, z).expect("bounds");
        assert!((lo - 0.05237858497272038).abs() < 1e-12, "{lo}");
        assert!((hi - 0.17217489559692772).abs() < 1e-12, "{hi}");
        // F03, F06, F04.
        assert_eq!(tango_z(5, 40, 200, -0.05), Ok(-3.9815863028147027));
        assert_eq!(tango_z(15, 15, 200, -0.05), Ok(1.7648238920878818));
        assert_eq!(tango_z(0, 0, 200, -0.05), Ok(3.244428422615251));
        let (lo, hi) = tango_bounds(0, 0, 200, z).expect("bounds");
        assert!((lo + 0.018845326407080483).abs() < 1e-12);
        assert!((hi - 0.018845326407080476).abs() < 1e-12);
        // F08 and F09: one ulp-scale step of the margin flips the side.
        assert_eq!(
            tango_z(10, 12, 150, -0.07854114851601182),
            Ok(1.959966715434813)
        );
        assert_eq!(
            tango_z(10, 12, 150, -0.07854094851601182),
            Ok(1.9599612568046807)
        );
    }

    #[test]
    fn tango_bounds_match_the_reference_bisection_bit_for_bit() {
        // Values from the reference bisection. Tables whose bound sits at the
        // bracket edge pin the bracket and the comparison. A NaN entry is a
        // bound this case does not pin; the fixture test covers the others.
        let z = tango_z_critical(alpha(0.025));
        let cases = [
            ((0, 1, 1), (-0.9999999999999989, 0.5869013717740328)),
            ((1, 0, 1), (-0.586901371774033, 0.9999999999999989)),
            ((0, 5, 5), (-0.9999999999999989, f64::NAN)),
            ((5, 0, 5), (f64::NAN, 0.9999999999999989)),
        ];
        for ((w, l, n), (lo, hi)) in cases {
            let (got_lo, got_hi) = tango_bounds(w, l, n, z).expect("bounds");
            if !lo.is_nan() {
                assert_eq!(got_lo.to_bits(), lo.to_bits(), "{w} {l} {n}");
            }
            if !hi.is_nan() {
                assert_eq!(got_hi.to_bits(), hi.to_bits(), "{w} {l} {n}");
            }
        }
    }

    #[test]
    fn identical_arms_have_the_closed_form_lower_bound() {
        // -z^2 / (n + z^2) at n = 30.
        let z = tango_z_critical(alpha(0.025));
        let (lo, hi) = tango_bounds(0, 0, 30, z).expect("bounds");
        let expected = -z * z / (30.0 + z * z);
        assert!((lo - expected).abs() < 1e-12, "{lo} {expected}");
        assert!((hi + expected).abs() < 1e-12);
        assert!((lo + 0.1135).abs() < 1e-4);
    }

    #[test]
    fn the_boundary_of_the_parameter_space_is_signed_infinity_or_zero() {
        // Each table puts the restricted variance at exactly zero.
        assert_eq!(statistic(0.0, 0.0, 10.0, 0.0), 0.0);
        assert_eq!(statistic(3.0, 0.0, 3.0, 1.0), 0.0);
        assert_eq!(statistic(3.0, 0.0, 4.0, 1.0), f64::NEG_INFINITY);
        assert_eq!(statistic(0.0, 3.0, 4.0, -1.0), f64::INFINITY);
    }

    #[test]
    fn tango_boundaries_are_typed_errors() {
        assert_eq!(
            tango_z(0, 0, 0, 0.0),
            Err(StatisticalError::InsufficientObservations {
                required: 1,
                actual: 0
            })
        );
        assert!(matches!(
            tango_z(3, 3, 5, 0.0),
            Err(StatisticalError::InvalidParameter {
                name: "wins + losses",
                ..
            })
        ));
        assert_eq!(tango_z(3, 2, 5, 0.0).map(|z| z.is_finite()), Ok(true));
        assert!(tango_z(u32::MAX, u32::MAX, u32::MAX, 0.0).is_err());
        for d0 in [-1.0, 1.0, f64::NAN, 2.0, f64::NEG_INFINITY] {
            assert!(matches!(
                tango_z(1, 1, 5, d0),
                Err(StatisticalError::InvalidParameter { name: "d0", .. })
            ));
        }
        for z in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            assert!(matches!(
                tango_bounds(1, 1, 5, z),
                Err(StatisticalError::InvalidParameter { name: "z", .. })
            ));
        }
        assert!(tango_bounds(1, 1, 0, 1.0).is_err());
        assert!(tango_bounds(4, 2, 5, 1.0).is_err());
        assert!(tango_bounds(3, 2, 5, 1.0).is_ok());
    }

    #[test]
    fn design_floors_match_the_spec() {
        let a = alpha(0.025);
        assert_eq!(noninferiority_design_floor(margin(0.02), a), 189);
        assert_eq!(noninferiority_design_floor(margin(0.05), a), 73);
        assert_eq!(noninferiority_design_floor(margin(0.10), a), 35);
        assert_eq!(
            noninferiority_design_floor(margin(0.07854114851601182), a),
            46
        );
        assert_eq!(
            noninferiority_design_floor(margin(0.08468648598534198), a),
            42
        );
    }

    #[test]
    fn at_the_design_floor_identical_arms_pass_and_one_unit_fewer_cannot() {
        let a = alpha(0.025);
        let z = tango_z_critical(a);
        for m in [0.02, 0.05, 0.1, 0.2] {
            let floor = noninferiority_design_floor(margin(m), a) as u32;
            assert!(tango_z(0, 0, floor, -m).expect("z") > z, "{m}");
            assert!(tango_z(0, 0, floor - 1, -m).expect("z") <= z, "{m}");
        }
    }

    /// A paired table: n pairs, of which w + l <= n are discordant.
    fn table(rng: &mut Rng, max_n: u64) -> (u32, u32, u32) {
        let n = rng.below(max_n) + 1;
        let w = rng.below(n + 1);
        let l = rng.below(n - w + 1);
        (w as u32, l as u32, n as u32)
    }

    fn uniform(rng: &mut Rng, low: f64, high: f64) -> f64 {
        low + (high - low) * rng.unit()
    }

    #[test]
    fn z_is_non_increasing_in_d0() {
        let mut rng = Rng(0x5EED_0005);
        for _ in 0..3000 {
            let (w, l, n) = table(&mut rng, 60);
            let (a, b) = (
                uniform(&mut rng, -0.99, 0.99),
                uniform(&mut rng, -0.99, 0.99),
            );
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let z_lo = tango_z(w, l, n, lo).expect("z");
            let z_hi = tango_z(w, l, n, hi).expect("z");
            assert!(z_hi <= z_lo + 1e-9, "{z_lo} {z_hi}");
        }
    }

    #[test]
    fn swapping_arms_mirrors_the_statistic_and_the_bounds() {
        let mut rng = Rng(0x5EED_0006);
        for _ in 0..600 {
            let (w, l, n) = table(&mut rng, 80);
            let d0 = uniform(&mut rng, -0.95, 0.95);
            let forward = tango_z(w, l, n, d0).expect("z");
            let mirrored = tango_z(l, w, n, -d0).expect("z");
            assert!(
                (forward + mirrored).abs() <= 1e-9 * forward.abs().max(1.0),
                "{forward} {mirrored}"
            );
            let (lo, hi) = tango_bounds(w, l, n, 1.96).expect("bounds");
            let (mlo, mhi) = tango_bounds(l, w, n, 1.96).expect("bounds");
            assert!((lo + mhi).abs() < 1e-9 && (hi + mlo).abs() < 1e-9);
            assert!(lo <= hi);
        }
    }

    #[test]
    fn the_z_rule_agrees_with_the_bound_rule_away_from_the_margin() {
        let mut rng = Rng(0x5EED_0007);
        let z = tango_z_critical(alpha(0.025));
        for _ in 0..600 {
            let (w, l, n) = table(&mut rng, 300);
            let m = uniform(&mut rng, 0.02, 0.2);
            let at = tango_z(w, l, n, -m).expect("z");
            let (lo, hi) = tango_bounds(w, l, n, z).expect("bounds");
            if (lo + m).abs() > 1e-9 {
                assert_eq!(at > z, lo > -m);
            }
            if (hi + m).abs() > 1e-9 {
                assert_eq!(at < -z, hi < -m);
            }
        }
    }

    #[test]
    fn the_restricted_estimate_lies_in_its_range() {
        let mut rng = Rng(0x5EED_0008);
        for _ in 0..3000 {
            let (w, l, n) = table(&mut rng, 40);
            let d0 = uniform(&mut rng, -0.99, 0.99);
            let q = restricted_p01(f64::from(w), f64::from(l), f64::from(n), d0);
            assert!(
                q >= (-d0).max(0.0) - 1e-12 && q <= (1.0 - d0) / 2.0 + 1e-12,
                "{q}"
            );
        }
    }

    #[test]
    fn h01_adjusted_equal_to_alpha_is_not_accepted_and_stops_the_family() {
        let family = [Some(p(6, 0)), Some(p(7, 1)), Some(p(3, 3)), None];
        let result = holm_exact(&family, alpha(0.0625));
        let wires: Vec<Option<String>> = result
            .adjusted
            .iter()
            .map(|a| a.as_ref().map(ExactProbability::to_wire))
            .collect();
        assert_eq!(
            wires,
            [
                Some("1/16".to_string()),
                Some("27/256".to_string()),
                Some("1/1".to_string()),
                None
            ]
        );
        assert_eq!(result.rejected, [false, false, false, false]);
        // Just above alpha's equality the first member is accepted, and only it.
        let looser = holm_exact(&family, alpha(f64::from_bits(0.0625f64.to_bits() + 1)));
        assert_eq!(looser.rejected, [true, false, false, false]);
        // The withheld member still counts: without it, K = 3 and 3/64 < 1/16.
        let smaller = holm_exact(&family[..3], alpha(0.0625));
        assert_eq!(smaller.rejected, [true, false, false]);
    }

    #[test]
    fn holm_raises_later_values_to_the_running_maximum() {
        // Raw 1/64, 1/32 (tied ranks keep order), K = 2: 2/64 then max(1/32, 1/32).
        let family = [Some(p(5, 0)), Some(p(6, 0))];
        let result = holm_exact(&family, alpha(0.2));
        assert_eq!(
            result.adjusted[1].as_ref().map(ExactProbability::to_wire),
            Some("1/32".to_string())
        );
        assert_eq!(
            result.adjusted[0].as_ref().map(ExactProbability::to_wire),
            Some("1/32".to_string())
        );
        // Equal raw values: the second is raised from 1/64 to the first's 1/32.
        let family = [Some(p(6, 0)), Some(p(6, 0))];
        let result = holm_exact(&family, alpha(0.2));
        assert_eq!(
            result.adjusted[1].as_ref().map(ExactProbability::to_wire),
            Some("1/32".to_string())
        );
        // Raw 1/64 and 3/128 with K = 3 (one withheld): 3/64, then max(2 x 3/128, 3/64).
        let family = [Some(p(6, 0)), None, Some(p(7, 0).times(3).expect("3/128"))];
        let result = holm_exact(&family, alpha(0.2));
        assert_eq!(
            result.adjusted[2].as_ref().map(ExactProbability::to_wire),
            Some("3/64".to_string())
        );
        assert_eq!(result.rejected, [true, false, true]);
    }

    #[test]
    fn h02_noninferiority_family_in_z_space() {
        let z = [
            Some(4.864372183358204),
            Some(2.6543060320275),
            Some(1.7648238920878818),
        ];
        let result = holm_z(&z, alpha(0.025));
        assert_eq!(result.rejected, [true, true, false]);
        let expected = [2.3939797998185104, 2.2414027276049464, 1.9599639845400536];
        for (got, want) in result.thresholds.iter().zip(expected) {
            assert!((got.expect("threshold") - want).abs() < 1e-6, "{got:?}");
        }
        // The withheld member keeps its place in K and gets no threshold.
        let withheld = holm_z(&[Some(2.2), None], alpha(0.025));
        assert_eq!(withheld.thresholds[1], None);
        assert_eq!(withheld.rejected, [false, false]);
        let alone = holm_z(&[Some(2.2)], alpha(0.025));
        assert_eq!(alone.rejected, [true]);
    }

    #[test]
    fn z_acceptance_is_strict_at_the_threshold_boundary() {
        let threshold = norm_ppf(1.0 - 0.025);
        let at = holm_z(&[Some(threshold)], alpha(0.025));
        assert_eq!(at.rejected, [false]);
        assert_eq!(at.thresholds, [Some(threshold)]);
        let above = holm_z(
            &[Some(f64::from_bits(threshold.to_bits() + 1))],
            alpha(0.025),
        );
        assert_eq!(above.rejected, [true]);
        // A failure stops the step-down even for a later member that would pass.
        // Here 2.0 would clear its own level (1.96) but 2.1 failed 2.24 first.
        let stopped = holm_z(&[Some(2.0), Some(2.1)], alpha(0.025));
        assert_eq!(stopped.rejected, [false, false]);
        let partial = holm_z(&[Some(1.0), Some(2.5), Some(2.45)], alpha(0.025));
        assert_eq!(partial.rejected, [false, true, true]);
    }

    #[test]
    fn ties_keep_declaration_order() {
        // Equal statistics: the first declared takes the stricter threshold.
        let tied = holm_z(&[Some(2.3), Some(2.3)], alpha(0.025));
        let (first, second) = (
            tied.thresholds[0].expect("first"),
            tied.thresholds[1].expect("second"),
        );
        assert!(first > second);
        assert_eq!(first, norm_ppf(1.0 - 0.025 / 2.0));
        assert_eq!(second, norm_ppf(1.0 - 0.025));
    }

    #[test]
    fn adjusted_values_are_monotone_and_adding_a_member_shrinks_acceptance() {
        let mut rng = Rng(0x5EED_0009);
        for _ in 0..400 {
            let size = rng.below(7) as usize + 1;
            let family: Vec<Option<ExactProbability>> = (0..size)
                .map(|_| Some(p(rng.below(12) as u32, rng.below(12) as u32)))
                .collect();
            let result = holm_exact(&family, alpha(0.1));
            let mut ranked: Vec<(ExactProbability, ExactProbability)> = family
                .iter()
                .zip(&result.adjusted)
                .map(|(r, a)| (r.clone().expect("raw"), a.clone().expect("adjusted")))
                .collect();
            ranked.sort_by(|a, b| a.0.cmp(&b.0));
            for pair in ranked.windows(2) {
                assert!(pair[0].1 <= pair[1].1);
            }
            for (raw, adjusted) in &ranked {
                assert!(adjusted >= raw && *adjusted <= ExactProbability::one());
            }
            let mut larger = family.clone();
            larger.push(Some(p(rng.below(12) as u32, rng.below(12) as u32)));
            let bigger = holm_exact(&larger, alpha(0.1));
            for (before, after) in result.rejected.iter().zip(&bigger.rejected) {
                assert!(*before || !*after);
            }
        }
    }
}
