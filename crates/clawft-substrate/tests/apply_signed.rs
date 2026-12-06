//! `Substrate::apply_signed` (ADR-063 E2): verification, path policy,
//! idempotence, replay guard and denial reporting.

#![cfg(not(target_arch = "wasm32"))]

use std::num::NonZeroUsize;
use std::time::Duration;

use clawft_substrate::{
    ApplyOutcome, DenialReason, RecordingDenialSink, ReplayConfig, SignedApplyContext,
    SignedEnvelope, Substrate, WriteDenied, WritePolicy,
};
use serde_json::json;
use weftos_substrate_envelope::ed25519_dalek::SigningKey;
use weftos_substrate_envelope::weftos_pq_sign::{DualSignature, MlDsa65SigningKey};
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeSuite, IdentityClass,
    KeyRegistry, PQ_CONTEXT, Stamp, VerifyError,
};

/// A registered constrained edge node.
const EDGE: &str = "0123456789abcdef0123456789abcdef";
/// A registered daemon node.
const DAEMON: &str = "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0";
/// The mesh bootstrap identity (a daemon).
const BOOT: &str = "b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0";
/// Not in the registry.
const STRANGER: &str = "55555555555555555555555555555555";
const MESH: &str = "mesh-1";
const NOW: u64 = 1_764_892_800_000;

struct Keys {
    ed: SigningKey,
    ml: MlDsa65SigningKey,
}

impl Keys {
    fn new(seed: u8) -> Self {
        Self {
            ed: SigningKey::from_bytes(&[seed; 32]),
            ml: MlDsa65SigningKey::from_seed(&[seed; 32]),
        }
    }

    fn registered(&self, class: IdentityClass) -> AuthorKeys {
        AuthorKeys::new(self.ed.verifying_key(), class)
            .with_ml_dsa65(self.ml.verifying_key().clone())
    }
}

struct Fixture {
    edge: Keys,
    daemon: Keys,
    boot: Keys,
    stranger: Keys,
    policy: WritePolicy,
    sink: RecordingDenialSink,
    substrate: Substrate,
}

impl KeyRegistry for Fixture {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        match author {
            EDGE => Some(self.edge.registered(IdentityClass::ConstrainedEdge)),
            DAEMON => Some(self.daemon.registered(IdentityClass::Daemon)),
            BOOT => Some(self.boot.registered(IdentityClass::Daemon)),
            _ => None,
        }
    }
}

impl Fixture {
    fn new() -> Self {
        Self {
            edge: Keys::new(1),
            daemon: Keys::new(2),
            boot: Keys::new(3),
            stranger: Keys::new(4),
            policy: WritePolicy::new(MESH, BOOT).expect("valid policy"),
            sink: RecordingDenialSink::new(),
            substrate: Substrate::new(),
        }
    }

    fn apply_at(&self, env: &SignedEnvelope<'_>, now_ms: u64) -> Result<ApplyOutcome, WriteDenied> {
        let ctx = SignedApplyContext {
            registry: self,
            policy: &self.policy,
            now_ms,
            denials: &self.sink,
        };
        self.substrate.apply_signed(env, &ctx)
    }

    fn apply(&self, env: &SignedEnvelope<'_>) -> Result<ApplyOutcome, WriteDenied> {
        self.apply_at(env, NOW)
    }

    fn keys_of(&self, author: &str) -> &Keys {
        match author {
            EDGE => &self.edge,
            DAEMON => &self.daemon,
            BOOT => &self.boot,
            _ => &self.stranger,
        }
    }

    fn edge<'a>(&self, author: &'a str, seq: u64, delta: DeltaRef<'a>) -> SignedEnvelope<'a> {
        let fields = EnvelopeFields::new(author, stamp(seq), delta).expect("valid fields");
        EdgeEnvelope::sign(fields, &self.keys_of(author).ed).into()
    }

    fn dual<'a>(&self, author: &'a str, seq: u64, delta: DeltaRef<'a>) -> SignedEnvelope<'a> {
        let fields = EnvelopeFields::new(author, stamp(seq), delta).expect("valid fields");
        let keys = self.keys_of(author);
        DualEnvelope::sign(fields, &keys.ed, &keys.ml)
            .expect("dual signing")
            .into()
    }

    /// Assert `env` is denied for `reason`, the sink saw exactly that
    /// denial, and the state tree did not change.
    fn assert_denied(&self, env: &SignedEnvelope<'_>, reason: DenialReason) {
        let before = self.substrate.snapshot();
        let denial = self.apply(env).expect_err("write must be denied");
        assert_eq!(denial.reason(), reason, "{denial}");
        assert_eq!(denial.envelope_id(), env.id());
        assert_eq!(denial.author(), env.fields().author());
        assert_eq!(denial.path(), env.fields().delta().path());
        assert_eq!(self.sink.take(), vec![denial], "sink sees the same denial");
        assert_eq!(self.substrate.snapshot(), before, "nothing applied");
    }
}

fn stamp(seq: u64) -> Stamp {
    Stamp { seq, ts_ms: NOW }
}

fn own(author: &str, leaf: &str) -> String {
    format!("substrate/{author}/{leaf}")
}

#[test]
fn valid_edge_envelope_is_applied() {
    let fx = Fixture::new();
    let path = own(EDGE, "sensor/mic/summary");
    let env = fx.edge(EDGE, 1, DeltaRef::replace(&path, br#"{"rms":0.25}"#));
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.get(&path), Some(json!({"rms": 0.25})));
    assert!(fx.sink.denials().is_empty());
}

#[test]
fn valid_dual_envelope_is_applied() {
    let fx = Fixture::new();
    let path = own(DAEMON, "agents/roster");
    let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, br#"["a-1","a-2"]"#));
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.get(&path), Some(json!(["a-1", "a-2"])));
}

#[test]
fn append_and_remove_fold_like_apply() {
    let fx = Fixture::new();
    let path = own(DAEMON, "logs");
    for (seq, value) in [(1, &b"1"[..]), (2, b"2")] {
        let env = fx.dual(DAEMON, seq, DeltaRef::append(&path, value));
        assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    }
    assert_eq!(fx.substrate.get(&path), Some(json!([1, 2])));
    let env = fx.dual(DAEMON, 3, DeltaRef::remove(&path));
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.get(&path), None);
}

#[test]
fn duplicate_is_a_no_op() {
    let fx = Fixture::new();
    let path = own(DAEMON, "logs");
    let env = fx.dual(DAEMON, 1, DeltaRef::append(&path, b"1"));
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::AlreadyApplied));
    assert_eq!(fx.substrate.get(&path), Some(json!([1])), "appended once");
    assert!(fx.sink.denials().is_empty(), "a duplicate is not a denial");
}

#[test]
fn lower_or_equal_seq_with_a_new_id_is_refused() {
    let fx = Fixture::new();
    let path = own(EDGE, "x");
    assert_eq!(
        fx.apply(&fx.edge(EDGE, 5, DeltaRef::replace(&path, b"1"))),
        Ok(ApplyOutcome::Applied)
    );
    for seq in [4, 5] {
        let env = fx.edge(EDGE, seq, DeltaRef::replace(&path, b"2"));
        fx.assert_denied(&env, DenialReason::StaleSeq { seq, high_water: 5 });
    }
    let next = fx.edge(EDGE, 6, DeltaRef::replace(&path, b"3"));
    assert_eq!(fx.apply(&next), Ok(ApplyOutcome::Applied));
}

#[test]
fn evicted_replay_is_still_refused_by_the_high_water_mark() {
    let mut fx = Fixture::new();
    fx.substrate = Substrate::new().with_replay_config(ReplayConfig {
        seen_capacity: NonZeroUsize::MIN,
        ..ReplayConfig::default()
    });
    let path = own(EDGE, "x");
    let first = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"1"));
    let second = fx.edge(EDGE, 2, DeltaRef::replace(&path, b"2"));
    assert_eq!(fx.apply(&first), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.apply(&second), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.apply(&second), Ok(ApplyOutcome::AlreadyApplied));
    fx.assert_denied(
        &first,
        DenialReason::StaleSeq {
            seq: 1,
            high_water: 2,
        },
    );
}

#[test]
fn another_authors_flood_does_not_evict_a_remembered_id() {
    let fx = Fixture::new();
    let mine = own(DAEMON, "x");
    let original = fx.dual(DAEMON, 1, DeltaRef::replace(&mine, b"1"));
    assert_eq!(fx.apply(&original), Ok(ApplyOutcome::Applied));

    // More applied ids than the whole default capacity, all from one
    // other author.
    let theirs = own(EDGE, "x");
    for seq in 1..=5000 {
        let env = fx.edge(EDGE, seq, DeltaRef::replace(&theirs, b"2"));
        assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied), "seq {seq}");
    }
    assert_eq!(fx.apply(&original), Ok(ApplyOutcome::AlreadyApplied));
    assert!(fx.sink.denials().is_empty());
}

#[test]
fn ts_outside_the_skew_bound_is_refused() {
    let fx = Fixture::new();
    let skew = u64::try_from(ReplayConfig::DEFAULT_MAX_CLOCK_SKEW.as_millis()).expect("fits");
    let path = own(DAEMON, "x");
    let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, b"1"));
    for now_ms in [NOW + skew + 1, NOW - skew - 1] {
        let before = fx.substrate.snapshot();
        let denial = fx.apply_at(&env, now_ms).expect_err("skewed");
        assert_eq!(
            denial.reason(),
            DenialReason::ClockSkew { ts_ms: NOW, now_ms }
        );
        assert_eq!(fx.sink.take().len(), 1);
        assert_eq!(fx.substrate.snapshot(), before);
    }
    assert_eq!(fx.apply_at(&env, NOW + skew), Ok(ApplyOutcome::Applied));
}

#[test]
fn skew_bound_is_configurable() {
    let fx = Fixture::new();
    fx.substrate.set_replay_config(ReplayConfig {
        max_clock_skew: Duration::from_millis(10),
        ..ReplayConfig::default()
    });
    let path = own(DAEMON, "x");
    let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, b"1"));
    let denial = fx.apply_at(&env, NOW + 11).expect_err("skewed");
    assert_eq!(
        denial.reason(),
        DenialReason::ClockSkew {
            ts_ms: NOW,
            now_ms: NOW + 11
        }
    );
}

#[test]
fn edge_backlog_is_accepted_up_to_its_bound_when_seq_is_fresh() {
    let fx = Fixture::new();
    let backlog = u64::try_from(ReplayConfig::DEFAULT_MAX_EDGE_BACKLOG.as_millis()).expect("fits");
    let skew = u64::try_from(ReplayConfig::DEFAULT_MAX_CLOCK_SKEW.as_millis()).expect("fits");
    let path = own(EDGE, "x");
    // Stamped NOW and delivered an hour later: a journaled edge write.
    let late = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"1"));
    assert_eq!(fx.apply_at(&late, NOW + 3_600_000), Ok(ApplyOutcome::Applied));
    // Past the backlog bound it is refused, and a future stamp keeps the skew bound.
    let too_old = fx.edge(EDGE, 2, DeltaRef::replace(&path, b"2"));
    let denial = fx.apply_at(&too_old, NOW + backlog + 1).expect_err("too old");
    assert!(matches!(denial.reason(), DenialReason::ClockSkew { .. }), "{denial}");
    let denial = fx.apply_at(&too_old, NOW - skew - 1).expect_err("future");
    assert!(matches!(denial.reason(), DenialReason::ClockSkew { .. }), "{denial}");
    // A backlog stamp never rescues a stale seq.
    let stale = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"3"));
    let denial = fx.apply_at(&stale, NOW + 3_600_000).expect_err("stale");
    assert!(matches!(denial.reason(), DenialReason::StaleSeq { .. }), "{denial}");
}

#[test]
fn reset_author_lets_a_restarted_counter_through() {
    let fx = Fixture::new();
    let path = own(EDGE, "x");
    for seq in 1..=3 {
        let env = fx.edge(EDGE, seq, DeltaRef::replace(&path, b"1"));
        assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    }
    let daemon_path = own(DAEMON, "x");
    let daemon = fx.dual(DAEMON, 4, DeltaRef::replace(&daemon_path, b"1"));
    assert_eq!(fx.apply(&daemon), Ok(ApplyOutcome::Applied));
    // A reflashed node restarts at seq 1 with new content.
    let restarted = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"2"));
    fx.assert_denied(&restarted, DenialReason::StaleSeq { seq: 1, high_water: 3 });

    assert_eq!(fx.substrate.reset_signed_author(EDGE), Some(3));
    assert_eq!(fx.apply(&restarted), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.reset_signed_author(STRANGER), None);
    assert_eq!(fx.apply(&daemon), Ok(ApplyOutcome::AlreadyApplied), "others keep theirs");
}

#[test]
fn foreign_prefix_write_is_refused_and_reported() {
    let fx = Fixture::new();
    let path = own(EDGE, "sensor/mic/summary");
    let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, b"{}"));
    fx.assert_denied(&env, DenialReason::ForeignPrefix);
}

#[test]
fn edge_foreign_prefix_write_is_refused_by_verification() {
    let fx = Fixture::new();
    let path = own(DAEMON, "x");
    let env = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"{}"));
    fx.assert_denied(&env, DenialReason::Verify(VerifyError::PathNotOwned));
}

#[test]
fn mesh_owned_writes_need_the_bootstrap_identity() {
    let fx = Fixture::new();
    for leaf in ["acl/rules/1", "cluster/members", "acl"] {
        let path = format!("substrate/{MESH}/{leaf}");
        let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, b"{}"));
        fx.assert_denied(&env, DenialReason::MeshOwnedRequiresBootstrap);
    }
    for (seq, leaf) in [(1, "acl/rules/1"), (2, "cluster/members")] {
        let path = format!("substrate/{MESH}/{leaf}");
        let env = fx.dual(BOOT, seq, DeltaRef::replace(&path, b"{}"));
        assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied), "{path}");
        assert_eq!(fx.substrate.get(&path), Some(json!({})));
    }
}

#[test]
fn bootstrap_has_no_grant_outside_the_mesh_owned_subtrees() {
    let fx = Fixture::new();
    let path = format!("substrate/{MESH}/other");
    let env = fx.dual(BOOT, 1, DeltaRef::replace(&path, b"{}"));
    fx.assert_denied(&env, DenialReason::ForeignPrefix);
}

#[test]
fn unowned_and_non_canonical_paths_are_refused() {
    let fx = Fixture::new();
    for path in ["kernel/logs", "substrate/x"] {
        let env = fx.dual(DAEMON, 1, DeltaRef::replace(path, b"{}"));
        fx.assert_denied(&env, DenialReason::Unowned);
    }
    let dotted = format!("substrate/{DAEMON}/../{MESH}/acl/x");
    let trailing = format!("substrate/{DAEMON}/x/");
    for path in [&dotted, &trailing] {
        let env = fx.dual(DAEMON, 1, DeltaRef::replace(path, b"{}"));
        fx.assert_denied(&env, DenialReason::NonCanonicalPath);
    }
}

#[test]
fn unknown_author_is_refused() {
    let fx = Fixture::new();
    let path = own(STRANGER, "x");
    let env = fx.dual(STRANGER, 1, DeltaRef::replace(&path, b"{}"));
    fx.assert_denied(&env, DenialReason::Verify(VerifyError::UnknownAuthor));
}

#[test]
fn edge_form_from_a_daemon_identity_is_refused() {
    let fx = Fixture::new();
    let path = own(DAEMON, "x");
    let env = fx.edge(DAEMON, 1, DeltaRef::replace(&path, b"{}"));
    fx.assert_denied(&env, DenialReason::Verify(VerifyError::NotEdgeIdentity));
}

#[test]
fn dual_without_a_post_quantum_half_is_refused() {
    let fx = Fixture::new();
    let path = own(DAEMON, "x");
    let fields = EnvelopeFields::new(DAEMON, stamp(1), DeltaRef::replace(&path, b"{}"))
        .expect("valid fields");
    let signed = DualEnvelope::sign(fields, &fx.daemon.ed, &fx.daemon.ml).expect("dual sign");
    let mut stripped = signed.signature().clone();
    stripped.ml_dsa65 = None;
    let env: SignedEnvelope<'_> = DualEnvelope::from_parts(fields, signed.id(), stripped).into();
    fx.assert_denied(&env, DenialReason::Verify(VerifyError::PqHalfMissing));
}

#[test]
fn unbound_v2_dual_signature_is_refused() {
    let fx = Fixture::new();
    let path = own(DAEMON, "x");
    let fields = EnvelopeFields::new(DAEMON, stamp(1), DeltaRef::replace(&path, b"{}"))
        .expect("valid fields");
    let suite = EnvelopeSuite::Ed25519MlDsa65V3;
    let v2 = DualSignature::sign(
        &fields.to_signing_bytes(suite),
        PQ_CONTEXT,
        &fx.daemon.ed,
        Some(&fx.daemon.ml),
    )
    .expect("v2 dual signature");
    let env: SignedEnvelope<'_> = DualEnvelope::from_parts(fields, fields.id(suite), v2).into();
    fx.assert_denied(&env, DenialReason::Verify(VerifyError::PqDowngrade));
}

#[test]
fn malformed_value_is_refused_without_advancing_seq() {
    let fx = Fixture::new();
    let path = own(EDGE, "x");
    let bad = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"{not json"));
    fx.assert_denied(&bad, DenialReason::MalformedValue);
    let good = fx.edge(EDGE, 1, DeltaRef::replace(&path, b"true"));
    assert_eq!(fx.apply(&good), Ok(ApplyOutcome::Applied));
}

#[test]
fn concurrent_applies_of_one_seq_apply_exactly_once() {
    let fx = Fixture::new();
    let path = own(EDGE, "logs");
    let envs: Vec<_> = (0..8u8)
        .map(|i| {
            fx.edge(
                EDGE,
                1,
                DeltaRef::append(&path, if i % 2 == 0 { b"0" } else { b"1" }),
            )
        })
        .collect();
    let outcomes: Vec<_> = std::thread::scope(|s| {
        let handles: Vec<_> = envs
            .iter()
            .map(|env| {
                let fx = &fx;
                s.spawn(move || fx.apply(env))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("apply thread panicked"))
            .collect()
    });
    let applied = outcomes
        .iter()
        .filter(|o| **o == Ok(ApplyOutcome::Applied))
        .count();
    assert_eq!(applied, 1, "{outcomes:?}");
    assert_eq!(
        fx.substrate
            .get(&path)
            .and_then(|v| v.as_array().map(Vec::len)),
        Some(1)
    );
    assert!(outcomes.iter().all(|o| match o {
        Ok(_) => true,
        Err(d) => matches!(
            d.reason(),
            DenialReason::StaleSeq {
                seq: 1,
                high_water: 1
            }
        ),
    }));
}

#[test]
fn denial_display_names_no_key_material() {
    let fx = Fixture::new();
    let path = own(EDGE, "x");
    let env = fx.dual(DAEMON, 1, DeltaRef::replace(&path, b"{}"));
    let denial = fx.apply(&env).expect_err("foreign prefix");
    let text = format!("{denial} {denial:?}");
    let ed_hex: String = fx
        .daemon
        .ed
        .verifying_key()
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert!(!text.contains(&ed_hex), "{text}");
    assert!(text.contains(DAEMON) && text.contains(&path));
}
