//! Error types. All are `Send + Sync + 'static` and carry the offending values.

use crate::ids::{ProducerId, SensorId};
use crate::vote::Verdict;

/// A string id or evidence level failed validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum IdError {
    /// The id was empty.
    #[error("{what} must not be empty")]
    Empty {
        /// Which kind of id.
        what: &'static str,
    },
    /// The id exceeded the byte limit.
    #[error("{what} is {len} bytes, the limit is {max}")]
    TooLong {
        /// Which kind of id.
        what: &'static str,
        /// Actual length in bytes.
        len: usize,
        /// Allowed length in bytes.
        max: usize,
    },
    /// The id contained a control character.
    #[error("{what} contains a control character")]
    ControlChar {
        /// Which kind of id.
        what: &'static str,
    },
    /// An evidence level outside `0..=3`.
    #[error("evidence level {0} is outside 0..=3")]
    EvidenceLevel(u8),
}

/// A common-cause tag or group name failed to parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GroupError {
    /// The kind segment is not one of the known kinds.
    #[error("unknown common-cause kind {kind:?}")]
    UnknownKind {
        /// The rejected kind text.
        kind: String,
    },
    /// The tag has the `common-cause:` prefix but no group segment.
    #[error("common-cause tag {tag:?} has no group segment")]
    MissingGroup {
        /// The rejected tag.
        tag: String,
    },
    /// The group name is empty, too long, or uses a character outside `[A-Za-z0-9._/@-]`.
    #[error("invalid common-cause group name {name:?}: {reason}")]
    InvalidGroupName {
        /// The rejected name.
        name: String,
        /// Why it was rejected.
        reason: &'static str,
    },
}

/// A [`crate::VotingPolicy`] failed validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum VotingPolicyError {
    /// No rules were given.
    #[error("a voting policy needs at least one rule")]
    Empty,
    /// A rule has `min_groups == 0`.
    #[error("rule min_groups must be at least 1")]
    ZeroMinGroups,
    /// A rule has `required == 0`.
    #[error("rule required must be at least 1 (min_groups {min_groups})")]
    ZeroRequired {
        /// The rule's `min_groups`.
        min_groups: usize,
    },
    /// A rule demands more agreeing groups than it has groups.
    #[error("rule requires {required} groups but only has min_groups {min_groups}")]
    RequiredExceedsMinGroups {
        /// The rule's `min_groups`.
        min_groups: usize,
        /// The rule's `required`.
        required: usize,
    },
    /// Rule `min_groups` values are not strictly increasing.
    #[error("rule min_groups must strictly increase ({previous} then {next})")]
    NotStrictlyIncreasing {
        /// The earlier rule's `min_groups`.
        previous: usize,
        /// The later rule's `min_groups`.
        next: usize,
    },
}

/// A [`crate::TrackerConfig`] failed validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// A float setting is NaN or infinite.
    #[error("{field} must be finite")]
    NonFinite {
        /// Setting name.
        field: &'static str,
    },
    /// A probability setting is outside `[0, 1]`.
    #[error("{field} must be within [0, 1]")]
    ProbabilityOutOfRange {
        /// Setting name.
        field: &'static str,
    },
    /// `p_exit` is not strictly below `p_enter`.
    #[error("p_exit must be below p_enter")]
    ExitNotBelowEnter,
    /// `chi2_gate` is not positive.
    #[error("chi2_gate must be positive")]
    Chi2GateNotPositive,
    /// A count or duration setting is zero.
    #[error("{field} must be at least 1")]
    Zero {
        /// Setting name.
        field: &'static str,
    },
    /// `min_buckets` exceeds `buckets`.
    #[error("min_buckets {min_buckets} exceeds buckets {buckets}")]
    MinBucketsExceedBuckets {
        /// Configured `min_buckets`.
        min_buckets: u32,
        /// Configured `buckets`.
        buckets: u32,
    },
    /// `recover_window` is shorter than twice `enter_window`.
    #[error("recover_window must be at least 2 x enter_window")]
    RecoverWindowTooShort,
    /// `restored_lane_expiry` is shorter than `recover_window`, so expiry could beat earning Clear.
    #[error("restored_lane_expiry must be at least recover_window")]
    RestoredExpiryBeforeRecoverWindow,
    /// The rho settings do not satisfy `0 < rho_release < rho_max <= 1`.
    #[error("rho settings must satisfy 0 < rho_release < rho_max <= 1")]
    RhoOrder,
    /// `rho_min_pairs` exceeds `residual_ring`, so a pair could never gather enough samples.
    #[error("rho_min_pairs {rho_min_pairs} exceeds residual_ring {residual_ring}")]
    RhoMinPairsExceedRing {
        /// Configured `rho_min_pairs`.
        rho_min_pairs: u32,
        /// Configured `residual_ring`.
        residual_ring: u32,
    },
    /// A voting policy is invalid.
    #[error("invalid voting policy: {0}")]
    Policy(#[from] VotingPolicyError),
}

/// Sensor or producer registration failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryError {
    /// The sensor id is already registered.
    #[error("sensor {0} is already registered")]
    DuplicateSensor(SensorId),
    /// The producer id is already registered.
    #[error("producer {0} is already registered")]
    DuplicateProducer(ProducerId),
    /// A declared native period of zero.
    #[error("sensor {0} has a zero native period")]
    ZeroNativePeriod(SensorId),
}

/// A vote was rejected outright (as opposed to downgraded).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum VoteError {
    /// The producer's verdict contradicts its own innovation statistic.
    #[error(
        "producer {producer} sent {verdict:?} for {sensor} with innovation chi2 {innovation_reduced_chi2} against gate {gate}"
    )]
    InconsistentVerdict {
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
        /// The verdict the producer claimed.
        verdict: Verdict,
        /// The producer's own innovation statistic.
        innovation_reduced_chi2: f64,
        /// The gate in force.
        gate: f64,
    },
    /// The vote lists more rigs than [`MAX_RIGS_PER_VOTE`](crate::vote::MAX_RIGS_PER_VOTE).
    #[error("vote for {sensor} from {producer} lists {len} rigs, the limit is {max}")]
    TooManyRigs {
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
        /// Rigs in the vote.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The vote carries more residuals than
    /// [`MAX_RESIDUALS_PER_VOTE`](crate::vote::MAX_RESIDUALS_PER_VOTE).
    #[error("vote for {sensor} from {producer} carries {len} residuals, the limit is {max}")]
    TooManyResiduals {
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
        /// Residuals in the vote.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The vote carries more producer tags than
    /// [`MAX_TAGS_PER_VOTE`](crate::vote::MAX_TAGS_PER_VOTE).
    #[error("vote for {sensor} from {producer} carries {len} producer tags, the limit is {max}")]
    TooManyTags {
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
        /// Tags in the vote.
        len: usize,
        /// The limit.
        max: usize,
    },
    /// The vote is stamped further ahead of the tracker clock than `max_future_skew` allows.
    #[error(
        "vote for {sensor} from {producer} is stamped {at_ms} ms, ahead of the tracker clock {clock_ms} ms by more than {max_skew_ms} ms"
    )]
    FutureTimestamp {
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
        /// The vote's timestamp.
        at_ms: i64,
        /// The tracker clock.
        clock_ms: i64,
        /// The allowed skew.
        max_skew_ms: i64,
    },
    /// The tracker has no clock yet: the host must call `advance(now)` before the first vote.
    #[error("tracker clock not set: call advance(now) before ingesting votes")]
    ClockNotSet,
    /// A tracker capacity limit was reached and the vote was not tracked (fail closed).
    #[error("{what} limit of {max} reached, vote for {sensor} from {producer} not tracked")]
    CapacityExceeded {
        /// What is full (`"lanes per sensor"` or `"sensors"`).
        what: &'static str,
        /// The limit.
        max: usize,
        /// The voted sensor.
        sensor: SensorId,
        /// The sending producer.
        producer: ProducerId,
    },
}
