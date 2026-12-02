//! Model-family separation between a grader and the agent it grades.
//!
//! A model that grades output from its own family shares that family's blind
//! spots and its taste, so its verdict is correlated with the agent's errors
//! rather than independent of them. Every seat that is a model (an agent in the
//! LLM field, a judge, a grader or a reviewer) records its [`ModelFamily`]; a
//! family nobody declared is [`ModelFamily::Unknown`], never guessed.
//!
//! [`independence`] classifies one grader against one agent:
//!
//! | Grader | Agent | [`Independence`] | Headline use |
//! |---|---|---|---|
//! | deterministic | any | `deterministic_exempt` | allowed |
//! | model, family known | model, another known family | `independent` | allowed |
//! | model | model, same family | `self_graded` | refused |
//! | model | either family unknown | `unknown` | refused |
//!
//! A deterministic grader computes its verdict from the agent's output by a
//! fixed procedure; it has no family and is exempt, and the label says so. The
//! SharpeBench scoring kernel is one ([`SCORING_KERNEL`]): no model grades a
//! SharpeBench score.
//!
//! [`headline`] is the only way a [`LabelledVerdict`] becomes a headline claim,
//! and it refuses `self_graded` and `unknown` with a typed
//! [`HeadlineRefusal`]. The verdict itself is kept and reported with its label.
//!
//! Pure: no I/O, no clock, no model call.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Schema of a [`SeatRegister`].
pub const SEAT_REGISTER_SCHEMA: &str = "sharpebench.seat-register.v1";

/// The deterministic grader every SharpeBench score comes from.
pub const SCORING_KERNEL: &str = "sharpebench-core scoring kernel";

/// The model ids whose family this repository declares, by exact id. A model
/// not listed here is [`ModelFamily::Unknown`]: a prefix or a vendor-looking
/// name is not evidence of lineage. Each row is a model the LLM field declares.
pub const DECLARED_FAMILIES: &[(&str, &str)] = &[
    ("claude-fable-5", "anthropic-claude"),
    ("claude-opus-5", "anthropic-claude"),
    ("claude-haiku-4-5-20251001", "anthropic-claude"),
];

/// The lineage a model belongs to, or that it is not known.
///
/// Serialized as the family name, or as `"unknown"`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelFamily {
    Known(String),
    Unknown,
}

impl ModelFamily {
    /// A declared family, normalised to lower case so that one lineage has one
    /// name. An empty name, or the reserved word `unknown` in any case, is
    /// [`ModelFamily::Unknown`].
    pub fn declared(name: &str) -> Self {
        let name = name.trim().to_lowercase();
        if name.is_empty() || name == "unknown" {
            ModelFamily::Unknown
        } else {
            ModelFamily::Known(name)
        }
    }

    pub fn as_str(&self) -> &str {
        match self {
            ModelFamily::Known(name) => name,
            ModelFamily::Unknown => "unknown",
        }
    }

    pub fn is_known(&self) -> bool {
        matches!(self, ModelFamily::Known(_))
    }
}

impl fmt::Display for ModelFamily {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ModelFamily {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ModelFamily {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        if name.trim().is_empty() {
            return Err(serde::de::Error::custom(
                "an empty model family; write \"unknown\"",
            ));
        }
        Ok(ModelFamily::declared(&name))
    }
}

/// The family [`DECLARED_FAMILIES`] gives `model_id`, matched exactly, or
/// [`ModelFamily::Unknown`].
pub fn family_of(model_id: &str) -> ModelFamily {
    DECLARED_FAMILIES
        .iter()
        .find(|(id, _)| *id == model_id)
        .map_or(ModelFamily::Unknown, |(_, family)| {
            ModelFamily::Known((*family).to_owned())
        })
}

/// Who produced a verdict.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "grader", rename_all = "snake_case", deny_unknown_fields)]
pub enum Grader {
    /// A fixed procedure over the agent's output. Exempt from family checks.
    Deterministic { name: String },
    /// A model acting as judge, grader or reviewer.
    Model {
        model_id: String,
        model_family: ModelFamily,
    },
}

impl Grader {
    /// The SharpeBench scoring kernel.
    pub fn scoring_kernel() -> Self {
        Grader::Deterministic {
            name: SCORING_KERNEL.to_owned(),
        }
    }

    /// A model grader whose family comes from [`family_of`].
    pub fn model(model_id: &str) -> Self {
        Grader::Model {
            model_id: model_id.to_owned(),
            model_family: family_of(model_id),
        }
    }
}

/// How a verdict relates to the agent it grades.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Independence {
    /// A deterministic grader; model family does not apply.
    DeterministicExempt,
    /// A model grader from a known family other than the agent's.
    Independent,
    /// A model grader from the agent's own family.
    SelfGraded,
    /// The grader's or the agent's family is not known.
    Unknown,
}

impl Independence {
    /// Whether a verdict with this label may support a headline claim.
    pub fn headline_eligible(self) -> bool {
        matches!(
            self,
            Independence::DeterministicExempt | Independence::Independent
        )
    }
}

/// The family a model grader is classified under. A stored family is
/// normalised; when [`DECLARED_FAMILIES`] declares the grader's model id, the
/// stored family must agree with it, and a disagreement reads
/// [`ModelFamily::Unknown`] rather than trusting either side.
fn grader_family(model_id: &str, stored: &ModelFamily) -> ModelFamily {
    let stored = ModelFamily::declared(stored.as_str());
    match family_of(model_id) {
        ModelFamily::Known(declared) if stored != ModelFamily::Known(declared.clone()) => {
            ModelFamily::Unknown
        }
        _ => stored,
    }
}

fn model_independence(grader: &ModelFamily, agent: &ModelFamily) -> Independence {
    match (grader, agent) {
        (ModelFamily::Known(g), ModelFamily::Known(a)) if g == a => Independence::SelfGraded,
        (ModelFamily::Known(_), ModelFamily::Known(_)) => Independence::Independent,
        _ => Independence::Unknown,
    }
}

/// Classify `grader` against an agent of `agent_family`. Both families are
/// normalised to lower case before they are compared.
pub fn independence(grader: &Grader, agent_family: &ModelFamily) -> Independence {
    match grader {
        Grader::Deterministic { .. } => Independence::DeterministicExempt,
        Grader::Model {
            model_id,
            model_family,
        } => model_independence(
            &grader_family(model_id, model_family),
            &ModelFamily::declared(agent_family.as_str()),
        ),
    }
}

/// A verdict kept with the grader, the agent's family and the label.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LabelledVerdict<T> {
    pub verdict: T,
    pub grader: Grader,
    pub agent_model_family: ModelFamily,
    pub independence: Independence,
    pub headline_eligible: bool,
}

impl<T> LabelledVerdict<T> {
    pub fn new(verdict: T, grader: Grader, agent_model_family: ModelFamily) -> Self {
        let label = independence(&grader, &agent_model_family);
        LabelledVerdict {
            verdict,
            grader,
            agent_model_family,
            independence: label,
            headline_eligible: label.headline_eligible(),
        }
    }
}

/// Why a verdict may not support a headline claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeadlineRefusal {
    /// The grader shares the agent's family.
    SelfGraded { family: String },
    /// The grader's or the agent's family is not known.
    UnknownFamily {
        grader: ModelFamily,
        agent: ModelFamily,
    },
}

impl fmt::Display for HeadlineRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HeadlineRefusal::SelfGraded { family } => {
                write!(f, "self_graded: grader and agent are both {family}")
            }
            HeadlineRefusal::UnknownFamily { grader, agent } => write!(
                f,
                "unknown model family (grader {grader}, agent {agent}); a headline needs both"
            ),
        }
    }
}

impl std::error::Error for HeadlineRefusal {}

impl HeadlineRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            HeadlineRefusal::SelfGraded { .. } => "self_graded",
            HeadlineRefusal::UnknownFamily { .. } => "unknown_model_family",
        }
    }
}

/// The verdict, for a headline claim, or the reason it may not be one. The
/// label is recomputed from the grader and the agent's family, so a stored
/// `headline_eligible` flag cannot carry a self-graded verdict through.
pub fn headline<T>(labelled: &LabelledVerdict<T>) -> Result<&T, HeadlineRefusal> {
    match independence(&labelled.grader, &labelled.agent_model_family) {
        Independence::DeterministicExempt | Independence::Independent => Ok(&labelled.verdict),
        Independence::SelfGraded => Err(HeadlineRefusal::SelfGraded {
            family: labelled.agent_model_family.as_str().to_owned(),
        }),
        Independence::Unknown => Err(HeadlineRefusal::UnknownFamily {
            grader: match &labelled.grader {
                Grader::Model {
                    model_id,
                    model_family,
                } => grader_family(model_id, model_family),
                Grader::Deterministic { .. } => ModelFamily::Unknown,
            },
            agent: ModelFamily::declared(labelled.agent_model_family.as_str()),
        }),
    }
}

/// What a seat does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeatRole {
    /// An agent under evaluation.
    Agent,
    /// A model that judges, grades or reviews.
    Judge,
}

/// One seat: an agent or a judge, with its family.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seat {
    pub seat: String,
    pub role: SeatRole,
    /// The model id when it is recorded, or `None` when it is not.
    pub model_id: Option<String>,
    pub model_family: ModelFamily,
    /// For a judge: what it judged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged: Option<String>,
}

impl Seat {
    fn resolved_model_family(&self) -> ModelFamily {
        grader_family(
            self.model_id.as_deref().unwrap_or_default(),
            &self.model_family,
        )
    }
}

/// Every seat of one evaluation or review, with the family of each.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeatRegister {
    pub schema_version: String,
    pub subject: String,
    /// The family of what the judges judged: the agent, or the author of the
    /// judged work.
    pub judged_family: ModelFamily,
    pub seats: Vec<Seat>,
}

/// Why a seat register cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SeatRegisterError {
    UnknownSchema(String),
    NoSeats,
    DuplicateSeat(String),
    EmptySeatName,
}

impl fmt::Display for SeatRegisterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownSchema(s) => write!(f, "unknown seat register schema {s:?}"),
            Self::NoSeats => write!(f, "a seat register needs seats"),
            Self::DuplicateSeat(s) => write!(f, "seat {s} is listed twice"),
            Self::EmptySeatName => write!(f, "a seat has no name"),
        }
    }
}

impl std::error::Error for SeatRegisterError {}

/// Each judge seat's label against the judged family.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct JudgeLabel {
    pub seat: String,
    pub model_family: ModelFamily,
    pub independence: Independence,
    pub headline_eligible: bool,
}

impl SeatRegister {
    pub fn validate(&self) -> Result<(), SeatRegisterError> {
        if self.schema_version != SEAT_REGISTER_SCHEMA {
            return Err(SeatRegisterError::UnknownSchema(
                self.schema_version.clone(),
            ));
        }
        if self.seats.is_empty() {
            return Err(SeatRegisterError::NoSeats);
        }
        let mut names = std::collections::BTreeSet::new();
        for seat in &self.seats {
            if seat.seat.trim().is_empty() {
                return Err(SeatRegisterError::EmptySeatName);
            }
            if !names.insert(seat.seat.as_str()) {
                return Err(SeatRegisterError::DuplicateSeat(seat.seat.clone()));
            }
        }
        Ok(())
    }

    /// The label of every judge seat against [`SeatRegister::judged_family`].
    pub fn judge_labels(&self) -> Result<Vec<JudgeLabel>, SeatRegisterError> {
        self.validate()?;
        let judged_family = ModelFamily::declared(self.judged_family.as_str());
        Ok(self
            .seats
            .iter()
            .filter(|s| s.role == SeatRole::Judge)
            .map(|s| {
                let model_family = s.resolved_model_family();
                let label = model_independence(&model_family, &judged_family);
                JudgeLabel {
                    seat: s.seat.clone(),
                    model_family,
                    independence: label,
                    headline_eligible: label.headline_eligible(),
                }
            })
            .collect())
    }

    /// True if any judge's family is unresolved or two judges share a family.
    /// Their corroboration cannot then be counted as independent.
    pub fn judges_may_share_a_family(&self) -> bool {
        let mut distinct = std::collections::BTreeSet::new();
        self.seats
            .iter()
            .filter(|s| s.role == SeatRole::Judge)
            .map(Seat::resolved_model_family)
            .any(|family| !family.is_known() || !distinct.insert(family))
    }
}
