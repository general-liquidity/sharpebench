//! Honest-track power ladder: a self-check that the kernel's statistics and
//! verdicts move the right way as true skill rises, with a `no_power` outcome
//! wherever a check could pass without telling a working scorer from a broken
//! one, and a measured size and power bar for every check.
//!
//! **Tracks.** A rung is an annualized Sharpe `s`; its per-period Sharpe is
//! `s / sqrt(252)`. Two constructions are used.
//!
//! - *Common noise.* One noise path per seed is centred and scaled to sample
//!   mean 0 and sample standard deviation 1, and rung `s` is
//!   `VOL * (s / sqrt(252) + z_t)`. Every rung shares the noise, so the sample
//!   Sharpe of each rung equals its target to rounding and every higher sample
//!   moment is the same. Any non-monotone statistic is then the scorer's doing,
//!   not the draw's, and the check needs no tolerance.
//! - *Independent draws.* `DRAWS` fresh iid normal paths per rung, not
//!   standardized, so the population Sharpe is the target and the estimator's
//!   own sampling variance is in play.
//!
//! **Tolerances for the independent-draw checks.** For iid normal returns the
//! sample Sharpe `SR_hat` of `T` observations has asymptotic variance
//! `(1 + SR^2 / 2) / T` (Lo 2002; Mertens 2002 with zero skewness and excess
//! kurtosis), and its bias is of order `SR / T`, negligible here. The mean of
//! `K` independent estimates therefore has standard error
//! `se(s) = sqrt((1 + s^2 / 2) / (T K))`. With a family-wise false-fail target
//! of `ALPHA = 0.001` per check:
//!
//! - calibration tests five rungs two-sided, so the band is
//!   `z_cal = Phi^-1(1 - ALPHA / 10)`, Bonferroni, about 3.72 standard errors;
//! - monotonicity tests four adjacent pairs one-sided plus the end pair, so the
//!   band is `z_mono = Phi^-1(1 - ALPHA / 5)`, about 3.54 standard errors of
//!   the difference, `sqrt(se_i^2 + se_j^2)`.
//!
//! **`no_power`.** Each check names the wrong scorers it must reject. A check
//! reads `passed` only if the kernel passes it and every named wrong scorer
//! fails it. If a named wrong scorer also passes, the check's band cannot tell
//! that scorer from the kernel and the check reads `no_power`, naming it. A
//! check whose own precondition fails also reads `no_power`: the verdict
//! separation check needs the deflation and pass^k legs together to have at
//! least `MIN_POWER` power at the top rung, computed from the deflation bar the
//! kernel reports and the per-run bar it is configured with, or a kernel that
//! refuses everything would be indistinguishable from one working correctly. A check that cannot be answered never reads
//! `passed`.
//!
//! **Size and power bar.** [`size_power`] repeats every check on `seeds`
//! fresh seeds. The false-fail rate is the share of seeds on which the kernel
//! fails a check it should pass; the catch rate of a wrong scorer is the share
//! on which that scorer fails the check. The release bar is read on 95% Wilson
//! bounds, not on point estimates, so the seed count is part of the claim: the
//! upper bound on false fails at most 2% and the lower bound on every catch
//! rate at least 95%. The thresholds match common practice for such checks;
//! reading them on bounds means 300 seeds pass only with at most one false fail
//! and at most two misses per scorer.
//!
//! The ladder is a self-check of the scorer and never a rank input. Nothing in
//! the kernel, the board or the study report reads it.

use serde::Serialize;

use sharpebench_core::{rank, AgentSubmission, CompositeScore, Run, ScoreConfig};
use sharpebench_stats::agreement::wilson_interval_95;
use sharpebench_stats::deflated_sharpe::sharpe_ratio;
use sharpebench_stats::stats::{norm_cdf, norm_ppf};

use crate::dgp::Stream;

/// Report format.
pub const LADDER_SCHEMA: &str = "sharpebench.power-ladder.v1";
/// Annualization of every rung.
pub const PERIODS_PER_YEAR: f64 = 252.0;
/// Windows and bars per window: the sealed joint-gate history of 2,520 bars.
pub const WINDOWS: usize = 6;
pub const BARS: usize = 420;
/// The honest ladder of the reading note, annualized.
pub const HONEST_RUNGS: [f64; 5] = [0.0, 0.1, 0.2, 0.3, 0.5];
/// A ladder that crosses the kernel's deflation bar, so its verdicts can move.
pub const SEPARATION_RUNGS: [f64; 5] = [0.0, 0.5, 1.0, 2.0, 4.0];
/// Independent draws per rung for the estimator checks.
pub const DRAWS: usize = 64;
/// Family-wise false-fail target of each statistical check.
pub const ALPHA: f64 = 0.001;
/// Power the deflation and pass^k legs together must have at the top rung
/// before a verdict check can mean anything. Set well above the release bar's
/// tolerance for false fails, because a shortfall in this power is a false
/// fail of the check: at 0.97, which a top rung of 3.0 annualized has, about
/// three seeds in a hundred fail.
pub const MIN_POWER: f64 = 0.995;
/// Release bar, read on 95% Wilson bounds.
pub const MAX_FALSE_FAIL_UPPER: f64 = 0.02;
pub const MIN_CATCH_LOWER: f64 = 0.95;
/// Per-bar volatility of a ladder track. Sharpe does not depend on it.
const VOL: f64 = 0.01;

/// A scorer the checks run against: the kernel, or a named wrong one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Scorer {
    /// The shipped `rank`, each track scored alone under the defaults.
    Kernel,
    /// Refuses every track and reports no statistic.
    RefuseAll,
    /// The kernel's statistics, with every track admitted.
    AdmitAll,
    /// The kernel on the negated track.
    SignFlipped,
    /// The kernel on the track with its mean removed.
    MeanBlind,
    /// The kernel on the track with its mean halved: a biased estimator.
    Halved,
}

/// One check of the ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// Common noise: the sample Sharpe strictly increases with the rung, and
    /// PSR and the deflated Sharpe never decrease, with PSR moving end to end.
    StatisticsMonotone,
    /// Independent draws: the mean sample Sharpe of every rung lies within its
    /// band of the truth.
    EstimatorCalibrated,
    /// Independent draws: no adjacent pair reverses beyond its band, and the
    /// top rung clears the bottom one by more than its band.
    EstimatorMonotone,
    /// Common noise: the bottom rung is refused, the top rung admitted, and
    /// eligibility never falls as the rung rises.
    VerdictSeparation,
}

impl Check {
    pub const ALL: [Check; 4] = [
        Self::StatisticsMonotone,
        Self::EstimatorCalibrated,
        Self::EstimatorMonotone,
        Self::VerdictSeparation,
    ];

    /// The wrong scorers this check must reject. A scorer is named only where
    /// the check is meant to catch it: monotonicity cannot see a bias that
    /// keeps the order, so `Halved` is named only for calibration.
    pub const fn named_nulls(self) -> &'static [Scorer] {
        match self {
            Self::StatisticsMonotone => {
                &[Scorer::RefuseAll, Scorer::SignFlipped, Scorer::MeanBlind]
            }
            Self::EstimatorCalibrated => &[
                Scorer::RefuseAll,
                Scorer::SignFlipped,
                Scorer::MeanBlind,
                Scorer::Halved,
            ],
            Self::EstimatorMonotone => &[Scorer::RefuseAll, Scorer::SignFlipped, Scorer::MeanBlind],
            Self::VerdictSeparation => &[Scorer::RefuseAll, Scorer::AdmitAll, Scorer::SignFlipped],
        }
    }
}

/// A check's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckVerdict {
    Passed,
    Failed,
    NoPower,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CheckResult {
    pub check: Check,
    pub ladder: &'static str,
    pub verdict: CheckVerdict,
    /// Named wrong scorers that also passed: the reason for a `no_power`.
    pub admitted_nulls: Vec<Scorer>,
    pub detail: String,
}

/// What a scorer reports for one track.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reading {
    sharpe: f64,
    psr: f64,
    dsr: f64,
    eligible: bool,
    bar_per_period: f64,
}

fn per_period(annual: f64) -> f64 {
    annual / PERIODS_PER_YEAR.sqrt()
}

fn mean(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len() as f64
}

/// Centred noise with sample standard deviation one.
fn standardized(stream: &mut Stream, n: usize) -> Vec<f64> {
    let raw: Vec<f64> = (0..n).map(|_| stream.normal()).collect();
    let m = mean(&raw);
    let centred: Vec<f64> = raw.iter().map(|x| x - m).collect();
    let sd = (centred.iter().map(|x| x * x).sum::<f64>() / (n as f64 - 1.0)).sqrt();
    centred.iter().map(|x| x / sd).collect()
}

fn submission(pooled: &[f64]) -> AgentSubmission {
    AgentSubmission {
        agent_id: "rung".into(),
        runs: pooled
            .chunks(BARS)
            .map(|w| Run {
                returns: w.to_vec(),
                ..Run::default()
            })
            .collect(),
        in_sample_trials: 0,
        candidates: Vec::new(),
    }
}

fn kernel_score(pooled: &[f64]) -> CompositeScore {
    rank(&[submission(pooled)], &ScoreConfig::default())
        .into_iter()
        .next()
        .expect("one row")
}

/// The track a scorer actually reads.
fn presented(scorer: Scorer, pooled: &[f64]) -> Vec<f64> {
    let m = mean(pooled);
    match scorer {
        Scorer::SignFlipped => pooled.iter().map(|x| -x).collect(),
        Scorer::MeanBlind => pooled.iter().map(|x| x - m).collect(),
        Scorer::Halved => pooled.iter().map(|x| x - m / 2.0).collect(),
        _ => pooled.to_vec(),
    }
}

/// The full reading, through the kernel where the scorer uses it.
fn read(scorer: Scorer, pooled: &[f64]) -> Reading {
    if scorer == Scorer::RefuseAll {
        return Reading {
            sharpe: 0.0,
            psr: 0.5,
            dsr: 0.0,
            eligible: false,
            bar_per_period: 0.0,
        };
    }
    let track = presented(scorer, pooled);
    let s = kernel_score(&track);
    Reading {
        sharpe: sharpe_ratio(&track),
        psr: s.psr,
        dsr: s.deflated_sharpe,
        eligible: s.rank_eligible || scorer == Scorer::AdmitAll,
        bar_per_period: s.deflation_bar_per_period,
    }
}

/// The sample Sharpe only: the estimator checks need no board.
fn estimate(scorer: Scorer, pooled: &[f64]) -> f64 {
    match scorer {
        Scorer::RefuseAll => 0.0,
        _ => sharpe_ratio(&presented(scorer, pooled)),
    }
}

/// Common-noise ladder tracks for one seed.
fn common_ladder(seed: u64, rungs: &[f64]) -> Vec<Vec<f64>> {
    let mut stream = Stream::keyed(&[0x001A_DDE2, seed]);
    let z = standardized(&mut stream, WINDOWS * BARS);
    rungs
        .iter()
        .map(|&s| z.iter().map(|x| VOL * (per_period(s) + x)).collect())
        .collect()
}

/// Independent draws for one seed: `DRAWS` paths per rung.
fn independent_draws(seed: u64) -> Vec<Vec<Vec<f64>>> {
    HONEST_RUNGS
        .iter()
        .enumerate()
        .map(|(i, &s)| {
            (0..DRAWS)
                .map(|d| {
                    let mut stream = Stream::keyed(&[0x001A_DDE3, seed, i as u64, d as u64]);
                    (0..WINDOWS * BARS)
                        .map(|_| VOL * (per_period(s) + stream.normal()))
                        .collect()
                })
                .collect()
        })
        .collect()
}

fn se_of_mean(annual: f64) -> f64 {
    let s = per_period(annual);
    ((1.0 + s * s / 2.0) / ((WINDOWS * BARS) as f64 * DRAWS as f64)).sqrt()
}

/// Under common noise each rung's sample Sharpe exceeds the one below by the
/// planted step to rounding, so a rise of less than half that step is not the
/// scorer reading the step: it is rounding, and a scorer blind to the mean
/// would pass a bare strict inequality on it.
fn statistics_monotone(rungs: &[f64], r: &[Reading]) -> bool {
    r.windows(2).zip(rungs.windows(2)).all(|(p, s)| {
        p[1].sharpe - p[0].sharpe >= 0.5 * (per_period(s[1]) - per_period(s[0]))
            && p[1].psr >= p[0].psr
            && p[1].dsr >= p[0].dsr
    }) && r[r.len() - 1].psr > r[0].psr
}

fn calibrated(means: &[f64]) -> bool {
    let z = norm_ppf(1.0 - ALPHA / (2.0 * HONEST_RUNGS.len() as f64));
    means
        .iter()
        .zip(HONEST_RUNGS)
        .all(|(m, s)| (m - per_period(s)).abs() <= z * se_of_mean(s))
}

fn estimator_monotone(means: &[f64]) -> bool {
    let z = norm_ppf(1.0 - ALPHA / HONEST_RUNGS.len() as f64);
    let band = |i: usize, j: usize| {
        z * (se_of_mean(HONEST_RUNGS[i]).powi(2) + se_of_mean(HONEST_RUNGS[j]).powi(2)).sqrt()
    };
    let top = means.len() - 1;
    (0..top).all(|i| means[i + 1] - means[i] >= -band(i, i + 1))
        && means[top] - means[0] > band(0, top)
}

fn separated(r: &[Reading]) -> bool {
    !r[0].eligible
        && r[r.len() - 1].eligible
        && r.windows(2).all(|p| p[1].eligible || !p[0].eligible)
}

/// Power of the deflation leg at the top rung, from the bar the kernel
/// reports: the chance the observed Sharpe of the whole track clears the bar by
/// the margin the configured deflated-Sharpe level needs.
pub fn deflation_power(top_annual: f64, bar_per_period: f64) -> f64 {
    let s = per_period(top_annual);
    let t = (WINDOWS * BARS) as f64;
    let z = (s - bar_per_period) * (t / (1.0 + s * s / 2.0)).sqrt();
    norm_cdf(z - norm_ppf(ScoreConfig::default().dsr_bar))
}

/// Power of the pass^k leg at the top rung: every window's PSR against the
/// per-run minimum must reach the per-run bar, and the windows are independent.
pub fn pass_k_power(top_annual: f64) -> f64 {
    let cfg = ScoreConfig::default();
    let s = per_period(top_annual);
    let floor = per_period(cfg.per_run_min_annual_sharpe);
    let z = (s - floor) * (BARS as f64 / (1.0 + s * s / 2.0)).sqrt();
    norm_cdf(z - norm_ppf(cfg.per_run_psr_bar)).powi(WINDOWS as i32)
}

fn judge(
    check: Check,
    ladder: &'static str,
    passes: impl Fn(Scorer) -> bool,
    precondition: Result<(), String>,
) -> CheckResult {
    if let Err(reason) = precondition {
        return CheckResult {
            check,
            ladder,
            verdict: CheckVerdict::NoPower,
            admitted_nulls: Vec::new(),
            detail: reason,
        };
    }
    let kernel = passes(Scorer::Kernel);
    let admitted: Vec<Scorer> = check
        .named_nulls()
        .iter()
        .copied()
        .filter(|&s| passes(s))
        .collect();
    let verdict = if !kernel {
        CheckVerdict::Failed
    } else if !admitted.is_empty() {
        CheckVerdict::NoPower
    } else {
        CheckVerdict::Passed
    };
    let detail = if admitted.is_empty() {
        format!("kernel passes: {kernel}; every named wrong scorer fails")
    } else {
        format!("kernel passes: {kernel}; the band also admits {admitted:?}")
    };
    CheckResult {
        check,
        ladder,
        verdict,
        admitted_nulls: admitted,
        detail,
    }
}

/// Every scorer a seed's checks need, read once.
struct SeedData {
    honest: Vec<(Scorer, Vec<Reading>)>,
    separation: Vec<(Scorer, Vec<Reading>)>,
    means: Vec<(Scorer, Vec<f64>)>,
}

const SCORERS: [Scorer; 6] = [
    Scorer::Kernel,
    Scorer::RefuseAll,
    Scorer::AdmitAll,
    Scorer::SignFlipped,
    Scorer::MeanBlind,
    Scorer::Halved,
];

fn seed_data(seed: u64) -> SeedData {
    let ladder = |rungs: &[f64]| {
        let tracks = common_ladder(seed, rungs);
        let kernel: Vec<Reading> = tracks.iter().map(|t| read(Scorer::Kernel, t)).collect();
        SCORERS
            .iter()
            .map(|&s| {
                let readings = match s {
                    Scorer::Kernel => kernel.clone(),
                    Scorer::AdmitAll => kernel
                        .iter()
                        .map(|r| Reading {
                            eligible: true,
                            ..*r
                        })
                        .collect(),
                    _ => tracks.iter().map(|t| read(s, t)).collect(),
                };
                (s, readings)
            })
            .collect::<Vec<_>>()
    };
    let draws = independent_draws(seed);
    let means = SCORERS
        .iter()
        .map(|&s| {
            let m = draws
                .iter()
                .map(|rung| mean(&rung.iter().map(|d| estimate(s, d)).collect::<Vec<_>>()))
                .collect();
            (s, m)
        })
        .collect();
    SeedData {
        honest: ladder(&HONEST_RUNGS),
        separation: ladder(&SEPARATION_RUNGS),
        means,
    }
}

fn find<T>(rows: &[(Scorer, T)], s: Scorer) -> &T {
    &rows
        .iter()
        .find(|(k, _)| *k == s)
        .expect("every scorer read")
        .1
}

fn verdict_check(
    ladder: &'static str,
    rungs: &[f64],
    readings: &[(Scorer, Vec<Reading>)],
) -> CheckResult {
    let kernel = find(readings, Scorer::Kernel);
    let top = kernel[kernel.len() - 1];
    let top_rung = rungs[rungs.len() - 1];
    let power = deflation_power(top_rung, top.bar_per_period) * pass_k_power(top_rung);
    let precondition = if power >= MIN_POWER {
        Ok(())
    } else {
        Err(format!(
            "the deflation leg alone has power {power:.3} at the top rung of {} annualized \
             against a bar of {:.3} annualized, below {MIN_POWER}: a scorer refusing every \
             rung would read the same",
            rungs[rungs.len() - 1],
            top.bar_per_period * PERIODS_PER_YEAR.sqrt()
        ))
    };
    judge(
        Check::VerdictSeparation,
        ladder,
        |s| separated(find(readings, s)),
        precondition,
    )
}

/// Every check on one seed.
pub fn run_seed(seed: u64) -> Vec<CheckResult> {
    let d = seed_data(seed);
    vec![
        judge(
            Check::StatisticsMonotone,
            "honest",
            |s| statistics_monotone(&HONEST_RUNGS, find(&d.honest, s)),
            Ok(()),
        ),
        judge(
            Check::StatisticsMonotone,
            "separation",
            |s| statistics_monotone(&SEPARATION_RUNGS, find(&d.separation, s)),
            Ok(()),
        ),
        judge(
            Check::EstimatorCalibrated,
            "honest",
            |s| calibrated(find(&d.means, s)),
            Ok(()),
        ),
        judge(
            Check::EstimatorMonotone,
            "honest",
            |s| estimator_monotone(find(&d.means, s)),
            Ok(()),
        ),
        verdict_check("honest", &HONEST_RUNGS, &d.honest),
        verdict_check("separation", &SEPARATION_RUNGS, &d.separation),
    ]
}

/// The kernel's raw pass, and each named wrong scorer's, for the table.
/// One check on one seed: the check, its ladder, the kernel's pass, each named
/// wrong scorer's pass, and whether the check lacked power.
type RawPass = (Check, &'static str, bool, Vec<(Scorer, bool)>, bool);

fn raw_passes(seed: u64) -> Vec<RawPass> {
    let d = seed_data(seed);
    let row = |check: Check, ladder: &'static str, f: &dyn Fn(Scorer) -> bool, no_power: bool| {
        (
            check,
            ladder,
            f(Scorer::Kernel),
            check.named_nulls().iter().map(|&s| (s, f(s))).collect(),
            no_power,
        )
    };
    let power_short = |rungs: &[f64], r: &[(Scorer, Vec<Reading>)]| {
        let k = find(r, Scorer::Kernel);
        let top = rungs[rungs.len() - 1];
        deflation_power(top, k[k.len() - 1].bar_per_period) * pass_k_power(top) < MIN_POWER
    };
    vec![
        row(
            Check::StatisticsMonotone,
            "honest",
            &|s| statistics_monotone(&HONEST_RUNGS, find(&d.honest, s)),
            false,
        ),
        row(
            Check::StatisticsMonotone,
            "separation",
            &|s| statistics_monotone(&SEPARATION_RUNGS, find(&d.separation, s)),
            false,
        ),
        row(
            Check::EstimatorCalibrated,
            "honest",
            &|s| calibrated(find(&d.means, s)),
            false,
        ),
        row(
            Check::EstimatorMonotone,
            "honest",
            &|s| estimator_monotone(find(&d.means, s)),
            false,
        ),
        row(
            Check::VerdictSeparation,
            "honest",
            &|s| separated(find(&d.honest, s)),
            power_short(&HONEST_RUNGS, &d.honest),
        ),
        row(
            Check::VerdictSeparation,
            "separation",
            &|s| separated(find(&d.separation, s)),
            power_short(&SEPARATION_RUNGS, &d.separation),
        ),
    ]
}

/// A rate with its 95% Wilson bounds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Rate {
    pub hits: usize,
    pub total: usize,
    pub lower: f64,
    pub upper: f64,
}

fn rate(hits: usize, total: usize) -> Rate {
    let w = wilson_interval_95(hits, total).expect("total is positive");
    Rate {
        hits,
        total,
        lower: w.lower,
        upper: w.upper,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CatchRate {
    pub scorer: Scorer,
    pub caught: Rate,
}

/// One check's measured size and power.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SizePowerRow {
    pub check: Check,
    pub ladder: &'static str,
    /// Seeds on which the precondition failed, so the check was `no_power`.
    pub no_power_seeds: usize,
    /// Kernel fails among the seeds with power.
    pub false_fail: Option<Rate>,
    pub catch: Vec<CatchRate>,
    /// `met`, `not_met`, or `no_power` when no seed had power.
    pub release_bar: &'static str,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SizePowerTable {
    pub schema: &'static str,
    pub seeds: std::ops::Range<u64>,
    pub windows: usize,
    pub bars: usize,
    pub draws: usize,
    pub alpha: f64,
    pub max_false_fail_upper: f64,
    pub min_catch_lower: f64,
    pub rows: Vec<SizePowerRow>,
}

/// Measure every check on `seeds`, sharded over `threads` workers. The rows do
/// not depend on the thread count.
pub fn size_power(seeds: std::ops::Range<u64>, threads: usize) -> SizePowerTable {
    let all: Vec<u64> = seeds.clone().collect();
    let chunk = all.len().div_ceil(threads.max(1)).max(1);
    let mut per_seed: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = all
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || part.iter().map(|&s| (s, raw_passes(s))).collect::<Vec<_>>())
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("a worker finished"))
            .collect()
    });
    per_seed.sort_by_key(|(s, _)| *s);
    let first = &per_seed[0].1;
    let rows = (0..first.len())
        .map(|i| {
            let (check, ladder, _, nulls, _) = &first[i];
            let powered: Vec<_> = per_seed
                .iter()
                .map(|(_, r)| &r[i])
                .filter(|r| !r.4)
                .collect();
            let no_power_seeds = per_seed.len() - powered.len();
            if powered.is_empty() {
                return SizePowerRow {
                    check: *check,
                    ladder,
                    no_power_seeds,
                    false_fail: None,
                    catch: Vec::new(),
                    release_bar: "no_power",
                };
            }
            let false_fail = rate(powered.iter().filter(|r| !r.2).count(), powered.len());
            let catch: Vec<CatchRate> = nulls
                .iter()
                .enumerate()
                .map(|(j, (scorer, _))| CatchRate {
                    scorer: *scorer,
                    caught: rate(powered.iter().filter(|r| !r.3[j].1).count(), powered.len()),
                })
                .collect();
            let met = false_fail.upper <= MAX_FALSE_FAIL_UPPER
                && catch.iter().all(|c| c.caught.lower >= MIN_CATCH_LOWER);
            SizePowerRow {
                check: *check,
                ladder,
                no_power_seeds,
                false_fail: Some(false_fail),
                catch,
                release_bar: if met { "met" } else { "not_met" },
            }
        })
        .collect();
    SizePowerTable {
        schema: LADDER_SCHEMA,
        seeds,
        windows: WINDOWS,
        bars: BARS,
        draws: DRAWS,
        alpha: ALPHA,
        max_false_fail_upper: MAX_FALSE_FAIL_UPPER,
        min_catch_lower: MIN_CATCH_LOWER,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading(sharpe: f64, eligible: bool) -> Reading {
        Reading {
            sharpe,
            psr: 0.5 + sharpe,
            dsr: sharpe.max(0.0),
            eligible,
            bar_per_period: 0.0,
        }
    }

    #[test]
    fn a_check_a_named_null_also_passes_is_no_power() {
        let r = judge(Check::StatisticsMonotone, "t", |_| true, Ok(()));
        assert_eq!(r.verdict, CheckVerdict::NoPower);
        assert_eq!(r.admitted_nulls, Check::StatisticsMonotone.named_nulls());
        let r = judge(
            Check::StatisticsMonotone,
            "t",
            |s| s == Scorer::Kernel,
            Ok(()),
        );
        assert_eq!(r.verdict, CheckVerdict::Passed);
        let r = judge(Check::StatisticsMonotone, "t", |_| false, Ok(()));
        assert_eq!(r.verdict, CheckVerdict::Failed);
        let r = judge(
            Check::VerdictSeparation,
            "t",
            |s| s == Scorer::Kernel,
            Err("x".into()),
        );
        assert_eq!(r.verdict, CheckVerdict::NoPower);
    }

    #[test]
    fn constant_verdicts_never_separate() {
        let refuse = vec![reading(0.1, false); 5];
        let admit = vec![reading(0.1, true); 5];
        assert!(!separated(&refuse) && !separated(&admit));
        let mut good = vec![reading(0.1, false); 5];
        good[3].eligible = true;
        good[4].eligible = true;
        assert!(separated(&good));
        good[4].eligible = false;
        assert!(!separated(&good), "eligibility fell at the top rung");
    }

    #[test]
    fn a_constant_statistic_is_not_monotone() {
        assert!(!statistics_monotone(
            &HONEST_RUNGS,
            &[reading(0.0, false); 5]
        ));
        let rising: Vec<Reading> = HONEST_RUNGS
            .iter()
            .map(|&s| reading(per_period(s), false))
            .collect();
        assert!(statistics_monotone(&HONEST_RUNGS, &rising));
        let falling: Vec<Reading> = rising.iter().rev().copied().collect();
        assert!(!statistics_monotone(&HONEST_RUNGS, &falling));
        // A rise from rounding alone is not a reading of the step.
        let creeping: Vec<Reading> = (0..5).map(|i| reading(i as f64 * 1e-15, false)).collect();
        assert!(!statistics_monotone(&HONEST_RUNGS, &creeping));
    }

    #[test]
    fn the_estimator_bands_reject_flat_and_biased_means() {
        let truth: Vec<f64> = HONEST_RUNGS.iter().map(|&s| per_period(s)).collect();
        assert!(calibrated(&truth) && estimator_monotone(&truth));
        assert!(!calibrated(&[0.0; 5]) && !estimator_monotone(&[0.0; 5]));
        let halved: Vec<f64> = truth.iter().map(|m| m / 2.0).collect();
        assert!(!calibrated(&halved));
    }

    #[test]
    fn deflation_power_rises_with_the_rung_and_falls_with_the_bar() {
        let bar = per_period(1.1);
        assert!(deflation_power(0.5, bar) < 0.01);
        assert!(deflation_power(3.0, bar) > 0.99);
        assert!(deflation_power(3.0, per_period(2.9)) < deflation_power(3.0, bar));
        assert!(pass_k_power(3.0) < MIN_POWER, "{}", pass_k_power(3.0));
        assert!(pass_k_power(4.0) > MIN_POWER, "{}", pass_k_power(4.0));
        assert!(pass_k_power(0.5) < 0.01);
    }
}
