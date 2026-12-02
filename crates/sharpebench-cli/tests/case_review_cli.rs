//! `sharpebench case-review` through the real binary: a valid register exits 0,
//! a refused admission exits 1 with its code, and a malformed register or
//! command line exits 2.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Dir(PathBuf);

impl Dir {
    fn new() -> Self {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "sb-case-review-cli-{}-{n}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&path).unwrap();
        Dir(path)
    }

    fn write(&self, value: &Value) -> String {
        let path = self.0.join("case-reviews.json");
        fs::write(&path, value.to_string()).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_sharpebench"))
        .args(args)
        .output()
        .expect("the CLI runs")
}

fn json_of(output: &std::process::Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| {
        panic!(
            "not JSON ({e}): {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn register(reviewer: &str, decision: &str) -> Value {
    json!({
        "schema_version": "sharpebench.case-reviews.v1",
        "records": [
            {"schema_version": "sharpebench.case-review.v1", "case_id": "window-008",
             "case_kind": "forward_window", "status": "unreviewed"},
            {"schema_version": "sharpebench.case-review.v1", "case_id": "window-009",
             "case_kind": "forward_window", "status": "reviewed",
             "review": {"reviewer": reviewer, "date": "2026-12-02",
                        "decision": decision, "notes": "checked the window header"}}
        ]
    })
}

fn committed_register() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../suites/case-reviews.json")
        .to_string_lossy()
        .into_owned()
}

#[test]
fn the_committed_register_is_valid_and_has_no_review() {
    let path = committed_register();
    let out = cli(&["case-review", "--register", &path, "--json"]);
    assert_eq!(out.status.code(), Some(0));
    let doc = json_of(&out);
    assert_eq!(doc["status"], "checked");
    assert_eq!(doc["reviewed"], 0);
    assert_eq!(doc["owner"], "Tiberiu Toca");
}

#[test]
fn a_committed_case_is_refused_admission_because_it_is_unreviewed() {
    let path = committed_register();
    let out = cli(&[
        "case-review",
        "--register",
        &path,
        "--admit",
        "window-001",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let doc = json_of(&out);
    assert_eq!(doc["refused"][0]["case_id"], "window-001");
    assert_eq!(doc["refused"][0]["code"], "unreviewed");
}

#[test]
fn an_owner_accepted_case_is_admitted() {
    let dir = Dir::new();
    let path = dir.write(&register("Tiberiu Toca", "accept"));
    let out = cli(&["case-review", "--register", &path, "--admit", "window-009"]);
    assert_eq!(out.status.code(), Some(0), "{:?}", out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("admitted window-009 (reviewed by Tiberiu Toca on 2026-12-02)"));
}

#[test]
fn one_refusal_among_several_admissions_exits_one() {
    let dir = Dir::new();
    let path = dir.write(&register("Tiberiu Toca", "accept"));
    let out = cli(&[
        "case-review",
        "--register",
        &path,
        "--admit",
        "window-009",
        "--admit",
        "window-008",
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(1));
    let doc = json_of(&out);
    assert_eq!(doc["admitted"][0]["case_id"], "window-009");
    assert_eq!(doc["refused"][0]["code"], "unreviewed");
}

#[test]
fn a_non_owner_or_rejected_review_is_refused_with_its_code() {
    for (reviewer, decision, code) in [
        ("Someone Else", "accept", "reviewer_not_owner"),
        ("Tiberiu Toca", "reject", "not_accepted"),
        ("Tiberiu Toca", "revise", "not_accepted"),
    ] {
        let dir = Dir::new();
        let path = dir.write(&register(reviewer, decision));
        let out = cli(&[
            "case-review",
            "--register",
            &path,
            "--admit",
            "window-009",
            "--json",
        ]);
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(json_of(&out)["refused"][0]["code"], code);
    }
}

#[test]
fn a_malformed_register_exits_two_with_a_typed_code() {
    let dir = Dir::new();
    let mut bad = register("Tiberiu Toca", "accept");
    bad["records"][1]["review"]["date"] = json!("2026-02-30");
    let path = dir.write(&bad);
    let out = cli(&["case-review", "--register", &path, "--json"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(json_of(&out)["code"], "malformed_date");
}

#[test]
fn an_unparseable_register_exits_two() {
    let dir = Dir::new();
    let path = dir.0.join("case-reviews.json");
    fs::write(&path, "{not json").unwrap();
    let out = cli(&[
        "case-review",
        "--register",
        &path.to_string_lossy(),
        "--json",
    ]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(json_of(&out)["code"], "unreadable_register");
}

#[test]
fn a_bad_command_line_exits_two() {
    for args in [
        vec!["case-review"],
        vec!["case-review", "--register"],
        vec!["case-review", "--register", "a.json", "--admit"],
        vec!["case-review", "--register", "a.json", "--surprise"],
    ] {
        assert_eq!(cli(&args).status.code(), Some(2), "{args:?}");
    }
}
