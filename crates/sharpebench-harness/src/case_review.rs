//! Human review records for case admission.
//!
//! A case enters a sealed or scored set only when the governance owner has
//! reviewed it and accepted it. This module holds the record of that review and
//! the gate that reads it.
//!
//! Each case unit has one [`CaseReviewRecord`] (`sharpebench.case-review.v1`):
//! its id, what kind of case it is, whether it has been reviewed, and, once it
//! has, who reviewed it, on what date, what they decided and why. The records
//! sit in one [`CaseReviewRegister`] (`sharpebench.case-reviews.v1`); the
//! repository's register is `suites/case-reviews.json`.
//!
//! [`admit`] is the gate. It validates the whole register first, then admits a
//! case only when its record is `reviewed`, the decision is `accept` and the
//! reviewer is [`GOVERNANCE_OWNER`], the person `docs/GOVERNANCE.md` names as
//! responsible for the benchmark. Everything else is refused with a typed
//! [`ReviewRefusal`]; an unreviewed case is never admitted by default.
//! [`next_suite_cases_reviewed`] applies the gate to the one place a new case
//! enters a scored suite today: the replacements a retirement brings into the
//! next suite version.
//!
//! The module records a review; it cannot tell whether one took place. A record
//! is only as good as the person who signs it, which is why the register in the
//! repository starts with every case `unreviewed` and no review filled in.
//!
//! Pure: no clock, no I/O, no model call.

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::case_retirement::{next_suite_cases, NextSuite, RetirementLedger, RetirementRefusal};

/// Schema of one [`CaseReviewRecord`].
pub const CASE_REVIEW_SCHEMA: &str = "sharpebench.case-review.v1";
/// Schema of a [`CaseReviewRegister`].
pub const CASE_REVIEWS_SCHEMA: &str = "sharpebench.case-reviews.v1";
/// The person who signs case admission reviews: the responsible person that
/// `docs/GOVERNANCE.md` names under "Ownership". A test fails if the two differ.
pub const GOVERNANCE_OWNER: &str = "Tiberiu Toca";

/// What kind of case unit a record covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    /// A forward evaluation window under `arena/windows/`.
    ForwardWindow,
    /// A frozen public dataset under `data/`.
    FrozenDataset,
    /// One question kind of a generated case family; the generator and its
    /// audits are what is reviewed.
    CaseFamilyKind,
}

/// Whether a person has reviewed the case.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Unreviewed,
    Reviewed,
}

/// What the reviewer decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    /// The case may enter a sealed or scored set.
    Accept,
    /// The case may not enter.
    Reject,
    /// The case needs changes and another review before it may enter.
    Revise,
}

impl ReviewDecision {
    fn label(self) -> &'static str {
        match self {
            Self::Accept => "accept",
            Self::Reject => "reject",
            Self::Revise => "revise",
        }
    }
}

/// One human review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    /// The reviewer's name as written in the governance document.
    pub reviewer: String,
    /// The review date, `YYYY-MM-DD`.
    pub date: String,
    pub decision: ReviewDecision,
    /// What was checked and why the decision was taken.
    pub notes: String,
}

/// The review state of one case unit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseReviewRecord {
    pub schema_version: String,
    pub case_id: String,
    pub case_kind: CaseKind,
    pub status: ReviewStatus,
    /// Present exactly when `status` is `reviewed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
}

/// Every case unit's review record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseReviewRegister {
    pub schema_version: String,
    pub records: Vec<CaseReviewRecord>,
}

/// A case the gate admitted, with the review that admitted it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Admitted {
    pub case_id: String,
    pub case_kind: CaseKind,
    pub reviewer: String,
    pub date: String,
}

/// Why a register is invalid or a case was not admitted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewRefusal {
    UnknownRegisterSchema(String),
    UnknownRecordSchema {
        case_id: String,
        schema: String,
    },
    /// A case id that is empty or has leading or trailing whitespace.
    BadCaseId(String),
    DuplicateCase(String),
    /// An `unreviewed` record that carries a review.
    ReviewOnUnreviewed(String),
    /// A `reviewed` record with no review.
    ReviewMissing(String),
    /// A reviewed record whose date is not a calendar date `YYYY-MM-DD`.
    MalformedDate {
        case_id: String,
        date: String,
    },
    /// A reviewed record with an empty reviewer or empty notes.
    EmptyReviewField {
        case_id: String,
        field: &'static str,
    },
    /// The register has no record for the case.
    UnknownCase(String),
    /// The case has not been reviewed.
    Unreviewed(String),
    /// The case was reviewed and not accepted.
    NotAccepted {
        case_id: String,
        decision: ReviewDecision,
    },
    /// The case was reviewed by someone other than the governance owner.
    ReviewerNotOwner {
        case_id: String,
        reviewer: String,
    },
}

impl ReviewRefusal {
    /// A stable snake_case code for the refusal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownRegisterSchema(_) => "unknown_register_schema",
            Self::UnknownRecordSchema { .. } => "unknown_record_schema",
            Self::BadCaseId(_) => "bad_case_id",
            Self::DuplicateCase(_) => "duplicate_case",
            Self::ReviewOnUnreviewed(_) => "review_on_unreviewed",
            Self::ReviewMissing(_) => "review_missing",
            Self::MalformedDate { .. } => "malformed_date",
            Self::EmptyReviewField { .. } => "empty_review_field",
            Self::UnknownCase(_) => "unknown_case",
            Self::Unreviewed(_) => "unreviewed",
            Self::NotAccepted { .. } => "not_accepted",
            Self::ReviewerNotOwner { .. } => "reviewer_not_owner",
        }
    }

    /// True when the refusal is about one case's admission, not about the
    /// register being malformed.
    pub fn is_admission_refusal(&self) -> bool {
        matches!(
            self,
            Self::UnknownCase(_)
                | Self::Unreviewed(_)
                | Self::NotAccepted { .. }
                | Self::ReviewerNotOwner { .. }
        )
    }
}

impl fmt::Display for ReviewRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownRegisterSchema(s) => write!(f, "unknown case review register schema {s:?}"),
            Self::UnknownRecordSchema { case_id, schema } => {
                write!(f, "record for {case_id:?} has unknown schema {schema:?}")
            }
            Self::BadCaseId(id) => write!(f, "case id {id:?} is empty or padded"),
            Self::DuplicateCase(id) => write!(f, "case {id} has more than one record"),
            Self::ReviewOnUnreviewed(id) => {
                write!(f, "case {id} is marked unreviewed but carries a review")
            }
            Self::ReviewMissing(id) => write!(f, "case {id} is marked reviewed but has no review"),
            Self::MalformedDate { case_id, date } => {
                write!(f, "case {case_id} has review date {date:?}, not YYYY-MM-DD")
            }
            Self::EmptyReviewField { case_id, field } => {
                write!(f, "case {case_id} has an empty review {field}")
            }
            Self::UnknownCase(id) => write!(f, "case {id} has no review record"),
            Self::Unreviewed(id) => write!(f, "case {id} has not been reviewed"),
            Self::NotAccepted { case_id, decision } => write!(
                f,
                "case {case_id} was reviewed with decision {}",
                decision.label()
            ),
            Self::ReviewerNotOwner { case_id, reviewer } => write!(
                f,
                "case {case_id} was reviewed by {reviewer:?}, not the governance owner {GOVERNANCE_OWNER:?}"
            ),
        }
    }
}

impl std::error::Error for ReviewRefusal {}

fn is_leap(year: u32) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// True when `date` is a calendar date written `YYYY-MM-DD`.
pub fn is_calendar_date(date: &str) -> bool {
    let bytes = date.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = &date[range];
        if part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let (Some(year), Some(month), Some(day)) = (digits(0..4), digits(5..7), digits(8..10)) else {
        return false;
    };
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap(year) => 29,
        2 => 28,
        _ => return false,
    };
    year >= 1 && (1..=days_in_month).contains(&day)
}

impl CaseReviewRegister {
    /// Check the register's structure. Ownership and the decision are checked
    /// at admission, so a register may record a reviewer other than the owner.
    pub fn validate(&self) -> Result<(), ReviewRefusal> {
        if self.schema_version != CASE_REVIEWS_SCHEMA {
            return Err(ReviewRefusal::UnknownRegisterSchema(
                self.schema_version.clone(),
            ));
        }
        let mut seen = BTreeSet::new();
        for record in &self.records {
            let id = &record.case_id;
            if id.is_empty() || id.trim() != id {
                return Err(ReviewRefusal::BadCaseId(id.clone()));
            }
            if record.schema_version != CASE_REVIEW_SCHEMA {
                return Err(ReviewRefusal::UnknownRecordSchema {
                    case_id: id.clone(),
                    schema: record.schema_version.clone(),
                });
            }
            if !seen.insert(id.as_str()) {
                return Err(ReviewRefusal::DuplicateCase(id.clone()));
            }
            match (record.status, &record.review) {
                (ReviewStatus::Unreviewed, Some(_)) => {
                    return Err(ReviewRefusal::ReviewOnUnreviewed(id.clone()));
                }
                (ReviewStatus::Reviewed, None) => {
                    return Err(ReviewRefusal::ReviewMissing(id.clone()));
                }
                (ReviewStatus::Reviewed, Some(review)) => {
                    if review.reviewer.trim().is_empty() {
                        return Err(ReviewRefusal::EmptyReviewField {
                            case_id: id.clone(),
                            field: "reviewer",
                        });
                    }
                    if review.notes.trim().is_empty() {
                        return Err(ReviewRefusal::EmptyReviewField {
                            case_id: id.clone(),
                            field: "notes",
                        });
                    }
                    if !is_calendar_date(&review.date) {
                        return Err(ReviewRefusal::MalformedDate {
                            case_id: id.clone(),
                            date: review.date.clone(),
                        });
                    }
                }
                (ReviewStatus::Unreviewed, None) => {}
            }
        }
        Ok(())
    }

    /// The record for `case_id`, if the register has one.
    pub fn record_for(&self, case_id: &str) -> Option<&CaseReviewRecord> {
        self.records.iter().find(|r| r.case_id == case_id)
    }

    /// How many records are `reviewed`.
    pub fn reviewed_count(&self) -> usize {
        self.records
            .iter()
            .filter(|r| r.status == ReviewStatus::Reviewed)
            .count()
    }
}

/// Admit `case_id` into a sealed or scored set, or refuse it. The whole register
/// is validated first, so a malformed register admits nothing.
pub fn admit(case_id: &str, register: &CaseReviewRegister) -> Result<Admitted, ReviewRefusal> {
    register.validate()?;
    let record = register
        .record_for(case_id)
        .ok_or_else(|| ReviewRefusal::UnknownCase(case_id.to_owned()))?;
    let review = match (record.status, &record.review) {
        (ReviewStatus::Reviewed, Some(review)) => review,
        // validate() has refused every other combination of status and review.
        _ => return Err(ReviewRefusal::Unreviewed(case_id.to_owned())),
    };
    if review.decision != ReviewDecision::Accept {
        return Err(ReviewRefusal::NotAccepted {
            case_id: case_id.to_owned(),
            decision: review.decision,
        });
    }
    if review.reviewer != GOVERNANCE_OWNER {
        return Err(ReviewRefusal::ReviewerNotOwner {
            case_id: case_id.to_owned(),
            reviewer: review.reviewer.clone(),
        });
    }
    Ok(Admitted {
        case_id: case_id.to_owned(),
        case_kind: record.case_kind,
        reviewer: review.reviewer.clone(),
        date: review.date.clone(),
    })
}

/// Why a reviewed next suite was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SuiteAdmissionRefusal {
    /// The retirement ledger or the suite lists were refused.
    Retirement(RetirementRefusal),
    /// A replacement case was not admitted.
    Review(ReviewRefusal),
}

impl fmt::Display for SuiteAdmissionRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Retirement(r) => write!(f, "{r}"),
            Self::Review(r) => write!(f, "{r}"),
        }
    }
}

impl std::error::Error for SuiteAdmissionRefusal {}

/// [`next_suite_cases`], with every replacement case required to pass [`admit`].
/// The replacements are the cases that enter the next scored suite; the cases
/// carried over from the current suite are not re-reviewed here.
pub fn next_suite_cases_reviewed(
    current_version: &str,
    current_cases: &[String],
    ledger: &RetirementLedger,
    next_version: &str,
    register: &CaseReviewRegister,
) -> Result<(NextSuite, Vec<Admitted>), SuiteAdmissionRefusal> {
    let next = next_suite_cases(current_version, current_cases, ledger, next_version)
        .map_err(SuiteAdmissionRefusal::Retirement)?;
    let mut admitted = Vec::new();
    for record in ledger
        .records()
        .iter()
        .filter(|r| r.effective_in == next_version)
    {
        admitted.push(
            admit(&record.replacement_case_id, register).map_err(SuiteAdmissionRefusal::Review)?,
        );
    }
    Ok((next, admitted))
}
