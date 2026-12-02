//! Synthetic deterministic fixtures for the public-versus-sealed gap and the
//! fresh-case check: rows where each flag must fire, must not fire, and must
//! read `no_power`, and every typed refusal.

use sharpebench_stats::paired_binary::Alpha;
use sharpebench_stats::suite_contamination::{
    dev_sealed_gap, fresh_case_check, CaseScores, CaseSet, CheckConfig, Cohort, CohortCase,
    FreshCaseMethod, FreshCaseVerdict, GapVerdict, InputError, NoPowerReason, VersionScores,
    MIN_CASES_PER_SET,
};

fn config(min_effect: f64) -> CheckConfig {
    CheckConfig::new(Alpha::new(0.05).unwrap(), min_effect).unwrap()
}

/// A fixed, case-specific wiggle in [-amplitude, amplitude].
fn wiggle(i: usize, salt: f64, amplitude: f64) -> f64 {
    amplitude * ((i as f64) * 1.7 + salt).sin()
}

fn set(prefix: &str, n: usize, score: impl Fn(usize) -> f64) -> Vec<CaseScores> {
    (0..n)
        .map(|i| CaseScores::new(format!("{prefix}-{i:03}"), vec![score(i)]))
        .collect()
}

/// A version whose public case `i` scores `public(i)` and sealed case `i`
/// scores `sealed(i)`.
fn version(
    label: &str,
    n: usize,
    public: impl Fn(usize) -> f64,
    sealed: impl Fn(usize) -> f64,
) -> VersionScores {
    VersionScores {
        label: label.to_owned(),
        public: set("pub", n, public),
        sealed: set("seal", n, sealed),
    }
}

fn base(i: usize) -> f64 {
    0.5 + wiggle(i, 0.3, 0.2)
}

#[test]
fn gap_flags_a_public_rise_the_sealed_set_does_not_share() {
    let versions = [
        version("v1", 40, base, base),
        version(
            "v2",
            40,
            |i| base(i) + 0.03,
            |i| base(i) + wiggle(i, 2.0, 0.02),
        ),
        version(
            "v3",
            40,
            |i| base(i) + 0.15 + wiggle(i, 1.0, 0.03),
            |i| base(i) + wiggle(i, 2.0, 0.03),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(report.verdict, GapVerdict::FittingToSuite);
    assert_eq!(report.verdict.code(), "fitting_to_suite");
    let trend = report.trend.unwrap();
    assert_eq!((trend.from.as_str(), trend.to.as_str()), ("v1", "v3"));
    assert_eq!((trend.public_cases, trend.sealed_cases), (40, 40));
    assert!(trend.public_change.value > 0.14);
    assert!(trend.divergence.interval.unwrap().0 > 0.0);
    assert_eq!(report.versions.len(), 3);
}

#[test]
fn gap_does_not_flag_a_rise_both_sets_share() {
    let versions = [
        version("v1", 40, base, base),
        version(
            "v2",
            40,
            |i| base(i) + 0.15 + wiggle(i, 1.0, 0.03),
            |i| base(i) + 0.15 + wiggle(i, 2.0, 0.03),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(report.verdict, GapVerdict::NotFlagged);
    assert!(report.trend.unwrap().power_lower_bound.unwrap() >= 0.8);
}

#[test]
fn gap_does_not_flag_a_sealed_rise_with_a_flat_public_score() {
    let versions = [
        version("v1", 40, base, base),
        version(
            "v2",
            40,
            |i| base(i) + wiggle(i, 1.0, 0.03),
            |i| base(i) + 0.2 + wiggle(i, 2.0, 0.03),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(report.verdict, GapVerdict::NotFlagged);
}

#[test]
fn gap_needs_both_legs_a_shared_rise_with_more_on_public_but_no_public_signal_does_not_flag() {
    // The public change has its z at or below the critical value, so the flag
    // stays down even though the sealed set fell.
    let versions = [
        version("v1", 40, base, base),
        version(
            "v2",
            40,
            |i| base(i) + wiggle(i, 1.0, 0.03),
            |i| base(i) - 0.2 + wiggle(i, 2.0, 0.03),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    let trend = report.trend.as_ref().unwrap();
    assert!(trend.divergence_z.unwrap() > report.critical_z);
    assert!(trend.public_change_z.unwrap() <= report.critical_z);
    assert_ne!(report.verdict, GapVerdict::FittingToSuite);
}

#[test]
fn gap_with_one_version_reads_no_power_with_both_scores_side_by_side() {
    let report =
        dev_sealed_gap(&[version("v1", 40, |i| base(i) + 0.1, base)], config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        GapVerdict::NoPower(NoPowerReason::SingleVersion)
    );
    assert_eq!(report.verdict.code(), "no_power");
    assert!(report.trend.is_none());
    let row = &report.versions[0];
    assert!((row.gap.value - 0.1).abs() < 1e-12);
    let (low, high) = row.gap.interval.unwrap();
    assert!(low < row.gap.value && row.gap.value < high);
}

#[test]
fn gap_below_the_case_floor_reads_no_power_even_with_a_large_public_rise() {
    let n = MIN_CASES_PER_SET - 1;
    let versions = [
        version("v1", n, base, base),
        version(
            "v2",
            n,
            |i| base(i) + 0.3 + wiggle(i, 1.0, 0.03),
            |i| base(i) + wiggle(i, 2.0, 0.03),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        GapVerdict::NoPower(NoPowerReason::TooFewCases { cases: n })
    );
}

#[test]
fn gap_with_noisy_changes_and_no_signal_reads_no_power_not_clean() {
    let versions = [
        version("v1", 40, base, base),
        version(
            "v2",
            40,
            |i| base(i) + wiggle(i, 1.0, 0.6),
            |i| base(i) + wiggle(i, 2.0, 0.6),
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    match report.verdict {
        GapVerdict::NoPower(NoPowerReason::BelowPowerBar { power }) => assert!(power < 0.8),
        other => panic!("expected below_power_bar, got {other:?}"),
    }
}

#[test]
fn gap_with_identical_changes_reads_zero_variance() {
    let versions = [
        version("v1", 40, base, base),
        version("v2", 40, |i| base(i) + 0.1, |i| base(i) + 0.1),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        GapVerdict::NoPower(NoPowerReason::ZeroVariance)
    );
}

#[test]
fn gap_averages_repeated_runs_within_a_case() {
    let mut v = version("v1", 3, |_| 0.0, |_| 0.0);
    v.public[0].runs = vec![0.0, 1.0, 2.0];
    let report = dev_sealed_gap(&[v], config(0.05)).unwrap();
    assert_eq!(report.versions[0].public.cases, 3);
    assert!((report.versions[0].public.mean - 1.0 / 3.0).abs() < 1e-15);
}

#[test]
fn gap_refusals_are_typed() {
    let ok = || version("v1", 3, base, base);
    let cfg = config(0.05);
    assert_eq!(dev_sealed_gap(&[], cfg), Err(InputError::NoVersions));

    let mut v = ok();
    v.label.clear();
    assert_eq!(
        dev_sealed_gap(&[v], cfg),
        Err(InputError::EmptyVersionLabel { index: 0 })
    );

    assert_eq!(
        dev_sealed_gap(&[ok(), ok()], cfg).unwrap_err().code(),
        "duplicate_version_label"
    );

    let mut v = ok();
    v.sealed.clear();
    assert_eq!(
        dev_sealed_gap(&[v], cfg),
        Err(InputError::EmptySet {
            version: "v1".into(),
            set: CaseSet::Sealed
        })
    );

    let mut v = ok();
    v.public[1].case_id = v.public[0].case_id.clone();
    assert_eq!(
        dev_sealed_gap(&[v], cfg).unwrap_err().code(),
        "duplicate_case"
    );

    let mut v = ok();
    v.sealed[0].case_id = v.public[2].case_id.clone();
    assert_eq!(
        dev_sealed_gap(&[v], cfg),
        Err(InputError::CaseInBothSets {
            version: "v1".into(),
            case_id: "pub-002".into()
        })
    );

    let mut v = ok();
    v.public[0].runs.clear();
    assert_eq!(dev_sealed_gap(&[v], cfg).unwrap_err().code(), "no_runs");

    let mut v = ok();
    v.sealed[1].runs.push(f64::NAN);
    assert_eq!(
        dev_sealed_gap(&[v], cfg).unwrap_err().code(),
        "non_finite_score"
    );

    let mut v = ok();
    v.public[0].case_id.clear();
    assert_eq!(dev_sealed_gap(&[v], cfg), Err(InputError::EmptyCaseId));

    let mut later = ok();
    later.label = "v2".into();
    later.sealed[2].case_id = "seal-new".into();
    assert_eq!(
        dev_sealed_gap(&[ok(), later], cfg),
        Err(InputError::CaseSetChanged {
            set: CaseSet::Sealed,
            case_id: "seal-new".into()
        })
    );

    let mut later = ok();
    later.label = "v2".into();
    later.public.pop();
    assert_eq!(
        dev_sealed_gap(&[ok(), later], cfg),
        Err(InputError::CaseSetChanged {
            set: CaseSet::Public,
            case_id: "pub-002".into()
        })
    );

    for bad in [0.0, -0.1, f64::NAN, f64::INFINITY] {
        assert_eq!(
            CheckConfig::new(Alpha::new(0.05).unwrap(), bad),
            Err(InputError::InvalidMinEffect)
        );
    }
}

fn cohort_case(id: String, family: &str, cohort: Cohort, score: f64) -> CohortCase {
    CohortCase {
        case_id: id,
        family: family.to_owned(),
        cohort,
        runs: vec![score],
    }
}

/// `old` and `fresh` cases in `family`, centred on `level` with fresh cases
/// shifted by `-drop`.
fn family(name: &str, level: f64, old: usize, fresh: usize, drop: f64) -> Vec<CohortCase> {
    let mut out = Vec::new();
    for i in 0..old {
        out.push(cohort_case(
            format!("{name}-old-{i}"),
            name,
            Cohort::Old,
            level + wiggle(i, 0.7, 0.05),
        ));
    }
    for i in 0..fresh {
        out.push(cohort_case(
            format!("{name}-new-{i}"),
            name,
            Cohort::Fresh,
            level - drop + wiggle(i, 2.9, 0.05),
        ));
    }
    out
}

#[test]
fn fresh_case_check_flags_older_cases_that_score_higher_within_family() {
    let cases = [
        family("momentum", 0.8, 15, 12, 0.2),
        family("carry", 0.5, 15, 12, 0.2),
        family("breakout", 0.3, 15, 12, 0.2),
    ]
    .concat();
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(report.method, FreshCaseMethod::StratifiedByFamily);
    assert_eq!(report.verdict, FreshCaseVerdict::OldCasesLeakedOrSaturated);
    assert_eq!(report.verdict.code(), "old_cases_leaked_or_saturated");
    assert!((report.drop.value - 0.2).abs() < 0.03);
    let weights: f64 = report.families.iter().map(|f| f.weight).sum();
    assert!((weights - 1.0).abs() < 1e-12);
}

#[test]
fn fresh_case_check_does_not_mistake_a_harder_family_for_a_drop() {
    // Old cases sit mostly in an easy family and fresh cases mostly in a hard
    // one. Pooled, that is a drop of about 0.5; within each family there is none.
    let cases = [
        family("easy", 0.9, 30, 3, 0.0),
        family("hard", 0.3, 3, 30, 0.0),
    ]
    .concat();
    let report = fresh_case_check(&cases, config(0.1)).unwrap();
    assert_eq!(report.method, FreshCaseMethod::StratifiedByFamily);
    assert!(report.old_mean - report.fresh_mean > 0.4);
    assert!(report.drop.value.abs() < 0.05);
    assert_eq!(report.verdict, FreshCaseVerdict::NotFlagged);
}

#[test]
fn fresh_case_check_without_a_drop_is_not_flagged() {
    let cases = [
        family("momentum", 0.8, 15, 12, 0.0),
        family("carry", 0.5, 15, 12, 0.0),
        family("breakout", 0.3, 15, 12, 0.0),
    ]
    .concat();
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(report.verdict, FreshCaseVerdict::NotFlagged);
    assert!(report.power.unwrap() >= 0.8);
}

#[test]
fn fresh_case_check_reads_no_power_below_the_floor_and_counts_exclusions() {
    let cases = [
        family("momentum", 0.8, 10, 5, 0.4),
        family("solo", 0.5, 4, 1, 0.4),
    ]
    .concat();
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(report.excluded_families, vec!["solo".to_owned()]);
    assert_eq!(report.cases_excluded, 5);
    assert_eq!(
        report.verdict,
        FreshCaseVerdict::NoPower(NoPowerReason::TooFewCases { cases: 5 })
    );
}

#[test]
fn fresh_case_check_with_a_noisy_null_reads_no_power_not_clean() {
    let mut cases = Vec::new();
    for i in 0..40 {
        cases.push(cohort_case(
            format!("o{i}"),
            "f",
            Cohort::Old,
            wiggle(i, 0.1, 0.9),
        ));
        cases.push(cohort_case(
            format!("n{i}"),
            "f",
            Cohort::Fresh,
            wiggle(i, 1.9, 0.9),
        ));
    }
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert!(matches!(
        report.verdict,
        FreshCaseVerdict::NoPower(NoPowerReason::BelowPowerBar { .. })
    ));
}

#[test]
fn fresh_case_check_pools_when_no_family_has_two_cases_of_each_age() {
    let mut cases = Vec::new();
    for f in 0..35 {
        let name = format!("fam{f}");
        cases.extend(family(&name, 0.5 + wiggle(f, 0.4, 0.1), 1, 1, 0.3));
    }
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(report.method, FreshCaseMethod::Pooled);
    assert_eq!(report.method.code(), "pooled");
    assert_eq!((report.old_cases_used, report.fresh_cases_used), (35, 35));
    assert_eq!(report.verdict, FreshCaseVerdict::OldCasesLeakedOrSaturated);
}

#[test]
fn fresh_case_check_with_identical_scores_reads_zero_variance() {
    let mut cases = Vec::new();
    for i in 0..35 {
        cases.push(cohort_case(format!("o{i}"), "f", Cohort::Old, 1.0));
        cases.push(cohort_case(format!("n{i}"), "f", Cohort::Fresh, 1.0));
    }
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        FreshCaseVerdict::NoPower(NoPowerReason::ZeroVariance)
    );
}

#[test]
fn fresh_case_refusals_are_typed() {
    let cfg = config(0.05);
    let only_old = family("a", 0.5, 3, 0, 0.0);
    assert_eq!(
        fresh_case_check(&only_old, cfg),
        Err(InputError::MissingCohort {
            cohort: Cohort::Fresh
        })
    );
    let only_fresh = family("a", 0.5, 0, 3, 0.0);
    assert_eq!(
        fresh_case_check(&only_fresh, cfg),
        Err(InputError::MissingCohort {
            cohort: Cohort::Old
        })
    );
    assert_eq!(
        fresh_case_check(&[], cfg),
        Err(InputError::MissingCohort {
            cohort: Cohort::Old
        })
    );

    let mut cases = family("a", 0.5, 3, 3, 0.0);
    cases[1].case_id = cases[0].case_id.clone();
    assert_eq!(
        fresh_case_check(&cases, cfg).unwrap_err().code(),
        "duplicate_case"
    );

    let mut cases = family("a", 0.5, 3, 3, 0.0);
    cases[4].family.clear();
    assert_eq!(
        fresh_case_check(&cases, cfg).unwrap_err().code(),
        "empty_family"
    );

    let mut cases = family("a", 0.5, 3, 3, 0.0);
    cases[2].runs = vec![f64::INFINITY];
    assert_eq!(
        fresh_case_check(&cases, cfg).unwrap_err().code(),
        "non_finite_score"
    );

    let mut cases = family("a", 0.5, 3, 3, 0.0);
    cases[3].runs.clear();
    assert_eq!(fresh_case_check(&cases, cfg).unwrap_err().code(), "no_runs");
}

#[test]
fn every_refusal_has_a_distinct_code_and_a_message() {
    let all = [
        InputError::InvalidMinEffect,
        InputError::NoVersions,
        InputError::EmptyVersionLabel { index: 0 },
        InputError::DuplicateVersionLabel { label: "v".into() },
        InputError::EmptySet {
            version: "v".into(),
            set: CaseSet::Public,
        },
        InputError::EmptyCaseId,
        InputError::DuplicateCase {
            case_id: "c".into(),
        },
        InputError::CaseInBothSets {
            version: "v".into(),
            case_id: "c".into(),
        },
        InputError::NoRuns {
            case_id: "c".into(),
        },
        InputError::NonFiniteScore {
            case_id: "c".into(),
        },
        InputError::CaseSetChanged {
            set: CaseSet::Sealed,
            case_id: "c".into(),
        },
        InputError::EmptyFamily {
            case_id: "c".into(),
        },
        InputError::MissingCohort {
            cohort: Cohort::Fresh,
        },
    ];
    let codes: std::collections::BTreeSet<&str> = all.iter().map(InputError::code).collect();
    assert_eq!(codes.len(), all.len());
    for e in &all {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn codes_and_accessors_are_stable() {
    assert_eq!(CaseSet::Public.code(), "public");
    assert_eq!(CaseSet::Sealed.code(), "sealed");
    assert_eq!(Cohort::Old.code(), "old");
    assert_eq!(Cohort::Fresh.code(), "fresh");
    assert_eq!(NoPowerReason::SingleVersion.code(), "single_version");
    assert_eq!(
        NoPowerReason::TooFewCases { cases: 1 }.code(),
        "too_few_cases"
    );
    assert_eq!(NoPowerReason::ZeroVariance.code(), "zero_variance");
    assert_eq!(
        NoPowerReason::BelowPowerBar { power: 0.5 }.code(),
        "below_power_bar"
    );
    assert_eq!(
        FreshCaseMethod::StratifiedByFamily.code(),
        "stratified_by_family"
    );
    let cfg = config(0.05);
    assert_eq!(cfg.min_effect(), 0.05);
    assert_eq!(cfg.alpha().get(), 0.05);
}

#[test]
fn intervals_are_the_estimate_plus_and_minus_z_standard_errors() {
    let report =
        dev_sealed_gap(&[version("v1", 40, |i| base(i) + 0.1, base)], config(0.05)).unwrap();
    let gap = report.versions[0].gap;
    let se = gap.standard_error.unwrap();
    let z = report.critical_z;
    assert_eq!(gap.interval, Some((gap.value - z * se, gap.value + z * se)));
}

#[test]
fn a_standard_error_far_below_large_changes_is_rounding_residue() {
    // Changes near 1e6 that differ by about 1e-8: a standard error near 1e-9
    // is below 1e-12 times the scale, so it is residue, not spread.
    let versions = [
        version("v1", 40, |_| 0.0, |_| 0.0),
        version(
            "v2",
            40,
            |i| 1e6 + 1e-8 * (i % 3) as f64,
            |i| 1e6 + 1e-8 * (i % 5) as f64,
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        GapVerdict::NoPower(NoPowerReason::ZeroVariance)
    );
}

#[test]
fn a_standard_error_below_the_absolute_floor_is_rounding_residue() {
    // Changes of order 1e-13: the floor is 1e-12 times one plus the scale.
    let versions = [
        version("v1", 40, |_| 0.0, |_| 0.0),
        version(
            "v2",
            40,
            |i| 1e-13 * (i % 3) as f64,
            |i| 1e-13 * (i % 5) as f64,
        ),
    ];
    let report = dev_sealed_gap(&versions, config(0.05)).unwrap();
    assert_eq!(
        report.verdict,
        GapVerdict::NoPower(NoPowerReason::ZeroVariance)
    );
    let mut cases = Vec::new();
    for i in 0..35 {
        cases.push(cohort_case(
            format!("o{i}"),
            "f",
            Cohort::Old,
            1e-13 * (i % 3) as f64,
        ));
        cases.push(cohort_case(format!("n{i}"), "f", Cohort::Fresh, 0.0));
    }
    assert_eq!(
        fresh_case_check(&cases, config(0.05)).unwrap().verdict,
        FreshCaseVerdict::NoPower(NoPowerReason::ZeroVariance)
    );
}

#[test]
fn pooled_drop_is_older_mean_minus_fresh_mean() {
    let cases = vec![
        cohort_case("o1".into(), "a", Cohort::Old, 0.9),
        cohort_case("n1".into(), "a", Cohort::Fresh, 0.3),
        cohort_case("o2".into(), "b", Cohort::Old, 0.5),
        cohort_case("n2".into(), "b", Cohort::Fresh, 0.1),
    ];
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    assert_eq!(report.method, FreshCaseMethod::Pooled);
    assert_eq!(report.drop.value, 0.7 - 0.2);
}

#[test]
fn family_weights_are_normalised_harmonic_sizes() {
    // Family a: 2 old, 2 fresh, 2*2/4 = 1. Family b: 2 old, 4 fresh,
    // 2*4/6 = 4/3. Normalised: 3/7 and 4/7. The fresh counts differ, so a
    // weight built as o / f / (o + f) would give 3/4 and 1/4 instead.
    let cases = [family("a", 0.5, 2, 2, 0.1), family("b", 0.5, 2, 4, 0.1)].concat();
    let report = fresh_case_check(&cases, config(0.05)).unwrap();
    let weights: Vec<f64> = report.families.iter().map(|f| f.weight).collect();
    assert!((weights[0] - 3.0 / 7.0).abs() < 1e-15, "{weights:?}");
    assert!((weights[1] - 4.0 / 7.0).abs() < 1e-15, "{weights:?}");
}
