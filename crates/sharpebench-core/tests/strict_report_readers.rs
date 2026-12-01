//! Reading the public report types back: `Deserialize` on the forecast-quality
//! report, and the strict reader that refuses unknown, missing, duplicate and
//! non-canonical keys on every report type a consumer imports.

use serde_json::Value;
use sharpebench_core::disqualification::DisqualThresholds;
use sharpebench_core::forecast::{
    analyze_forecast_quality, analyze_forecast_quality_against_plan, parse_forecast_evidence,
    ForecastAnalysisConfig, ForecastContractPlan, ForecastEvidence, ForecastQualityReport,
    FORECAST_CONTRACT_PLAN_SCHEMA, FORECAST_QUALITY_PLANNED_COUNTS_SCHEMA,
    FORECAST_QUALITY_STRATIFIED_SCHEMA,
};
use sharpebench_core::headline::{headline, Headline, HeadlineContext, HeadlineRow};
use sharpebench_core::leaderboard_export::LeaderboardExport;
use sharpebench_core::strict_json::{from_str_strict, StrictJsonError};
use sharpebench_core::{CompositeScore, ScoreConfig};

fn evidence(text: &str) -> ForecastEvidence {
    parse_forecast_evidence(text).expect("fixture evidence parses")
}

fn supported_field() -> Vec<ForecastEvidence> {
    vec![
        evidence(include_str!(
            "../../../examples/forecast-quality/fixtures/agent-alpha.json"
        )),
        evidence(include_str!(
            "../../../examples/forecast-quality/fixtures/agent-beta.json"
        )),
    ]
}

fn withheld_field() -> Vec<ForecastEvidence> {
    vec![
        evidence(include_str!(
            "../../../examples/forecast-quality/fixtures/withheld/agent-alpha.json"
        )),
        evidence(include_str!(
            "../../../examples/forecast-quality/fixtures/withheld/agent-beta.json"
        )),
    ]
}

fn config() -> ForecastAnalysisConfig {
    ForecastAnalysisConfig {
        bootstrap_samples: 400,
        ..ForecastAnalysisConfig::default()
    }
}

/// A v5 report with inference, a v5 report with inference withheld, and a
/// v6 report against a plan that names one contract nobody resolved.
fn reports() -> Vec<ForecastQualityReport> {
    let supported = analyze_forecast_quality(&supported_field(), config()).expect("supported");
    let withheld = analyze_forecast_quality(&withheld_field(), config()).expect("withheld");
    let mut planned_digests = supported.common_support.contract_sha256.clone();
    planned_digests.push("f".repeat(64));
    planned_digests.sort();
    let plan = ForecastContractPlan {
        schema_version: FORECAST_CONTRACT_PLAN_SCHEMA.to_string(),
        contract_sha256: planned_digests,
    };
    let planned =
        analyze_forecast_quality_against_plan(&supported_field(), config(), &plan).expect("plan");
    vec![supported, withheld, planned]
}

fn pretty<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string_pretty(value).expect("serialise")
}

#[test]
fn forecast_reports_read_back_to_the_same_bytes() {
    let reports = reports();
    assert_eq!(
        reports[0].schema_version,
        FORECAST_QUALITY_STRATIFIED_SCHEMA
    );
    assert!(reports[1].comparisons[0].inference_error.is_some());
    assert_eq!(
        reports[2].schema_version,
        FORECAST_QUALITY_PLANNED_COUNTS_SCHEMA
    );
    assert!(reports[2]
        .agents
        .iter()
        .all(|agent| agent.planned.is_some()));
    for report in &reports {
        let text = pretty(report);
        let lenient: ForecastQualityReport = serde_json::from_str(&text).expect("deserializes");
        assert_eq!(pretty(&lenient), text);
        let strict: ForecastQualityReport = from_str_strict(&text).expect("strict");
        assert_eq!(pretty(&strict), text);
    }
}

#[test]
fn an_empty_pair_reads_back_as_no_estimate() {
    // Two documents with no common resolved contract: the pair is empty and
    // its estimate is written as null.
    let alpha = evidence(include_str!(
        "../../../examples/forecast-quality/fixtures/agent-alpha.json"
    ));
    let plan_only_other = ForecastContractPlan {
        schema_version: FORECAST_CONTRACT_PLAN_SCHEMA.to_string(),
        contract_sha256: vec!["e".repeat(64)],
    };
    let report = analyze_forecast_quality_against_plan(
        &[alpha.clone(), alpha_as("gamma", &alpha)],
        config(),
        &plan_only_other,
    )
    .expect("report");
    let text = pretty(&report);
    let value: Value = serde_json::from_str(&text).unwrap();
    assert!(value["comparisons"][0]["mean_loss_difference"].is_null());
    let read: ForecastQualityReport = from_str_strict(&text).expect("strict");
    assert_eq!(read.comparisons[0].point_estimate(), None);
    assert_eq!(pretty(&read), text);

    // The writer's pairing of null with n_contracts 0 is enforced both ways.
    let mut broken = value.clone();
    broken["comparisons"][0]["mean_loss_difference"] = Value::from(0.25);
    assert!(serde_json::from_value::<ForecastQualityReport>(broken).is_err());
    let mut supported: Value = serde_json::from_str(&pretty(&reports()[0])).unwrap();
    supported["comparisons"][0]["mean_loss_difference"] = Value::Null;
    assert!(serde_json::from_value::<ForecastQualityReport>(supported).is_err());
}

/// The same document filed under another agent id, so the field has two.
fn alpha_as(agent: &str, document: &ForecastEvidence) -> ForecastEvidence {
    let mut value = serde_json::to_value(document).expect("evidence serializes");
    value["identity"]["agent_id"] = Value::from(agent);
    serde_json::from_value(value).expect("evidence deserializes")
}

#[test]
fn forecast_labels_and_schemas_outside_this_build_are_refused() {
    let text = pretty(&reports()[0]);
    for (pointer, replacement) in [
        ("/schema_version", "sharpebench.forecast-quality.v2"),
        ("/rank_effect", "rank_input"),
        ("/dependence_unit", "contract"),
        ("/familywise_size", "nominal"),
        ("/common_support/rule", "any"),
    ] {
        let mut value: Value = serde_json::from_str(&text).unwrap();
        *value.pointer_mut(pointer).expect("pointer") = Value::from(replacement);
        let error = serde_json::from_value::<ForecastQualityReport>(value.clone())
            .expect_err(pointer)
            .to_string();
        assert!(
            error.contains("not one this build writes"),
            "{pointer}: {error}"
        );
        assert!(matches!(
            from_str_strict::<ForecastQualityReport>(&value.to_string()),
            Err(StrictJsonError::Malformed { .. })
        ));
    }
    // The historical v2 tutorial report is refused, not read into v5's shape.
    let historical = include_str!("../../../examples/forecast-quality/fixtures/report.json");
    assert!(serde_json::from_str::<ForecastQualityReport>(historical).is_err());
}

#[test]
fn strict_reading_refuses_each_deviation_from_a_forecast_report() {
    let text = pretty(&reports()[0]);
    let mut extra: Value = serde_json::from_str(&text).unwrap();
    extra["agents"][1]["bonus"] = Value::from(1);
    let expected = serde_json::from_value::<ForecastQualityReport>(extra.clone())
        .unwrap_err()
        .to_string();
    assert!(expected.contains("bonus"), "{expected}");
    assert_eq!(
        from_str_strict::<ForecastQualityReport>(&extra.to_string()).err(),
        Some(StrictJsonError::Malformed { detail: expected })
    );
    let duplicated = text.replacen(
        "\"rank_effect\"",
        "\"rank_effect\": \"reported_only_never_trading_rank\",
  \"rank_effect\"",
        1,
    );
    assert_eq!(
        from_str_strict::<ForecastQualityReport>(&duplicated).err(),
        Some(StrictJsonError::DuplicateKey {
            path: "/rank_effect".into()
        })
    );
}

fn golden_board() -> &'static str {
    include_str!("../golden/example_submissions.scores.json")
}

#[test]
fn score_boards_read_strictly_and_name_the_first_deviation() {
    let board: Vec<CompositeScore> = from_str_strict(golden_board()).expect("golden board");
    assert_eq!(board.len(), 3);
    assert_eq!(pretty(&board) + "\n", golden_board());

    let value: Value = serde_json::from_str(golden_board()).unwrap();
    // `runs_submitted` carries `#[serde(default)]`: the lenient reader fills
    // it with 0, the strict reader names it.
    let mut missing = value.clone();
    missing[1].as_object_mut().unwrap().remove("runs_submitted");
    assert!(serde_json::from_value::<Vec<CompositeScore>>(missing.clone()).is_ok());
    assert_eq!(
        from_str_strict::<Vec<CompositeScore>>(&missing.to_string()),
        Err(StrictJsonError::MissingKey {
            path: "/1/runs_submitted".into()
        })
    );

    let mut unknown = value.clone();
    unknown[2]["bonus_points"] = Value::from(7);
    assert!(serde_json::from_value::<Vec<CompositeScore>>(unknown.clone()).is_ok());
    assert_eq!(
        from_str_strict::<Vec<CompositeScore>>(&unknown.to_string()),
        Err(StrictJsonError::UnknownKey {
            path: "/2/bonus_points".into()
        })
    );

    let duplicated =
        golden_board().replacen("\"agent_id\"", "\"agent_id\": \"x\",\n    \"agent_id\"", 1);
    assert_eq!(
        from_str_strict::<Vec<CompositeScore>>(&duplicated),
        Err(StrictJsonError::DuplicateKey {
            path: "/0/agent_id".into()
        })
    );
}

/// Every key of a scored row, removed in turn, is refused, except a key the
/// writer itself omits when the value is `None`: without it the document is
/// the writer's own form of `None`, which no structural check can tell from a
/// stripped key. That residual is listed in `strict_json`'s documentation.
#[test]
fn every_score_key_left_out_is_named_unless_the_writer_omits_it() {
    let value: Value = serde_json::from_str(golden_board()).unwrap();
    let mut omissible = Vec::new();
    for key in value[0].as_object().unwrap().keys() {
        let mut missing = value.clone();
        missing[0].as_object_mut().unwrap().remove(key);
        match from_str_strict::<Vec<CompositeScore>>(&missing.to_string()) {
            Err(StrictJsonError::MissingKey { path }) => assert_eq!(path, format!("/0/{key}")),
            Err(StrictJsonError::Malformed { .. }) => {}
            Ok(rows) => {
                let written = serde_json::to_value(&rows[0]).unwrap();
                assert!(written.get(key).is_none(), "{key} read back without it");
                omissible.push(key.clone());
            }
            Err(other) => panic!("{key}: {other:?}"),
        }
    }
    assert_eq!(omissible, ["dsr_ci_high", "dsr_ci_low", "dsr_se"]);
}

#[test]
fn headlines_read_strictly() {
    let board: Vec<CompositeScore> = serde_json::from_str(golden_board()).unwrap();
    let thresholds = DisqualThresholds::from_score_config(&ScoreConfig::default());
    let rows: Vec<Headline> = board
        .iter()
        .map(|score| {
            headline(
                HeadlineRow::Scored(score),
                &thresholds,
                &HeadlineContext::default(),
            )
        })
        .collect();
    let text = pretty(&rows);
    let read: Vec<Headline> = from_str_strict(&text).expect("headlines");
    assert_eq!(read, rows);
    let mut value: Value = serde_json::from_str(&text).unwrap();
    value[0]["qualifiers"]
        .as_object_mut()
        .unwrap()
        .remove("tier");
    assert!(matches!(
        from_str_strict::<Vec<Headline>>(&value.to_string()),
        Err(StrictJsonError::MissingKey { .. } | StrictJsonError::Malformed { .. })
    ));
}

#[test]
fn the_committed_leaderboard_export_reads_strictly() {
    let text =
        include_str!("../../sharpebench-cli/tests/fixtures/leaderboard-arena/leaderboard.json");
    let export: LeaderboardExport = from_str_strict(text).expect("leaderboard export");
    assert_eq!(pretty(&export).trim_end(), text.trim_end());
    let mut value: Value = serde_json::from_str(text).unwrap();
    value["unexpected"] = Value::Bool(true);
    assert!(matches!(
        from_str_strict::<LeaderboardExport>(&value.to_string()),
        Err(StrictJsonError::UnknownKey { .. } | StrictJsonError::Malformed { .. })
    ));
}
