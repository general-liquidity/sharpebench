//! The explicit cost marker on a run.
//!
//! Without a marker, `Run.cost == 0.0` reads as "not reported", so a run that
//! genuinely cost nothing could not be stated. `CostReporting::Measured` makes
//! 0.0 a measurement and `CostReporting::Unreported` says the opposite
//! explicitly. Unmarked documents keep their bytes and their reading.

use std::collections::BTreeMap;

use sharpebench_core::fast_signals::fast_signals;
use sharpebench_core::{
    rank, AgentSubmission, CompositeScore, CostCoverage, CostReporting, Run, ScoreConfig,
};

use CostReporting::{Legacy, Measured, Unreported};

fn run(index: usize, cost: f64, cost_reporting: CostReporting) -> Run {
    Run {
        returns: (0..60)
            .map(|t| 0.001 + 0.004 * (((t * 7 + index * 13) % 11) as f64 - 5.0) / 5.0)
            .collect(),
        cost,
        cost_reporting,
        ..Run::default()
    }
}

fn submission(costs: &[(f64, CostReporting)]) -> AgentSubmission {
    AgentSubmission {
        agent_id: "candidate".into(),
        runs: costs
            .iter()
            .enumerate()
            .map(|(i, &(cost, marker))| run(i, cost, marker))
            .collect(),
        in_sample_trials: 1,
        candidates: Vec::new(),
    }
}

fn score(costs: &[(f64, CostReporting)]) -> CompositeScore {
    rank(&[submission(costs)], &ScoreConfig::default()).remove(0)
}

#[test]
fn an_unmarked_run_serializes_and_scores_as_before() {
    let unmarked = run(0, 2.5, Legacy);
    let text = serde_json::to_string(&unmarked).unwrap();
    assert!(!text.contains("cost_reporting"), "{text}");
    let read: Run = serde_json::from_str(&text).unwrap();
    assert_eq!(read.cost_reporting, Legacy);

    let paid = score(&[(2.0, Legacy), (3.0, Legacy)]);
    assert_eq!(paid.cost_coverage, None);
    assert_eq!(paid.return_per_cost, Some(paid.raw_mean_return / 5.0));
    assert!(!serde_json::to_string(&paid)
        .unwrap()
        .contains("cost_coverage"));
    let free = score(&[(0.0, Legacy), (0.0, Legacy)]);
    assert_eq!((free.cost_coverage, free.return_per_cost), (None, None));
}

#[test]
fn a_measured_zero_is_a_measurement_not_an_absence() {
    let zero = score(&[(0.0, Measured), (0.0, Measured)]);
    assert_eq!(zero.cost, 0.0);
    assert_eq!(zero.cost_coverage, Some(CostCoverage::Measured));
    // There is nothing to divide by, so the ratios stay absent.
    assert_eq!(zero.return_per_cost, None);
    assert_eq!(zero.dsr_per_cost, None);
    let text = serde_json::to_string(&zero).unwrap();
    assert!(text.contains(r#""cost_coverage":"measured""#), "{text}");
}

#[test]
fn a_measured_positive_total_scores_exactly_as_the_legacy_one() {
    let marked = score(&[(2.0, Measured), (3.0, Measured)]);
    let legacy = score(&[(2.0, Legacy), (3.0, Legacy)]);
    assert_eq!(marked.cost_coverage, Some(CostCoverage::Measured));
    assert_eq!(marked.return_per_cost, legacy.return_per_cost);
    assert_eq!(marked.dsr_per_cost, legacy.dsr_per_cost);
    let mut without = marked.clone();
    without.cost_coverage = None;
    assert_eq!(without, legacy);
}

#[test]
fn coverage_is_unreported_mixed_or_contradictory_and_never_divides() {
    for (costs, coverage) in [
        (
            vec![(0.0, Unreported), (0.0, Unreported)],
            CostCoverage::Unreported,
        ),
        (
            vec![(2.0, Measured), (0.0, Unreported)],
            CostCoverage::Mixed,
        ),
        // A marked run beside an unmarked unreported one is mixed too.
        (vec![(2.0, Measured), (0.0, Legacy)], CostCoverage::Mixed),
        (
            vec![(2.0, Measured), (4.0, Unreported)],
            CostCoverage::Contradictory,
        ),
        (
            vec![(2.0, Measured), (-1.0, Measured)],
            CostCoverage::Contradictory,
        ),
        (
            vec![(2.0, Measured), (f64::INFINITY, Measured)],
            CostCoverage::Contradictory,
        ),
        (
            vec![(2.0, Measured), (f64::NAN, Measured)],
            CostCoverage::Contradictory,
        ),
    ] {
        let row = score(&costs);
        assert_eq!(row.cost_coverage, Some(coverage), "{costs:?}");
        assert_eq!(row.return_per_cost, None, "{costs:?}");
        assert_eq!(row.dsr_per_cost, None, "{costs:?}");
    }
    // A legacy run with a positive cost beside a measured one is a measurement.
    let both = score(&[(2.0, Measured), (3.0, Legacy)]);
    assert_eq!(both.cost_coverage, Some(CostCoverage::Measured));
}

#[test]
fn a_measured_run_requires_an_explicit_numeric_cost() {
    let missing = r#"{"returns":[0.01],"cost_reporting":"measured"}"#;
    let failure = serde_json::from_str::<Run>(missing).unwrap_err();
    assert!(
        failure.to_string().contains("missing field `cost`"),
        "{failure}"
    );

    for marker in ["measured", "unreported", "legacy"] {
        let null = format!(r#"{{"returns":[0.01],"cost":null,"cost_reporting":"{marker}"}}"#);
        assert!(serde_json::from_str::<Run>(&null).is_err(), "{marker}");
    }

    let legacy: Run = serde_json::from_str(r#"{"returns":[0.01]}"#).unwrap();
    assert_eq!((legacy.cost, legacy.cost_reporting), (0.0, Legacy));
}

#[test]
fn the_marker_reads_from_json_and_refuses_an_unknown_reading() {
    let read: Run =
        serde_json::from_str(r#"{"returns":[0.01],"cost":0.0,"cost_reporting":"measured"}"#)
            .unwrap();
    assert_eq!((read.cost, read.cost_reporting), (0.0, Measured));
    let read: Run =
        serde_json::from_str(r#"{"returns":[0.01],"cost_reporting":"unreported"}"#).unwrap();
    assert_eq!(read.cost_reporting, Unreported);
    assert!(
        serde_json::from_str::<Run>(r#"{"returns":[0.01],"cost_reporting":"estimated"}"#).is_err()
    );
}

fn cost_signal(costs: &[(f64, CostReporting)]) -> Option<f64> {
    let report = fast_signals(
        &[submission(costs)],
        &ScoreConfig::default(),
        &BTreeMap::new(),
    );
    report.agents[0]
        .measures
        .iter()
        .find(|m| m.id == "cost_per_run")
        .expect("cost measure")
        .value
}

#[test]
fn the_cost_signal_reads_measured_zeros() {
    assert_eq!(cost_signal(&[(0.0, Measured), (0.0, Measured)]), Some(0.0));
    assert_eq!(cost_signal(&[(0.0, Legacy), (0.0, Legacy)]), None);
    assert_eq!(cost_signal(&[(0.0, Unreported), (0.0, Unreported)]), None);
    assert_eq!(cost_signal(&[(1.0, Measured), (0.0, Unreported)]), None);
    assert_eq!(cost_signal(&[(2.0, Legacy), (4.0, Legacy)]), Some(3.0));
}

#[test]
fn the_cost_signal_and_score_use_the_same_marker_semantics() {
    let reported = [(0.0, Measured), (4.0, Legacy)];
    assert_eq!(score(&reported).cost_coverage, Some(CostCoverage::Measured));
    assert_eq!(cost_signal(&reported), Some(2.0));

    let contradicted = [(2.0, Measured), (4.0, Unreported)];
    assert_eq!(
        score(&contradicted).cost_coverage,
        Some(CostCoverage::Contradictory)
    );
    assert_eq!(cost_signal(&contradicted), None);

    let nonfinite_legacy = [(2.0, Measured), (f64::INFINITY, Legacy)];
    assert_eq!(
        score(&nonfinite_legacy).cost_coverage,
        Some(CostCoverage::Mixed)
    );
    assert_eq!(cost_signal(&nonfinite_legacy), None);
}
