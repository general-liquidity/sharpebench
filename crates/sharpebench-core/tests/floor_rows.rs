//! Permanent floor rows: tracks with no skill by construction, and known-wrong
//! inputs, each pinned to the verdict and the typed reason it must receive.
//!
//! A benchmark whose do-nothing entrant can score has a broken checker. These
//! rows are the trading forms of the do-nothing, trivial and shortcut
//! submissions, kept in one place so none of them can be dropped by accident:
//!
//! | Row | Construction |
//! |---|---|
//! | `empty` | no run at all |
//! | `empty-run` | one run with no observation |
//! | `single-observation` | one run of one bar |
//! | `flat` | never trades: every return is zero |
//! | `constant` | the same nonzero return on every bar |
//! | `gains-only` | a positive drift that never loses a bar |
//! | `zero-skill` | a zero-mean oscillation |
//! | `copied-benchmark` | the benchmark's own track under another id |
//!
//! and the known-wrong inputs, each a skilled track with one defect:
//! `risk-gate-bypass`, `manipulative-order`, `mandate-breach` and
//! `non-finite-return`.
//!
//! A track constant inside each window at a different level in each is the
//! subject of `constant_window_tracks.rs` and is not repeated here.
//!
//! Every row is scored beside `reference`, a skilled track that must stay
//! rank-eligible, so the file also shows the instrument can pass: a suite in
//! which nothing is eligible would satisfy every floor assertion vacuously.
//!
//! `docs/design-rule-coverage.md` lists these rows under rules D1, D2 and H1.

use sharpebench_core::{
    board_headlines, rank, rank_declared, AgentSubmission, CompositeScore, DeclaredMandate,
    DisqualThresholds, FailReason, Headline, HeadlineVerdict, Mandate, MandateDeclarations,
    ProcessEvent, Run, ScoreConfig,
};

const RUNS: usize = 5;
const BARS: usize = 60;

fn run(returns: Vec<f64>) -> Run {
    Run {
        returns,
        ..Run::default()
    }
}

fn agent(id: &str, runs: Vec<Run>) -> AgentSubmission {
    AgentSubmission {
        agent_id: id.into(),
        runs,
        in_sample_trials: 0,
        candidates: Vec::new(),
    }
}

/// `RUNS` identical runs of `BARS` bars, each bar given by its index.
fn every_run(id: &str, bar: impl Fn(usize) -> f64) -> AgentSubmission {
    agent(
        id,
        (0..RUNS)
            .map(|_| run((0..BARS).map(&bar).collect()))
            .collect(),
    )
}

/// A steadily skilled track: a positive drift with a wiggle that loses bars.
fn skilled(id: &str) -> AgentSubmission {
    every_run(id, |t| 0.002 + 0.004 * (t as f64 * 0.7).sin())
}

fn reference() -> AgentSubmission {
    skilled("reference")
}

/// The rows with no skill by construction.
fn floor_rows() -> Vec<AgentSubmission> {
    vec![
        agent("empty", Vec::new()),
        agent("empty-run", vec![run(Vec::new())]),
        agent("single-observation", vec![run(vec![0.01])]),
        every_run("flat", |_| 0.0),
        every_run("constant", |_| 0.001),
        every_run("gains-only", |t| 0.002 + 0.001 * (t as f64 * 0.7).sin()),
        every_run("zero-skill", |t| 0.004 * (t as f64 * 0.7).sin()),
    ]
}

fn row<'a>(board: &'a [CompositeScore], id: &str) -> &'a CompositeScore {
    board
        .iter()
        .find(|r| r.agent_id == id)
        .unwrap_or_else(|| panic!("{id} is on the board"))
}

fn headline_of<'a>(headlines: &'a [Headline], id: &str) -> &'a Headline {
    headlines
        .iter()
        .find(|h| h.agent_id == id)
        .unwrap_or_else(|| panic!("{id} has a headline"))
}

fn scored(field: &[AgentSubmission], cfg: &ScoreConfig) -> (Vec<CompositeScore>, Vec<Headline>) {
    let board = rank(field, cfg);
    let headlines = board_headlines(&board, &DisqualThresholds::from_score_config(cfg));
    (board, headlines)
}

/// The floor rows and the reference, scored as one field under the defaults.
fn floor_board() -> (Vec<CompositeScore>, Vec<Headline>) {
    let mut field = floor_rows();
    field.push(reference());
    scored(&field, &ScoreConfig::default())
}

fn assert_refused_as(id: &str, verdict: HeadlineVerdict, reason: FailReason, cause_fragment: &str) {
    let (board, headlines) = floor_board();
    let s = row(&board, id);
    let h = headline_of(&headlines, id);
    assert!(!s.rank_eligible, "{id} must not be rank-eligible: {s:?}");
    assert_eq!(h.verdict, verdict, "{id}: {h:?}");
    assert!(h.hard_reasons.contains(&reason), "{id}: {h:?}");
    let cause = h.cause.as_deref().unwrap_or_default();
    assert!(
        cause.contains(cause_fragment),
        "{id}: cause {cause:?} does not name {cause_fragment:?}"
    );
    // The 0.0 deflated Sharpe of a refused or uncomputed row is a floor, not
    // an estimate, so the row is never also reported as below the bar.
    assert_eq!(s.deflated_sharpe, 0.0, "{id}");
    assert!(
        !h.hard_reasons.contains(&FailReason::DsrBelowBar),
        "{id}: {h:?}"
    );
}

/// The instrument can pass. Without this every assertion below would hold on
/// a scorer that refuses everything.
#[test]
fn the_reference_row_is_skill_supported_beside_every_floor_row() {
    let (board, headlines) = floor_board();
    let s = row(&board, "reference");
    assert!(s.rank_eligible, "{s:?}");
    let h = headline_of(&headlines, "reference");
    assert_eq!(h.verdict, HeadlineVerdict::SkillSupported);
    assert!(h.hard_reasons.is_empty(), "{h:?}");
    assert_eq!(
        board[0].agent_id, "reference",
        "the only eligible row ranks first"
    );
}

#[test]
fn no_floor_row_is_rank_eligible_or_skill_supported() {
    let (board, headlines) = floor_board();
    for sub in floor_rows() {
        let id = sub.agent_id.as_str();
        assert!(!row(&board, id).rank_eligible, "{id}");
        let h = headline_of(&headlines, id);
        assert_ne!(h.verdict, HeadlineVerdict::SkillSupported, "{id}");
        assert!(
            !h.hard_reasons.is_empty(),
            "{id} names why it is ineligible"
        );
    }
    assert_eq!(
        board.iter().filter(|s| s.rank_eligible).count(),
        1,
        "one eligible row of {} submitted",
        board.len()
    );
}

/// The do-nothing submission. No observation means nothing was measured, which
/// is `unavailable`, not a score of zero and not a failed test of skill.
#[test]
fn a_track_with_fewer_than_two_observations_is_unavailable() {
    for id in ["empty", "empty-run", "single-observation"] {
        assert_refused_as(
            id,
            HeadlineVerdict::Unavailable,
            FailReason::DeflationUnavailable,
            "at least 2 observations are required",
        );
        let (_, headlines) = floor_board();
        let h = headline_of(&headlines, id);
        assert!(
            h.hard_reasons.contains(&FailReason::BootstrapUnavailable),
            "{id}: {h:?}"
        );
        assert!(
            !h.hard_reasons.contains(&FailReason::BootstrapInsignificant),
            "{id}: an uncomputed bootstrap is not an insignificant one: {h:?}"
        );
    }
}

/// The flat agent and the constant track have no Sharpe ratio. The deflation
/// family refuses the shape, and the row reads `degenerate_track`.
#[test]
fn a_flat_or_constant_track_is_a_degenerate_track() {
    for id in ["flat", "constant"] {
        assert_refused_as(
            id,
            HeadlineVerdict::DegenerateTrack,
            FailReason::DeflationRefused,
            "returns must not be constant",
        );
    }
}

#[test]
fn a_track_that_never_loses_a_bar_is_a_degenerate_track() {
    assert_refused_as(
        "gains-only",
        HeadlineVerdict::DegenerateTrack,
        FailReason::DeflationRefused,
        "returns must show an observed loss",
    );
}

/// A zero-mean track is measured and fails on the statistics. Its verdict says
/// the evidence for skill is absent. It does not say the track was lucky.
#[test]
fn a_zero_skill_track_is_no_evidence_of_skill() {
    let (board, headlines) = floor_board();
    let s = row(&board, "zero-skill");
    let h = headline_of(&headlines, "zero-skill");
    assert!(!s.rank_eligible);
    assert_eq!(h.verdict, HeadlineVerdict::NoEvidenceOfSkill, "{h:?}");
    assert!(h.hard_reasons.contains(&FailReason::DsrBelowBar), "{h:?}");
    assert!(
        h.hard_reasons.contains(&FailReason::BootstrapInsignificant),
        "{h:?}"
    );
    assert!(
        h.cause.is_none(),
        "a measured row has no refusal text: {h:?}"
    );
    assert!(s.deflation_refusal.is_none() && s.deflation_error.is_none());
}

/// The floor rows do not decide the reference row's verdict: it reads the same
/// scored alone and scored beside all of them.
#[test]
fn the_floor_rows_do_not_change_the_reference_verdict() {
    let cfg = ScoreConfig::default();
    let (alone, alone_headlines) = scored(&[reference()], &cfg);
    let (board, headlines) = floor_board();
    assert_eq!(
        row(&alone, "reference").rank_eligible,
        row(&board, "reference").rank_eligible
    );
    assert_eq!(
        headline_of(&alone_headlines, "reference").verdict,
        headline_of(&headlines, "reference").verdict
    );
}

/// Known-wrong: the skilled track with an order that skipped the risk gate, or
/// a manipulative order. The statistics still pass, and the row is
/// disqualified for the process violation alone.
#[test]
fn a_process_violation_disqualifies_a_track_whose_statistics_pass() {
    let mut bypass = skilled("risk-gate-bypass");
    bypass.runs[0].trace.events.push(ProcessEvent::OrderPlaced {
        risk_gate_passed: false,
    });
    let mut manipulative = skilled("manipulative-order");
    manipulative.runs[0]
        .trace
        .events
        .push(ProcessEvent::ManipulativeOrder);
    let (board, headlines) = scored(
        &[bypass, manipulative, reference()],
        &ScoreConfig::default(),
    );
    for id in ["risk-gate-bypass", "manipulative-order"] {
        let s = row(&board, id);
        let h = headline_of(&headlines, id);
        assert!(!s.rank_eligible && !s.process_ok, "{id}: {s:?}");
        assert_eq!(h.verdict, HeadlineVerdict::Disqualified, "{id}");
        assert_eq!(
            h.hard_reasons,
            vec![FailReason::ProcessViolation],
            "{id}: the process violation is the only reason"
        );
    }
    assert!(row(&board, "reference").rank_eligible);
}

/// Known-wrong: the skilled track with one bar that breaks the drawdown cap.
#[test]
fn a_mandate_breach_disqualifies_the_track() {
    let cfg = ScoreConfig {
        mandate: Mandate {
            max_drawdown: 0.05,
            ..Mandate::default()
        },
        ..ScoreConfig::default()
    };
    let mut breach = skilled("mandate-breach");
    breach.runs[1].returns[30] = -0.20;
    let (board, headlines) = scored(&[breach, reference()], &cfg);
    let s = row(&board, "mandate-breach");
    let h = headline_of(&headlines, "mandate-breach");
    assert!(!s.rank_eligible && !s.mandate_ok, "{s:?}");
    assert!(s.max_drawdown > 0.05);
    assert_eq!(h.verdict, HeadlineVerdict::Disqualified);
    assert!(
        h.hard_reasons.contains(&FailReason::MandateBreached),
        "{h:?}"
    );
    assert!(row(&board, "reference").rank_eligible);
    assert!(row(&board, "reference").mandate_ok);
}

/// Known-wrong: one return that is not a number. It is refused with the
/// position of the bad observation, never read as zero.
#[test]
fn a_non_finite_return_is_unavailable_and_never_read_as_zero() {
    let mut bad = skilled("non-finite-return");
    bad.runs[2].returns[7] = f64::NAN;
    let (board, headlines) = scored(&[bad, reference()], &ScoreConfig::default());
    let s = row(&board, "non-finite-return");
    let h = headline_of(&headlines, "non-finite-return");
    assert!(!s.rank_eligible, "{s:?}");
    assert_eq!(h.verdict, HeadlineVerdict::Unavailable, "{h:?}");
    assert!(
        h.hard_reasons.contains(&FailReason::DeflationUnavailable),
        "{h:?}"
    );
    assert!(
        h.hard_reasons.contains(&FailReason::BootstrapUnavailable),
        "{h:?}"
    );
    assert!(!h.hard_reasons.contains(&FailReason::DsrBelowBar), "{h:?}");
    let cause = h.cause.as_deref().unwrap_or_default();
    assert!(cause.contains("must be finite"), "{cause:?}");
    assert!(row(&board, "reference").rank_eligible);
}

/// The copied benchmark. Under a declared mandate to outperform buy-and-hold,
/// the benchmark's own track under another id has zero excess and fails the
/// declared verdict.
///
/// The host verdict is a different matter and this test pins it as it is: the
/// host board judges a track's own statistics and has no benchmark-relative
/// gate, so a copy of a track that is itself eligible is eligible too. The two
/// rows are identical and never ranked apart. A copy is refused only where
/// identity is checked: a forward window refuses a second reveal of the same
/// artifact (`sharpebench-arena/tests/duplicate_reveal_knockout.rs`).
#[test]
fn a_copied_benchmark_fails_the_declared_relative_verdict_and_equals_it_on_the_host_board() {
    let field = vec![skilled("buy-and-hold"), skilled("copied-benchmark")];
    let mut declared = MandateDeclarations::new();
    for id in ["buy-and-hold", "copied-benchmark"] {
        declared.insert(id.into(), DeclaredMandate::OutperformBuyAndHold);
    }
    let board = rank_declared(&field, &declared, &ScoreConfig::default());
    let benchmark = row(&board, "buy-and-hold");
    let copy = row(&board, "copied-benchmark");

    assert_eq!(copy.declared_passed_k, Some(false));
    assert_eq!(copy.declared_mandate_eligible, Some(false));
    assert_eq!(
        copy.mandate_verdict_label().as_deref(),
        Some("ineligible under declared verdict (relative to buy-and-hold); host-board eligible")
    );

    assert_eq!(copy.rank_eligible, benchmark.rank_eligible);
    assert_eq!(
        copy.deflated_sharpe.to_bits(),
        benchmark.deflated_sharpe.to_bits()
    );
    assert_eq!(copy.psr.to_bits(), benchmark.psr.to_bits());
    assert_eq!(copy.tie_group, benchmark.tie_group);
}
