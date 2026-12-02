//! `sharpebench sealed-gap` and `sharpebench fresh-case-check` through the
//! real binary, on synthetic inputs written at test time.

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{json, Value};

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sharpebench"))
        .args(args)
        .output()
        .expect("the CLI runs")
}

fn write_input(name: &str, value: &Value) -> PathBuf {
    let path = std::env::temp_dir().join(format!(
        "sharpebench-suite-contamination-{}-{name}.json",
        std::process::id()
    ));
    std::fs::write(&path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    path
}

fn run_json(command: &str, name: &str, input: &Value) -> (Option<i32>, Value) {
    let path = write_input(&format!("{command}-{name}"), input);
    let output = cli(&[command, path.to_str().unwrap(), "--json"]);
    std::fs::remove_file(&path).ok();
    let doc = serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code(), doc)
}

fn wiggle(i: usize, salt: f64, amplitude: f64) -> f64 {
    amplitude * ((i as f64) * 1.7 + salt).sin()
}

fn set(prefix: &str, n: usize, score: impl Fn(usize) -> f64) -> Value {
    Value::Array(
        (0..n)
            .map(|i| json!({ "case_id": format!("{prefix}-{i}"), "runs": [score(i)] }))
            .collect(),
    )
}

fn gap_input(n: usize, public_shift: f64, sealed_shift: f64) -> Value {
    let base = |i: usize| 0.5 + wiggle(i, 0.3, 0.2);
    json!({
        "schema_version": "sharpebench.sealed-gap-input.v1",
        "candidate": "synthetic-candidate",
        "alpha": 0.05,
        "min_effect": 0.05,
        "versions": [
            { "label": "v1", "public": set("p", n, base), "sealed": set("s", n, base) },
            {
                "label": "v2",
                "public": set("p", n, |i| base(i) + public_shift + wiggle(i, 1.0, 0.03)),
                "sealed": set("s", n, |i| base(i) + sealed_shift + wiggle(i, 2.0, 0.03)),
            },
        ],
    })
}

#[test]
fn sealed_gap_flags_fitting_to_suite_and_is_not_a_rank_input() {
    let (code, doc) = run_json("sealed-gap", "fires", &gap_input(40, 0.15, 0.0));
    assert_eq!(code, Some(0));
    assert_eq!(doc["schema_version"], "sharpebench.sealed-gap.v1");
    assert_eq!(doc["rank_input"], false);
    assert_eq!(doc["status"], "reported");
    assert_eq!(doc["verdict"], "fitting_to_suite");
    assert_eq!(doc["no_power"], Value::Null);
    assert_eq!(doc["versions"].as_array().unwrap().len(), 2);
    assert_eq!(doc["trend"]["public_cases"], 40);
    assert!(
        doc["trend"]["divergence"]["interval"]["low"]
            .as_f64()
            .unwrap()
            > 0.0
    );
    assert_eq!(doc["min_cases_per_set"], 30);
}

#[test]
fn sealed_gap_does_not_flag_a_shared_rise() {
    let (code, doc) = run_json("sealed-gap", "shared", &gap_input(40, 0.15, 0.15));
    assert_eq!(code, Some(0));
    assert_eq!(doc["verdict"], "not_flagged");
}

#[test]
fn sealed_gap_below_the_floor_reads_no_power_with_its_reason() {
    let (code, doc) = run_json("sealed-gap", "few", &gap_input(10, 0.3, 0.0));
    assert_eq!(code, Some(0));
    assert_eq!(doc["verdict"], "no_power");
    assert_eq!(doc["no_power"]["code"], "too_few_cases");
    assert_eq!(doc["no_power"]["detail"]["cases"], 10);
}

#[test]
fn sealed_gap_refusals_are_typed_and_exit_one() {
    let mut input = gap_input(5, 0.0, 0.0);
    input["schema_version"] = json!("sharpebench.sealed-gap-input.v0");
    let (code, doc) = run_json("sealed-gap", "schema", &input);
    assert_eq!(code, Some(1));
    assert_eq!(doc["status"], "refused");
    assert_eq!(doc["code"], "unknown_schema_version");
    assert_eq!(doc["rank_input"], false);

    let mut input = gap_input(5, 0.0, 0.0);
    input["alpha"] = json!(0.5);
    assert_eq!(
        run_json("sealed-gap", "alpha", &input).1["code"],
        "invalid_alpha"
    );

    let mut input = gap_input(5, 0.0, 0.0);
    input["min_effect"] = json!(0.0);
    assert_eq!(
        run_json("sealed-gap", "effect", &input).1["code"],
        "invalid_min_effect"
    );

    let mut input = gap_input(5, 0.0, 0.0);
    input["versions"][1]["sealed"][0]["case_id"] = json!("p-0");
    assert_eq!(
        run_json("sealed-gap", "both", &input).1["code"],
        "case_in_both_sets"
    );

    let mut input = gap_input(5, 0.0, 0.0);
    input["unexpected"] = json!(1);
    assert_eq!(
        run_json("sealed-gap", "unknown", &input).1["code"],
        "invalid_input"
    );
}

#[test]
fn sealed_gap_without_a_path_prints_usage() {
    let output = cli(&["sealed-gap"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("usage: sharpebench sealed-gap"));
}

#[test]
fn sealed_gap_text_output_names_the_verdict() {
    let path = write_input("text", &gap_input(40, 0.15, 0.0));
    let output = cli(&["sealed-gap", path.to_str().unwrap()]);
    std::fs::remove_file(&path).ok();
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(text.contains("not a rank input"));
    assert!(text.contains("verdict: fitting_to_suite"));
}

fn fresh_input(per_family: usize, drop: f64) -> Value {
    let mut cases = Vec::new();
    for (f, level) in [0.8, 0.5, 0.3].into_iter().enumerate() {
        for i in 0..per_family {
            cases.push(json!({
                "case_id": format!("f{f}-old-{i}"),
                "family": format!("family-{f}"),
                "cohort": "old",
                "runs": [level + wiggle(i, 0.7, 0.05)],
            }));
            cases.push(json!({
                "case_id": format!("f{f}-new-{i}"),
                "family": format!("family-{f}"),
                "cohort": "fresh",
                "runs": [level - drop + wiggle(i, 2.9, 0.05)],
            }));
        }
    }
    json!({
        "schema_version": "sharpebench.fresh-case-input.v1",
        "candidate": "synthetic-candidate",
        "alpha": 0.05,
        "min_effect": 0.05,
        "cases": cases,
    })
}

#[test]
fn fresh_case_check_flags_a_drop_and_clears_none() {
    let (code, doc) = run_json("fresh-case-check", "fires", &fresh_input(12, 0.2));
    assert_eq!(code, Some(0));
    assert_eq!(doc["schema_version"], "sharpebench.fresh-case-check.v1");
    assert_eq!(doc["rank_input"], false);
    assert_eq!(doc["method"], "stratified_by_family");
    assert_eq!(doc["verdict"], "old_cases_leaked_or_saturated");

    let (_, doc) = run_json("fresh-case-check", "clean", &fresh_input(12, 0.0));
    assert_eq!(doc["verdict"], "not_flagged");

    let (_, doc) = run_json("fresh-case-check", "few", &fresh_input(4, 0.3));
    assert_eq!(doc["verdict"], "no_power");
    assert_eq!(doc["no_power"]["code"], "too_few_cases");
}

#[test]
fn fresh_case_check_refusals_are_typed() {
    let mut input = fresh_input(3, 0.0);
    input["cases"][0]["cohort"] = json!("ancient");
    assert_eq!(
        run_json("fresh-case-check", "cohort", &input).1["code"],
        "invalid_input"
    );

    let mut input = fresh_input(3, 0.0);
    input["cases"] = json!([]);
    let (code, doc) = run_json("fresh-case-check", "empty", &input);
    assert_eq!(code, Some(1));
    assert_eq!(doc["code"], "missing_cohort");
}
