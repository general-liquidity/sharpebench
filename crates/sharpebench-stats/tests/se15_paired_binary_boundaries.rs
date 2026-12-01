//! `paired_binary` against the SE-15 reference fixtures.
//!
//! `fixtures/se15_paired_binary.json` transcribes the expected blocks of
//! SharpeVal's `fixtures/se15/*.json` at the commit it names, with each source
//! file's SHA-256. The values there come from SharpeVal's reference
//! implementation (`fixtures/se15/reference.py`), which is independent of the
//! Rust port. Tolerances are the specification's (section 8.3), tightened to
//! bit equality wherever the port reproduces the reference exactly.

use serde_json::Value;
use sharpebench_stats::{
    holm_exact, holm_z, mcnemar_exact_upper, noninferiority_design_floor, tango_bounds, tango_z,
    tango_z_critical, wilson_interval_95, Alpha, ExactProbability, Margin,
};

fn fixture() -> Value {
    serde_json::from_str(include_str!("fixtures/se15_paired_binary.json")).expect("fixture json")
}

fn f(value: &Value) -> f64 {
    value.as_f64().expect("number")
}

fn u(value: &Value) -> u32 {
    u32::try_from(value.as_u64().expect("count")).expect("u32 count")
}

fn alpha(value: &Value) -> Alpha {
    Alpha::new(f(value)).expect("fixture alpha in range")
}

fn margin(value: &Value) -> Margin {
    Margin::new(f(value)).expect("fixture margin in range")
}

#[test]
fn the_fixture_names_its_source() {
    let doc = fixture();
    assert_eq!(
        doc["schema_version"],
        "sharpebench.fixture.se15-paired-binary.v1"
    );
    assert_eq!(doc["source"]["repository"], "general-liquidity/sharpeval");
    assert_eq!(doc["source"]["commit"].as_str().map(str::len), Some(40));
    let files = doc["source"]["files"].as_array().expect("files");
    assert_eq!(files.len(), 20);
    for file in files {
        assert_eq!(file["sha256"].as_str().map(str::len), Some(64), "{file}");
    }
}

#[test]
fn noninferiority_statistics_match_the_reference() {
    let doc = fixture();
    let cases = doc["noninferiority"].as_array().expect("cases");
    assert_eq!(cases.len(), 13);
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let (wins, losses, n) = (u(&case["wins"]), u(&case["losses"]), u(&case["n"]));
        let m = f(&case["margin"]);
        let level = alpha(&case["alpha"]);
        let critical = tango_z_critical(level);
        assert_eq!(critical.to_bits(), f(&case["z_critical"]).to_bits(), "{id}");
        let z = tango_z(wins, losses, n, -m).expect("statistic");
        assert_eq!(z.to_bits(), f(&case["z_at_margin"]).to_bits(), "{id}");
        let (lower, upper) = tango_bounds(wins, losses, n, critical).expect("bounds");
        // The specification allows 1e-9 for the bisected bounds; the port
        // keeps the reference's bracket and step count, so they agree exactly.
        assert_eq!(lower.to_bits(), f(&case["lower_bound"]).to_bits(), "{id}");
        assert_eq!(upper.to_bits(), f(&case["upper_bound"]).to_bits(), "{id}");
        // The decision reads Z(-m) against the critical value, strictly.
        let decision = case["decision"].as_str().expect("decision");
        let expected = if z > critical {
            "pass"
        } else if z < -critical {
            "regression"
        } else {
            "inconclusive"
        };
        assert_eq!(decision, expected, "{id}");
        // Every fixture declares a minimum at or above its design floor.
        let floor = noninferiority_design_floor(margin(&case["margin"]), level);
        assert!(
            case["min_evaluable_units"].as_u64().expect("min") >= floor,
            "{id}"
        );
    }
}

#[test]
fn the_margin_boundary_fixtures_sit_either_side_of_the_critical_value() {
    let doc = fixture();
    let find = |prefix: &str| {
        doc["noninferiority"]
            .as_array()
            .expect("cases")
            .iter()
            .find(|c| c["id"].as_str().is_some_and(|id| id.starts_with(prefix)))
            .cloned()
            .expect("boundary fixture")
    };
    let (above, below) = (find("F08"), find("F09"));
    let critical = tango_z_critical(alpha(&above["alpha"]));
    assert!(f(&above["z_at_margin"]) > critical);
    assert!(f(&below["z_at_margin"]) < critical);
    assert!((f(&above["margin"]) - f(&below["margin"])).abs() < 1e-6);
}

#[test]
fn exact_mcnemar_pvalues_match_the_reference_rationals() {
    let doc = fixture();
    let cases = doc["superiority"].as_array().expect("cases");
    assert_eq!(cases.len(), 4);
    for case in cases {
        let id = case["id"].as_str().expect("id");
        let value = mcnemar_exact_upper(u(&case["wins"]), u(&case["losses"])).expect("exact");
        assert_eq!(value.to_wire(), case["pvalue"]["exact"], "{id}");
        assert_eq!(
            value.to_f64().to_bits(),
            f(&case["pvalue"]["float"]).to_bits(),
            "{id}"
        );
        let significant = value.is_below(alpha(&case["alpha"]));
        let expected = if significant {
            "significant"
        } else {
            "not_significant"
        };
        assert_eq!(case["decision"], expected, "{id}");
    }
}

#[test]
fn the_design_floor_refusal_names_the_reference_floor() {
    let doc = fixture();
    let cases = doc["design_floors"].as_array().expect("cases");
    assert_eq!(cases.len(), 1);
    for case in cases {
        let floor = noninferiority_design_floor(margin(&case["margin"]), alpha(&case["alpha"]));
        assert_eq!(floor, case["floor"].as_u64().expect("floor"));
        assert!(case["declared"].as_u64().expect("declared") < floor);
    }
}

#[test]
fn arm_rates_match_the_reference_wilson_bounds() {
    let doc = fixture();
    let rates = doc["arm_rates"].as_array().expect("rates");
    assert_eq!(rates.len(), 34);
    for rate in rates {
        let label = format!("{} {}", rate["id"], rate["arm"]);
        let passes = rate["passes"].as_u64().expect("passes") as usize;
        let units = rate["units"].as_u64().expect("units") as usize;
        let interval = wilson_interval_95(passes, units).expect("interval");
        let [lower, upper] = [f(&rate["wilson_95"][0]), f(&rate["wilson_95"][1])];
        assert!((interval.lower - lower).abs() <= 1e-15, "{label}");
        assert!((interval.upper - upper).abs() <= 1e-15, "{label}");
    }
}

#[test]
fn holm_exact_reproduces_h01_with_its_strict_equality() {
    let doc = fixture();
    let h01 = &doc["holm_exact"];
    let members: Vec<Option<ExactProbability>> = h01["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|m| {
            (!m.is_null()).then(|| {
                let value = mcnemar_exact_upper(u(&m["wins"]), u(&m["losses"])).expect("exact");
                assert_eq!(value.to_wire(), m["pvalue"]["exact"]);
                value
            })
        })
        .collect();
    let result = holm_exact(&members, alpha(&h01["alpha"]));
    let expected = h01["adjusted"].as_array().expect("adjusted");
    assert_eq!(result.adjusted.len(), expected.len());
    for (got, want) in result.adjusted.iter().zip(expected) {
        match got {
            None => assert!(want.is_null()),
            Some(value) => {
                assert_eq!(value.to_wire(), want["exact"]);
                assert_eq!(value.to_f64().to_bits(), f(&want["float"]).to_bits());
            }
        }
    }
    let rejected: Vec<bool> = h01["rejected"]
        .as_array()
        .expect("rejected")
        .iter()
        .map(|r| r.as_bool().expect("bool"))
        .collect();
    assert_eq!(result.rejected, rejected);
    // Bench's forecast Holm (`<=`) would accept the first member here: its
    // adjusted p-value equals alpha exactly.
    let first = result.adjusted[0].as_ref().expect("first member");
    assert_eq!(first.to_f64(), f(&h01["alpha"]));
}

#[test]
fn holm_z_reproduces_h02() {
    let doc = fixture();
    let h02 = &doc["holm_z"];
    let m = f(&h02["margin"]);
    let statistics: Vec<Option<f64>> = h02["members"]
        .as_array()
        .expect("members")
        .iter()
        .map(|member| {
            let z = tango_z(
                u(&member["wins"]),
                u(&member["losses"]),
                u(&member["n"]),
                -m,
            )
            .expect("statistic");
            assert_eq!(z.to_bits(), f(&member["z_at_margin"]).to_bits());
            Some(z)
        })
        .collect();
    let result = holm_z(&statistics, alpha(&h02["alpha"]));
    let tolerance = f(&h02["threshold_tolerance"]);
    for (got, want) in result
        .thresholds
        .iter()
        .zip(h02["thresholds"].as_array().expect("t"))
    {
        assert!((got.expect("threshold") - f(want)).abs() <= tolerance);
    }
    let rejected: Vec<bool> = h02["rejected"]
        .as_array()
        .expect("rejected")
        .iter()
        .map(|r| r.as_bool().expect("bool"))
        .collect();
    assert_eq!(result.rejected, rejected);
}
