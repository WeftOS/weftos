//! Sensor health from contradiction votes (C5).
//!
//! Producers vote on whether independent rigs support or contradict a sensor. This crate
//! validates those votes (downgrade-only), groups producers and rigs by common cause, applies an
//! M-of-N policy over independent producer groups, and defines the persisted evidence and health
//! record shapes.
//!
//! # Design notes
//!
//! - **Std-only and pure.** No I/O, no async, no threads, safe Rust only. `serde` support is the
//!   additive `serde` feature (on by default).
//! - **No clock.** The crate never reads the wall clock. Time enters only as [`UnixMillis`]
//!   values inside votes and as explicit arguments. Vote time is untrusted: the tracker's own
//!   clock moves only through `advance(now)`, and a vote stamped too far ahead of it is rejected.
//! - **Output records.** Records, transitions and verdicts are `non_exhaustive` with public
//!   fields; downstream reads them, and builds them only through serde or the crate constructors.
//! - **Host durability contract.** The crate returns transitions, effects and records as data.
//!   The host persists them. A transition counts as committed only after the host confirms the
//!   append (ordered, on disk, confirmed by a watermark); the host replays the latest record per
//!   sensor to restore after a restart.
//! - **Fail closed.** Unknown cause or state strings read as degraded, untagged or self-advertised
//!   items share one independence group, and a vote can only be weakened by validation.

#![forbid(unsafe_code)]

#[macro_use]
mod slug;

pub mod cause;
pub mod config;
pub mod correlation;
pub mod error;
pub mod fanout;
pub mod group;
pub mod ids;
mod independence;
pub mod lane;
mod lane_types;
pub mod reading_tag;
pub mod record;
pub mod registry;
pub mod restore;
pub mod tracker;
mod tracker_types;
pub mod vote;
pub mod voting;
mod window;

pub use cause::{CauseSlug, DomainStateKind, HealthCause, PERSISTENT_CONTRADICTION};
pub use config::{TrackerConfig, TrackerConfigBuilder, VotingPolicy, VotingRule};
pub use correlation::{CorrelationEffect, CorrelationMonitor};
pub use error::{ConfigError, GroupError, IdError, RegistryError, VoteError, VotingPolicyError};
pub use fanout::{FanoutEffect, FanoutMonitor, RigScreen, TableFull};
pub use group::{
    CommonCauseGroup, CommonCauseKind, GroupId, GroupLabel, GroupName, IndependenceGroups,
    IndependenceMap, ItemTags, TagTrust,
};
pub use ids::{EvidenceLevel, ProducerId, SensorClass, SensorId, UnixMillis};
pub use lane::LaneState;
pub use lane_types::{
    IngestStatus, LaneAudit, LaneIngest, LaneParams, LaneReason, LaneStorage, LaneTransition,
    RecalibrationOutcome, RescoreOutcome,
};
pub use reading_tag::{READING_TAG_NAMESPACE, ReadingTag};
pub use record::{
    ContradictionHealth, LaneRecord, LaneWarning, MAX_EVIDENCE_PAIRS, MAX_EVIDENCE_RIGS,
    PersistentContradictionEvidence, ProducerShare, RecordFlags, SensorHealthRecord,
    ThresholdsUsed, Trigger,
};
pub use registry::{ProducerSpec, SensorRegistry, SensorSpec};
pub use restore::{RestoreEntry, RestoreKind, RestoreRecord, RestoreReport, restore};
pub use tracker::{ContradictionTracker, MAX_LANES_PER_SENSOR, MAX_SENSORS};
pub use tracker_types::{
    Disposition, Effect, IngestOutcome, LaneSummary, Transition, TransitionLevel, TransitionWhy,
    Update, Urgency, VoteStatus,
};
pub use vote::{
    ContradictionVote, DowngradeReason, IneligibleReason, MAX_RESIDUALS_PER_VOTE,
    MAX_RIGS_PER_VOTE, MAX_TAGS_PER_VOTE, RigRef, RigResidual, RigStatus, ValidVote, Verdict,
    VoteStats,
};
pub use voting::{GroupVote, LaneHealth, SensorVerdict, derive_health};

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<TrackerConfig>();
    assert_send_sync::<SensorRegistry>();
    assert_send_sync::<ContradictionVote>();
    assert_send_sync::<ValidVote>();
    assert_send_sync::<SensorHealthRecord>();
    assert_send_sync::<PersistentContradictionEvidence>();
    assert_send_sync::<IndependenceMap<SensorId>>();
    assert_send_sync::<VoteError>();
    assert_send_sync::<ConfigError>();
    assert_send_sync::<LaneState>();
    assert_send_sync::<ContradictionTracker>();
    assert_send_sync::<RestoreReport>();
    assert_send_sync::<IngestOutcome>();
};
