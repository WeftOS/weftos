//! Mesh liveness and round-trip time: a ping/pong between connected peers.
//!
//! Each node pings every connected peer on the [`PING_TOPIC`] control topic
//! every [`LivenessConfig::interval`]. A pong only counts when it echoes a
//! nonce this node actually sent to that peer and has not yet seen answered.
//!
//! **Verified peers.** The pong must arrive on the peer's verified
//! connection. A counted pong feeds the heartbeat tracker
//! ([`MeshRuntime::record_heartbeat`], which drives `Alive`/`Recovered` and
//! cluster `last_heartbeat`) and a smoothed RTT. A pong may carry the
//! responder's [`LoadSample`] (fleet P3); old peers send none.
//!
//! **Unverified peers** (every peer under `admission = observe`, the
//! default). A counted pong feeds the heartbeat tracker and nothing else: no
//! [`PeerLiveness`] entry, no RTT, no load. This keeps a connected peer from
//! being shown as unreachable; it is not evidence of who the peer is. An
//! unverified id is a claim: another unverified connection that claims the
//! same id takes the id's route under `observe` (ADR-103), so it receives
//! that id's pings, sees the nonce, and can keep the heartbeat alive. The
//! heartbeat tracker entry such a pong creates is dropped on the first round
//! after the id is no longer connected, so claimed ids cannot grow the
//! tracker without bound. A ping from an
//! unverified peer is answered without this node's load. A pong never counts
//! across the line: an unverified connection cannot answer a ping that was
//! sent to a verified peer, and the cluster gives an `Unverified` entry no
//! liveness credit under `enforce`. Builds before this change neither ping
//! unverified peers nor answer them, so this only helps between two nodes
//! that both have it.
//!
//! Everything here is in memory; nothing is persisted.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::ipc::{KernelMessage, MessagePayload, MessageTarget};
use crate::mesh_delivery::PeerCtx;
use crate::mesh_load::LoadSample;
use crate::mesh_runtime::{MeshRuntime, PING_TOPIC, PeerControlSink};

/// Tunables.
#[derive(Debug, Clone, Copy)]
pub struct LivenessConfig {
    /// Time between ping rounds.
    pub interval: Duration,
    /// An unanswered ping older than this is forgotten (and counted as a miss).
    pub timeout: Duration,
}

impl Default for LivenessConfig {
    fn default() -> Self {
        Self { interval: Duration::from_secs(10), timeout: Duration::from_secs(30) }
    }
}

/// What this node knows about one peer's liveness.
#[derive(Debug, Clone, PartialEq)]
pub struct PeerLiveness {
    /// Wall-clock time of the last counted pong.
    pub last_seen: SystemTime,
    /// Smoothed round-trip time (EWMA, alpha 0.2), milliseconds.
    pub rtt_ms: f64,
    /// Pings sent that timed out since the last counted pong.
    pub missed: u32,
    /// The load the peer attached to its last counted pong (it says so;
    /// not signed). `None` from a peer that sends none.
    pub load: Option<LoadSample>,
}

/// At most this many pings in flight per peer; a slow peer cannot grow the table.
const MAX_OUTSTANDING_PER_PEER: usize = 4;

#[derive(Default)]
struct State {
    seq: u64,
    /// (peer, nonce) -> when the ping was sent, and whether the peer was
    /// verified then (the pong must come from a connection of the same kind).
    outstanding: HashMap<(String, u64), (Instant, bool)>,
    peers: HashMap<String, PeerLiveness>,
    /// Unverified ids whose pong fed the heartbeat tracker. An id leaves the
    /// set, and the tracker, on the first round after it is no longer
    /// connected, so claimed ids cannot grow the tracker without bound.
    fed_unverified: HashSet<String>,
}

/// The liveness service for one [`MeshRuntime`].
pub struct Liveness {
    rt: Weak<MeshRuntime>,
    cfg: LivenessConfig,
    state: Mutex<State>,
}

impl Liveness {
    /// Build without starting the ping loop (tests drive [`Liveness::tick`]).
    pub fn new(rt: &Arc<MeshRuntime>, cfg: LivenessConfig) -> Arc<Self> {
        Arc::new(Self { rt: Arc::downgrade(rt), cfg, state: Mutex::new(State::default()) })
    }

    /// Install as the [`PING_TOPIC`] sink and spawn the ping loop. Call once.
    pub fn start(self: &Arc<Self>) {
        let Some(rt) = self.rt.upgrade() else { return };
        rt.set_control_sink(PING_TOPIC, self.clone());
        let me = Arc::downgrade(self);
        let interval = self.cfg.interval;
        tokio::spawn(async move {
            let mut t = tokio::time::interval(interval);
            t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                t.tick().await;
                let Some(me) = me.upgrade() else { break };
                me.tick().await;
            }
        });
    }

    /// One round: expire stale pings, then ping every connected peer.
    pub async fn tick(&self) {
        let Some(rt) = self.rt.upgrade() else { return };
        let targets: Vec<(String, bool)> =
            rt.peer_details().into_iter().map(|p| (p.node_id, p.verified)).collect();
        let (pings, gone): (Vec<(String, u64)>, Vec<String>) = {
            let mut st = self.state.lock().unwrap();
            let timeout = self.cfg.timeout;
            let expired: Vec<(String, u64)> =
                st.outstanding.iter().filter(|(_, (at, _))| at.elapsed() > timeout).map(|(k, _)| k.clone()).collect();
            for k in expired {
                // Only a ping sent to a verified peer counts as that peer's miss.
                let sent_verified = st.outstanding.remove(&k).is_some_and(|(_, v)| v);
                if sent_verified && let Some(p) = st.peers.get_mut(&k.0) {
                    p.missed = p.missed.saturating_add(1);
                }
            }
            // Forget peers that are no longer connected.
            st.peers.retain(|id, _| targets.iter().any(|(t, verified)| t == id && *verified));
            // Unverified ids this service fed a heartbeat for: stop tracking
            // one that is verified now, and forget one that is gone.
            let mut gone = Vec::new();
            st.fed_unverified.retain(|id| match targets.iter().find(|(t, _)| t == id) {
                Some((_, verified)) => !*verified,
                None => {
                    gone.push(id.clone());
                    false
                }
            });
            let mut out = Vec::new();
            for (peer, verified) in &targets {
                let inflight = st.outstanding.keys().filter(|(p, _)| p == peer).count();
                if inflight >= MAX_OUTSTANDING_PER_PEER {
                    continue;
                }
                st.seq += 1;
                let n = st.seq;
                st.outstanding.insert((peer.clone(), n), (Instant::now(), *verified));
                out.push((peer.clone(), n));
            }
            (out, gone)
        };
        for id in &gone {
            rt.forget_heartbeat(id);
        }
        for (peer, n) in pings {
            let _ = rt.route_to_remote(&peer, control(json!({"t": "ping", "n": n}))).await;
        }
    }

    /// The liveness view of `peer`, if a pong from it has been counted on a
    /// verified connection. Unverified peers never have one.
    pub fn peer(&self, peer: &str) -> Option<PeerLiveness> {
        self.state.lock().unwrap().peers.get(peer).cloned()
    }

    /// Count a pong from `peer` for nonce `n`, arriving on a connection that
    /// is `verified` or not. Returns true when it counted. It counts only for
    /// a ping this node sent to `peer` while `peer` was of that same kind; a
    /// pong of the other kind leaves the ping outstanding. An unverified pong
    /// feeds the heartbeat and nothing else.
    fn on_pong(&self, peer: &str, n: u64, verified: bool, load: Option<LoadSample>) -> bool {
        let rtt_ms = {
            let mut st = self.state.lock().unwrap();
            let key = (peer.to_string(), n);
            match st.outstanding.get(&key) {
                Some((_, sent_verified)) if *sent_verified == verified => {}
                _ => return false,
            }
            let Some((sent, _)) = st.outstanding.remove(&key) else { return false };
            if !verified {
                st.fed_unverified.insert(peer.to_string());
                drop(st);
                if let Some(rt) = self.rt.upgrade() {
                    rt.record_heartbeat(peer);
                }
                tracing::trace!(peer, "mesh pong (unverified peer: heartbeat only)");
                return true;
            }
            let sample = sent.elapsed().as_secs_f64() * 1000.0;
            let e = st.peers.entry(peer.to_string()).or_insert(PeerLiveness {
                last_seen: SystemTime::now(),
                rtt_ms: sample,
                missed: 0,
                load: None,
            });
            e.rtt_ms = e.rtt_ms * 0.8 + sample * 0.2;
            e.last_seen = SystemTime::now();
            e.missed = 0;
            e.load = load;
            e.rtt_ms
        };
        if let Some(rt) = self.rt.upgrade() {
            rt.record_heartbeat(peer);
        }
        tracing::trace!(peer, rtt_ms, "mesh pong");
        true
    }
}

impl PeerControlSink for Liveness {
    fn on_peer_control(&self, ctx: &PeerCtx, _conn: u64, payload: &Value) -> Vec<Value> {
        // An unverified id is a claim: such a peer gets a bare pong (not this
        // node's load), and its own pong feeds the heartbeat only.
        let verified = ctx.node_verified;
        let Some(n) = payload.get("n").and_then(Value::as_u64) else { return Vec::new() };
        match payload.get("t").and_then(Value::as_str) {
            Some("ping") => {
                let mut pong = json!({"t": "pong", "n": n});
                if verified && let Some(l) = LoadSample::local() {
                    pong["load"] = l.to_json();
                }
                vec![pong]
            }
            Some("pong") => {
                let load =
                    if verified { payload.get("load").and_then(LoadSample::from_json) } else { None };
                self.on_pong(&ctx.peer_id, n, verified, load);
                Vec::new()
            }
            _ => Vec::new(),
        }
    }
}

fn control(value: Value) -> KernelMessage {
    KernelMessage::new(0, MessageTarget::Topic(PING_TOPIC.to_string()), MessagePayload::Json(value))
}

#[cfg(test)]
#[path = "mesh_liveness_tests.rs"]
mod tests;
