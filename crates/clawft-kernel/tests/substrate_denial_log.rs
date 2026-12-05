//! ADR-063: the `substrate.write.denied` log line escapes and bounds the
//! sender's path, and is budgeted like the chain event.
//!
//! A test binary of its own: a scoped tracing subscriber shares global
//! callsite state with every test running in parallel in the same binary,
//! which made an in-crate capture flaky.

#![cfg(feature = "native")]

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clawft_kernel::NodeRegistry;
use clawft_kernel::refusal_budget::RefusalBudget;
use clawft_kernel::substrate_service::{SignedPublishError, SubstrateService};
use clawft_kernel::substrate_signed::weftos_substrate_envelope::ed25519_dalek::SigningKey;
use clawft_kernel::substrate_signed::weftos_substrate_envelope::{
    DeltaRef, EdgeEnvelope, EnvelopeFields, Stamp, VerifyError,
};
use clawft_kernel::substrate_signed::{
    ChainDenialSink, DenialBudgets, EnvelopeWire, SignedApplyContext,
};
use clawft_substrate::DenialReason;

const NOW: u64 = 1_764_892_800_000;
/// `LOG_PATH_MAX` in `clawft_kernel::substrate_signed`.
const LOG_PATH_MAX: usize = 256;

/// Records the `path` field of every event, rendered as a formatting
/// subscriber would render it.
#[derive(Clone, Default)]
struct PathCapture(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for PathCapture {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Visitor<'a>(&'a mut Vec<String>);
        impl tracing::field::Visit for Visitor<'_> {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn fmt::Debug) {
                if field.name() == "path" {
                    self.0.push(format!("{value:?}"));
                }
            }
        }
        event.record(&mut Visitor(&mut self.0.lock().expect("capture lock")));
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

#[test]
fn denial_log_escapes_and_bounds_the_path() {
    let nodes = NodeRegistry::new();
    let sk = SigningKey::from_bytes(&[1; 32]);
    let id = nodes.register(sk.verifying_key().to_bytes(), None).node_id;
    let svc = SubstrateService::new();
    svc.set_mesh_bootstrap(id.clone());
    let policy = svc.write_policy().expect("valid policy");
    // A registered node is not an edge identity, so its edge envelope is
    // refused before the signature is checked: an unproven denial, two
    // logged per window and the rest only counted.
    let budgets = DenialBudgets::new(
        RefusalBudget::new(2, Duration::from_secs(3600)),
        RefusalBudget::default(),
    );
    let sink = ChainDenialSink::new(&budgets);
    let ctx = SignedApplyContext {
        registry: &nodes,
        policy: &policy,
        now_ms: NOW,
        denials: &sink,
    };
    let injected = format!("substrate/{id}/x\nWARN forged line");
    let long = format!("substrate/{id}/{}", "é".repeat(300));

    let capture = PathCapture::default();
    tracing::subscriber::with_default(capture.clone(), || {
        for (seq, path) in (1..).zip([&injected, &long, &injected]) {
            let stamp = Stamp { seq, ts_ms: NOW };
            let fields =
                EnvelopeFields::new(&id, stamp, DeltaRef::replace(path, b"1")).expect("fields");
            let wire = EnvelopeWire::from_edge(&EdgeEnvelope::sign(fields, &sk));
            match wire.open(|env| svc.publish_signed(env, &ctx)) {
                Ok(Err(SignedPublishError::Denied(denial))) => assert_eq!(
                    denial.reason(),
                    DenialReason::Verify(VerifyError::NotEdgeIdentity)
                ),
                other => panic!("expected a denial, got {other:?}"),
            }
        }
    });

    let logged = capture.0.lock().expect("capture lock").clone();
    assert_eq!(logged.len(), 2, "the third is over budget: {logged:?}");
    assert!(logged[0].contains("x\\nWARN forged line"), "{logged:?}");
    assert!(!logged[0].contains('\n'), "{logged:?}");
    let cut = &logged[1];
    assert!(cut.len() <= LOG_PATH_MAX + 2, "{} bytes", cut.len());
    assert!(cut.starts_with(&format!("\"substrate/{id}/é")), "{cut}");
}
