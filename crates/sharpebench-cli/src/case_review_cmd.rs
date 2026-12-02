//! `sharpebench case-review`: check the case review register and admit cases.
//!
//! Reads a case review register (`sharpebench.case-reviews.v1`) and validates
//! it ([`sharpebench_harness::case_review`]). With one or more `--admit <id>`
//! it runs the admission gate on each case: a case is admitted only when the
//! governance owner reviewed it and accepted it.
//!
//! Exit 0: the register is valid and every case asked for was admitted. Exit 1:
//! at least one case was refused admission; each refusal is printed with its
//! code. Exit 2: the command line or the register was refused.

use serde::Serialize;
use sharpebench_harness::case_review::{
    admit, Admitted, CaseReviewRegister, CASE_REVIEWS_SCHEMA, GOVERNANCE_OWNER,
};

const USAGE: &str =
    "usage: sharpebench case-review --register <case-reviews.json> [--admit <case-id>]... [--json]";

#[derive(Serialize)]
struct Refused {
    case_id: String,
    code: &'static str,
    reason: String,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Document {
    Checked {
        schema_version: &'static str,
        owner: &'static str,
        records: usize,
        reviewed: usize,
        admitted: Vec<Admitted>,
        refused: Vec<Refused>,
    },
    Invalid {
        schema_version: &'static str,
        code: &'static str,
        reason: String,
    },
}

fn invalid(json: bool, code: &'static str, reason: String) -> i32 {
    if json {
        super::emit_json(&Document::Invalid {
            schema_version: CASE_REVIEWS_SCHEMA,
            code,
            reason,
        });
    } else {
        eprintln!("refused ({code}): {reason}");
    }
    2
}

/// Run the command; the return value is the exit code.
pub fn run(args: &[String], json: bool) -> i32 {
    let mut register_path = None;
    let mut admits = Vec::new();
    let mut rest = args.iter().skip(2);
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "--register" | "--admit" => {
                let Some(value) = rest.next().filter(|v| !v.starts_with("--")) else {
                    eprintln!("{USAGE}");
                    return 2;
                };
                if arg == "--register" {
                    if register_path.replace(value.as_str()).is_some() {
                        eprintln!("{USAGE}");
                        return 2;
                    }
                } else {
                    admits.push(value.as_str());
                }
            }
            "--json" => {}
            _ => {
                eprintln!("{USAGE}");
                return 2;
            }
        }
    }
    let Some(register_path) = register_path else {
        eprintln!("{USAGE}");
        return 2;
    };
    let text = match std::fs::read_to_string(register_path) {
        Ok(t) => t,
        Err(e) => {
            return invalid(
                json,
                "unreadable_register",
                format!("cannot read {register_path}: {e}"),
            )
        }
    };
    let register: CaseReviewRegister = match serde_json::from_str(&text) {
        Ok(r) => r,
        Err(e) => {
            return invalid(
                json,
                "unreadable_register",
                format!(
                    "{register_path} is not valid: {:?} error at line {} column {}",
                    e.classify(),
                    e.line(),
                    e.column()
                ),
            )
        }
    };
    if let Err(refusal) = register.validate() {
        return invalid(json, refusal.code(), refusal.to_string());
    }

    let mut admitted = Vec::new();
    let mut refused = Vec::new();
    for case_id in admits {
        match admit(case_id, &register) {
            Ok(a) => admitted.push(a),
            Err(refusal) => refused.push(Refused {
                case_id: case_id.to_owned(),
                code: refusal.code(),
                reason: refusal.to_string(),
            }),
        }
    }
    let code = if refused.is_empty() { 0 } else { 1 };
    let reviewed = register.reviewed_count();
    if json {
        super::emit_json(&Document::Checked {
            schema_version: CASE_REVIEWS_SCHEMA,
            owner: GOVERNANCE_OWNER,
            records: register.records.len(),
            reviewed,
            admitted,
            refused,
        });
    } else {
        println!(
            "case review register valid: {} records, {} reviewed, {} unreviewed",
            register.records.len(),
            reviewed,
            register.records.len() - reviewed
        );
        for a in &admitted {
            println!(
                "admitted {} (reviewed by {} on {})",
                a.case_id, a.reviewer, a.date
            );
        }
        for r in &refused {
            eprintln!("refused {} ({}): {}", r.case_id, r.code, r.reason);
        }
    }
    code
}
