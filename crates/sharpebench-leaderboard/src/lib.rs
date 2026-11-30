//! sb-leaderboard — render a scored field and sign it tamper-evidently.
//!
//! Rendering is cosmetic; the load-bearing part is [`sign_board`], which chains an
//! HMAC signature over each ranked entry (via [`sharpebench_attest`]) so a *published*
//! board can be independently verified — nobody, including the host, can quietly
//! reorder or edit it after the fact.
#![forbid(unsafe_code)]

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use sharpebench_attest::{
    sign_chain_receipt, sign_result, verify_chain, verify_chain_anchored, ChainReceipt,
    SignedResult, GENESIS,
};
use sharpebench_core::{CompositeScore, ScoreConfig};

/// The transaction-cost profile a board was scored under — a self-contained mirror
/// of the simulator's cost model, inlined so a published entry is re-derivable
/// without reaching into the sim crate.
///
/// No other field of [`RunSpec`] names the execution model, so this mirror is
/// the only record of it on a self-describing board. Each optional field keeps the simulator's serialized name and
/// is omitted when it holds the simulator's default, so a board signed before
/// the field existed reserializes to the bytes it signed and keeps its meaning:
/// no turnover factor, no execution noise, no short borrow, immediate execution.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CostProfile {
    pub fee_bps: f64,
    pub slippage_bps: f64,
    pub impact_bps: f64,
    pub financing_bps: f64,
    /// `None` encodes an unlimited (`f64::INFINITY`) liquidity cap so the profile
    /// JSON stays finite and portable.
    pub max_participation: Option<f64>,
    /// Proportional turnover cost, when the board opted into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trf_cost: Option<f64>,
    /// Seed-driven execution noise, when the board opted into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<ExecutionNoiseProfile>,
    /// Per-step short borrow cost (bps). Zero is omitted.
    #[serde(default, skip_serializing_if = "is_zero_bps")]
    pub short_borrow_bps: f64,
    /// Fixed decision-to-eligibility delay. Absent means immediate execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_delay: Option<FixedDelayProfile>,
}

fn is_zero_bps(bps: &f64) -> bool {
    *bps == 0.0
}

/// Mirror of the simulator's `ExecutionNoise`.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ExecutionNoiseProfile {
    pub delay_prob: f64,
    pub min_fill_frac: f64,
    pub carry_floor: f64,
    pub queue_participation_ref: f64,
}

/// Mirror of the simulator's `FixedDecisionDelay`. An unknown timing version is
/// refused when the board is read, never interpreted as immediate execution.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "schema_version", deny_unknown_fields)]
pub enum FixedDelayProfile {
    #[serde(rename = "sharpebench.fixed-decision-delay.v1")]
    Fifo { bars: usize },
}

/// The benchmark-condition specification a leaderboard was produced from. It is
/// inlined into the signed blob so a verifier can establish that the dataset hash,
/// costs, scoring config, seeds, and windows were not changed after publication.
///
/// This is not the complete experimental context by itself. Field composition
/// affects the observable trial floor and can affect measured dispersion, while
/// raw submissions or trajectories are separate replay artifacts. Cross-board
/// ranking therefore also requires the same entrant field and trial footprint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunSpec {
    /// SHA-256 hex digest of the exact frozen dataset the agents were scored on
    /// (see [`sharpebench_attest::content_digest`]).
    pub dataset_hash: String,
    pub cost_profile: CostProfile,
    pub score_config: ScoreConfig,
    pub seeds: Vec<u64>,
    /// `[start, end)` simulation windows, as index pairs over the dataset axis.
    pub windows: Vec<(usize, usize)>,
}

/// Render a ranked field as a plain-text leaderboard.
///
/// The rank column is the **tie band**, not a bare running integer: agents whose
/// bootstrapped Deflated-Sharpe confidence intervals overlap share a band number
/// and are marked `=` (statistically indistinguishable), so the board never
/// imposes a hard ordering the sampling noise can't support. The DSR CI is printed
/// alongside the point estimate.
pub fn render(board: &[CompositeScore]) -> String {
    let mut out = String::new();
    // Rows that declared a mandate get a trailing column stating the verdict
    // applied and how it went; a board with no declarations is unchanged.
    let declared = board.iter().any(|s| s.verdict_applied.is_some());
    let mandate_header = if declared { " mandate" } else { "" };
    // Likewise a certification column, present only when the board was ranked
    // under an opt-in rank mode; the legacy board is unchanged.
    let certified = board.iter().any(|s| s.certification.is_some());
    let certified_header = if certified { " certified" } else { "" };
    let _ = writeln!(
        out,
        "{:<4} {:<18} {:>9} {:>19} {:>4} {:>7} {:>9}{mandate_header}{certified_header}",
        "#", "agent", "DSR", "DSR CI", "tie", "elig", "raw_ret"
    );
    for s in board.iter() {
        let pos = if s.rank_eligible {
            s.tie_group.to_string()
        } else {
            "-".to_string()
        };
        // An entry whose interval could not be estimated prints the absence, not
        // a bracket of substitute numbers.
        let ci = match (s.dsr_ci_low, s.dsr_ci_high) {
            (Some(low), Some(high)) => format!("[{low:.4},{high:.4}]"),
            _ => "unavailable".to_string(),
        };
        let tie = if s.rank_eligible && s.dsr_tied {
            "="
        } else {
            ""
        };
        let mandate = if declared {
            format!(
                " {}",
                s.mandate_verdict_label()
                    .unwrap_or_else(|| "undeclared".to_string())
            )
        } else {
            String::new()
        };
        let certification = if certified {
            format!(
                " {}",
                s.certification
                    .as_ref()
                    .map_or_else(|| "uncertified".to_string(), |c| c.describe())
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "{:<4} {:<18} {:>9.4} {:>19} {:>4} {:>7} {:>9.5}{mandate}{certification}",
            pos, s.agent_id, s.deflated_sharpe, ci, tie, s.rank_eligible, s.raw_mean_return
        );
    }
    out
}

/// Canonical JSON of one ranked entry — the payload of that entry's chain link.
/// Signing and verification must agree byte for byte, so both go through this.
fn score_payload(s: &CompositeScore) -> String {
    serde_json::to_string(s).unwrap_or_default()
}

/// Compare a displayed score array against the chain links that are supposed to
/// carry it: same count, same content, same order. `links` is the score section
/// of a chain, with any header link already stripped by the caller.
fn scores_match_links(scores: &[CompositeScore], links: &[SignedResult]) -> bool {
    scores.len() == links.len()
        && scores
            .iter()
            .zip(links)
            .all(|(s, link)| link.payload == score_payload(s))
}

/// Build a tamper-evident signed chain over the ranked field — each entry signed
/// against the previous, so the published board is independently verifiable.
pub fn sign_board(board: &[CompositeScore], key: &[u8]) -> Vec<SignedResult> {
    let mut chain = Vec::with_capacity(board.len());
    let mut prev = GENESIS.to_string();
    for s in board {
        let signed = sign_result(&score_payload(s), &prev, key);
        prev = signed.signature.clone();
        chain.push(signed);
    }
    chain
}

/// Verify a signed board chain.
///
/// This checks the chain in isolation. It says nothing about a score array
/// displayed beside it: use [`verify_published`] when the caller holds both.
pub fn verify_board(chain: &[SignedResult], key: &[u8]) -> bool {
    verify_chain(chain, key)
}

/// A published board: the ranked scores, their tamper-evident signature chain,
/// and the signed anchor for the end of that chain.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublishedBoard {
    pub scores: Vec<CompositeScore>,
    pub chain: Vec<SignedResult>,
    /// Terminal anchor for `chain`. `None` only in a board written before the
    /// anchor existed; [`verify_published`] refuses those, because dropping the
    /// last rows of an unanchored board leaves a document that still verifies.
    #[serde(default)]
    pub receipt: Option<ChainReceipt>,
}

/// Build a published board (scores + signed chain + terminal receipt).
pub fn publish(board: &[CompositeScore], key: &[u8]) -> PublishedBoard {
    let chain = sign_board(board, key);
    let receipt = sign_chain_receipt(&chain, key);
    PublishedBoard {
        scores: board.to_vec(),
        chain,
        receipt: Some(receipt),
    }
}

/// Verify a published board: the chain must recompute, the displayed `scores`
/// must be exactly the entries the chain signed in the signed order, **and** the
/// signed receipt must agree that this is the whole chain.
///
/// [`verify_board`] alone cannot establish any of that. It never sees the score
/// array a reader is shown, so a board whose rows were edited, reordered or
/// padded passes it; and it accepts any prefix, so a board with its last rows
/// removed together with their links passes it too. Both fail here.
pub fn verify_published(b: &PublishedBoard, key: &[u8]) -> bool {
    let Some(receipt) = &b.receipt else {
        return false;
    };
    verify_chain_anchored(&b.chain, receipt, key) && scores_match_links(&b.scores, &b.chain)
}

/// A *self-describing* published board: the run-spec, the ranked scores, and a
/// single tamper-evident chain that signs the spec **and** every entry. Because
/// the spec is the chain's first link, altering the dataset hash, costs, scoring
/// config, seeds, or windows after the fact breaks the signature.
///
/// Verification proves integrity of the published condition and of the score
/// array as displayed: content, count and order are all bound to the chain, and
/// the chain's own length is bound by a signed terminal receipt. It does not
/// independently recompute the scores, because this document does not contain
/// the raw submissions or trajectories.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SelfDescribingBoard {
    pub spec: RunSpec,
    pub scores: Vec<CompositeScore>,
    pub chain: Vec<SignedResult>,
    /// Terminal anchor for `chain`. `None` only in a board written before the
    /// anchor existed; [`verify_self_describing`] refuses those.
    #[serde(default)]
    pub receipt: Option<ChainReceipt>,
}

/// Canonical JSON of the run-spec — the payload of the chain's spec link.
fn spec_payload(spec: &RunSpec) -> String {
    serde_json::to_string(spec).unwrap_or_default()
}

/// Build a self-describing signed board: chain = `spec` followed by `scores`, each link
/// signed against the previous so the spec and the ranking are bound together.
pub fn publish_self_describing(
    spec: RunSpec,
    board: &[CompositeScore],
    key: &[u8],
) -> SelfDescribingBoard {
    let mut chain = Vec::with_capacity(board.len() + 1);
    let spec_link = sign_result(&spec_payload(&spec), GENESIS, key);
    let mut prev = spec_link.signature.clone();
    chain.push(spec_link);
    for s in board {
        let signed = sign_result(&score_payload(s), &prev, key);
        prev = signed.signature.clone();
        chain.push(signed);
    }
    let receipt = sign_chain_receipt(&chain, key);
    SelfDescribingBoard {
        spec,
        scores: board.to_vec(),
        chain,
        receipt: Some(receipt),
    }
}

/// Verify a self-describing board: the HMAC chain must recompute end-to-end and
/// end where its signed receipt says it ends, the chain's spec link must still
/// equal the inlined spec, **and** the displayed `scores` must be exactly the
/// entries the chain signed, in the signed order.
///
/// The score check is the part a reader depends on. Chain recomputation alone
/// says nothing about `b.scores`, which is the array that gets rendered,
/// exported and cited, so without it an edited, reordered, truncated or padded
/// score array verified as published. The receipt covers the case the chain
/// cannot see either way: dropping trailing entries from both arrays at once.
pub fn verify_self_describing(b: &SelfDescribingBoard, key: &[u8]) -> bool {
    let Some(receipt) = &b.receipt else {
        return false;
    };
    if !verify_chain_anchored(&b.chain, receipt, key) {
        return false;
    }
    let Some((first, score_links)) = b.chain.split_first() else {
        return false;
    };
    first.payload == spec_payload(&b.spec) && scores_match_links(&b.scores, score_links)
}

/// Persist a published board to a JSON file.
pub fn save(board: &PublishedBoard, path: &str) -> std::io::Result<()> {
    let json = serde_json::to_string_pretty(board).map_err(std::io::Error::other)?;
    std::fs::write(path, json)
}

/// Load a published board from a JSON file.
pub fn load(path: &str) -> std::io::Result<PublishedBoard> {
    let s = std::fs::read_to_string(path)?;
    serde_json::from_str(&s).map_err(std::io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sharpebench_core::{rank, AgentSubmission, Run, ScoreConfig};

    fn sub(id: &str, m: f64) -> AgentSubmission {
        AgentSubmission {
            agent_id: id.to_string(),
            runs: vec![Run {
                returns: (0..30).map(|i| m + 0.0003 * (i as f64).sin()).collect(),
                trace: Default::default(),
                confidences: Vec::new(),
                outcomes: Vec::new(),
                cost: 0.0,
                cost_reporting: Default::default(),
            }],
            in_sample_trials: 0,
            candidates: Vec::new(),
        }
    }

    #[test]
    fn render_and_sign_roundtrip() {
        let board = rank(&[sub("a", 0.002), sub("b", 0.0)], &ScoreConfig::default());
        let text = render(&board);
        assert!(text.contains("agent"));
        // The header is printed whatever the rows hold, so it says nothing
        // about the intervals: every row could read "unavailable" and this
        // would still pass. The rows are asserted against the intervals the
        // scores actually carry, and the absence spelling against a score that
        // has none, so each arm is what its own case turns on.
        assert!(text.contains("DSR CI"), "the DSR CI column is rendered");
        for (row, s) in text.lines().skip(1).zip(&board) {
            let (low, high) = (
                s.dsr_ci_low.expect("a scored entry has an interval"),
                s.dsr_ci_high.expect("a scored entry has an interval"),
            );
            assert!(
                row.contains(&format!("[{low:.4},{high:.4}]")),
                "the row prints the entry's own interval: {row:?}"
            );
        }
        let mut absent = board.clone();
        absent[0].dsr_ci_low = None;
        let text = render(&absent);
        assert!(
            text.lines()
                .nth(1)
                .expect("a first row")
                .contains("unavailable"),
            "an entry with no interval prints the absence\n{text}"
        );
        let chain = sign_board(&board, b"key");
        assert!(verify_board(&chain, b"key"));
        assert!(!verify_board(&chain, b"wrong-key"));
    }

    #[test]
    fn render_adds_a_certification_column_only_under_a_rank_mode() {
        use sharpebench_core::{rank_certified, MandateDeclarations, RankMode};
        let subs = [sub("a", 0.002), sub("b", 0.0)];
        let cfg = ScoreConfig::default();
        let legacy = render(&rank(&subs, &cfg));
        assert!(!legacy.contains("certified"));
        let certified = render(&rank_certified(
            &subs,
            &MandateDeclarations::new(),
            &cfg,
            RankMode::LifecycleCertifiedV1,
        ));
        assert!(certified.lines().next().unwrap().ends_with(" certified"));
        // Neither fixture carries lifecycle evidence, so both rows are
        // withheld with the property named; the host columns are unchanged.
        assert!(certified.contains("withheld (lifecycle-certified/v1): "));
        assert!(certified.contains("lifecycle_evidence_absent[run 0]"));
        for (l, c) in legacy.lines().zip(certified.lines()) {
            assert!(c.starts_with(l), "host columns unchanged: {l:?} vs {c:?}");
        }
    }

    #[test]
    fn render_marks_tied_entries_with_a_shared_band() {
        // Two identical strong agents ⇒ identical DSR CIs ⇒ one tie band, both `=`.
        let strong = |id: &str| AgentSubmission {
            agent_id: id.to_string(),
            runs: (0..3)
                .map(|_| Run {
                    returns: (0..60).map(|i| 0.004 + 0.006 * (i as f64).sin()).collect(),
                    trace: Default::default(),
                    confidences: Vec::new(),
                    outcomes: Vec::new(),
                    cost: 0.0,
                    cost_reporting: Default::default(),
                })
                .collect(),
            in_sample_trials: 0,
            candidates: Vec::new(),
        };
        let board = rank(&[strong("a"), strong("b")], &ScoreConfig::default());
        assert!(board.iter().all(|s| s.rank_eligible && s.dsr_tied));
        assert_eq!(board[0].tie_group, board[1].tie_group);
        let text = render(&board);
        // Both eligible rows print the same band index and the tie marker.
        assert_eq!(
            text.matches('=').count(),
            2,
            "both tied rows carry `=`\n{text}"
        );

        // Two rows that are eligible and tied say nothing about which of the
        // two conditions the marker reads: either one alone would print it.
        // These rows carry one condition each, so the marker is absent unless
        // both hold.
        let mut ineligible = board.clone();
        ineligible[1].rank_eligible = false;
        let text = render(&ineligible);
        assert_eq!(
            text.matches('=').count(),
            1,
            "a tied row that cannot be ranked is not in a tie band\n{text}"
        );

        let mut untied = board.clone();
        untied[1].dsr_tied = false;
        let text = render(&untied);
        assert_eq!(
            text.matches('=').count(),
            1,
            "an eligible row that ties nothing carries no marker\n{text}"
        );
    }

    fn demo_spec() -> RunSpec {
        RunSpec {
            dataset_hash: sharpebench_attest::content_digest(b"frozen-dataset-bytes"),
            cost_profile: CostProfile {
                fee_bps: 2.0,
                slippage_bps: 3.0,
                impact_bps: 50.0,
                financing_bps: 5.0,
                max_participation: None,
                ..CostProfile::default()
            },
            score_config: ScoreConfig::default(),
            seeds: vec![0, 1, 2, 3],
            windows: vec![(20, 100), (100, 180)],
        }
    }

    #[test]
    fn self_describing_board_inlines_spec_and_verifies() {
        let board = rank(&[sub("a", 0.002), sub("b", 0.0)], &ScoreConfig::default());
        let sdb = publish_self_describing(demo_spec(), &board, b"key");
        // The spec is inlined and re-derivable: dataset hash, seeds, costs all present.
        assert_eq!(sdb.spec.seeds, vec![0, 1, 2, 3]);
        assert_eq!(sdb.spec.dataset_hash.len(), 64);
        // Chain has one spec link + one per entry, and verifies HMAC-signed.
        assert_eq!(sdb.chain.len(), board.len() + 1);
        assert!(verify_self_describing(&sdb, b"key"));
        assert!(!verify_self_describing(&sdb, b"wrong-key"));

        // Survives a JSON round-trip (it is a self-contained, portable blob).
        let back: SelfDescribingBoard =
            serde_json::from_str(&serde_json::to_string(&sdb).unwrap()).unwrap();
        assert!(verify_self_describing(&back, b"key"));
    }

    #[test]
    fn tampering_with_the_spec_breaks_the_signature() {
        let board = rank(&[sub("a", 0.002)], &ScoreConfig::default());
        let mut sdb = publish_self_describing(demo_spec(), &board, b"key");
        // Forge a different dataset hash without re-signing → verification fails,
        // both because the spec link no longer matches and the chain is broken.
        sdb.spec.dataset_hash = sharpebench_attest::content_digest(b"a-different-dataset");
        assert!(!verify_self_describing(&sdb, b"key"));
    }

    #[test]
    fn publish_roundtrips_and_verifies() {
        let board = rank(&[sub("a", 0.002), sub("b", 0.0)], &ScoreConfig::default());
        let pb = publish(&board, b"key");
        let back: PublishedBoard =
            serde_json::from_str(&serde_json::to_string(&pb).unwrap()).unwrap();
        assert_eq!(back.scores.len(), 2);
        assert!(verify_board(&back.chain, b"key"));
        assert!(!verify_board(&back.chain, b"wrong"));
    }

    #[test]
    fn a_saved_board_loads_back_and_still_verifies() {
        let board = rank(&[sub("a", 0.002), sub("b", 0.0)], &ScoreConfig::default());
        let path = std::env::temp_dir().join(format!("sb-board-{}.json", std::process::id()));
        let path = path.to_str().expect("a UTF-8 temp path");
        save(&publish(&board, b"key"), path).expect("the board is written");
        let loaded = load(path).expect("the board is read back");
        std::fs::remove_file(path).expect("the board file is removed");
        assert!(verify_published(&loaded, b"key"));
        assert_eq!(loaded.scores.len(), board.len());
    }
}
