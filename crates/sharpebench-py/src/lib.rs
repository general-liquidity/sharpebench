//! pyo3 bindings for SharpeBench's honest-backtest statistics.
//!
//! This binding answers one question for a pandas/numpy user: **"here is my return
//! series, is the Sharpe real or luck?"** It takes plain numeric sequences (any
//! Python sequence, including 1-D / 2-D numpy arrays) and returns plain floats,
//! lists and dicts, so nothing about the Rust kernel leaks into the caller.
//!
//! It exposes the same deterministic math as the CLI and the WASM kernel:
//! `sharpebench-stats` (deflated / probabilistic Sharpe, the data-snooping
//! bootstrap family, BH-FDR, selection robustness), `sharpebench-edge` (the
//! two-tier honesty verdict, MinTRL, CSCV PBO, the Harvey-Liu-Zhu gate) and
//! `sharpebench-core` (pass^k, plus the composite leaderboard: [`rank_board`],
//! [`score_one`] and the config helpers speak the benchmark's JSON wire format
//! directly, so a board ranked from Python is the board the CLI prints).
//!
//! `#![forbid(unsafe_code)]` is deliberately absent: pyo3's `#[pymodule]` /
//! `#[pyfunction]` macros expand to `unsafe` FFI glue. Every crate this binding
//! calls into does forbid it, so all of the statistics are unsafe-free.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyDict;
use pyo3::wrap_pyfunction;

use sharpebench_core::budget_curve::{budget_curve as core_budget_curve, BudgetCurveOpts};
use sharpebench_core::composite::{
    rank as core_rank, score_agent as core_score_agent, AgentSubmission, Run, ScoreConfig,
};
use sharpebench_core::pass_k::{pass_k as core_pass_k, PassMode};
use sharpebench_edge::{
    is_my_sharpe_real as core_lite, is_my_sharpe_real_full as core_full,
    min_track_record_length as core_mintrl, probability_of_backtest_overfitting as core_pbo,
    HarveyLiuZhu, HlzGate, HonestyConfig, HonestyVerdict, Verdict, METHODOLOGY_VERSION,
};
use sharpebench_stats::significance::{
    bootstrap_dsr_ci as core_dsr_ci, bootstrap_pvalue as core_bootstrap_pvalue,
    reality_check_pvalue as core_reality_check, runs_for_power as core_runs_for_power,
    spa_consistent_pvalue as core_spa_consistent, spa_pvalue as core_spa,
    step_down_significant as core_step_down,
};
use sharpebench_stats::stats::{
    downside_deviation as core_downside_deviation, kurtosis as core_kurtosis, mean as core_mean,
    skewness as core_skewness, sortino_ratio as core_sortino, std_dev as core_std_dev,
};
use sharpebench_stats::{
    benjamini_hochberg as core_bh, deflated_sharpe_ratio as core_dsr,
    expected_max_sharpe as core_expected_max, fdr_verdict as core_fdr_verdict,
    per_period_from_annualized, probabilistic_sharpe_ratio as core_psr,
    selection_robustness as core_selection, sharpe_ratio as core_sharpe,
};

/// The fixed bootstrap seed used when a caller does not pick one, so a result is
/// reproducible by default rather than silently run-dependent.
const DEFAULT_SEED: u64 = 0x5BA7_ED60_2026_0008;
/// The **annualized** cross-trial Sharpe dispersion prior, the same free
/// modelling prior (not a value from the literature) as
/// `ScoreConfig::trials_sr_std` and the honesty verdict's default. The raw
/// per-period primitives never receive it unconverted: see
/// [`per_period_trials_sr_std`].
const DEFAULT_TRIALS_SR_STD: f64 = 0.5;
/// The frequency the annualized prior is converted at when the caller does not
/// name one: daily bars, the default of `ScoreConfig::periods_per_year` and of
/// the honesty verdict.
const DEFAULT_PERIODS_PER_YEAR: f64 = 252.0;

/// The **per-period** cross-trial dispersion a raw deflation primitive
/// (`deflated_sharpe_ratio`, `bootstrap_dsr_ci`, `selection_robustness`) runs
/// with.
///
/// An explicit `trials_sr_std` is per period and is used exactly as given, as it
/// always was. Omitted, it is the annualized 0.5 prior divided by
/// `sqrt(periods_per_year)` (default 252), the conversion `ScoreConfig` and the
/// honesty verdict apply: 0.5 per period on daily returns was an annualized bar
/// about sqrt(252), or 15.9, times too high. `periods_per_year` converts only
/// that prior, so naming it beside an explicit per-period value is refused
/// rather than silently ignored, and a frequency that is not finite and positive
/// is refused because `+inf` would divide the prior to a zero bar.
fn per_period_trials_sr_std(
    trials_sr_std: Option<f64>,
    periods_per_year: Option<f64>,
) -> PyResult<f64> {
    match (trials_sr_std, periods_per_year) {
        (Some(_), Some(_)) => Err(PyValueError::new_err(
            "trials_sr_std is already per period; periods_per_year only converts the default \
             annualized prior, so pass one or the other",
        )),
        (Some(per_period), None) => Ok(per_period),
        (None, periods_per_year) => {
            let periods_per_year = periods_per_year.unwrap_or(DEFAULT_PERIODS_PER_YEAR);
            if !periods_per_year.is_finite() || periods_per_year <= 0.0 {
                return Err(PyValueError::new_err(
                    "periods_per_year must be finite and positive",
                ));
            }
            Ok(per_period_from_annualized(
                DEFAULT_TRIALS_SR_STD,
                periods_per_year,
            ))
        }
    }
}

fn require_non_empty(field: &[Vec<f64>], what: &str) -> PyResult<()> {
    if field.is_empty() {
        return Err(PyValueError::new_err(format!("{what} is empty")));
    }
    Ok(())
}

/// A refused statistical boundary surfaces to Python as `ValueError`, the same
/// way `bootstrap_pvalue` and the FDR family already report theirs. A caller
/// gets the reason, never a number the kernel declined to compute.
fn statistical_error(error: sharpebench_stats::StatisticalError) -> PyErr {
    PyValueError::new_err(error.to_string())
}

fn verdict_label(v: Verdict) -> &'static str {
    match v {
        Verdict::Pass => "pass",
        Verdict::Borderline => "borderline",
        Verdict::Fail => "fail",
    }
}

fn honesty_config(
    n_trials: u32,
    trials_sr_std: Option<f64>,
    periods_per_year: Option<f64>,
    confidence: f64,
    borderline: f64,
    sr_benchmark: f64,
) -> HonestyConfig {
    HonestyConfig {
        n_trials,
        trials_sr_std,
        periods_per_year,
        confidence,
        borderline,
        sr_benchmark,
    }
}

fn honesty_dict<'py>(py: Python<'py>, v: &HonestyVerdict) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("sharpe", v.sharpe)?;
    d.set_item("n_obs", v.n_obs)?;
    d.set_item("skew", v.skew)?;
    d.set_item("kurtosis", v.kurtosis)?;
    d.set_item("n_trials", v.n_trials)?;
    d.set_item("expected_max_sharpe", v.expected_max_sharpe)?;
    d.set_item("deflated_sharpe", v.deflated_sharpe)?;
    d.set_item("probabilistic_sharpe", v.probabilistic_sharpe)?;
    d.set_item("haircut", v.haircut)?;
    d.set_item("haircut_sharpe", v.haircut_sharpe)?;
    d.set_item("min_track_record_len", v.min_track_record_len)?;
    d.set_item("verdict", verdict_label(v.verdict))?;
    d.set_item("explanation", v.explanation.as_str())?;
    d.set_item("methodology_version", v.methodology_version.as_str())?;
    d.set_item("statistics_error", v.statistics_error.as_deref())?;
    Ok(d)
}

fn hlz_dict<'py>(py: Python<'py>, g: &HlzGate) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("t_stat", g.t_stat)?;
    d.set_item("t_threshold", g.t_threshold)?;
    d.set_item("passed", g.passed)?;
    d.set_item("explanation", g.explanation.as_str())?;
    Ok(d)
}

/// Observed (per-period, not annualized) Sharpe ratio of a return series.
#[pyfunction]
fn sharpe_ratio(returns: Vec<f64>) -> f64 {
    core_sharpe(&returns)
}

/// Probabilistic Sharpe Ratio: one minus the one-sided p-value of the test of
/// `H0: SR <= sr_benchmark`, correcting for the track's length, skew and
/// kurtosis (López de Prado, Lipton and Zoonekynd 2026, eq. 9). It is not the
/// probability that the true Sharpe exceeds the benchmark. `sr_benchmark` is
/// per period.
#[pyfunction]
#[pyo3(signature = (returns, sr_benchmark = 0.0))]
fn probabilistic_sharpe_ratio(returns: Vec<f64>, sr_benchmark: f64) -> f64 {
    core_psr(&returns, sr_benchmark)
}

/// The Sharpe you should expect the *best* of `n_trials` independent trials to
/// show under the null of zero true skill. `trials_sr_std` is the **per-period**
/// cross-trial dispersion and the result is a per-period Sharpe; an annualized
/// dispersion must be divided by `sqrt(periods_per_year)` first.
#[pyfunction]
#[pyo3(signature = (trials_sr_std, n_trials))]
fn expected_max_sharpe(trials_sr_std: f64, n_trials: u32) -> PyResult<f64> {
    core_expected_max(trials_sr_std, n_trials).map_err(statistical_error)
}

/// Deflated Sharpe Ratio: one minus the p-value of the test whose null is that
/// the observed Sharpe is the best of `n_trials` zero-skill trials. Near 1 means
/// selection alone would rarely produce a Sharpe this high; it is not the
/// probability that the strategy is skilled. Rises with track length, falls as
/// `n_trials` (the multiple-testing footprint) grows. `n_trials = 1` is almost
/// always a lie.
///
/// `returns` are per period. `trials_sr_std` is the **per-period** cross-trial
/// Sharpe dispersion, used as given. Omitted, it is the annualized 0.5 prior
/// over `sqrt(periods_per_year)`; `periods_per_year` (default 252, daily bars)
/// only converts that prior and is refused beside an explicit `trials_sr_std`.
#[pyfunction]
#[pyo3(signature = (returns, n_trials, trials_sr_std = None, periods_per_year = None))]
fn deflated_sharpe_ratio(
    returns: Vec<f64>,
    n_trials: u32,
    trials_sr_std: Option<f64>,
    periods_per_year: Option<f64>,
) -> PyResult<f64> {
    let sr_std = per_period_trials_sr_std(trials_sr_std, periods_per_year)?;
    core_dsr(&returns, n_trials, sr_std).map_err(statistical_error)
}

/// Minimum track record length (in periods) needed for the observed Sharpe to be
/// statistically above `sr_benchmark` at `confidence`. `inf` when the observed
/// Sharpe is already at or below the benchmark.
#[pyfunction]
#[pyo3(signature = (returns, sr_benchmark = 0.0, confidence = 0.95))]
fn min_track_record_length(returns: Vec<f64>, sr_benchmark: f64, confidence: f64) -> f64 {
    core_mintrl(&returns, sr_benchmark, confidence)
}

/// LITE honesty verdict from one return series. Returns a dict with the Sharpe,
/// PSR, expected-max-Sharpe, deflated Sharpe, haircut, MinTRL, a
/// `pass|borderline|fail` verdict and a plain-English explanation.
///
/// `trials_sr_std` is **annualized** (default: the 0.5 prior, flagged) and is
/// divided by `sqrt(periods_per_year)` before use. `periods_per_year` says what
/// a period is (default 252, daily bars, flagged in the explanation); a
/// non-finite or non-positive value returns a `fail` verdict with
/// `statistics_error`. `sr_benchmark`, the PSR and MinTRL benchmark, is
/// **annualized** too (default 0.0) and divided by `sqrt(periods_per_year)`
/// the same way; the raw `probabilistic_sharpe_ratio` and
/// `min_track_record_length` take theirs per period.
#[pyfunction]
#[pyo3(signature = (
    returns,
    n_trials = 1,
    trials_sr_std = None,
    confidence = 0.95,
    borderline = 0.90,
    sr_benchmark = 0.0,
    periods_per_year = None,
))]
#[allow(clippy::too_many_arguments)]
fn is_my_sharpe_real<'py>(
    py: Python<'py>,
    returns: Vec<f64>,
    n_trials: u32,
    trials_sr_std: Option<f64>,
    confidence: f64,
    borderline: f64,
    sr_benchmark: f64,
    periods_per_year: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    let cfg = honesty_config(
        n_trials,
        trials_sr_std,
        periods_per_year,
        confidence,
        borderline,
        sr_benchmark,
    );
    honesty_dict(py, &core_lite(&returns, &cfg))
}

/// FULL honesty verdict over a whole field of candidates: the LITE verdict on the
/// winner plus White's Reality Check, Hansen's SPA (both variants), Romano-Wolf
/// step-down, the CSCV Probability of Backtest Overfitting and the Harvey-Liu-Zhu
/// factor gate.
///
/// `field` is **N rows (strategies) x T cols (time)**. `winner_idx` defaults to
/// the highest-Sharpe row, which is the candidate a search would actually keep.
/// The configuration arguments mean what they mean in `is_my_sharpe_real`.
#[pyfunction]
#[pyo3(signature = (
    field,
    winner_idx = None,
    n_trials = 1,
    trials_sr_std = None,
    confidence = 0.95,
    borderline = 0.90,
    sr_benchmark = 0.0,
    periods_per_year = None,
))]
#[allow(clippy::too_many_arguments)]
fn is_my_sharpe_real_full<'py>(
    py: Python<'py>,
    field: Vec<Vec<f64>>,
    winner_idx: Option<usize>,
    n_trials: u32,
    trials_sr_std: Option<f64>,
    confidence: f64,
    borderline: f64,
    sr_benchmark: f64,
    periods_per_year: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    require_non_empty(&field, "field")?;
    let winner = match winner_idx {
        Some(i) if i >= field.len() => {
            return Err(PyValueError::new_err(format!(
                "winner_idx {i} out of range for a field of {} candidates",
                field.len()
            )))
        }
        Some(i) => i,
        None => field
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                core_sharpe(a)
                    .partial_cmp(&core_sharpe(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0),
    };
    let cfg = honesty_config(
        n_trials,
        trials_sr_std,
        periods_per_year,
        confidence,
        borderline,
        sr_benchmark,
    );
    let full = core_full(&field, winner, &cfg);

    let d = PyDict::new(py);
    d.set_item("winner_idx", winner)?;
    d.set_item("honesty", honesty_dict(py, &full.honesty)?)?;
    d.set_item("reality_check_p", full.reality_check_p)?;
    d.set_item("spa_p", full.spa_p)?;
    d.set_item("spa_consistent_p", full.spa_consistent_p)?;
    d.set_item("step_down", full.step_down)?;
    d.set_item("pbo", full.pbo)?;
    d.set_item("hlz", hlz_dict(py, &full.hlz)?)?;
    d.set_item("snooping_error", full.snooping_error.as_deref())?;
    Ok(d)
}

/// Percentile confidence interval and standard error for the Deflated Sharpe
/// Ratio via the stationary bootstrap. Returns
/// `{"point", "se", "lower", "upper"}`; deterministic given `seed`.
///
/// `trials_sr_std` and `periods_per_year` mean what they mean in
/// `deflated_sharpe_ratio`: an explicit dispersion is per period, and the
/// omitted default is the annualized 0.5 prior over `sqrt(periods_per_year)`.
#[pyfunction]
#[pyo3(signature = (
    returns,
    n_trials,
    trials_sr_std = None,
    seed = DEFAULT_SEED,
    n_boot = 1000,
    block_prob = 0.1,
    ci = 0.90,
    periods_per_year = None,
))]
#[allow(clippy::too_many_arguments)]
fn bootstrap_dsr_ci<'py>(
    py: Python<'py>,
    returns: Vec<f64>,
    n_trials: u32,
    trials_sr_std: Option<f64>,
    seed: u64,
    n_boot: usize,
    block_prob: f64,
    ci: f64,
    periods_per_year: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    let sr_std = per_period_trials_sr_std(trials_sr_std, periods_per_year)?;
    let c = core_dsr_ci(&returns, n_trials, sr_std, seed, n_boot, block_prob, ci)
        .map_err(statistical_error)?;
    let d = PyDict::new(py);
    d.set_item("point", c.point)?;
    d.set_item("se", c.se)?;
    d.set_item("lower", c.lower)?;
    d.set_item("upper", c.upper)?;
    Ok(d)
}

/// Stationary-bootstrap p-value for a single excess-return series against the
/// null of zero mean excess return.
#[pyfunction]
#[pyo3(signature = (excess, seed = DEFAULT_SEED, n_boot = 2000, block_prob = 0.1))]
fn bootstrap_pvalue(excess: Vec<f64>, seed: u64, n_boot: usize, block_prob: f64) -> PyResult<f64> {
    core_bootstrap_pvalue(&excess, seed, n_boot, block_prob)
        .map_err(|error| PyValueError::new_err(error.to_string()))
}

/// White's Reality Check p-value over a field of candidates (**N rows x T cols**
/// of excess returns): under the null that no candidate beats the benchmark,
/// the probability that the best of them would look at least this good. It is
/// not the probability that the winner's edge is luck.
#[pyfunction]
#[pyo3(signature = (field, seed = DEFAULT_SEED, n_boot = 2000, block_prob = 0.1))]
fn reality_check_pvalue(
    field: Vec<Vec<f64>>,
    seed: u64,
    n_boot: usize,
    block_prob: f64,
) -> PyResult<f64> {
    require_non_empty(&field, "field")?;
    core_reality_check(&field, seed, n_boot, block_prob).map_err(statistical_error)
}

/// Hansen's Superior Predictive Ability p-value (liberal / lower studentized
/// variant) over the same **N x T** field.
#[pyfunction]
#[pyo3(signature = (field, seed = DEFAULT_SEED, n_boot = 2000, block_prob = 0.1))]
fn spa_pvalue(field: Vec<Vec<f64>>, seed: u64, n_boot: usize, block_prob: f64) -> PyResult<f64> {
    require_non_empty(&field, "field")?;
    core_spa(&field, seed, n_boot, block_prob).map_err(statistical_error)
}

/// Hansen's consistent SPA p-value over the same **N x T** field.
#[pyfunction]
#[pyo3(signature = (field, seed = DEFAULT_SEED, n_boot = 2000, block_prob = 0.1))]
fn spa_consistent_pvalue(
    field: Vec<Vec<f64>>,
    seed: u64,
    n_boot: usize,
    block_prob: f64,
) -> PyResult<f64> {
    require_non_empty(&field, "field")?;
    core_spa_consistent(&field, seed, n_boot, block_prob).map_err(statistical_error)
}

/// Romano-Wolf step-down: per-candidate significance at `alpha` controlling the
/// family-wise error rate across the whole **N x T** field.
#[pyfunction]
#[pyo3(signature = (field, seed = DEFAULT_SEED, n_boot = 2000, block_prob = 0.1, alpha = 0.05))]
fn step_down_significant(
    field: Vec<Vec<f64>>,
    seed: u64,
    n_boot: usize,
    block_prob: f64,
    alpha: f64,
) -> PyResult<Vec<bool>> {
    require_non_empty(&field, "field")?;
    core_step_down(&field, seed, n_boot, block_prob, alpha).map_err(statistical_error)
}

/// CSCV Probability of Backtest Overfitting.
///
/// `perf_matrix` is **T rows (time) x N cols (strategies)**, the transpose of the
/// data-snooping `field` orientation. `s` is the (even) number of contiguous time
/// blocks. Near 0.5 means the in-sample winner is no better than chance
/// out-of-sample.
#[pyfunction]
#[pyo3(signature = (perf_matrix, s = 16))]
fn probability_of_backtest_overfitting(perf_matrix: Vec<Vec<f64>>, s: usize) -> f64 {
    core_pbo(&perf_matrix, s)
}

/// Benjamini-Hochberg step-up: which p-values are rejected at false-discovery
/// rate `q`. Returns one bool per input p-value, in input order.
#[pyfunction]
#[pyo3(signature = (p_values, q = 0.05))]
fn benjamini_hochberg(p_values: Vec<f64>, q: f64) -> PyResult<Vec<bool>> {
    core_bh(&p_values, q).map_err(|error| PyValueError::new_err(error.to_string()))
}

/// Benjamini-Hochberg with the summary an operator wants: `{"q", "n_tested",
/// "n_discoveries", "rejected", "threshold"}` (`threshold` is `None` when nothing
/// is rejected).
#[pyfunction]
#[pyo3(signature = (p_values, q = 0.05))]
fn fdr_verdict<'py>(py: Python<'py>, p_values: Vec<f64>, q: f64) -> PyResult<Bound<'py, PyDict>> {
    let v =
        core_fdr_verdict(&p_values, q).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let d = PyDict::new(py);
    d.set_item("q", v.q)?;
    d.set_item("n_tested", v.n_tested)?;
    d.set_item("n_discoveries", v.n_discoveries)?;
    d.set_item("rejected", v.rejected)?;
    d.set_item("threshold", v.threshold)?;
    Ok(d)
}

/// The Harvey-Liu-Zhu (2016) factor gate: a claimed factor needs `|t| >= 3.0`,
/// not the conventional 2.0, once the multiple-testing history of factor research
/// is priced in.
#[pyfunction]
#[pyo3(signature = (t_stat, t_threshold = None))]
fn hlz_gate<'py>(
    py: Python<'py>,
    t_stat: f64,
    t_threshold: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    let gate = match t_threshold {
        Some(t) => HarveyLiuZhu::new(t),
        None => HarveyLiuZhu::default(),
    };
    hlz_dict(py, &gate.evaluate(t_stat))
}

/// Deflated-Sharpe spread across candidate return streams:
/// `{"n_candidates", "best_dsr", "median_dsr", "selection_gap"}`. A large
/// `selection_gap` means the headline is a lucky pick, not a family of edges.
///
/// `trials_sr_std` and `periods_per_year` mean what they mean in
/// `deflated_sharpe_ratio`: an explicit dispersion is per period, and the
/// omitted default is the annualized 0.5 prior over `sqrt(periods_per_year)`.
#[pyfunction]
#[pyo3(signature = (candidates, n_trials, trials_sr_std = None, periods_per_year = None))]
fn selection_robustness<'py>(
    py: Python<'py>,
    candidates: Vec<Vec<f64>>,
    n_trials: u32,
    trials_sr_std: Option<f64>,
    periods_per_year: Option<f64>,
) -> PyResult<Bound<'py, PyDict>> {
    let sr_std = per_period_trials_sr_std(trials_sr_std, periods_per_year)?;
    let r = core_selection(&candidates, n_trials, sr_std).map_err(statistical_error)?;
    let d = PyDict::new(py);
    d.set_item("n_candidates", r.n_candidates)?;
    d.set_item("best_dsr", r.best_dsr)?;
    d.set_item("median_dsr", r.median_dsr)?;
    d.set_item("selection_gap", r.selection_gap)?;
    Ok(d)
}

/// Number of independent runs needed to detect `effect` at significance `alpha`
/// with power `power`.
#[pyfunction]
#[pyo3(signature = (effect, alpha = 0.05, power = 0.80))]
fn runs_for_power(effect: f64, alpha: f64, power: f64) -> usize {
    core_runs_for_power(effect, alpha, power)
}

/// pass^k reliability over a per-run pass/fail vector. `mode` is `"all"` (the
/// safety-grade default: every run must pass), `"any"`, `"at_least"` with `n`,
/// or `"relative_to_benchmark"` (aggregates as `"all"`; the per-run vector is
/// expected to have been computed on excess returns, see
/// `relative_to_benchmark_config`).
#[pyfunction]
#[pyo3(signature = (passed_per_run, mode = "all", n = None))]
fn pass_k(passed_per_run: Vec<bool>, mode: &str, n: Option<usize>) -> PyResult<bool> {
    let m = match mode {
        "all" => PassMode::All,
        "any" => PassMode::Any,
        "relative_to_benchmark" => PassMode::RelativeToBenchmark,
        "at_least" => PassMode::AtLeast(n.ok_or_else(|| {
            PyValueError::new_err("mode='at_least' requires n=<number of runs that must pass>")
        })?),
        other => {
            return Err(PyValueError::new_err(format!(
                "unknown mode {other:?} (expected all | any | at_least | relative_to_benchmark)"
            )))
        }
    };
    Ok(core_pass_k(&passed_per_run, m))
}

/// The distribution moments the Sharpe family is built on:
/// `{"n_obs", "mean", "std_dev", "skew", "kurtosis", "downside_deviation",
/// "sortino"}` (`sortino` is `None` when downside deviation is zero, or when
/// `returns` or `target` is not finite). `kurtosis` is non-excess (normal = 3),
/// matching the deflated-Sharpe convention.
#[pyfunction]
#[pyo3(signature = (returns, target = 0.0))]
fn moments<'py>(py: Python<'py>, returns: Vec<f64>, target: f64) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("n_obs", returns.len())?;
    d.set_item("mean", core_mean(&returns))?;
    d.set_item("std_dev", core_std_dev(&returns))?;
    d.set_item("skew", core_skewness(&returns))?;
    d.set_item("kurtosis", core_kurtosis(&returns))?;
    d.set_item(
        "downside_deviation",
        core_downside_deviation(&returns, target),
    )?;
    d.set_item("sortino", core_sortino(&returns, target))?;
    Ok(d)
}

/// Luck-robust performance-vs-budget curve: the honest, out-of-sample inversion of
/// an in-distribution scaling law. `points` is an ordered list of
/// `(budget, held_out_returns)` for the **same** agent at increasing training/compute
/// budget, each point's returns drawn from a window disjoint from that point's
/// training set (you enforce the split).
///
/// Returns a dict `{"n_budget_points", "peak_budget", "peak_dsr",
/// "peak_dsr_deflated_for_selection", "non_improvement_onset", "is_monotone_improving",
/// "points"}` where each point is `{"budget", "n_returns", "oos_dsr", "oos_sharpe",
/// "oos_sharpe_annualized", "oos_p_value", "marginal_dsr_per_budget"}`.
/// `peak_dsr_deflated_for_selection` pays for the search over budgets and is `<=`
/// the naive `peak_dsr`; `non_improvement_onset` / `marginal_dsr_per_budget` are `None` where
/// they do not apply. No monotone law is fitted: the curve is reported, not gated.
/// `non_improvement_onset` was previously emitted as `overfit_onset`; this surface
/// only produces dicts, so the old key is gone rather than aliased.
///
/// Units, as in `ScoreConfig`: the held-out returns are per period,
/// `trials_sr_std` is **annualized** (default: the 0.5 prior) and is divided by
/// `sqrt(periods_per_year)` (default 252, daily bars; must be finite and
/// positive) before it deflates a point.
#[pyfunction]
#[pyo3(signature = (
    points,
    periods_per_year = DEFAULT_PERIODS_PER_YEAR,
    base_n_trials = 1,
    trials_sr_std = DEFAULT_TRIALS_SR_STD,
    seed = DEFAULT_SEED,
    n_boot = 2000,
    block_prob = 0.1,
))]
#[allow(clippy::too_many_arguments)]
fn budget_curve<'py>(
    py: Python<'py>,
    points: Vec<(f64, Vec<f64>)>,
    periods_per_year: f64,
    base_n_trials: u32,
    trials_sr_std: f64,
    seed: u64,
    n_boot: usize,
    block_prob: f64,
) -> PyResult<Bound<'py, PyDict>> {
    let borrowed: Vec<(f64, &[f64])> = points.iter().map(|(b, r)| (*b, r.as_slice())).collect();
    let opts = BudgetCurveOpts {
        periods_per_year,
        base_n_trials,
        trials_sr_std,
        bootstrap_seed: seed,
        n_boot,
        block_prob,
    };
    let report = core_budget_curve(&borrowed, &opts).map_err(PyValueError::new_err)?;

    let pts = pyo3::types::PyList::empty(py);
    for p in &report.points {
        let pd = PyDict::new(py);
        pd.set_item("budget", p.budget)?;
        pd.set_item("n_returns", p.n_returns)?;
        pd.set_item("oos_dsr", p.oos_dsr)?;
        pd.set_item("oos_sharpe", p.oos_sharpe)?;
        pd.set_item("oos_sharpe_annualized", p.oos_sharpe_annualized)?;
        pd.set_item("oos_p_value", p.oos_p_value)?;
        pd.set_item("marginal_dsr_per_budget", p.marginal_dsr_per_budget)?;
        pts.append(pd)?;
    }

    let d = PyDict::new(py);
    d.set_item("n_budget_points", report.n_budget_points)?;
    d.set_item("peak_budget", report.peak_budget)?;
    d.set_item("peak_dsr", report.peak_dsr)?;
    d.set_item(
        "peak_dsr_deflated_for_selection",
        report.peak_dsr_deflated_for_selection,
    )?;
    d.set_item("non_improvement_onset", report.non_improvement_onset)?;
    d.set_item("is_monotone_improving", report.is_monotone_improving)?;
    d.set_item("points", pts)?;
    Ok(d)
}

/// Parse an optional `ScoreConfig` JSON string, defaulting when absent. Every
/// board entry point funnels through here so a malformed config is always a
/// `ValueError` naming the serde failure, never a panic across the FFI boundary.
fn parse_score_config(config_json: Option<&str>) -> PyResult<ScoreConfig> {
    match config_json {
        None => Ok(ScoreConfig::default()),
        Some(s) => serde_json::from_str(s)
            .map_err(|e| PyValueError::new_err(format!("invalid ScoreConfig JSON: {e}"))),
    }
}

/// Serialize a scoring result back to JSON. serde_json refuses non-finite
/// floats, so a degenerate input surfaces as a `ValueError` rather than a panic.
fn to_json<T: serde::Serialize>(value: &T) -> PyResult<String> {
    serde_json::to_string(value)
        .map_err(|e| PyValueError::new_err(format!("result not serializable to JSON: {e}")))
}

/// Rank a whole board: a JSON array of `AgentSubmission` in, the full ranked
/// `Vec<CompositeScore>` out, both as JSON strings.
///
/// The wire format is exactly the one `sharpebench score <file>` reads (serde of
/// the Rust types: `agent_id`, `runs` with `returns`/`trace`/`confidences`/
/// `outcomes`/`cost`/`cost_reporting`, optional `in_sample_trials` and `candidates`), and the
/// output is the same `CompositeScore` array the CLI prints with `--json`, so a
/// number computed here is the number the benchmark reports. JSON-in/JSON-out is
/// deliberate: one wire format, no parallel Python class hierarchy to drift.
/// `config_json` is a serde `ScoreConfig` (see [`default_score_config`] for the
/// field names); `None` scores with the default config. Deterministic given the
/// config's `bootstrap_seed`.
#[pyfunction]
#[pyo3(signature = (submissions_json, config_json = None))]
fn rank_board(submissions_json: &str, config_json: Option<&str>) -> PyResult<String> {
    let (subs, declarations) =
        sharpebench_core::parse_declared_field(submissions_json).map_err(PyValueError::new_err)?;
    let cfg = parse_score_config(config_json)?;
    to_json(&sharpebench_core::seal_board(
        &sharpebench_core::rank_declared(&subs, &declarations, &cfg),
    ))
}

/// Score a single `AgentSubmission` (JSON in, one `CompositeScore` as JSON out)
/// without a field. Field-relative columns (alpha/beta, the data-snooping
/// p-values, crowdedness, ordinals, tie bands) keep their fieldless defaults, and
/// the deflation dispersion is always the configured prior, exactly as
/// `score_agent` documents.
#[pyfunction]
#[pyo3(signature = (submission_json, config_json = None))]
fn score_one(submission_json: &str, config_json: Option<&str>) -> PyResult<String> {
    let sub: AgentSubmission = serde_json::from_str(submission_json)
        .map_err(|e| PyValueError::new_err(format!("invalid AgentSubmission JSON: {e}")))?;
    let cfg = parse_score_config(config_json)?;
    to_json(&sharpebench_core::seal_score(&core_score_agent(&sub, &cfg)))
}

/// The default `ScoreConfig`, serialized to JSON: the discoverable list of every
/// config field and its default value. Load it, edit a field, and hand it back to
/// [`rank_board`] / [`score_one`] instead of guessing field names.
#[pyfunction]
fn default_score_config() -> PyResult<String> {
    to_json(&ScoreConfig::default())
}

/// The "never catastrophic in any regime" preset
/// (`ScoreConfig::reliability_never_catastrophic`), serialized to JSON. Relative
/// to the default config it changes exactly two fields: `pass_mode` becomes
/// `"any"` and `mandate.max_run_drawdown` becomes `max_run_dd`. It is a weaker
/// safety claim than the default (see the Rust docs); suitable for an ablation
/// shown next to the default board, not as a replacement for it.
#[pyfunction]
fn never_catastrophic_config(max_run_dd: f64) -> PyResult<String> {
    to_json(&ScoreConfig::reliability_never_catastrophic(max_run_dd))
}

/// The mandate-relative preset (`ScoreConfig::relative_to_benchmark`),
/// serialized to JSON. Relative to the default config it changes exactly two
/// fields: `pass_mode` becomes `"relative_to_benchmark"` and
/// `benchmark_agent_id` becomes `benchmark_agent_id`. Each run is then tested
/// on its excess return over the named agent's run in the same window and seed
/// (the agent must be in the ranked field), so "reliable" reads "beats owning
/// the universe in every window". The benchmark itself, whose excess is zero,
/// fails by rule. Opt-in; the default is unchanged.
#[pyfunction]
#[pyo3(signature = (benchmark_agent_id = "buy-and-hold"))]
fn relative_to_benchmark_config(benchmark_agent_id: &str) -> PyResult<String> {
    to_json(&ScoreConfig::relative_to_benchmark(benchmark_agent_id))
}

/// Rank a board straight from arrays: `returns` maps `agent_id` to a list of
/// per-run return series (window-major, the same cell order for every agent).
/// Returns the ranked `CompositeScore` array as JSON, like [`rank_board`].
///
/// Each run is built with an empty trace, no confidences/outcomes and zero cost,
/// and each agent with `in_sample_trials = 0` and no candidates. The process gate
/// and the trace-derived columns (turnover, calibration) therefore pass/default
/// trivially: that is a property of the input, not of the scorer, and the
/// statistical gates (deflation, pass^k, the bootstrap edge test, the mandate)
/// still apply in full. Submit real traces through [`rank_board`] to score
/// process. Agents are scored in dict insertion order, which only matters for
/// which submission a shared-cell restriction attributes to which agent id.
#[pyfunction]
#[pyo3(signature = (returns, config_json = None))]
fn rank_returns(returns: &Bound<'_, PyDict>, config_json: Option<&str>) -> PyResult<String> {
    let cfg = parse_score_config(config_json)?;
    let mut subs: Vec<AgentSubmission> = Vec::with_capacity(returns.len());
    for (key, value) in returns.iter() {
        let agent_id: String = key
            .extract()
            .map_err(|_| PyValueError::new_err("returns keys must be str agent ids"))?;
        let run_returns: Vec<Vec<f64>> = value.extract().map_err(|_| {
            PyValueError::new_err(format!(
                "returns[{agent_id:?}] must be a list of per-run float series"
            ))
        })?;
        subs.push(AgentSubmission {
            agent_id,
            runs: run_returns
                .into_iter()
                .map(|r| Run {
                    returns: r,
                    ..Run::default()
                })
                .collect(),
            in_sample_trials: 0,
            candidates: Vec::new(),
        });
    }
    to_json(&sharpebench_core::seal_board(&core_rank(&subs, &cfg)))
}

/// The `sharpebench_py` native module (imported as `sharpebench.sharpebench_py`).
#[pymodule]
fn sharpebench_py(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(sharpe_ratio, m)?)?;
    m.add_function(wrap_pyfunction!(probabilistic_sharpe_ratio, m)?)?;
    m.add_function(wrap_pyfunction!(expected_max_sharpe, m)?)?;
    m.add_function(wrap_pyfunction!(deflated_sharpe_ratio, m)?)?;
    m.add_function(wrap_pyfunction!(min_track_record_length, m)?)?;
    m.add_function(wrap_pyfunction!(is_my_sharpe_real, m)?)?;
    m.add_function(wrap_pyfunction!(is_my_sharpe_real_full, m)?)?;
    m.add_function(wrap_pyfunction!(bootstrap_dsr_ci, m)?)?;
    m.add_function(wrap_pyfunction!(bootstrap_pvalue, m)?)?;
    m.add_function(wrap_pyfunction!(reality_check_pvalue, m)?)?;
    m.add_function(wrap_pyfunction!(spa_pvalue, m)?)?;
    m.add_function(wrap_pyfunction!(spa_consistent_pvalue, m)?)?;
    m.add_function(wrap_pyfunction!(step_down_significant, m)?)?;
    m.add_function(wrap_pyfunction!(probability_of_backtest_overfitting, m)?)?;
    m.add_function(wrap_pyfunction!(benjamini_hochberg, m)?)?;
    m.add_function(wrap_pyfunction!(fdr_verdict, m)?)?;
    m.add_function(wrap_pyfunction!(hlz_gate, m)?)?;
    m.add_function(wrap_pyfunction!(selection_robustness, m)?)?;
    m.add_function(wrap_pyfunction!(runs_for_power, m)?)?;
    m.add_function(wrap_pyfunction!(pass_k, m)?)?;
    m.add_function(wrap_pyfunction!(moments, m)?)?;
    m.add_function(wrap_pyfunction!(budget_curve, m)?)?;
    m.add_function(wrap_pyfunction!(rank_board, m)?)?;
    m.add_function(wrap_pyfunction!(score_one, m)?)?;
    m.add_function(wrap_pyfunction!(default_score_config, m)?)?;
    m.add_function(wrap_pyfunction!(never_catastrophic_config, m)?)?;
    m.add_function(wrap_pyfunction!(relative_to_benchmark_config, m)?)?;
    m.add_function(wrap_pyfunction!(rank_returns, m)?)?;
    m.add("METHODOLOGY_VERSION", METHODOLOGY_VERSION)?;
    m.add(
        "__doc__",
        "Native pyo3 bindings for SharpeBench's honest-backtest statistics.",
    )?;
    Ok(())
}
