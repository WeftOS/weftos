//! ADR-063 E5: refusals before the gate are chained once per (peer, code),
//! peers are held to frame, in-flight and refusal budgets before any
//! ML-DSA-65 work, and admitted frames still apply in order.

use std::num::NonZeroUsize;
use std::time::Duration;

use clawft_substrate::signed::weftos_substrate_envelope::{
    DeltaRef, EdgeEnvelope, EnvelopeFields, RelayedEnvelope, Stamp,
};

use super::tests::{Rig, env_payload, refusal, relay_payload};
use super::*;
use crate::mesh_runtime::RouteTally;
use crate::node_pq::{MlDsa65SigningKey, unix_now_ms};

const HOUR: Duration = Duration::from_secs(3600);

fn count(rig: &Rig, code: &str) -> usize {
    rig.denial_codes().iter().filter(|(c, _)| c == code).count()
}

/// The chained payload of the only event with `code`.
fn event(rig: &Rig, code: &str) -> Value {
    let mut found = rig
        .chain
        .tail(0)
        .into_iter()
        .filter_map(|e| e.payload)
        .filter(|p| p["code"] == json!(code));
    let payload = found.next().expect("one event");
    assert!(found.next().is_none(), "exactly one {code} event");
    payload
}

/// A dual envelope that claims `author` but is signed with `signer`'s keys.
fn forged(author: &str, seq: u64) -> Value {
    let path = format!("substrate/{author}/ui/x");
    let fields = EnvelopeFields::new(
        author,
        Stamp {
            seq,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let other = MlDsa65SigningKey::from_seed(&[0x66; 32]);
    let ed = ed25519_dalek::SigningKey::from_bytes(&[0x66; 32]);
    env_payload(&DualEnvelope::sign(fields, &ed, &other).expect("signs"))
}

fn limits(f: impl FnOnce(&mut SyncLimits)) -> SyncLimits {
    let mut limits = SyncLimits::default();
    f(&mut limits);
    limits
}

#[test]
fn refusals_before_the_gate_are_chained_once_per_peer_and_code() {
    let rig = Rig::new();
    // pq_required: an Ed25519-only envelope sent directly.
    let path = rig.a.path("ui/x");
    let fields = EnvelopeFields::new(
        rig.a.id(),
        Stamp {
            seq: 1,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let edge = json!({"t": "env", "envelope": EnvelopeWire::from_edge(&EdgeEnvelope::sign(
        fields,
        &ed25519_dalek::SigningKey::from_bytes(&[0xa1; 32]),
    ))});
    // author_not_peer: c's envelope sent by a.
    let c_path = rig.c.path("ui/x");
    let cs = rig
        .c
        .signer
        .seal_replace(&c_path, b"1", unix_now_ms())
        .expect("seal");
    // relay_not_peer: c's relay seal sent by a.
    let leaf_path = format!("substrate/{}/ui/x", rig.c.id());
    let seal = rig
        .c
        .signer
        .seal_relay(
            RelayedEnvelope::Dual(
                rig.a
                    .signer
                    .seal_replace(&leaf_path, b"1", unix_now_ms())
                    .expect("seal"),
            ),
            unix_now_ms(),
        )
        .expect("relay seal");
    let unadmitted = PeerCtx::unauthenticated(rig.a.id());
    for _ in 0..3 {
        assert_eq!(refusal(rig.receive(&rig.a, &edge)), SyncRefusal::PqRequired);
        assert_eq!(
            refusal(rig.receive(&rig.a, &env_payload(&cs))),
            SyncRefusal::AuthorNotPeer
        );
        assert_eq!(
            refusal(rig.receive(&rig.a, &relay_payload(&seal))),
            SyncRefusal::RelayNotPeer
        );
        assert_eq!(
            rig.sync
                .receive(&unadmitted, &env_payload(&cs), unix_now_ms()),
            Some(SyncOutcome::Refused(None, SyncRefusal::PeerNotAdmitted))
        );
    }
    for code in [
        "pq_required",
        "author_not_peer",
        "relay_not_peer",
        "peer_not_admitted",
    ] {
        assert_eq!(count(&rig, code), 1, "{code} chained once");
    }
    let event = event(&rig, "author_not_peer");
    assert_eq!(event["stage"], json!("sync"));
    assert_eq!(event["peer"], json!(rig.a.id()));
    assert_eq!(event["peer_identity"], json!("verified"));
    assert_eq!(event["identity"], json!("claimed"));
    assert_eq!(event["author"], json!(rig.c.id()));
    assert_eq!(event["envelope_id"], json!(cs.id().to_string()));
    assert_eq!(
        self::event(&rig, "peer_not_admitted")["peer_identity"],
        json!("claimed")
    );
    // Nothing was written.
    assert_eq!(rig.read(rig.c.id(), &rig.c.path("ui/x")), None);
}

#[test]
fn a_peer_over_its_refusal_budget_is_cut_off() {
    let rig = Rig::new();
    let sync = SubstrateSync::with_limits(
        &rig.rt,
        limits(|l| {
            l.refusals_per_window = 2;
            l.refusal_window = HOUR;
        }),
    );
    let receive = |from: &super::tests::Daemon, payload: &Value| {
        sync.receive(&from.ctx(), payload, unix_now_ms())
            .expect("a write frame")
    };
    let stolen = forged(rig.c.id(), 1);
    for _ in 0..2 {
        assert_eq!(
            refusal(receive(&rig.a, &stolen)),
            SyncRefusal::AuthorNotPeer
        );
    }
    // Cut off: even a valid envelope is refused, without being decoded.
    let path = rig.a.path("ui/x");
    let own = rig
        .a
        .signer
        .seal_replace(&path, b"7", unix_now_ms())
        .expect("seal");
    for _ in 0..3 {
        assert_eq!(
            receive(&rig.a, &env_payload(&own)),
            SyncOutcome::Refused(None, SyncRefusal::PeerThrottled)
        );
    }
    assert_eq!(rig.read(rig.a.id(), &path), None);
    assert_eq!(count(&rig, "author_not_peer"), 1);
    assert_eq!(count(&rig, "peer_throttled"), 1);
    // Another peer is not affected.
    let c_path = rig.c.path("ui/x");
    let theirs = rig
        .c
        .signer
        .seal_replace(&c_path, b"8", unix_now_ms())
        .expect("seal");
    assert_eq!(
        receive(&rig.c, &env_payload(&theirs)),
        SyncOutcome::Applied(theirs.id())
    );
}

#[test]
fn frames_over_the_rate_limit_are_refused_without_verifying() {
    let rig = Rig::new();
    let sync = SubstrateSync::with_limits(
        &rig.rt,
        limits(|l| {
            l.frames_per_window = 2;
            l.frame_window = HOUR;
        }),
    );
    let receive = |payload: &Value| {
        sync.receive(&rig.a.ctx(), payload, unix_now_ms())
            .expect("a write frame")
    };
    let path = rig.a.path("ui/x");
    for value in [b"1", b"2"] {
        let env = rig
            .a
            .signer
            .seal_replace(&path, value, unix_now_ms())
            .expect("seal");
        assert_eq!(receive(&env_payload(&env)), SyncOutcome::Applied(env.id()));
    }
    // A bad signature over the limit: refused for the limit, never verified.
    assert_eq!(
        receive(&forged(rig.a.id(), u64::MAX)),
        SyncOutcome::Refused(None, SyncRefusal::RateLimited)
    );
    assert_eq!(rig.denial_codes(), vec![("rate_limited".into(), None)]);
    assert_eq!(rig.read(rig.a.id(), &path), Some(json!(2)));
}

/// Route `rig.a` on `rig.rt` so the sink's answers reach the test.
fn route_a(rig: &Rig) -> tokio::sync::mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    assert!(rig.rt.register_authenticated_as(
        rig.a.id().to_owned(),
        tx,
        true,
        PeerClass::Node,
        &RouteTally::default()
    ));
    rx
}

async fn answer(rx: &mut tokio::sync::mpsc::Receiver<Vec<u8>>) -> Value {
    let bytes = tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await
        .expect("answered in time")
        .expect("answer");
    let frame: Value = serde_json::from_slice(&bytes).expect("json");
    frame["message"]["payload"]["Json"].clone()
}

#[tokio::test]
async fn frames_over_the_in_flight_limit_are_refused_without_verifying() {
    let rig = Rig::new();
    let mut rx = route_a(&rig);
    let sync = SubstrateSync::with_limits(
        &rig.rt,
        limits(|l| l.in_flight = NonZeroUsize::new(1).expect("1 > 0")),
    );
    let path = rig.a.path("ui/x");
    let first = rig
        .a
        .signer
        .seal_replace(&path, b"1", unix_now_ms())
        .expect("seal");
    // Queued: the worker has not run yet on this single-threaded runtime.
    assert!(
        sync.on_peer_control(&rig.a.ctx(), 0, &env_payload(&first))
            .is_empty()
    );
    // The queue is full: refused at once, with no id (never decoded).
    let refused = sync.on_peer_control(&rig.a.ctx(), 0, &forged(rig.a.id(), u64::MAX));
    assert_eq!(
        refused,
        vec![json!({"t": "refused", "code": "in_flight_limit"})]
    );
    assert_eq!(answer(&mut rx).await["outcome"], json!("applied"));
    assert_eq!(rig.read(rig.a.id(), &path), Some(json!(1)));
    assert_eq!(rig.denial_codes(), vec![("in_flight_limit".into(), None)]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn frames_from_one_peer_apply_in_order_off_the_runtime() {
    let rig = Rig::new();
    let mut rx = route_a(&rig);
    let path = rig.a.path("ui/x");
    let values: Vec<Vec<u8>> = (1..=6).map(|n: u32| n.to_string().into_bytes()).collect();
    let envs: Vec<_> = values
        .iter()
        .map(|v| {
            rig.a
                .signer
                .seal_replace(&path, v, unix_now_ms())
                .expect("seal")
        })
        .collect();
    for env in &envs {
        assert!(
            rig.sync
                .on_peer_control(&rig.a.ctx(), 0, &env_payload(env))
                .is_empty(),
            "queued"
        );
    }
    for env in &envs {
        let reply = answer(&mut rx).await;
        assert_eq!(reply["outcome"], json!("applied"), "{reply}");
        assert_eq!(reply["id"], json!(env.id().to_string()), "in send order");
    }
    assert_eq!(rig.read(rig.a.id(), &path), Some(json!(6)));
    assert!(rig.denial_codes().is_empty(), "no stale_seq: order kept");
}
