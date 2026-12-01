//! The Wilson interval at a declared confidence level.
//!
//! `wilson_interval_95` predates the level parameter. Its bits are pinned here
//! from the function as it stood before the parameter existed (v0.29.1), so a
//! refactor of the shared body cannot move them.

use sharpebench_stats::stats::norm_ppf;
use sharpebench_stats::{
    wilson_interval, wilson_interval_95, ProportionInterval, StatisticalError, WilsonConfidence,
};

/// `(hits, total, lower bits, upper bits)` from v0.29.1's `wilson_interval_95`.
const PINS_95: [(usize, usize, u64, u64); 11] = [
    (0, 1, 0x0000000000000000, 0x3fe963f2b137a224),
    (0, 20, 0x3c70000000000000, 0x3fc49fbfca33290c),
    (20, 20, 0x3fead8100d7335be, 0x3ff0000000000000),
    (1, 2, 0x3fb83332751478d4, 0x3fecf999b15d70e6),
    (7, 13, 0x3fd2a6eb63b011be, 0x3fe892f57c1c9161),
    (128, 200, 0x3fe24908b3654344, 0x3fe6817fd5d90f98),
    (150, 200, 0x3fe5f0eb2db69089, 0x3fe9c1e41081ded9),
    (102, 150, 0x3fe340c416d405e0, 0x3fe7fab6ba427f46),
    (100, 150, 0x3fe2d00e8ee30d72, 0x3fe7966ca47da6bc),
    (999, 1000, 0x3fefd1c6b26b6469, 0x3feffe8dc16394f5),
    (3, 1_000_000, 0x3eb11e0817ca4100, 0x3ee27fd197e92548),
];

fn bits(interval: ProportionInterval) -> (u64, u64) {
    (interval.lower.to_bits(), interval.upper.to_bits())
}

fn level(value: f64) -> WilsonConfidence {
    WilsonConfidence::new(value).expect("valid level")
}

#[test]
fn the_95_interval_keeps_its_v0_29_1_bits() {
    for (hits, total, lower, upper) in PINS_95 {
        let interval = wilson_interval_95(hits, total).expect("valid counts");
        assert_eq!(bits(interval), (lower, upper), "{hits}/{total}");
    }
}

#[test]
fn every_spelling_of_95_percent_gives_the_same_bits() {
    let declared = level(0.95);
    assert_eq!(declared, WilsonConfidence::NINETY_FIVE);
    assert_eq!(declared.level(), 0.95);
    assert_eq!(declared.z(), 1.959_963_984_540_054);
    for (hits, total, lower, upper) in PINS_95 {
        for confidence in [declared, WilsonConfidence::NINETY_FIVE] {
            let interval = wilson_interval(hits, total, confidence).expect("valid counts");
            assert_eq!(bits(interval), (lower, upper), "{hits}/{total}");
        }
    }
}

#[test]
fn other_levels_take_the_quantile_of_the_published_normal() {
    // Reference quantiles from an exact inverse normal; the frozen Acklam
    // approximation, anchored to the exact 95% quantile, agrees to about 1e-9.
    let anchor = WilsonConfidence::NINETY_FIVE.z() / norm_ppf(0.975);
    for (value, reference) in [
        (0.85, 1.439_531_470_938_456_3),
        (0.90, 1.644_853_626_951_472_2),
        (0.99, 2.575_829_303_548_900_4),
        (0.50, 0.674_489_750_196_081_7),
    ] {
        let confidence = level(value);
        assert_eq!(confidence.level(), value);
        assert_eq!(
            confidence.z(),
            norm_ppf(0.5 + value / 2.0) * anchor,
            "{value}"
        );
        assert!(
            (confidence.z() - reference).abs() < 1e-8,
            "{value}: {}",
            confidence.z()
        );
    }
}

#[test]
fn the_interval_at_a_level_is_the_wilson_formula_at_its_quantile() {
    let confidence = level(0.85);
    let z = confidence.z();
    for (hits, total) in [(0usize, 5usize), (3, 7), (128, 200), (40, 40)] {
        let (n, x) = (total as f64, hits as f64);
        let z2 = z * z;
        let denominator = n + z2;
        let center = (x + z2 / 2.0) / denominator;
        let spread = z / denominator * (x * (n - x) / n + z2 / 4.0).sqrt();
        let expected = ProportionInterval {
            lower: (center - spread).max(0.0),
            upper: (center + spread).min(1.0),
        };
        let got = wilson_interval(hits, total, confidence).expect("valid counts");
        assert_eq!(bits(got), bits(expected), "{hits}/{total}");
    }
}

#[test]
fn a_higher_level_never_narrows_the_interval() {
    let levels = [0.5, 0.8, 0.85, 0.9, 0.95, 0.99, 0.999];
    for (hits, total) in [(0usize, 10usize), (5, 10), (10, 10), (128, 200), (1, 1000)] {
        let intervals: Vec<ProportionInterval> = levels
            .iter()
            .map(|&value| wilson_interval(hits, total, level(value)).expect("valid counts"))
            .collect();
        for pair in intervals.windows(2) {
            assert!(pair[1].lower <= pair[0].lower, "{hits}/{total}");
            assert!(pair[1].upper >= pair[0].upper, "{hits}/{total}");
        }
        // An 85% interval sits strictly inside the 95% one away from the clamps.
        if hits > 0 && hits < total {
            let narrow = wilson_interval(hits, total, level(0.85)).expect("valid counts");
            let wide = wilson_interval_95(hits, total).expect("valid counts");
            assert!(narrow.lower > wide.lower && narrow.upper < wide.upper);
        }
    }
}

/// The level `steps` doubles away from 0.95 (negative steps go down).
fn ulps_from_95(steps: i64) -> f64 {
    f64::from_bits((0.95f64.to_bits() as i64 + steps) as u64)
}

#[test]
fn the_quantile_joins_the_95_constant_from_both_sides() {
    let at = WilsonConfidence::NINETY_FIVE.z();
    for steps in 1..=64 {
        let below = level(ulps_from_95(-steps)).z();
        let above = level(ulps_from_95(steps)).z();
        // Monotone across the join: no level under 0.95 asks for a wider
        // interval than 95%, and none over it for a narrower one.
        assert!(below <= at, "-{steps} ulps: {below:e} > {at:e}");
        assert!(above >= at, "+{steps} ulps: {above:e} < {at:e}");
        // Continuous: the frozen approximation's rounding noise here is under
        // 1e-12; the gap between Acklam and the exact quantile is 1.6e-9.
        assert!(at - below < 1e-11, "-{steps} ulps: gap {:e}", at - below);
        assert!(above - at < 1e-11, "+{steps} ulps: gap {:e}", above - at);
    }
}

#[test]
fn the_interval_does_not_jump_at_95_percent() {
    let at = wilson_interval_95(7, 13).expect("valid counts");
    let below = wilson_interval(7, 13, level(ulps_from_95(-1))).expect("valid counts");
    let above = wilson_interval(7, 13, level(ulps_from_95(1))).expect("valid counts");
    assert!(below.lower >= at.lower && below.upper <= at.upper);
    assert!(above.lower <= at.lower && above.upper >= at.upper);
    assert!((above.upper - below.upper).abs() < 1e-11);
    assert!((above.lower - below.lower).abs() < 1e-11);
}

#[test]
fn the_quantile_rises_with_the_level_on_a_fine_grid() {
    // A step of 1e-8 in level moves the quantile by about 8e-8 here, far
    // above the approximation's rounding noise, so any fall is a defect.
    let mut previous = 0.0;
    let mut value = 0.940;
    // inv: previous is the quantile at the last level visited.
    // term: value rises by 1e-8 to 0.960.
    while value < 0.960 {
        let z = level(value).z();
        assert!(z > previous, "{value}: {z:e} after {previous:e}");
        previous = z;
        value += 1e-8;
    }
}

#[test]
fn bounds_at_zero_and_all_hits_are_exact_and_ordered() {
    // The true bound is 0 with no hit and 1 with every trial a hit; the
    // formula leaves rounding residue there (the frozen 95% interval keeps
    // its own, 1.1e-17 for 0 of 20).
    for total in 1usize..=60 {
        let at_95 = wilson_interval_95(0, total).expect("valid counts");
        let full_95 = wilson_interval_95(total, total).expect("valid counts");
        for value in [0.9, 0.99] {
            let none = wilson_interval(0, total, level(value)).expect("valid counts");
            let all = wilson_interval(total, total, level(value)).expect("valid counts");
            if value > 0.95 {
                assert_eq!(none.lower, 0.0, "{value} 0/{total}");
                assert_eq!(all.upper, 1.0, "{value} {total}/{total}");
            } else {
                // Below 95%: no wider than the frozen 95% interval.
                assert_eq!(none.lower, at_95.lower, "{value} 0/{total}");
                assert_eq!(all.upper, full_95.upper, "{value} {total}/{total}");
            }
        }
    }
}

#[test]
fn impossible_counts_are_withheld_at_every_level() {
    for confidence in [level(0.85), WilsonConfidence::NINETY_FIVE] {
        assert_eq!(wilson_interval(0, 0, confidence), None);
        assert_eq!(wilson_interval(3, 2, confidence), None);
        assert!(wilson_interval(2, 2, confidence).is_some());
    }
}

#[test]
fn level_boundaries_are_refused_with_a_typed_reason() {
    for bad in [
        0.0,
        1.0,
        -0.5,
        1.5,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        assert_eq!(
            WilsonConfidence::new(bad),
            Err(StatisticalError::InvalidParameter {
                name: "level",
                requirement: "must be finite and in (0, 1)",
            }),
            "{bad}"
        );
    }
    let no_quantile = Err(StatisticalError::InvalidParameter {
        name: "level",
        requirement: "must imply a finite positive normal quantile",
    });
    // The largest double below 1: 0.5 + level / 2 rounds to 1, the quantile is
    // infinite.
    let below_one = f64::from_bits(1.0f64.to_bits() - 1);
    assert_eq!(WilsonConfidence::new(below_one), no_quantile);
    // A level whose half rounds away against 0.5: the quantile is 0.
    assert_eq!(WilsonConfidence::new(1e-300), no_quantile);
    // Just inside both ends a finite positive quantile exists.
    assert!(WilsonConfidence::new(0.999_999).is_ok());
    assert!(WilsonConfidence::new(1e-6).is_ok());
}
