//! `CryptoGate` against the Lean model (`formal/WeftGov/Admission.lean`): every case.
//!
//! Regenerate the vectors from `formal/`:
//! `lake env lean --run tools/AdmissionDrtGen.lean ../crates/clawft-kernel/tests/data/admission_drt_v1.txt`

#![cfg(feature = "mesh")]

use std::sync::Arc;

use async_trait::async_trait;
use clawft_kernel::mesh_admit::{
    Admission, AdmissionGate, AdmitContext, ChannelKind, CryptoGate, HelloFailure, PeerClass,
    PeerLimits, Verdict, VerdictRequest, VerdictSource, VerifiedHello,
};
use clawft_kernel::revocation::RevocationList;
use clawft_types::config::MeshAdmissionMode;

const VECTORS: &str = include_str!("data/admission_drt_v1.txt");
const GENESIS: [u8; 32] = [7; 32];

struct Fixed(Verdict);

#[async_trait]
impl VerdictSource for Fixed {
    async fn verdict(&self, _: &VerdictRequest) -> Verdict {
        self.0.clone()
    }
}

fn mode(text: &str) -> MeshAdmissionMode {
    match text {
        "off" => MeshAdmissionMode::Off,
        "observe" => MeshAdmissionMode::Observe,
        "enforce" => MeshAdmissionMode::Enforce,
        other => panic!("mode {other}"),
    }
}

fn class(text: &str) -> PeerClass {
    match text {
        "node" => PeerClass::Node,
        "leaf" => PeerClass::Leaf,
        "legacy" => PeerClass::Legacy,
        other => panic!("class {other}"),
    }
}

fn verdict(text: &str) -> Verdict {
    match text {
        "permit" => Verdict::Permit,
        "deny" => Verdict::Deny("no".into()),
        "unavailable" => Verdict::Unavailable("not ready".into()),
        other => Verdict::PermitAs(class(other.strip_prefix("as-").expect("permit as"))),
    }
}

fn flag(value: bool) -> &'static str {
    if value { "1" } else { "0" }
}

fn render(admission: &Admission) -> String {
    match admission {
        Admission::Refuse(refusal) => format!("refuse {}", refusal.code),
        Admission::Admit(grant) => format!(
            "admit {} {} {} {} {}",
            if grant.limits == PeerLimits::Leaf {
                "leaf"
            } else {
                "none"
            },
            grant.class.as_str(),
            flag(grant.admitted),
            flag(grant.trust_scope),
            grant.observed.as_ref().map_or("-", |r| r.code),
        ),
    }
}

#[tokio::test]
async fn the_gate_grants_what_the_model_grants() {
    let dir = tempfile::tempdir().expect("temp dir");
    let revocations = Arc::new(RevocationList::new(dir.path().join("revoked.json")));
    revocations.revoke_host("revoked-node", "test");
    let mut cases = 0;
    for line in VECTORS.lines() {
        let (input, expected) = line.split_once(" | ").expect("input and result");
        let words: Vec<&str> = input.split_whitespace().collect();
        let got = match words[..] {
            ["V", m, genesis_ok, revoked, declared, v] => {
                let gate = CryptoGate::new(
                    GENESIS,
                    Arc::clone(&revocations),
                    Arc::new(Fixed(verdict(v))),
                    mode(m),
                );
                let hello = VerifiedHello {
                    node_id: if revoked == "1" {
                        "revoked-node"
                    } else {
                        "a-node"
                    }
                    .to_owned(),
                    pubkey: [1; 32],
                    platform: "test".to_owned(),
                    capabilities: Vec::new(),
                    genesis_hash: if genesis_ok == "1" { GENESIS } else { [8; 32] },
                    ts: 0,
                    pq: None,
                };
                let ctx = AdmitContext {
                    class: class(declared),
                    channel: ChannelKind::Noise,
                };
                // Twice: the second answer comes from the verdict cache.
                let first = render(&gate.admit(&hello, &ctx).await);
                assert_eq!(
                    render(&gate.admit(&hello, &ctx).await),
                    first,
                    "cached: {line}"
                );
                first
            }
            ["U", m, c] => {
                let gate = CryptoGate::new(
                    GENESIS,
                    Arc::clone(&revocations),
                    Arc::new(Fixed(Verdict::Permit)),
                    mode(m),
                );
                let ctx = AdmitContext {
                    class: class(c),
                    channel: ChannelKind::Noise,
                };
                render(&gate.admit_unverified(&HelloFailure::Missing, &ctx).await)
            }
            _ => panic!("line {line}"),
        };
        assert_eq!(got, expected, "{line}");
        cases += 1;
    }
    assert_eq!(cases, 3 * 2 * 2 * 3 * 6 + 3 * 3);
}
