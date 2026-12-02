//! `sharpebench sealed-gap` and `sharpebench fresh-case-check`: the two
//! report-only contamination checks of
//! [`sharpebench_stats::suite_contamination`], read from a JSON file of
//! case-level scores.
//!
//! Neither command scores, ranks or admits anything. The documents say
//! `rank_input: false`, and a verdict that cannot be reached reads `no_power`
//! with a typed reason, never a clean result. A refused input names its typed
//! code and exits 1; a report exits 0 whatever its verdict.

use serde::Deserialize;
use serde_json::{json, Value};
use sharpebench_stats::paired_binary::Alpha;
use sharpebench_stats::suite_contamination::{
    dev_sealed_gap, fresh_case_check, CaseScores, CheckConfig, Cohort, CohortCase, Estimate,
    FreshCaseReport, FreshCaseVerdict, GapReport, GapVerdict, NoPowerReason, SetSummary,
    VersionScores, MIN_CASES_PER_SET, POWER_BAR,
};

use crate::emit_json;

pub const GAP_INPUT_SCHEMA: &str = "sharpebench.sealed-gap-input.v1";
pub const GAP_SCHEMA: &str = "sharpebench.sealed-gap.v1";
pub const FRESH_INPUT_SCHEMA: &str = "sharpebench.fresh-case-input.v1";
pub const FRESH_SCHEMA: &str = "sharpebench.fresh-case-check.v1";

const GAP_USAGE: &str = "usage: sharpebench sealed-gap <input.json> [--json]";
const FRESH_USAGE: &str = "usage: sharpebench fresh-case-check <input.json> [--json]";

const GAP_TEST: &str = "intersection-union of two one-sided z tests on paired per-case \
                        changes from the first version to the latest: public change > 0 \
                        and public change > sealed change";
const FRESH_TEST: &str = "one-sided z test that older cases score above fresh cases, \
                          within family when a family has two cases of each age";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseInput {
    case_id: String,
    runs: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VersionInput {
    label: String,
    public: Vec<CaseInput>,
    sealed: Vec<CaseInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GapInput {
    schema_version: String,
    candidate: String,
    alpha: f64,
    min_effect: f64,
    versions: Vec<VersionInput>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CohortInput {
    Old,
    Fresh,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CohortCaseInput {
    case_id: String,
    family: String,
    cohort: CohortInput,
    runs: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FreshInput {
    schema_version: String,
    candidate: String,
    alpha: f64,
    min_effect: f64,
    cases: Vec<CohortCaseInput>,
}

/// A refusal: a typed code and a message.
struct Refusal {
    code: String,
    message: String,
}

impl Refusal {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

fn read_input<T: for<'de> Deserialize<'de>>(path: &str) -> Result<T, Refusal> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Refusal::new("unreadable_input", format!("cannot read {path}: {e}")))?;
    serde_json::from_str(&text)
        .map_err(|e| Refusal::new("invalid_input", format!("invalid JSON in {path}: {e}")))
}

fn check_config(
    schema: &str,
    expected: &str,
    alpha: f64,
    min_effect: f64,
) -> Result<CheckConfig, Refusal> {
    if schema != expected {
        return Err(Refusal::new(
            "unknown_schema_version",
            format!("schema_version {schema:?} is not {expected:?}"),
        ));
    }
    let alpha = Alpha::new(alpha).ok_or_else(|| {
        Refusal::new(
            "invalid_alpha",
            "alpha must be a one-sided level in [0.02425, 0.2]",
        )
    })?;
    CheckConfig::new(alpha, min_effect).map_err(|e| Refusal::new(e.code(), e.to_string()))
}

fn cases(input: Vec<CaseInput>) -> Vec<CaseScores> {
    input
        .into_iter()
        .map(|c| CaseScores::new(c.case_id, c.runs))
        .collect()
}

fn summary(s: &SetSummary) -> Value {
    json!({ "cases": s.cases, "mean": s.mean, "standard_error": s.standard_error })
}

fn estimate(e: &Estimate) -> Value {
    json!({
        "value": e.value,
        "standard_error": e.standard_error,
        "interval": e.interval.map(|(low, high)| json!({ "low": low, "high": high })),
    })
}

fn no_power(reason: Option<NoPowerReason>) -> Value {
    match reason {
        None => Value::Null,
        Some(r) => {
            let detail = match r {
                NoPowerReason::TooFewCases { cases } => json!({ "cases": cases }),
                NoPowerReason::BelowPowerBar { power } => json!({ "power": power }),
                NoPowerReason::SingleVersion | NoPowerReason::ZeroVariance => json!({}),
            };
            json!({ "code": r.code(), "detail": detail })
        }
    }
}

fn gap_document(candidate: &str, report: &GapReport) -> Value {
    let reason = match report.verdict {
        GapVerdict::NoPower(r) => Some(r),
        _ => None,
    };
    json!({
        "schema_version": GAP_SCHEMA,
        "rank_input": false,
        "status": "reported",
        "candidate": candidate,
        "test": GAP_TEST,
        "alpha": report.alpha,
        "interval_level": 1.0 - 2.0 * report.alpha,
        "critical_z": report.critical_z,
        "min_effect": report.min_effect,
        "min_cases_per_set": MIN_CASES_PER_SET,
        "power_bar": POWER_BAR,
        "versions": report.versions.iter().map(|v| json!({
            "label": v.label,
            "public": summary(&v.public),
            "sealed": summary(&v.sealed),
            "gap": estimate(&v.gap),
        })).collect::<Vec<_>>(),
        "trend": report.trend.as_ref().map(|t| json!({
            "from": t.from,
            "to": t.to,
            "public_cases": t.public_cases,
            "sealed_cases": t.sealed_cases,
            "public_change": estimate(&t.public_change),
            "sealed_change": estimate(&t.sealed_change),
            "divergence": estimate(&t.divergence),
            "public_change_z": t.public_change_z,
            "divergence_z": t.divergence_z,
            "power_lower_bound": t.power_lower_bound,
        })),
        "verdict": report.verdict.code(),
        "no_power": no_power(reason),
    })
}

fn fresh_document(candidate: &str, report: &FreshCaseReport) -> Value {
    let reason = match report.verdict {
        FreshCaseVerdict::NoPower(r) => Some(r),
        _ => None,
    };
    json!({
        "schema_version": FRESH_SCHEMA,
        "rank_input": false,
        "status": "reported",
        "candidate": candidate,
        "test": FRESH_TEST,
        "alpha": report.alpha,
        "interval_level": 1.0 - 2.0 * report.alpha,
        "critical_z": report.critical_z,
        "min_effect": report.min_effect,
        "min_cases_per_set": MIN_CASES_PER_SET,
        "power_bar": POWER_BAR,
        "method": report.method.code(),
        "families": report.families.iter().map(|f| json!({
            "family": f.family,
            "old": summary(&f.old),
            "fresh": summary(&f.fresh),
            "weight": f.weight,
        })).collect::<Vec<_>>(),
        "excluded_families": report.excluded_families,
        "old_cases_used": report.old_cases_used,
        "fresh_cases_used": report.fresh_cases_used,
        "cases_excluded": report.cases_excluded,
        "old_mean": report.old_mean,
        "fresh_mean": report.fresh_mean,
        "drop": estimate(&report.drop),
        "drop_z": report.drop_z,
        "power": report.power,
        "verdict": report.verdict.code(),
        "no_power": no_power(reason),
    })
}

fn refuse(schema: &str, refusal: &Refusal, json: bool) -> i32 {
    if json {
        emit_json(&json!({
            "schema_version": schema,
            "rank_input": false,
            "status": "refused",
            "code": refusal.code,
            "message": refusal.message,
        }));
    } else {
        eprintln!("refused ({}): {}", refusal.code, refusal.message);
    }
    1
}

fn figure(value: Option<f64>) -> String {
    value.map_or_else(|| "n/a".to_owned(), |v| format!("{v:.4}"))
}

fn interval(e: &Estimate) -> String {
    e.interval
        .map_or_else(|| "n/a".to_owned(), |(l, h)| format!("[{l:.4}, {h:.4}]"))
}

fn print_reason(reason: &Value) {
    if !reason.is_null() {
        println!("  no_power reason: {} {}", reason["code"], reason["detail"]);
    }
}

/// `sharpebench sealed-gap <input.json> [--json]`.
pub fn run_gap(args: &[String], json: bool) -> i32 {
    let Some(path) = args.get(2).filter(|a| !a.starts_with("--")) else {
        eprintln!("{GAP_USAGE}");
        return 2;
    };
    let result = read_input::<GapInput>(path).and_then(|input| {
        let config = check_config(
            &input.schema_version,
            GAP_INPUT_SCHEMA,
            input.alpha,
            input.min_effect,
        )?;
        let versions: Vec<VersionScores> = input
            .versions
            .into_iter()
            .map(|v| VersionScores {
                label: v.label,
                public: cases(v.public),
                sealed: cases(v.sealed),
            })
            .collect();
        let report =
            dev_sealed_gap(&versions, config).map_err(|e| Refusal::new(e.code(), e.to_string()))?;
        Ok((input.candidate, report))
    });
    let (candidate, report) = match result {
        Ok(ok) => ok,
        Err(refusal) => return refuse(GAP_SCHEMA, &refusal, json),
    };
    let document = gap_document(&candidate, &report);
    if json {
        emit_json(&document);
        return 0;
    }
    println!(
        "SharpeBench public-versus-sealed gap for {candidate} (report only, not a rank input)"
    );
    println!(
        "  {:<16} {:>8} {:>8} {:>8} {:>24}",
        "version", "public", "sealed", "gap", "interval"
    );
    for v in &report.versions {
        println!(
            "  {:<16} {:>8.4} {:>8.4} {:>8.4} {:>24}",
            v.label,
            v.public.mean,
            v.sealed.mean,
            v.gap.value,
            interval(&v.gap)
        );
    }
    if let Some(t) = &report.trend {
        println!(
            "  {} -> {}: public change {:.4} {}, sealed change {:.4} {}, divergence {:.4} {}",
            t.from,
            t.to,
            t.public_change.value,
            interval(&t.public_change),
            t.sealed_change.value,
            interval(&t.sealed_change),
            t.divergence.value,
            interval(&t.divergence),
        );
        println!(
            "  z public {} divergence {} (critical {:.4}); power lower bound at {} = {}",
            figure(t.public_change_z),
            figure(t.divergence_z),
            report.critical_z,
            report.min_effect,
            figure(t.power_lower_bound)
        );
    }
    println!("  verdict: {}", report.verdict.code());
    print_reason(&document["no_power"]);
    0
}

/// `sharpebench fresh-case-check <input.json> [--json]`.
pub fn run_fresh(args: &[String], json: bool) -> i32 {
    let Some(path) = args.get(2).filter(|a| !a.starts_with("--")) else {
        eprintln!("{FRESH_USAGE}");
        return 2;
    };
    let result = read_input::<FreshInput>(path).and_then(|input| {
        let config = check_config(
            &input.schema_version,
            FRESH_INPUT_SCHEMA,
            input.alpha,
            input.min_effect,
        )?;
        let cases: Vec<CohortCase> = input
            .cases
            .into_iter()
            .map(|c| CohortCase {
                case_id: c.case_id,
                family: c.family,
                cohort: match c.cohort {
                    CohortInput::Old => Cohort::Old,
                    CohortInput::Fresh => Cohort::Fresh,
                },
                runs: c.runs,
            })
            .collect();
        let report =
            fresh_case_check(&cases, config).map_err(|e| Refusal::new(e.code(), e.to_string()))?;
        Ok((input.candidate, report))
    });
    let (candidate, report) = match result {
        Ok(ok) => ok,
        Err(refusal) => return refuse(FRESH_SCHEMA, &refusal, json),
    };
    let document = fresh_document(&candidate, &report);
    if json {
        emit_json(&document);
        return 0;
    }
    println!("SharpeBench fresh-case check for {candidate} (report only, not a rank input)");
    println!(
        "  method {}: {} older and {} fresh cases used, {} excluded",
        report.method.code(),
        report.old_cases_used,
        report.fresh_cases_used,
        report.cases_excluded
    );
    println!(
        "  older mean {:.4}, fresh mean {:.4}, drop {:.4} {}",
        report.old_mean,
        report.fresh_mean,
        report.drop.value,
        interval(&report.drop)
    );
    println!(
        "  z {} (critical {:.4}); power at {} = {}",
        figure(report.drop_z),
        report.critical_z,
        report.min_effect,
        figure(report.power)
    );
    println!("  verdict: {}", report.verdict.code());
    print_reason(&document["no_power"]);
    0
}
