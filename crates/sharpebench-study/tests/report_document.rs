//! The versioned study report document: written, read back, verified against
//! the protocol, and refused for each way it can be wrong.

mod common;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use common::valid_protocol;
use serde_json::Value;
use sharpebench_study::refusal::PrecisionError;
use sharpebench_study::{
    ClaimStatus, ProtocolRefusal, ReportDocumentError, ReportRefusal, ReportRefusalDocument,
    StudyReport, StudyReportDocument, STUDY_REPORT_DOCUMENT_VERSION,
    STUDY_REPORT_REFUSAL_DOCUMENT_VERSION,
};

const UPDATE_ENV: &str = "SHARPEBENCH_UPDATE_GOLDEN";

fn report() -> StudyReport {
    StudyReport::from_realized_runs(&valid_protocol(), "per_entry", 20, 500).expect("report")
}

fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name)
}

/// The committed example, rewritten first when regeneration is requested
/// locally. Setting the variable in CI is refused.
fn committed(name: &str, contents: &str) -> String {
    let requested = std::env::var_os(UPDATE_ENV).is_some_and(|v| !v.is_empty() && v != "0");
    assert!(
        !(requested && std::env::var_os("CI").is_some()),
        "{UPDATE_ENV} is set in a CI environment"
    );
    if requested {
        std::fs::write(example(name), contents).expect("write example");
    }
    std::fs::read_to_string(example(name)).expect("read example")
}

#[test]
fn a_report_document_round_trips_and_verifies() {
    let report = report();
    let document = report.to_document();
    assert_eq!(document.schema_version, STUDY_REPORT_DOCUMENT_VERSION);
    let text = document.to_json();
    let read = StudyReportDocument::from_json(&text).expect("reads");
    assert_eq!(read, document);
    assert_eq!(read.to_json(), text);
    assert_eq!(read.verify(&valid_protocol()), Ok(report.clone()));
    // The document is the report's own serialization plus its version.
    let mut serialized = serde_json::to_value(&report).unwrap();
    serialized["schema_version"] = Value::from(STUDY_REPORT_DOCUMENT_VERSION);
    assert_eq!(serde_json::to_value(&document).unwrap(), serialized);
}

#[test]
fn the_committed_examples_are_current() {
    let text = report().to_document().to_json();
    assert_eq!(committed("study-report.json", &text), text);
    let refusal = StudyReport::from_realized_runs(&valid_protocol(), "per_entry", 20, 60)
        .expect_err("sixty runs miss the precision target");
    assert!(matches!(
        refusal,
        ReportRefusal::PrecisionTargetUnmet { .. }
    ));
    let text = refusal.to_document().to_json();
    assert_eq!(committed("study-report-refusal.json", &text), text);
    ReportRefusalDocument::from_json(&text).expect("the refusal example reads");
}

fn mutated(edit: impl FnOnce(&mut Value)) -> String {
    let mut value = serde_json::to_value(report().to_document()).unwrap();
    edit(&mut value);
    value.to_string()
}

#[test]
fn unknown_missing_and_duplicate_keys_are_typed_refusals() {
    assert_eq!(
        StudyReportDocument::from_json(&mutated(|v| v["bonus"] = Value::from(1))),
        Err(ReportDocumentError::UnknownKey {
            key: "bonus".into()
        })
    );
    assert_eq!(
        StudyReportDocument::from_json(&mutated(
            |v| v["precision"]["interval"]["width"] = Value::from(0.1)
        )),
        Err(ReportDocumentError::UnknownKey {
            key: "width".into()
        })
    );
    assert_eq!(
        StudyReportDocument::from_json(&mutated(|v| {
            v.as_object_mut().unwrap().remove("planned_runs");
        })),
        Err(ReportDocumentError::MissingKey {
            key: "planned_runs".into()
        })
    );
    assert_eq!(
        StudyReportDocument::from_json(&mutated(|v| {
            v["precision"].as_object_mut().unwrap().remove("interval");
        })),
        Err(ReportDocumentError::MissingKey {
            key: "interval".into()
        })
    );
    let text = report().to_document().to_json();
    let duplicated = text.replacen(
        "\"estimand\"",
        "\"estimand\": \"power\",\n  \"estimand\"",
        1,
    );
    assert_eq!(
        StudyReportDocument::from_json(&duplicated),
        Err(ReportDocumentError::DuplicateKey {
            key: "estimand".into()
        })
    );
    assert!(matches!(
        StudyReportDocument::from_json(&mutated(|v| v["planned_runs"] = Value::from("many"))),
        Err(ReportDocumentError::Malformed { .. })
    ));
    assert!(matches!(
        StudyReportDocument::from_json("{"),
        Err(ReportDocumentError::Malformed { .. })
    ));
    assert_eq!(
        StudyReportDocument::from_json(&mutated(
            |v| v["schema_version"] = Value::from("sharpebench.study-report.v0")
        )),
        Err(ReportDocumentError::UnsupportedVersion {
            found: "sharpebench.study-report.v0".into(),
            supported: STUDY_REPORT_DOCUMENT_VERSION,
        })
    );
}

fn verify(edit: impl FnOnce(&mut StudyReportDocument)) -> Result<StudyReport, ReportDocumentError> {
    let mut document = report().to_document();
    edit(&mut document);
    document.verify(&valid_protocol())
}

#[test]
fn verification_recomputes_and_names_the_field_that_differs() {
    assert_eq!(
        verify(|d| d.precision.interval.upper =
            f64::from_bits(d.precision.interval.upper.to_bits() - 1)),
        Err(ReportDocumentError::Mismatch {
            field: "precision.interval"
        })
    );
    assert_eq!(
        verify(|d| d.claims[0].status = match d.claims[0].status {
            ClaimStatus::Supported => ClaimStatus::NotSupported,
            ClaimStatus::NotSupported => ClaimStatus::Supported,
        }),
        Err(ReportDocumentError::Mismatch { field: "claims" })
    );
    assert_eq!(
        verify(|d| d.claims.clear()),
        Err(ReportDocumentError::Mismatch { field: "claims" })
    );
    assert_eq!(
        verify(|d| d.planned_runs = 5_000),
        Err(ReportDocumentError::Mismatch {
            field: "planned_runs"
        })
    );
    assert_eq!(
        verify(|d| d.protocol_id = "another-study".into()),
        Err(ReportDocumentError::Mismatch {
            field: "protocol_id"
        })
    );
    assert_eq!(
        verify(|d| d.protocol_version.patch += 1),
        Err(ReportDocumentError::Mismatch {
            field: "protocol_version"
        })
    );
    assert_eq!(
        verify(|d| d.tier = sharpebench_study::RunTier::CiRegression),
        Err(ReportDocumentError::Mismatch { field: "tier" })
    );
    assert_eq!(
        verify(
            |d| d.precision.confidence_level = sharpebench_study::protocol::ConfidenceLevel::Ninety
        ),
        Err(ReportDocumentError::Mismatch {
            field: "precision.confidence_level"
        })
    );
    // A smaller realized count is recomputed, not carried: the precision
    // target is missed and the report is refused.
    assert!(matches!(
        verify(|d| d.precision.realized_runs = 60),
        Err(ReportDocumentError::Refused(
            ReportRefusal::PrecisionTargetUnmet { .. }
        ))
    ));
    assert!(matches!(
        verify(|d| d.estimand = "undeclared".into()),
        Err(ReportDocumentError::Refused(
            ReportRefusal::UndeclaredEstimand { .. }
        ))
    ));
    assert!(matches!(
        verify(|d| d.precision.observed_events = 501),
        Err(ReportDocumentError::Refused(ReportRefusal::Precision(
            PrecisionError::EventsExceedTrials { .. }
        )))
    ));
    assert!(matches!(
        verify(|d| d.schema_version = "x".into()),
        Err(ReportDocumentError::UnsupportedVersion { .. })
    ));
    // An invalid protocol is refused before anything is compared.
    let mut protocol = valid_protocol();
    protocol.claims.clear();
    assert_eq!(
        report().to_document().verify(&protocol),
        Err(ReportDocumentError::Refused(ReportRefusal::Protocol(
            Box::new(ProtocolRefusal::NoClaims)
        )))
    );
}

fn refusals() -> Vec<ReportRefusal> {
    vec![
        ReportRefusal::Protocol(Box::new(ProtocolRefusal::NoClaims)),
        ReportRefusal::UndeclaredEstimand {
            estimand: "power_at_zero".into(),
        },
        ReportRefusal::Precision(PrecisionError::NoTrials),
        StudyReport::from_realized_runs(&valid_protocol(), "per_entry", 20, 60).unwrap_err(),
    ]
}

#[test]
fn every_refusal_becomes_a_document_that_reads_back() {
    let codes: Vec<String> = refusals()
        .iter()
        .map(|refusal| {
            let document = refusal.to_document();
            assert_eq!(
                document.schema_version,
                STUDY_REPORT_REFUSAL_DOCUMENT_VERSION
            );
            assert_eq!(document.code, refusal.code());
            assert_eq!(document.message, refusal.to_string());
            let read = ReportRefusalDocument::from_json(&document.to_json()).expect("reads");
            assert_eq!(read, document);
            document.code
        })
        .collect();
    assert_eq!(
        codes,
        [
            "protocol",
            "undeclared_estimand",
            "precision",
            "precision_target_unmet"
        ]
    );
    let protocol = refusals()[0].to_document();
    assert_eq!(protocol.cause_code.as_deref(), Some("no_claims"));
    let precision = refusals()[2].to_document();
    assert_eq!(precision.cause_code.as_deref(), Some("no_trials"));
}

#[test]
fn a_refusal_document_with_foreign_or_mismatched_fields_is_refused() {
    let unmet = serde_json::to_value(refusals()[3].to_document()).unwrap();
    let edit = |change: &dyn Fn(&mut Value)| {
        let mut value = unmet.clone();
        change(&mut value);
        ReportRefusalDocument::from_json(&value.to_string())
    };
    assert!(matches!(
        edit(&|v| v["code"] = Value::from("timeout")),
        Err(ReportDocumentError::Malformed { .. })
    ));
    assert!(matches!(
        edit(&|v| {
            v.as_object_mut().unwrap().remove("realized_runs");
        }),
        Err(ReportDocumentError::Malformed { .. })
    ));
    assert!(matches!(
        edit(&|v| v["estimand"] = Value::from("per_entry")),
        Err(ReportDocumentError::Malformed { .. })
    ));
    assert_eq!(
        edit(&|v| v["extra"] = Value::from(true)),
        Err(ReportDocumentError::UnknownKey {
            key: "extra".into()
        })
    );
    assert_eq!(
        edit(&|v| {
            v.as_object_mut().unwrap().remove("message");
        }),
        Err(ReportDocumentError::MissingKey {
            key: "message".into()
        })
    );
    assert!(matches!(
        edit(&|v| v["schema_version"] = Value::from(STUDY_REPORT_DOCUMENT_VERSION)),
        Err(ReportDocumentError::UnsupportedVersion { .. })
    ));
}

fn schema() -> Value {
    serde_json::from_str(include_str!("../schema/study-report.schema.json")).expect("schema")
}

fn properties(schema: &Value, pointer: &str) -> BTreeSet<String> {
    schema
        .pointer(pointer)
        .and_then(Value::as_object)
        .unwrap_or_else(|| panic!("schema has no {pointer}"))
        .keys()
        .cloned()
        .collect()
}

fn required(schema: &Value, pointer: &str) -> BTreeSet<String> {
    schema
        .pointer(pointer)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("schema has no {pointer}"))
        .iter()
        .map(|key| key.as_str().expect("key").to_string())
        .collect()
}

fn keys(value: &Value) -> BTreeSet<String> {
    value.as_object().expect("object").keys().cloned().collect()
}

#[test]
fn the_schema_and_the_documents_name_the_same_keys() {
    let schema = schema();
    let report = serde_json::to_value(report().to_document()).unwrap();
    for (value, defs) in [
        (&report, "/$defs/report"),
        (&report["precision"], "/$defs/precision"),
        (
            &report["precision"]["interval"],
            "/$defs/precision/properties/interval",
        ),
        (&report["claims"][0], "/$defs/claim"),
    ] {
        assert_eq!(
            keys(value),
            properties(&schema, &format!("{defs}/properties")),
            "{defs}"
        );
        assert_eq!(
            keys(value),
            required(&schema, &format!("{defs}/required")),
            "{defs}"
        );
    }
    assert_eq!(
        schema.pointer("/$defs/report/properties/schema_version/const"),
        Some(&Value::from(STUDY_REPORT_DOCUMENT_VERSION))
    );
    // A refusal document writes its required keys always and each optional key
    // for some code; together they are the schema's properties.
    let mut written = BTreeSet::new();
    for refusal in refusals() {
        let value = serde_json::to_value(refusal.to_document()).unwrap();
        let present = keys(&value);
        assert!(required(&schema, "/$defs/refusal/required").is_subset(&present));
        written.extend(present);
        let code = value["code"].clone();
        let codes = schema
            .pointer("/$defs/refusal/properties/code/enum")
            .and_then(Value::as_array)
            .unwrap();
        assert!(codes.contains(&code), "{code}");
    }
    assert_eq!(written, properties(&schema, "/$defs/refusal/properties"));
    assert_eq!(
        schema.pointer("/$defs/refusal/properties/schema_version/const"),
        Some(&Value::from(STUDY_REPORT_REFUSAL_DOCUMENT_VERSION))
    );
}
