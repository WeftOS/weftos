//! Phase A exit test, part 3: an unsigned or mis-signed "approved" is refused
//! (MB-13, MB-34, MB-39), and a refused approval leaves the waiter pending.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use clawft_core::agent::defer::{DeferInteractor, DeferOutcome, DeferRequest};
use clawft_types::agent_chat::{DeferPromptEvent, DeferUserDecision};
use clawft_types::mesh_bot::{ApprovalDecision, ApproverSet, SignedApproval};
use ed25519_dalek::SigningKey;
use tokio_util::sync::CancellationToken;

use super::*;

const N1: &str = "00000000000000000000000000000001";
const N2: &str = "00000000000000000000000000000002";

#[derive(Default)]
struct Rec(Mutex<Vec<DeferPromptEvent>>);

#[async_trait]
impl DeferPromptPublisher for Rec {
    async fn publish_prompt(&self, p: &DeferPromptEvent) {
        self.0.lock().unwrap().push(p.clone());
    }
    async fn clear_prompt(&self, _c: &str, _d: &str) {}
}

fn owner() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn sign(k: &SigningKey, defer_id: &str, object: &str, nonce: &str) -> SignedApproval {
    SignedApproval::sign(
        k,
        &defer_subject(defer_id),
        object,
        ApprovalDecision::Allow,
        Utc::now(),
        chrono::Duration::minutes(5),
        nonce,
    )
}

/// A broker that requires owner signatures and has a chain record wired, as a
/// daemon with a chain does.
fn broker() -> (Arc<InteractiveDeferBroker>, Arc<Rec>) {
    let (broker, rec) = broker_without_chain();
    broker.set_approval_recorder(Arc::new(|_| {}));
    (broker, rec)
}

/// A broker that requires owner signatures but has nowhere to record them
/// (a daemon whose chain is off).
fn broker_without_chain() -> (Arc<InteractiveDeferBroker>, Arc<Rec>) {
    let rec = Arc::new(Rec::default());
    let broker = Arc::new(InteractiveDeferBroker::new(
        rec.clone(),
        Duration::from_secs(30),
    ));
    let set = ApproverSet::from_keys(&[(owner().verifying_key().to_bytes(), "owner")]);
    broker.set_approver_policy(ApproverPolicy::RequireSigned(Arc::new(set)));
    (broker, rec)
}

/// Open a defer for `write_file {"path":"a"}` in `conv` and return its waiter and id.
async fn wait_on(
    broker: &Arc<InteractiveDeferBroker>,
    rec: &Arc<Rec>,
    conv: &str,
) -> (tokio::task::JoinHandle<DeferOutcome>, String) {
    let before = rec.0.lock().unwrap().len();
    let b2 = broker.clone();
    let conv2 = conv.to_string();
    let h = tokio::spawn(async move {
        b2.await_decision(
            DeferRequest {
                conv_id: conv2,
                tool: "write_file".into(),
                reason: "risk".into(),
                arguments_preview: r#"{"path":"a"}"#.into(),
                timeout_ms: 30_000,
            },
            &CancellationToken::new(),
        )
        .await
    });
    let id = loop {
        if let Some(p) = rec.0.lock().unwrap().get(before) {
            break p.defer_id.clone();
        }
        tokio::task::yield_now().await;
    };
    (h, id)
}

/// One pending defer in conv `c1`.
async fn pending() -> (
    Arc<InteractiveDeferBroker>,
    tokio::task::JoinHandle<DeferOutcome>,
    String,
) {
    let (b, rec) = broker();
    let (h, id) = wait_on(&b, &rec, "c1").await;
    (b, h, id)
}

fn object() -> String {
    defer_object("c1", "write_file", r#"{"path":"a"}"#)
}

#[tokio::test]
async fn unsigned_allow_is_refused_and_the_waiter_stays_pending() {
    let (broker, h, id) = pending().await;
    let r = broker.decide("c1", &id, DeferUserDecision::Allow);
    assert!(!r.accepted, "{r:?}");
    assert!(
        r.error
            .as_deref()
            .unwrap()
            .contains("unsigned approval is refused"),
        "{r:?}"
    );
    assert_eq!(broker.pending_defer_id("c1").as_deref(), Some(id.as_str()));
    assert!(!h.is_finished());
    // A signed allow still resolves it afterwards.
    let ok = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N1)),
    );
    assert!(ok.accepted, "{ok:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
}

#[tokio::test]
async fn allow_signed_by_a_non_owner_key_is_refused() {
    let (broker, h, id) = pending().await;
    let stranger = SigningKey::from_bytes(&[9; 32]);
    let r = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&stranger, &id, &object(), N1)),
    );
    assert!(!r.accepted);
    assert!(r.error.unwrap().contains("not an owner key"));
    assert!(!h.is_finished());
    h.abort();
}

#[tokio::test]
async fn tampered_signature_is_refused() {
    let (broker, h, id) = pending().await;
    let mut a = sign(&owner(), &id, &object(), N1);
    // Flip one signature nibble.
    let last = a.sig.pop().unwrap();
    a.sig.push(if last == '0' { '1' } else { '0' });
    let r = broker.decide_signed("c1", &id, DeferUserDecision::Allow, Some(&a));
    assert!(!r.accepted);
    assert!(r.error.unwrap().contains("does not verify"));
    h.abort();
}

#[tokio::test]
async fn approval_for_another_object_or_defer_is_void() {
    let (broker, h, id) = pending().await;
    let other_obj = defer_object("c1", "write_file", r#"{"path":"b"}"#);
    let r = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &other_obj, N1)),
    );
    assert!(r.error.unwrap().contains("another object"));
    let r = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), "defer-other", &object(), N2)),
    );
    assert!(r.error.unwrap().contains("another subject"));
    assert!(!h.is_finished());
    h.abort();
}

#[tokio::test]
async fn a_used_approval_nonce_cannot_be_replayed() {
    let (b, rec) = broker();
    let (h1, id1) = wait_on(&b, &rec, "c1").await;
    assert!(
        b.decide_signed(
            "c1",
            &id1,
            DeferUserDecision::Allow,
            Some(&sign(&owner(), &id1, &object(), N1))
        )
        .accepted
    );
    assert_eq!(h1.await.unwrap(), DeferOutcome::Allow);
    // A second defer, approved with a statement reusing the first nonce.
    let (h2, id2) = wait_on(&b, &rec, "c2").await;
    let obj2 = defer_object("c2", "write_file", r#"{"path":"a"}"#);
    let r = b.decide_signed(
        "c2",
        &id2,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id2, &obj2, N1)),
    );
    assert!(!r.accepted);
    assert!(r.error.unwrap().contains("already used"));
    assert!(!h2.is_finished());
    h2.abort();
}

#[tokio::test]
async fn deny_needs_no_signature() {
    let (broker, h, id) = pending().await;
    let r = broker.decide("c1", &id, DeferUserDecision::Deny);
    assert!(r.accepted, "{r:?}");
    assert!(matches!(h.await.unwrap(), DeferOutcome::Deny { .. }));
}

#[tokio::test]
async fn open_policy_keeps_the_old_behaviour() {
    let b = InteractiveDeferBroker::with_noop_publisher();
    assert!(!b.requires_signed_approval());
    let r = b.decide("c", "missing", DeferUserDecision::Allow);
    assert_eq!(r.error.as_deref(), Some("no pending defer with that id"));
}

#[tokio::test]
async fn expired_approval_is_refused_and_the_waiter_stays_pending() {
    let (broker, h, id) = pending().await;
    let stale = SignedApproval::sign(
        &owner(),
        &defer_subject(&id),
        &object(),
        ApprovalDecision::Allow,
        Utc::now() - chrono::Duration::hours(2),
        chrono::Duration::hours(1),
        N1,
    );
    let r = broker.decide_signed("c1", &id, DeferUserDecision::Allow, Some(&stale));
    assert!(!r.accepted, "{r:?}");
    assert!(r.error.unwrap().contains("validity window"));
    assert!(!h.is_finished());
    // The refused (expired) approval did not burn its nonce for a fresh one.
    let ok = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N1)),
    );
    assert!(ok.accepted, "{ok:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
}

#[tokio::test]
async fn a_signed_deny_cannot_be_presented_as_an_allow() {
    let (broker, h, id) = pending().await;
    let deny = SignedApproval::sign(
        &owner(),
        &defer_subject(&id),
        &object(),
        ApprovalDecision::Deny,
        Utc::now(),
        chrono::Duration::minutes(5),
        N1,
    );
    let r = broker.decide_signed("c1", &id, DeferUserDecision::Allow, Some(&deny));
    assert!(!r.accepted);
    assert!(r.error.unwrap().contains("carries decision deny"));
    assert!(!h.is_finished());
    h.abort();
}

#[tokio::test]
async fn approval_presented_on_another_conversation_is_refused() {
    let (broker, h, id) = pending().await;
    let r = broker.decide_signed(
        "c-other",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N1)),
    );
    assert!(!r.accepted);
    assert!(r.error.unwrap().contains("conv_id mismatch"));
    assert!(!h.is_finished());
    h.abort();
}

/// Replay across a restart: the nonce store is in memory, so a new broker
/// must not mint the defer id an old approval named.
#[tokio::test]
async fn a_restarted_broker_mints_a_fresh_defer_id_space() {
    let (b1, rec1) = broker();
    let (h1, id1) = wait_on(&b1, &rec1, "c1").await;
    let captured = sign(&owner(), &id1, &object(), N1);
    assert!(
        b1.decide_signed("c1", &id1, DeferUserDecision::Allow, Some(&captured))
            .accepted
    );
    assert_eq!(h1.await.unwrap(), DeferOutcome::Allow);

    // "Restart": a new broker, same owner, same conversation and object.
    let (b2, rec2) = broker();
    let (h2, id2) = wait_on(&b2, &rec2, "c1").await;
    assert_ne!(id1, id2, "a restarted broker reused defer id {id1}");
    let r = b2.decide_signed("c1", &id2, DeferUserDecision::Allow, Some(&captured));
    assert!(!r.accepted, "{r:?}");
    assert!(r.error.unwrap().contains("another subject"));
    assert!(!h2.is_finished());
    h2.abort();
}

/// Missing chain record: every signed `allow`, accepted or refused, reaches
/// the recorder the daemon wires to the chain.
#[tokio::test]
async fn every_signed_allow_outcome_is_recorded() {
    let (broker, h, id) = pending().await;
    let seen: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
    let sink = seen.clone();
    broker.set_approval_recorder(Arc::new(move |v| sink.lock().unwrap().push(v)));
    assert!(!broker.decide("c1", &id, DeferUserDecision::Allow).accepted);
    let ok = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N1)),
    );
    assert!(ok.accepted, "{ok:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert_eq!(seen[0]["accepted"], false);
    assert!(seen[0]["nonce"].is_null());
    assert_eq!(seen[1]["accepted"], true);
    assert_eq!(seen[1]["nonce"], N1);
    assert_eq!(seen[1]["defer_id"], id.as_str());
}

/// The nonce store is bounded: when it is full of live nonces a new signed
/// allow is refused (fail closed); nonces of expired approvals are pruned to
/// make room.
#[tokio::test]
async fn a_full_nonce_store_refuses_and_expired_nonces_are_pruned() {
    let (broker, h, id) = pending().await;
    let live = Utc::now() + chrono::Duration::minutes(10);
    for i in 0..MAX_USED_NONCES {
        broker.used_nonces.insert(format!("live-{i}"), live);
    }
    let r = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N1)),
    );
    assert!(!r.accepted, "{r:?}");
    assert!(r.error.unwrap().contains("fail closed"));
    assert!(!h.is_finished());

    let stale = Utc::now() - chrono::Duration::minutes(1);
    broker.used_nonces.clear();
    for i in 0..MAX_USED_NONCES {
        broker.used_nonces.insert(format!("stale-{i}"), stale);
    }
    let r = broker.decide_signed(
        "c1",
        &id,
        DeferUserDecision::Allow,
        Some(&sign(&owner(), &id, &object(), N2)),
    );
    assert!(r.accepted, "{r:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
    assert_eq!(broker.used_nonces.len(), 1);
}

/// Approvers set but the chain off: a signed `allow` is refused with a clear
/// error, the waiter stays pending and the approval's nonce is not burned, so
/// the same approval works once a record sink is wired.
#[tokio::test]
async fn a_signed_allow_is_refused_when_there_is_no_chain_to_record_it() {
    let (broker, rec) = broker_without_chain();
    let (h, id) = wait_on(&broker, &rec, "c1").await;
    let approval = sign(&owner(), &id, &object(), N1);
    let r = broker.decide_signed("c1", &id, DeferUserDecision::Allow, Some(&approval));
    assert!(!r.accepted, "{r:?}");
    let err = r.error.as_deref().unwrap();
    assert!(err.contains("chain") && err.contains("refus"), "{err}");
    assert!(!h.is_finished());
    assert_eq!(broker.pending_defer_id("c1").as_deref(), Some(id.as_str()));
    assert!(broker.used_nonces.is_empty(), "a refused allow must not burn the nonce");

    broker.set_approval_recorder(Arc::new(|_| {}));
    let ok = broker.decide_signed("c1", &id, DeferUserDecision::Allow, Some(&approval));
    assert!(ok.accepted, "{ok:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
}

/// Refusing is always safe: deny and cancel need neither a signature nor a chain.
#[tokio::test]
async fn deny_still_works_with_no_chain() {
    let (broker, rec) = broker_without_chain();
    let (h, id) = wait_on(&broker, &rec, "c1").await;
    let r = broker.decide("c1", &id, DeferUserDecision::Deny);
    assert!(r.accepted, "{r:?}");
    assert!(matches!(h.await.unwrap(), DeferOutcome::Deny { .. }));
}

/// No approvers configured (Open policy): behaviour is unchanged whether or
/// not a chain is attached.
#[tokio::test]
async fn open_policy_allows_without_a_chain_as_before() {
    let rec = Arc::new(Rec::default());
    let broker = Arc::new(InteractiveDeferBroker::new(rec.clone(), Duration::from_secs(30)));
    assert!(!broker.requires_signed_approval());
    let (h, id) = wait_on(&broker, &rec, "c1").await;
    let r = broker.decide("c1", &id, DeferUserDecision::Allow);
    assert!(r.accepted, "{r:?}");
    assert_eq!(h.await.unwrap(), DeferOutcome::Allow);
}
