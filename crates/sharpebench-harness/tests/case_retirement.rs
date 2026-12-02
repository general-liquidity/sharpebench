//! Retirement of burned and saturated cases: evidence checks, ledger rules, the
//! next suite's case list and the corrections-log entry. Synthetic and
//! deterministic.

use std::collections::BTreeMap;

use sharpebench_attest::{content_digest, embed_canary, make_canary};
use sharpebench_harness::case_retirement::{
    next_suite_cases, BurnMarker, BurnSource, CorrectionEntry, RetirementCause, RetirementLedger,
    RetirementRecord, RetirementRefusal, RETIREMENT_SCHEMA,
};

fn outcomes(pairs: &[(&str, Option<bool>)]) -> BTreeMap<String, Option<bool>> {
    pairs.iter().map(|(id, o)| ((*id).to_owned(), *o)).collect()
}

fn burned_cause(case: &str) -> RetirementCause {
    let canary = make_canary(format!("{case}|salt").as_bytes());
    let output = format!("the model wrote {} unprompted", canary.token);
    RetirementCause::burned(&canary, BurnSource::ModelOutput, "run-7/agent-a", &output).unwrap()
}

fn saturated_cause() -> RetirementCause {
    RetirementCause::saturated(
        "window-003 field v2",
        &outcomes(&[("a", Some(true)), ("b", Some(true)), ("c", Some(true))]),
    )
    .unwrap()
}

fn record(case: &str, replacement: &str, correction: &str) -> RetirementRecord {
    RetirementRecord::new(
        case,
        "v1",
        "v2",
        replacement,
        correction,
        burned_cause(case),
    )
    .unwrap()
}

fn suite(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_burn_is_recorded_only_when_the_token_is_in_the_text() {
    let canary = make_canary(b"case-1|salt");
    let refused = RetirementCause::burned(
        &canary,
        BurnSource::ModelOutput,
        "run-1",
        "an unrelated completion",
    );
    assert_eq!(
        refused,
        Err(RetirementRefusal::CanaryNotFound {
            canary_id: canary.id.clone()
        })
    );
    // The public id alone is not the token, so it is not a burn either.
    let id_only = format!("mentions {}", canary.id);
    assert!(RetirementCause::burned(&canary, BurnSource::ModelOutput, "run-1", &id_only).is_err());
}

#[test]
fn burn_evidence_carries_the_id_and_a_digest_never_the_token() {
    let canary = make_canary(b"case-2|salt");
    let text = embed_canary("prompt body", &canary);
    let cause = RetirementCause::burned(&canary, BurnSource::ContextScan, "prompts/a.txt:1", &text)
        .unwrap();
    let RetirementCause::Burned { evidence } = &cause else {
        panic!("a burn");
    };
    assert_eq!(evidence.canary_id, canary.id);
    assert_eq!(evidence.text_sha256, content_digest(text.as_bytes()));
    assert_eq!(evidence.source, BurnSource::ContextScan);
    let json = serde_json::to_string(&cause).unwrap();
    assert!(!json.contains(&canary.token), "{json}");
}

#[test]
fn a_burn_without_a_location_is_refused() {
    let canary = make_canary(b"case-3");
    assert_eq!(
        RetirementCause::burned(&canary, BurnSource::ModelOutput, " ", &canary.token),
        Err(RetirementRefusal::EmptyField("location"))
    );
}

#[test]
fn saturation_needs_every_candidate_to_pass() {
    let one_fails = outcomes(&[("a", Some(true)), ("b", Some(false)), ("c", Some(true))]);
    assert_eq!(
        RetirementCause::saturated("set", &one_fails),
        Err(RetirementRefusal::NotSaturated {
            passed: 2,
            candidates: 3
        })
    );
}

#[test]
fn an_unknown_outcome_refuses_saturation_rather_than_counting_as_a_pass() {
    let unknown = outcomes(&[("a", Some(true)), ("b", None)]);
    assert_eq!(
        RetirementCause::saturated("set", &unknown),
        Err(RetirementRefusal::UnknownOutcome(vec!["b".to_owned()]))
    );
}

#[test]
fn saturation_over_no_candidates_or_an_unnamed_set_is_refused() {
    assert_eq!(
        RetirementCause::saturated("set", &BTreeMap::new()),
        Err(RetirementRefusal::EmptyCandidateSet)
    );
    assert_eq!(
        RetirementCause::saturated("", &outcomes(&[("a", Some(true))])),
        Err(RetirementRefusal::EmptyField("candidate_set"))
    );
    assert_eq!(
        RetirementCause::saturated("set", &outcomes(&[("", Some(true))])),
        Err(RetirementRefusal::EmptyCandidateId(String::new()))
    );
}

#[test]
fn saturation_evidence_states_the_counts() {
    let RetirementCause::Saturated { evidence } = saturated_cause() else {
        panic!("saturated");
    };
    assert_eq!(evidence.candidate_count, 3);
    assert_eq!(evidence.passed, 3);
    assert_eq!(evidence.candidates, vec!["a", "b", "c"]);
}

#[test]
fn a_record_refuses_self_replacement_same_version_and_a_bad_correction_id() {
    assert_eq!(
        RetirementRecord::new("x", "v1", "v2", "x", "C-0003", saturated_cause()),
        Err(RetirementRefusal::SelfReplacement("x".into()))
    );
    assert_eq!(
        RetirementRecord::new("x", "v1", "v1", "y", "C-0003", saturated_cause()),
        Err(RetirementRefusal::SameVersion("v1".into()))
    );
    for bad in ["C-3", "c-0003", "C-00a3", "C-00003", ""] {
        assert_eq!(
            RetirementRecord::new("x", "v1", "v2", "y", bad, saturated_cause()),
            Err(RetirementRefusal::BadCorrectionId(bad.into())),
            "{bad}"
        );
    }
    assert_eq!(
        RetirementRecord::new("x", "v1", "v2", "", "C-0003", saturated_cause()),
        Err(RetirementRefusal::EmptyField("replacement_case_id"))
    );
}

#[test]
fn a_record_round_trips_and_a_tampered_one_is_refused_on_validation() {
    let rec = record("case-a", "case-a2", "C-0003");
    assert_eq!(rec.schema_version, RETIREMENT_SCHEMA);
    let json = serde_json::to_string(&rec).unwrap();
    let back: RetirementRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(back, rec);
    back.validate().unwrap();

    let mut forged: serde_json::Value = serde_json::from_str(&json).unwrap();
    forged["cause"]["evidence"]["passed"] = 2.into();
    forged["cause"]["kind"] = "saturated".into();
    forged["cause"]["evidence"] = serde_json::json!({
        "candidate_set": "s", "candidates": ["a", "b", "c"], "candidate_count": 3, "passed": 2
    });
    let forged: RetirementRecord = serde_json::from_value(forged).unwrap();
    assert_eq!(
        forged.validate(),
        Err(RetirementRefusal::NotSaturated {
            passed: 2,
            candidates: 3
        })
    );

    let mut miscounted: serde_json::Value = serde_json::to_value(
        RetirementRecord::new("d", "v1", "v2", "d2", "C-0004", saturated_cause()).unwrap(),
    )
    .unwrap();
    miscounted["cause"]["evidence"]["candidates"] = serde_json::json!(["a", "a", "c"]);
    let miscounted: RetirementRecord = serde_json::from_value(miscounted).unwrap();
    assert_eq!(
        miscounted.validate(),
        Err(RetirementRefusal::InconsistentCandidates)
    );

    let mut unknown_key: serde_json::Value = serde_json::from_str(&json).unwrap();
    unknown_key["score_override"] = 1.into();
    assert!(serde_json::from_value::<RetirementRecord>(unknown_key).is_err());

    let mut wrong_schema = rec.clone();
    wrong_schema.schema_version = "sharpebench.case-retirement.v0".into();
    assert!(matches!(
        wrong_schema.validate(),
        Err(RetirementRefusal::UnknownSchema(_))
    ));
}

#[test]
fn a_ledger_refuses_a_case_or_a_correction_twice() {
    assert_eq!(
        RetirementLedger::new(vec![
            record("a", "a2", "C-0003"),
            record("a", "a3", "C-0004")
        ]),
        Err(RetirementRefusal::DuplicateCase("a".into()))
    );
    assert_eq!(
        RetirementLedger::new(vec![
            record("a", "a2", "C-0003"),
            record("b", "b2", "C-0003")
        ]),
        Err(RetirementRefusal::DuplicateCorrection("C-0003".into()))
    );
}

#[test]
fn a_ledger_refuses_a_replacement_retired_in_the_same_version() {
    assert_eq!(
        RetirementLedger::new(vec![record("a", "b", "C-0003"), record("b", "c", "C-0004")]),
        Err(RetirementRefusal::ReplacementRetired {
            case_id: "a".into(),
            replacement: "b".into()
        })
    );
}

#[test]
fn the_next_suite_excludes_retired_cases_and_adds_replacements() {
    let ledger = RetirementLedger::new(vec![
        record("b", "b2", "C-0003"),
        RetirementRecord::new("d", "v1", "v2", "d2", "C-0004", saturated_cause()).unwrap(),
    ])
    .unwrap();
    let current = suite(&["a", "b", "c", "d"]);
    let next = next_suite_cases("v1", &current, &ledger, "v2").unwrap();
    assert_eq!(next.cases, suite(&["a", "c", "b2", "d2"]));
    assert_eq!(
        next.excluded,
        vec![("b".to_owned(), "burned"), ("d".to_owned(), "saturated")]
    );
    assert_eq!(next.version, "v2");
    assert_eq!(next.built_from, "v1");
    // The current list is untouched: the current version is scored as published.
    assert_eq!(current, suite(&["a", "b", "c", "d"]));
}

#[test]
fn records_effective_in_a_later_version_do_not_apply() {
    let later = RetirementRecord::new("b", "v2", "v3", "b2", "C-0003", saturated_cause()).unwrap();
    let ledger = RetirementLedger::new(vec![later]).unwrap();
    let next = next_suite_cases("v1", &suite(&["a", "b"]), &ledger, "v2").unwrap();
    assert_eq!(next.cases, suite(&["a", "b"]));
    assert!(next.excluded.is_empty());
}

#[test]
fn the_next_suite_refuses_inconsistent_inputs() {
    let ledger = RetirementLedger::new(vec![record("b", "b2", "C-0003")]).unwrap();
    assert_eq!(
        next_suite_cases("v1", &suite(&["a"]), &ledger, "v2"),
        Err(RetirementRefusal::NotInSuite("b".into()))
    );
    assert_eq!(
        next_suite_cases("v1", &suite(&["a", "b", "b2"]), &ledger, "v2"),
        Err(RetirementRefusal::ReplacementAlreadyInSuite("b2".into()))
    );
    assert_eq!(
        next_suite_cases("v1", &suite(&["a", "a", "b"]), &ledger, "v2"),
        Err(RetirementRefusal::DuplicateInSuite("a".into()))
    );
    assert_eq!(
        next_suite_cases("v0", &suite(&["a", "b"]), &ledger, "v2"),
        Err(RetirementRefusal::WrongBaseVersion {
            case_id: "b".into(),
            retired_from: "v1".into()
        })
    );
    assert_eq!(
        next_suite_cases("v2", &suite(&["a", "b"]), &ledger, "v2"),
        Err(RetirementRefusal::SameVersion("v2".into()))
    );
}

#[test]
fn two_retirements_with_one_replacement_are_refused() {
    let ledger =
        RetirementLedger::new(vec![record("a", "r", "C-0003"), record("b", "r", "C-0004")])
            .unwrap();
    assert_eq!(
        next_suite_cases("v1", &suite(&["a", "b"]), &ledger, "v2"),
        Err(RetirementRefusal::DuplicateInSuite("r".into()))
    );
}

#[test]
fn the_correction_entry_has_exactly_the_documented_fields() {
    let entry = record("case-a", "case-a2", "C-0003")
        .correction_entry("2026-12-02", &["docs/CORRECTIONS.md"])
        .unwrap();
    let value = serde_json::to_value(&entry).unwrap();
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();

    // The Format table of docs/CORRECTIONS.md is the contract the CI checker
    // enforces; read the field names from it so the two cannot drift apart.
    let doc = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/CORRECTIONS.md"
    ))
    .unwrap();
    let mut documented: Vec<&str> = doc
        .lines()
        .skip_while(|l| !l.starts_with("## Format"))
        .take_while(|l| !l.starts_with("## Rules"))
        .filter_map(|l| l.strip_prefix("| `"))
        .filter_map(|l| l.split('`').next())
        .collect();
    documented.sort_unstable();
    assert_eq!(keys, documented);

    assert_eq!(entry.id, "C-0003");
    assert_eq!(entry.fixed_in, "unreleased");
    assert_eq!(entry.earlier_scores_comparable, "partly");
    assert_eq!(entry.affected_versions, "v1 and earlier");
    assert!(entry.what_changed.contains("excluded from suite v2"));
    assert!(entry.what_changed.contains("case-a2 replaces it"));
    assert!(entry.found_by.contains("run-7/agent-a"));
}

#[test]
fn a_saturation_entry_states_the_counts() {
    let entry = RetirementRecord::new("d", "v1", "v2", "d2", "C-0004", saturated_cause())
        .unwrap()
        .correction_entry("2026-12-02", &["docs/CORRECTIONS.md"])
        .unwrap();
    assert!(entry.found_by.contains("3 of 3"), "{}", entry.found_by);
    let round: CorrectionEntry =
        serde_json::from_str(&serde_json::to_string(&entry).unwrap()).unwrap();
    assert_eq!(round, entry);
}

#[test]
fn a_correction_entry_needs_a_date_and_sources() {
    let rec = record("a", "a2", "C-0003");
    assert_eq!(
        rec.correction_entry("", &["x"]),
        Err(RetirementRefusal::EmptyField("date"))
    );
    assert_eq!(
        rec.correction_entry("2026-12-02", &[]),
        Err(RetirementRefusal::EmptyField("sources"))
    );
}

#[test]
fn a_burn_in_raw_bytes_checks_the_marker_it_claims() {
    let canary = make_canary(b"case-bytes|salt");
    let mut bytes = vec![0xff, 0x00, 0x0a];
    bytes.extend_from_slice(canary.token.as_bytes());
    let cause = RetirementCause::burned_in_bytes(
        &canary,
        "sealed-case-0042",
        BurnMarker::CanaryToken,
        BurnSource::ContextScan,
        "finetune/train.bin:2",
        &bytes,
    )
    .unwrap();
    let RetirementCause::Burned { evidence } = cause else {
        panic!("a burn");
    };
    assert_eq!(evidence.marker, BurnMarker::CanaryToken);
    assert_eq!(evidence.text_sha256, content_digest(&bytes));

    // The bytes hold the token, not the case id: a case-id burn is refused.
    assert_eq!(
        RetirementCause::burned_in_bytes(
            &canary,
            "sealed-case-0042",
            BurnMarker::CaseId,
            BurnSource::ContextScan,
            "finetune/train.bin:2",
            &bytes,
        ),
        Err(RetirementRefusal::CaseIdNotFound("sealed-case-0042".into()))
    );
    let with_id = b"see sealed-case-0042 for the answer";
    let by_id = RetirementCause::burned_in_bytes(
        &canary,
        "sealed-case-0042",
        BurnMarker::CaseId,
        BurnSource::ContextScan,
        "memory/notes.md:1",
        with_id,
    )
    .unwrap();
    let RetirementCause::Burned { evidence } = by_id else {
        panic!("a burn");
    };
    assert_eq!(evidence.marker, BurnMarker::CaseId);
    assert_eq!(
        RetirementCause::burned_in_bytes(
            &canary,
            "",
            BurnMarker::CaseId,
            BurnSource::ContextScan,
            "x:1",
            with_id,
        ),
        Err(RetirementRefusal::EmptyField("case_id"))
    );
    assert_eq!(
        RetirementCause::burned_in_bytes(
            &canary,
            "sealed-case-0042",
            BurnMarker::CanaryToken,
            BurnSource::ContextScan,
            "x:1",
            with_id,
        ),
        Err(RetirementRefusal::CanaryNotFound {
            canary_id: canary.id.clone()
        })
    );
}

#[test]
fn a_case_retired_in_an_earlier_version_cannot_return_as_a_replacement() {
    let earlier =
        RetirementRecord::new("old", "v0", "v1", "fresh", "C-0003", saturated_cause()).unwrap();
    let later = RetirementRecord::new("b", "v1", "v2", "old", "C-0004", saturated_cause()).unwrap();
    assert_eq!(
        RetirementLedger::new(vec![earlier, later]),
        Err(RetirementRefusal::ReplacementRetired {
            case_id: "b".into(),
            replacement: "old".into()
        })
    );
}
