#![forbid(unsafe_code)]

//! Producer for the joint-gate validation study.
//!
//! The development calibration in `paper/src/joint_gate_power.py` models the
//! statistical legs against fixed bars. This crate runs what that calculation
//! leaves out: the shipped `rank` on whole declared fields, so the host-N floor,
//! measured dispersion, clone collapse, vote fence, seed averaging, the real
//! bootstrap draw and the integrity legs are all inside the measurement.
//!
//! - [`campaign`] is the closed document of rules, generators and blocks.
//! - [`dgp`] draws zero-skill paths from keyed streams.
//! - [`fields`] scores one cell and reads its configuration back.
//! - [`exploits`] keeps the frozen exploit rows and runs them.
//! - [`controls`] runs the integrity legs.
//! - [`shards`] holds the work plan, resume and the output directory.
//! - [`report`] states the predeclared reading.
//! - [`prevalence`] reads an observed eligible share against the measured
//!   power and false-eligibility rate (Rogan-Gladen), beside the report.
//! - [`gate`] decides whether a run may call itself frozen.
//! - [`power_ladder`] is the honest-track power ladder self-check and its
//!   measured size and power bar.
//!
//! Protocol: `docs/studies/joint-gate/PROTOCOL.md`.

pub mod campaign;
pub mod controls;
pub mod dgp;
pub mod exploits;
pub mod fields;
pub mod gate;
pub mod power_ladder;
pub mod prevalence;
pub mod report;
pub mod shards;
