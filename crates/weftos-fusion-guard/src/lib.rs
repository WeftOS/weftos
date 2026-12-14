//! `weftos-fusion-guard`: a cross-source contradiction guard for WeftOS's own
//! derived sensor data.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commits
//! 211b0402, 38044fba, 021202eb, 05021e2f, eb2afdb2; unpushed as of
//! 2026-11-20), the C21 work on RuView ADR-302 Amendment 1. RuView is
//! MIT-licensed (Copyright (c) 2024 rUv) and its crates declare
//! `MIT OR Apache-2.0`, the same terms as WeftOS.
//!
//! - [`leave_one_out_votes`]: for each source, compare it with the
//!   inverse-variance combination of other eligible, mutually agreeing,
//!   independent sources measuring the same thing (reduced chi-square, line
//!   9.0, EMPIRICAL DEFAULT).
//! - [`ContradictionLatch`]: a bounded counter with a time-based persistence
//!   rule (ENTER = 10, CAP = 20, PERSIST = 120 s, MAX_GAP = 30 s, all
//!   EMPIRICAL DEFAULT). It enters only after sustained contradiction and
//!   clears only through supported votes, never on silence.
//! - [`FusionGuard`]: one latch per source; each reading is voted once.
//!
//! **What this is not.** It does not grade evidence, never raises a grade,
//! and has no opinion on RuView's world model. RuView grades and fuses what
//! WeftOS sends it (see `docs/architecture/ruview-gap-closer.md`). This crate
//! only decides which sources WeftOS leaves out of its own aggregates, such
//! as the LeWM sensor pipeline's aggregate step.
//!
//! Pure: no I/O and no wall clock; the crate forbids unsafe_code (see the attribute below).

#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod common_cause;
mod error;
pub mod guard;
pub mod latch;
pub mod vote;

pub use common_cause::{
    CommonCause, CommonCauseError, CommonCauseKind, independent, shares_common_cause,
};
pub use error::{GuardError, Result};
pub use guard::{FusionGuard, GuardReport};
pub use latch::{
    ContradictionLatch, ContradictionVote, DEFAULT_LATCH_CAP, DEFAULT_LATCH_ENTER,
    DEFAULT_LATCH_MAX_GAP_MS, DEFAULT_LATCH_PERSIST_MS, LatchConfig, LatchTransition,
};
pub use vote::{
    DEFAULT_CHI2_THRESHOLD, Estimate, GuardInput, SourceHealth, VoteRecord, chi_pair, combine,
    leave_one_out_votes,
};
