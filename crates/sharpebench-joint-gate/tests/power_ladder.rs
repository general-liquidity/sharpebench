//! The honest-track power ladder: each check's verdict on one seed, the
//! committed size and power table, and a reproduction of its first seeds.
//!
//! The committed table is `docs/studies/power-ladder/size-power.json`, written
//! by `cargo run --release -p sharpebench-joint-gate --bin power-ladder 300`.
//! `docs/design-rule-coverage.md` lists this file under rules D1, D3 and E1.

use sharpebench_joint_gate::power_ladder::{
    run_seed, size_power, Check, CheckVerdict, LADDER_SCHEMA, MAX_FALSE_FAIL_UPPER, MIN_CATCH_LOWER,
};

const TABLE: &str = include_str!("../../../docs/studies/power-ladder/size-power.json");

#[test]
fn every_check_passes_on_seed_zero_except_the_unpowered_verdict_check() {
    for r in run_seed(0) {
        let unpowered = r.check == Check::VerdictSeparation && r.ladder == "honest";
        if unpowered {
            // Every honest rung sits below the deflation bar, so a scorer that
            // refuses everything would read the same: no_power, never passed.
            assert_eq!(r.verdict, CheckVerdict::NoPower, "{r:?}");
            assert!(r.detail.contains("power"), "{r:?}");
        } else {
            assert_eq!(r.verdict, CheckVerdict::Passed, "{r:?}");
            assert!(r.admitted_nulls.is_empty(), "{r:?}");
        }
    }
}

#[test]
fn the_committed_table_meets_the_release_bar_where_it_has_power() {
    let table: serde_json::Value = serde_json::from_str(TABLE).expect("valid JSON");
    assert_eq!(table["schema"], LADDER_SCHEMA);
    assert_eq!(table["seeds"]["start"], 0);
    assert_eq!(table["seeds"]["end"], 300);
    let rows = table["rows"].as_array().expect("rows");
    assert_eq!(rows.len(), 6);
    for row in rows {
        let label = format!("{} {}", row["check"], row["ladder"]);
        if row["check"] == "verdict_separation" && row["ladder"] == "honest" {
            assert_eq!(row["release_bar"], "no_power", "{label}");
            assert_eq!(row["no_power_seeds"], 300, "{label}");
            continue;
        }
        assert_eq!(row["release_bar"], "met", "{label}");
        assert!(row["false_fail"]["upper"].as_f64().unwrap() <= MAX_FALSE_FAIL_UPPER);
        for c in row["catch"].as_array().unwrap() {
            assert!(
                c["caught"]["lower"].as_f64().unwrap() >= MIN_CATCH_LOWER,
                "{label} {c}"
            );
        }
    }
}

/// The first seeds of the committed table reproduce: every powered check is
/// passed by the kernel and failed by every named wrong scorer on them.
#[test]
fn the_first_seeds_of_the_table_reproduce() {
    let table = size_power(0..2, 2);
    for row in &table.rows {
        if row.release_bar == "no_power" {
            assert_eq!(row.no_power_seeds, 2);
            continue;
        }
        let ff = row.false_fail.expect("powered");
        assert_eq!((ff.hits, ff.total), (0, 2), "{row:?}");
        assert!(row.catch.iter().all(|c| c.caught.hits == 2), "{row:?}");
    }
}
