//! The versioned study report document: how a report, or the refusal that
//! stands in for one, leaves this crate and comes back.
//!
//! # Why a document and not a published crate
//!
//! A consumer in another repository needs to import study reports. Two routes
//! were open: publish this crate with `Deserialize` on [`StudyReport`] and
//! [`ReportRefusal`], or emit a versioned JSON document. The document is the
//! smaller and the compatibility-safe one:
//!
//! - `Deserialize` on [`StudyReport`] would need one on [`crate::PrecisionClaim`],
//!   whose only constructor computes the interval from the realized count.
//!   That is the mechanism that keeps a stale precision claim unrepresentable
//!   (see [`crate::precision`]), and a parse path would reopen it.
//! - [`ReportRefusal`] and [`ProtocolRefusal`] carry `&'static str` fields, so
//!   deriving `Deserialize` on them changes their public field types.
//! - A document needs no registry release, no crates.io name claim and no
//!   dependency-order change, and a reader in any language validates it
//!   against `schema/study-report.schema.json`.
//!
//! # Reading a document is not trusting it
//!
//! [`StudyReportDocument::from_json`] returns plain data. The only way from a
//! document to a [`StudyReport`] is [`StudyReportDocument::verify`], which
//! reruns [`StudyReport::from_realized_runs`] against the protocol from the
//! document's counts and refuses unless the recomputed report is the document,
//! field for field and bit for bit. An interval, a claim status or a planned
//! count cannot be carried in from outside.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::precision::{ClaimStatus, Interval, StudyReport};
use crate::protocol::{ConfidenceLevel, ProtocolVersion, RunTier, StudyProtocol};
use crate::refusal::{PrecisionError, ProtocolRefusal, ReportRefusal};

/// The `schema_version` of a [`StudyReportDocument`].
pub const STUDY_REPORT_DOCUMENT_VERSION: &str = "sharpebench.study-report.v1";
/// The `schema_version` of a [`ReportRefusalDocument`].
pub const STUDY_REPORT_REFUSAL_DOCUMENT_VERSION: &str = "sharpebench.study-report-refusal.v1";

/// The precision section of a [`StudyReportDocument`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrecisionRecord {
    pub realized_runs: u64,
    pub observed_events: u64,
    pub confidence_level: ConfidenceLevel,
    pub interval: Interval,
}

/// One claim's outcome in a [`StudyReportDocument`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimRecord {
    pub claim: String,
    pub status: ClaimStatus,
}

/// A [`StudyReport`] as a versioned document: the report's serialized fields
/// with `schema_version` first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StudyReportDocument {
    pub schema_version: String,
    pub protocol_id: String,
    pub protocol_version: ProtocolVersion,
    pub tier: RunTier,
    pub estimand: String,
    pub planned_runs: u64,
    pub precision: PrecisionRecord,
    pub claims: Vec<ClaimRecord>,
}

/// A [`ReportRefusal`] as a versioned document. `code` is stable; `message`
/// is the refusal's text and may change between releases. The numeric fields
/// are present exactly for `precision_target_unmet`, `estimand` exactly for
/// `undeclared_estimand`, and `cause_code` exactly for `protocol` (the
/// protocol refusal's code) and `precision` (the precision error's code).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportRefusalDocument {
    pub schema_version: String,
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimand: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_half_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved_half_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub planned_runs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub realized_runs: Option<u64>,
}

/// Why a study report document was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum ReportDocumentError {
    /// The text is not JSON, or a value has the wrong type.
    Malformed { detail: String },
    /// A key the document type does not have.
    UnknownKey { key: String },
    /// A key the document type requires.
    MissingKey { key: String },
    /// A key that appears twice in one object.
    DuplicateKey { key: String },
    /// `schema_version` is not the one this build writes.
    UnsupportedVersion {
        found: String,
        supported: &'static str,
    },
    /// Recomputing the report from the protocol refused it.
    Refused(ReportRefusal),
    /// The recomputed report differs from the document at `field`.
    Mismatch { field: &'static str },
}

impl fmt::Display for ReportDocumentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed { detail } => write!(f, "malformed study report document: {detail}"),
            Self::UnknownKey { key } => write!(f, "unknown key {key} in study report document"),
            Self::MissingKey { key } => write!(f, "missing key {key} in study report document"),
            Self::DuplicateKey { key } => {
                write!(f, "duplicate key {key} in study report document")
            }
            Self::UnsupportedVersion { found, supported } => write!(
                f,
                "study report document version {found} is not {supported}"
            ),
            Self::Refused(refusal) => write!(f, "recomputing the report refused it: {refusal}"),
            Self::Mismatch { field } => write!(
                f,
                "the report recomputed from the protocol differs from the document at {field}"
            ),
        }
    }
}

impl std::error::Error for ReportDocumentError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Refused(refusal) => Some(refusal),
            _ => None,
        }
    }
}

/// Classify a serde error. The derived readers word unknown, missing and
/// duplicate fields in a fixed form that names the key in backticks.
fn classify(error: serde_json::Error) -> ReportDocumentError {
    let text = error.to_string();
    let key = |prefix: &str| {
        text.strip_prefix(prefix)
            .and_then(|rest| rest.split('`').next())
            .map(str::to_string)
    };
    if let Some(key) = key("unknown field `") {
        ReportDocumentError::UnknownKey { key }
    } else if let Some(key) = key("missing field `") {
        ReportDocumentError::MissingKey { key }
    } else if let Some(key) = key("duplicate field `") {
        ReportDocumentError::DuplicateKey { key }
    } else {
        ReportDocumentError::Malformed { detail: text }
    }
}

fn check_version(found: &str, supported: &'static str) -> Result<(), ReportDocumentError> {
    if found == supported {
        Ok(())
    } else {
        Err(ReportDocumentError::UnsupportedVersion {
            found: found.to_string(),
            supported,
        })
    }
}

impl StudyReport {
    /// This report as a versioned document.
    pub fn to_document(&self) -> StudyReportDocument {
        StudyReportDocument {
            schema_version: STUDY_REPORT_DOCUMENT_VERSION.to_string(),
            protocol_id: self.protocol_id.clone(),
            protocol_version: self.protocol_version,
            tier: self.tier,
            estimand: self.estimand.clone(),
            planned_runs: self.planned_runs,
            precision: PrecisionRecord {
                realized_runs: self.precision.realized_runs(),
                observed_events: self.precision.observed_events(),
                confidence_level: self.precision.confidence_level(),
                interval: self.precision.interval(),
            },
            claims: self
                .claims
                .iter()
                .map(|outcome| ClaimRecord {
                    claim: outcome.claim.clone(),
                    status: outcome.status,
                })
                .collect(),
        }
    }
}

impl StudyReportDocument {
    /// The document as pretty JSON with a trailing newline.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| unreachable!("a study report document serializes: {error}"));
        text.push('\n');
        text
    }

    /// Parse a document. Unknown, missing and duplicate keys are refused, and
    /// so is any `schema_version` but [`STUDY_REPORT_DOCUMENT_VERSION`]. The
    /// result is data, not a report: see [`Self::verify`].
    pub fn from_json(text: &str) -> Result<Self, ReportDocumentError> {
        let document: Self = serde_json::from_str(text).map_err(classify)?;
        check_version(&document.schema_version, STUDY_REPORT_DOCUMENT_VERSION)?;
        Ok(document)
    }

    /// Recompute the report from `protocol` and this document's counts, and
    /// return it only if it is this document.
    ///
    /// The protocol is revalidated, the estimand must be declared, and the
    /// precision requirement must hold, exactly as for
    /// [`StudyReport::from_realized_runs`]; a refusal there is
    /// [`ReportDocumentError::Refused`]. Any difference between the recomputed
    /// report and the document, including an interval that differs in its
    /// last bit, is [`ReportDocumentError::Mismatch`] naming the field.
    pub fn verify(&self, protocol: &StudyProtocol) -> Result<StudyReport, ReportDocumentError> {
        check_version(&self.schema_version, STUDY_REPORT_DOCUMENT_VERSION)?;
        let report = StudyReport::from_realized_runs(
            protocol,
            &self.estimand,
            self.precision.observed_events,
            self.precision.realized_runs,
        )
        .map_err(ReportDocumentError::Refused)?;
        let recomputed = report.to_document();
        let same_interval = |a: Interval, b: Interval| {
            a.lower.to_bits() == b.lower.to_bits() && a.upper.to_bits() == b.upper.to_bits()
        };
        let field = if recomputed.protocol_id != self.protocol_id {
            Some("protocol_id")
        } else if recomputed.protocol_version != self.protocol_version {
            Some("protocol_version")
        } else if recomputed.tier != self.tier {
            Some("tier")
        } else if recomputed.planned_runs != self.planned_runs {
            Some("planned_runs")
        } else if recomputed.precision.confidence_level != self.precision.confidence_level {
            Some("precision.confidence_level")
        } else if !same_interval(recomputed.precision.interval, self.precision.interval) {
            Some("precision.interval")
        } else if recomputed.claims != self.claims {
            Some("claims")
        } else {
            None
        };
        match field {
            Some(field) => Err(ReportDocumentError::Mismatch { field }),
            None => Ok(report),
        }
    }
}

impl ProtocolRefusal {
    /// A stable snake_case code for the refusal, as written into a
    /// [`ReportRefusalDocument`].
    pub fn code(&self) -> &'static str {
        match self {
            Self::Malformed { .. } => "malformed",
            Self::UnsupportedContractVersion { .. } => "unsupported_contract_version",
            Self::MissingFalsePositiveEstimand => "missing_false_positive_estimand",
            Self::DuplicateEstimandName { .. } => "duplicate_estimand_name",
            Self::UndeclaredEstimand { .. } => "undeclared_estimand",
            Self::MissingDecisionRule { .. } => "missing_decision_rule",
            Self::DecisionRuleEstimandMismatch { .. } => "decision_rule_estimand_mismatch",
            Self::EstimandTargetMismatch { .. } => "estimand_target_mismatch",
            Self::PowerTargetWithoutNamedEffect { .. } => "power_target_without_named_effect",
            Self::IncompatibleEffectUnits { .. } => "incompatible_effect_units",
            Self::MissingFailurePolicy { .. } => "missing_failure_policy",
            Self::InconsistentCounts { .. } => "inconsistent_counts",
            Self::UnapprovedBudget { .. } => "unapproved_budget",
            Self::BudgetCeilingExceeded { .. } => "budget_ceiling_exceeded",
            Self::RuntimeEstimateInconsistent { .. } => "runtime_estimate_inconsistent",
            Self::SimulationCountBelowPrecision { .. } => "simulation_count_below_precision",
            Self::InvalidParameter { .. } => "invalid_parameter",
            Self::StoppingRuleCountMismatch { .. } => "stopping_rule_count_mismatch",
            Self::AdaptiveStoppingWithoutErrorControl => "adaptive_stopping_without_error_control",
            Self::PseudoreplicationDeclared { .. } => "pseudoreplication_declared",
            Self::MultiplicityNotPredeclared { .. } => "multiplicity_not_predeclared",
            Self::TierClaimBoundary { .. } => "tier_claim_boundary",
            Self::TuningOnFrozenTier => "tuning_on_frozen_tier",
            Self::FrozenFlagTierMismatch { .. } => "frozen_flag_tier_mismatch",
            Self::NoClaims => "no_claims",
            Self::FrozenProtocolModified { .. } => "frozen_protocol_modified",
            Self::ProtocolIdentityChanged { .. } => "protocol_identity_changed",
            Self::VersionNotRaised { .. } => "version_not_raised",
        }
    }
}

impl PrecisionError {
    /// A stable snake_case code for the error.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoTrials => "no_trials",
            Self::EventsExceedTrials { .. } => "events_exceed_trials",
            Self::InvalidParameter { .. } => "invalid_parameter",
            Self::RequirementUnreachable { .. } => "requirement_unreachable",
        }
    }
}

impl ReportRefusal {
    /// A stable snake_case code for the refusal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Protocol(_) => "protocol",
            Self::UndeclaredEstimand { .. } => "undeclared_estimand",
            Self::Precision(_) => "precision",
            Self::PrecisionTargetUnmet { .. } => "precision_target_unmet",
        }
    }

    /// This refusal as a versioned document.
    pub fn to_document(&self) -> ReportRefusalDocument {
        let mut document = ReportRefusalDocument {
            schema_version: STUDY_REPORT_REFUSAL_DOCUMENT_VERSION.to_string(),
            code: self.code().to_string(),
            message: self.to_string(),
            cause_code: None,
            estimand: None,
            required_half_width: None,
            achieved_half_width: None,
            planned_runs: None,
            realized_runs: None,
        };
        match self {
            Self::Protocol(refusal) => document.cause_code = Some(refusal.code().to_string()),
            Self::UndeclaredEstimand { estimand } => document.estimand = Some(estimand.clone()),
            Self::Precision(error) => document.cause_code = Some(error.code().to_string()),
            Self::PrecisionTargetUnmet {
                required_half_width,
                achieved_half_width,
                planned_runs,
                realized_runs,
            } => {
                document.required_half_width = Some(*required_half_width);
                document.achieved_half_width = Some(*achieved_half_width);
                document.planned_runs = Some(*planned_runs);
                document.realized_runs = Some(*realized_runs);
            }
        }
        document
    }
}

impl ReportRefusalDocument {
    /// The document as pretty JSON with a trailing newline.
    pub fn to_json(&self) -> String {
        let mut text = serde_json::to_string_pretty(self)
            .unwrap_or_else(|error| unreachable!("a refusal document serializes: {error}"));
        text.push('\n');
        text
    }

    /// Parse a refusal document. Unknown and duplicate keys are refused, and
    /// so is any `schema_version` but
    /// [`STUDY_REPORT_REFUSAL_DOCUMENT_VERSION`], a `code` this build does not
    /// write, and a set of detail fields that does not match the code.
    pub fn from_json(text: &str) -> Result<Self, ReportDocumentError> {
        let document: Self = serde_json::from_str(text).map_err(classify)?;
        check_version(
            &document.schema_version,
            STUDY_REPORT_REFUSAL_DOCUMENT_VERSION,
        )?;
        let numbers = [
            document.required_half_width.is_some(),
            document.achieved_half_width.is_some(),
            document.planned_runs.is_some(),
            document.realized_runs.is_some(),
        ];
        let (cause_code, estimand, unmet) = match document.code.as_str() {
            "protocol" | "precision" => (true, false, false),
            "undeclared_estimand" => (false, true, false),
            "precision_target_unmet" => (false, false, true),
            _ => {
                return Err(ReportDocumentError::Malformed {
                    detail: format!(
                        "refusal code {:?} is not one this build writes",
                        document.code
                    ),
                })
            }
        };
        let fits = document.cause_code.is_some() == cause_code
            && document.estimand.is_some() == estimand
            && numbers.iter().all(|present| *present == unmet);
        if !fits {
            return Err(ReportDocumentError::Malformed {
                detail: format!(
                    "the detail fields do not match refusal code {}",
                    document.code
                ),
            });
        }
        Ok(document)
    }
}
