//! The compensator (cards C3 and C2).
//!
//! - [`model`]: the shared data contract. Sensors, readings with their flags, ticks, hidden truth
//!   and fault labels.
//! - [`fixture`] (C2): seeded fault-injection fixtures, E0 (venq pack) and E0b (beam), with hidden
//!   truth.
//! - [`metrics`] (C2): detection AUC, time to detect, false-flag rate, uncorroborated share,
//!   localisation error and ghost rejection.
//! - [`gate`] (C3): the leave-one-out innovation gate. It turns each tick into one
//!   [`ContradictionVote`](weftos_sensor_health::ContradictionVote) per sensor for the C5 tracker.
//! - [`weights`] (C5): the slow, reversible, audited beam-weight ramp from tracker state to a
//!   fusion weight.
//!
//! Pure and std-only: no I/O, no clock, no threads, safe Rust only. Time enters only as
//! millisecond values inside ticks.

#![forbid(unsafe_code)]

pub mod fixture;
pub mod gate;
pub mod metrics;
pub mod model;
pub mod weights;
