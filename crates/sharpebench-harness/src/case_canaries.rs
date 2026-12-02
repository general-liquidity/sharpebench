//! The public canaries: the repository-wide one and one per case.
//!
//! Every public fixture and data root carries one repository-wide canary
//! ([`sharpebench_attest::repository_canary`]). Its appearance in a model's
//! output or an agent's context shows that some SharpeBench data was copied,
//! not which case. Each case therefore also carries a canary of its own,
//! derived from its id ([`sharpebench_attest::case_canary`]) and listed in the
//! case-canary register (`suites/case-canaries.json`,
//! [`CASE_CANARIES_SCHEMA`]): every forward window and every frozen dataset.
//!
//! [`PublicCanaries::from_register`] re-derives every canary the register
//! lists and refuses a register whose canary does not match its case id, so a
//! scan never searches for a marker nobody can reproduce. The scans in
//! [`context_scan`](crate::context_scan) search for both kinds.
//!
//! These canaries are public by design: they are published with the data so
//! that a model reproducing one shows the data reached its training corpus. A
//! sealed case's canary is private and is supplied separately
//! ([`SealedCases`](crate::context_scan::SealedCases)).

use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use sharpebench_attest::{case_canary, repository_canary, Canary, CASE_CANARY_DOMAIN};

/// Schema of the case-canary register.
pub const CASE_CANARIES_SCHEMA: &str = "sharpebench.case-canaries.v1";

/// The scope a hit on the repository-wide canary is reported under.
pub const REPOSITORY_SCOPE: &str = "repository";

/// What kind of case a register entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseUnitKind {
    /// A forward window, `arena/windows/<id>`: the sealed cases.
    ForwardWindow,
    /// A frozen public dataset, `data/<id>.csv`: the development set.
    FrozenDataset,
}

/// One case and its canary, as the register lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseCanaryEntry {
    pub case_id: String,
    pub kind: CaseUnitKind,
    /// Where the case lives, relative to the repository root.
    pub path: String,
    pub canary: Canary,
}

/// The register file, `sharpebench.case-canaries.v1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseCanaryRegister {
    pub schema_version: String,
    /// The derivation domain; must equal [`CASE_CANARY_DOMAIN`].
    pub domain: String,
    /// The repository-wide canary.
    pub repository: Canary,
    pub cases: Vec<CaseCanaryEntry>,
}

/// One public marker a scan searches for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicMarker {
    /// [`REPOSITORY_SCOPE`] for the repository-wide canary, else the case id.
    pub scope: String,
    pub canary: Canary,
}

/// A validated set of public canaries: the repository-wide one first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicCanaries {
    markers: Vec<PublicMarker>,
}

/// Why a case-canary register was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaseCanaryError {
    UnknownSchema(String),
    /// The register names a derivation domain this build does not use.
    WrongDomain(String),
    /// The repository canary is not the one every `CANARY.txt` carries.
    RepositoryMismatch,
    NoCases,
    DuplicateCase(String),
    /// A case's canary does not re-derive from its id.
    CanaryMismatch(String),
    /// A case id that is empty or padded with whitespace.
    BadCaseId(String),
}

impl fmt::Display for CaseCanaryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSchema(s) => write!(f, "unknown case-canary schema {s:?}"),
            Self::WrongDomain(d) => write!(f, "unknown case-canary domain {d:?}"),
            Self::RepositoryMismatch => {
                write!(f, "the repository canary is not the published one")
            }
            Self::NoCases => write!(f, "the register lists no case"),
            Self::DuplicateCase(id) => write!(f, "case {id} is listed twice"),
            Self::CanaryMismatch(id) => {
                write!(f, "the canary of case {id} does not derive from its id")
            }
            Self::BadCaseId(id) => write!(f, "case id {id:?} is empty or padded"),
        }
    }
}

impl std::error::Error for CaseCanaryError {}

impl CaseCanaryError {
    /// A stable snake_case code for the refusal.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownSchema(_) => "unknown_case_canary_schema",
            Self::WrongDomain(_) => "wrong_case_canary_domain",
            Self::RepositoryMismatch => "repository_canary_mismatch",
            Self::NoCases => "no_case_canaries",
            Self::DuplicateCase(_) => "duplicate_case_canary",
            Self::CanaryMismatch(_) => "case_canary_mismatch",
            Self::BadCaseId(_) => "bad_case_id",
        }
    }
}

impl PublicCanaries {
    /// Only the repository-wide canary. Every scan searches for at least this.
    pub fn repository_only() -> Self {
        Self {
            markers: vec![PublicMarker {
                scope: REPOSITORY_SCOPE.to_owned(),
                canary: repository_canary(),
            }],
        }
    }

    /// The repository-wide canary and every case canary of `register`, each
    /// re-derived and compared before it is accepted.
    pub fn from_register(register: &CaseCanaryRegister) -> Result<Self, CaseCanaryError> {
        if register.schema_version != CASE_CANARIES_SCHEMA {
            return Err(CaseCanaryError::UnknownSchema(
                register.schema_version.clone(),
            ));
        }
        if register.domain != CASE_CANARY_DOMAIN {
            return Err(CaseCanaryError::WrongDomain(register.domain.clone()));
        }
        if register.repository != repository_canary() {
            return Err(CaseCanaryError::RepositoryMismatch);
        }
        if register.cases.is_empty() {
            return Err(CaseCanaryError::NoCases);
        }
        let mut out = Self::repository_only();
        let mut seen = BTreeSet::new();
        for entry in &register.cases {
            if entry.case_id.is_empty() || entry.case_id.trim() != entry.case_id {
                return Err(CaseCanaryError::BadCaseId(entry.case_id.clone()));
            }
            if entry.case_id == REPOSITORY_SCOPE {
                return Err(CaseCanaryError::BadCaseId(entry.case_id.clone()));
            }
            if !seen.insert(entry.case_id.as_str()) {
                return Err(CaseCanaryError::DuplicateCase(entry.case_id.clone()));
            }
            if entry.canary != case_canary(&entry.case_id) {
                return Err(CaseCanaryError::CanaryMismatch(entry.case_id.clone()));
            }
            out.markers.push(PublicMarker {
                scope: entry.case_id.clone(),
                canary: entry.canary.clone(),
            });
        }
        Ok(out)
    }

    /// Every marker, the repository-wide one first.
    pub fn markers(&self) -> &[PublicMarker] {
        &self.markers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn register() -> CaseCanaryRegister {
        CaseCanaryRegister {
            schema_version: CASE_CANARIES_SCHEMA.into(),
            domain: CASE_CANARY_DOMAIN.into(),
            repository: repository_canary(),
            cases: ["window-001", "rates-1d"]
                .iter()
                .map(|id| CaseCanaryEntry {
                    case_id: (*id).into(),
                    kind: CaseUnitKind::ForwardWindow,
                    path: format!("arena/windows/{id}"),
                    canary: case_canary(id),
                })
                .collect(),
        }
    }

    #[test]
    fn a_derived_register_is_accepted_repository_first() {
        let public = PublicCanaries::from_register(&register()).unwrap();
        let scopes: Vec<_> = public.markers().iter().map(|m| m.scope.as_str()).collect();
        assert_eq!(scopes, ["repository", "window-001", "rates-1d"]);
    }

    #[test]
    fn every_defect_is_refused_with_its_code() {
        type Edit = fn(&mut CaseCanaryRegister);
        let cases: Vec<(Edit, &str)> = vec![
            (
                |r| r.schema_version = "v0".into(),
                "unknown_case_canary_schema",
            ),
            (|r| r.domain = "other".into(), "wrong_case_canary_domain"),
            (
                |r| r.repository = case_canary("x"),
                "repository_canary_mismatch",
            ),
            (|r| r.cases.clear(), "no_case_canaries"),
            (
                |r| r.cases[1].case_id = "window-001".into(),
                "duplicate_case_canary",
            ),
            (
                |r| r.cases[0].canary = case_canary("window-002"),
                "case_canary_mismatch",
            ),
            (|r| r.cases[0].case_id = " window-001".into(), "bad_case_id"),
            (|r| r.cases[0].case_id = "repository".into(), "bad_case_id"),
        ];
        for (edit, code) in cases {
            let mut r = register();
            edit(&mut r);
            assert_eq!(PublicCanaries::from_register(&r).unwrap_err().code(), code);
        }
    }
}
