//! What one substrate sync frame did, and why it wrote nothing.

use clawft_substrate::DenialReason;
use clawft_substrate::signed::weftos_substrate_envelope::EnvelopeId;
use serde_json::{Value, json};

/// Why an inbound substrate sync frame wrote nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncRefusal {
    /// The connection is not an admitted full node (unverified, or a leaf).
    PeerNotAdmitted,
    /// The peer is over its frame budget; the frame was not decoded.
    RateLimited,
    /// The peer already has its limit of frames waiting for verification.
    InFlightLimit,
    /// The peer used up its refusal budget and is cut off until the
    /// window ends; the frame was not decoded.
    PeerThrottled,
    /// The frame does not decode.
    Malformed,
    /// An Ed25519-only (classical) envelope was sent directly across a node
    /// boundary.
    PqRequired,
    /// A direct envelope's author is not the sending node.
    AuthorNotPeer,
    /// A relay seal's relay is not the sending node.
    RelayNotPeer,
    /// This node has no substrate store installed.
    NoStore,
    /// This node has no node registry installed.
    NoRegistry,
    /// This node's write policy (mesh id or bootstrap) is not set.
    NoWritePolicy,
    /// The store takes `replace` deltas only.
    UnsupportedOp,
    /// The signed-write gate refused it (and chained the denial).
    Denied(DenialReason),
}

impl SyncRefusal {
    /// A stable, machine-readable name for the refusal. A gate denial uses
    /// its [`DenialReason::code`].
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::PeerNotAdmitted => "peer_not_admitted",
            Self::RateLimited => "rate_limited",
            Self::InFlightLimit => "in_flight_limit",
            Self::PeerThrottled => "peer_throttled",
            Self::Malformed => "malformed",
            Self::PqRequired => "pq_required",
            Self::AuthorNotPeer => "author_not_peer",
            Self::RelayNotPeer => "relay_not_peer",
            Self::NoStore => "no_store",
            Self::NoRegistry => "no_registry",
            Self::NoWritePolicy => "no_write_policy",
            Self::UnsupportedOp => "unsupported_op",
            Self::Denied(reason) => reason.code(),
        }
    }

    /// The stable code of the underlying verification error, if any.
    #[must_use]
    pub fn verify_code(self) -> Option<&'static str> {
        match self {
            Self::Denied(reason) => reason.verify_code(),
            _ => None,
        }
    }

    /// Refused before the signed-write gate, so chained here (a gate
    /// denial is chained by the gate's denial sink).
    pub(super) fn before_gate(self) -> bool {
        matches!(
            self,
            Self::PeerNotAdmitted
                | Self::RateLimited
                | Self::InFlightLimit
                | Self::PeerThrottled
                | Self::Malformed
                | Self::PqRequired
                | Self::AuthorNotPeer
                | Self::RelayNotPeer
        )
    }

    /// Charged to the sending peer's refusal budget: everything the peer
    /// caused. Not this node's own missing setup, and not a frame already
    /// refused for the cut-off itself.
    pub(super) fn charged(self) -> bool {
        !matches!(
            self,
            Self::NoStore | Self::NoRegistry | Self::NoWritePolicy | Self::PeerThrottled
        )
    }
}

/// What one inbound `env` or `relay` frame did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    /// The write landed. Carries the written envelope's id (the inner one
    /// for a relay).
    Applied(EnvelopeId),
    /// An envelope with this id was already applied; nothing was written.
    AlreadyApplied(EnvelopeId),
    /// Nothing was written. The id is the written envelope's, when the
    /// frame decoded far enough to name one.
    Refused(Option<EnvelopeId>, SyncRefusal),
}

impl SyncOutcome {
    /// The answer sent back to the peer.
    #[must_use]
    pub fn reply(&self) -> Value {
        match self {
            Self::Applied(id) => json!({"t": "result", "id": id.to_string(), "outcome": "applied"}),
            Self::AlreadyApplied(id) => {
                json!({"t": "result", "id": id.to_string(), "outcome": "already_applied"})
            }
            Self::Refused(id, refusal) => {
                let mut reply = json!({"t": "refused", "code": refusal.code()});
                if let Some(id) = id {
                    reply["id"] = id.to_string().into();
                }
                if let Some(code) = refusal.verify_code() {
                    reply["verify_code"] = code.into();
                }
                reply
            }
        }
    }
}
