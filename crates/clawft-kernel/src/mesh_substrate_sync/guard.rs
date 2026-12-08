//! Per-peer limits on the substrate sync topic, checked before any frame
//! is decoded or any signature verified.
//!
//! Every admitted peer gets a [`PeerGuard`]:
//!
//! - `frames`: a fixed-window frame budget. A frame over it is refused
//!   (`rate_limited`) without being decoded.
//! - `refusals`: a fixed-window budget charged with each refused frame.
//!   Once it is used up the peer is cut off: every frame is refused
//!   (`peer_throttled`) until the window ends.
//! - `queue`: the bounded in-flight queue drained in order by one worker
//!   per peer, which runs the ML-DSA-65 verification off the async
//!   runtime. A frame that finds it full is refused (`in_flight_limit`).
//!
//! Guards exist only for connections admission verified as full nodes,
//! so their number is bounded by the node registry.

use std::num::NonZeroUsize;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dashmap::DashMap;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::mpsc::error::TrySendError;

use crate::mesh_delivery::PeerCtx;
use crate::refusal_budget::RefusalBudget;

/// The per-peer limits of a [`SubstrateSync`](super::SubstrateSync).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncLimits {
    /// Frames accepted per `frame_window` from one peer.
    pub frames_per_window: u32,
    /// The frame budget's window.
    pub frame_window: Duration,
    /// Frames queued for verification per peer.
    pub in_flight: NonZeroUsize,
    /// Refused frames per `refusal_window` before the peer is cut off for
    /// the rest of the window.
    pub refusals_per_window: u32,
    /// The refusal budget's window.
    pub refusal_window: Duration,
}

impl Default for SyncLimits {
    /// 64 frames a second, 32 in flight, cut off after 32 refusals in a
    /// minute.
    fn default() -> Self {
        Self {
            frames_per_window: 64,
            frame_window: Duration::from_secs(1),
            in_flight: NonZeroUsize::new(32).expect("32 > 0"),
            refusals_per_window: 32,
            refusal_window: Duration::from_secs(60),
        }
    }
}

/// One frame waiting for verification.
pub(super) struct Job {
    pub(super) ctx: PeerCtx,
    pub(super) payload: Value,
    pub(super) now_ms: u64,
}

/// The in-flight queue is full.
pub(super) struct QueueFull;

/// One admitted peer's budgets and queue.
pub(super) struct PeerGuard {
    pub(super) frames: RefusalBudget,
    pub(super) refusals: RefusalBudget,
    queue: Mutex<Option<mpsc::Sender<Job>>>,
}

impl PeerGuard {
    fn new(limits: &SyncLimits) -> Self {
        Self {
            frames: RefusalBudget::new(limits.frames_per_window, limits.frame_window),
            refusals: RefusalBudget::new(limits.refusals_per_window, limits.refusal_window),
            queue: Mutex::new(None),
        }
    }

    /// Queue `job` for this peer's worker, starting one with `spawn` when
    /// there is none (or it has stopped).
    ///
    /// # Errors
    ///
    /// [`QueueFull`] when `depth` frames are already waiting.
    pub(super) fn enqueue(
        &self,
        job: Job,
        depth: NonZeroUsize,
        spawn: impl FnOnce(mpsc::Receiver<Job>),
    ) -> Result<(), QueueFull> {
        let mut queue = self.queue.lock().expect("sync queue lock poisoned");
        let job = match queue.as_ref() {
            Some(tx) => match tx.try_send(job) {
                Ok(()) => return Ok(()),
                Err(TrySendError::Full(_)) => return Err(QueueFull),
                // The worker stopped: start another below.
                Err(TrySendError::Closed(job)) => job,
            },
            None => job,
        };
        let (tx, rx) = mpsc::channel(depth.get());
        if tx.try_send(job).is_err() {
            return Err(QueueFull);
        }
        *queue = Some(tx);
        spawn(rx);
        Ok(())
    }
}

/// The guards of every admitted peer seen so far.
pub(super) struct Guards {
    pub(super) limits: SyncLimits,
    peers: DashMap<String, Arc<PeerGuard>>,
}

impl Guards {
    pub(super) fn new(limits: SyncLimits) -> Self {
        Self {
            limits,
            peers: DashMap::new(),
        }
    }

    /// The guard of admitted peer `peer`, created on first use.
    pub(super) fn peer(&self, peer: &str) -> Arc<PeerGuard> {
        if let Some(guard) = self.peers.get(peer) {
            return Arc::clone(&guard);
        }
        Arc::clone(
            &self
                .peers
                .entry(peer.to_owned())
                .or_insert_with(|| Arc::new(PeerGuard::new(&self.limits))),
        )
    }
}
