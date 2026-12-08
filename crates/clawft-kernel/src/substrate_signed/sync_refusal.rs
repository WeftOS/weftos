//! Peer daemon writes refused before the signed-write gate (ADR-063 E5).
//!
//! A frame on the substrate sync topic can be refused before any signature
//! is checked: the connection is not an admitted full node, the frame does
//! not decode, an Ed25519-only envelope was sent directly, the sender is
//! not the author or relay it names, or the sender is over its rate or
//! refusal limit. These are chained as [`WRITE_DENIED_EVENT`] like a gate
//! denial, at most once per (peer, code) per window, so a peer repeating a
//! refusal cannot grow the chain.
//!
//! [`WRITE_DENIED_EVENT`]: clawft_substrate::WRITE_DENIED_EVENT

use clawft_substrate::signed::weftos_substrate_envelope::EnvelopeId;
use tracing::warn;

use super::{ChainDenialSink, log_path};

/// One refusal of a peer daemon's substrate sync frame before the gate.
///
/// Nothing here is proven by a signature: `identity` in the chained
/// payload is always `claimed`. `peer_verified` says whether the sending
/// connection's node id was verified by admission (it is then the dedup
/// key as is); an unverified peer id is only what the connection claimed,
/// and its refusals are chained within the `unproven` budget too.
#[derive(Clone, Copy, Debug)]
pub struct SyncRefused<'a> {
    /// The sending connection's node id.
    pub peer: &'a str,
    /// Whether admission verified `peer`.
    pub peer_verified: bool,
    /// The stable refusal code.
    pub code: &'static str,
    /// The envelope id, claimed author and path, when the frame decoded
    /// that far.
    pub envelope: Option<(EnvelopeId, &'a str, &'a str)>,
}

impl ChainDenialSink<'_> {
    /// Log and chain a refusal before the gate, at most once per
    /// (peer, code) within the dedup window; repeats are only counted and
    /// ride on the next event for the pair (`repeats`). Refusals from an
    /// unverified peer are chained within the `unproven` budget as well
    /// (`suppressed`).
    pub fn sync_refused(&self, refused: &SyncRefused<'_>) {
        let dedup = &self.budgets.sync_repeats;
        // An unverified peer id is whatever the connection claimed: cut it
        // like a path so it bounds the key, the log line and the event.
        let peer = log_path(refused.peer);
        let key = (peer.to_owned(), refused.code);
        if dedup.repeat(&key) {
            return;
        }
        let suppressed = if refused.peer_verified {
            None
        } else {
            match self.budgets.unproven.take() {
                Some(suppressed) => Some(suppressed),
                None => return,
            }
        };
        let repeats = dedup.mark(key);
        let peer_identity = if refused.peer_verified {
            "verified"
        } else {
            "claimed"
        };
        warn!(
            peer = ?peer,
            peer_identity,
            code = refused.code,
            envelope_id = ?refused.envelope.map(|(id, _, _)| id.to_string()),
            suppressed = suppressed.unwrap_or(0),
            repeats,
            "substrate sync frame refused"
        );
        let mut payload = serde_json::json!({
            "code": refused.code,
            "stage": "sync",
            "peer": peer,
            "peer_identity": peer_identity,
            "identity": "claimed",
        });
        if let Some((id, author, path)) = refused.envelope {
            payload["envelope_id"] = id.to_string().into();
            payload["author"] = author.into();
            payload["path"] = path.into();
        }
        if let Some(suppressed) = suppressed {
            payload["suppressed"] = suppressed.into();
        }
        if repeats > 0 {
            payload["repeats"] = repeats.into();
        }
        #[cfg(feature = "exochain")]
        if let Some(chain) = &self.chain {
            chain.append(
                super::WRITE_DENIED_SOURCE,
                clawft_substrate::WRITE_DENIED_EVENT,
                Some(payload),
            );
        }
        #[cfg(not(feature = "exochain"))]
        let _ = payload;
    }
}
