//! Differential test: `WorkloadGate` against the Lean model
//! `formal/WeftGov/Workload.lean`.
//!
//! `tests/data/workload_drt_v1.txt` is written by
//! `formal/tools/WorkloadDrtGen.lean`: every effect under a permit that allows
//! everything, then 4,000 random cases with permits, revocations and teardown.

#![cfg(feature = "exochain")]

use std::sync::Arc;

use clawft_kernel::revocation::{RevocationKind, RevocationList, SUBJECTS_FILE_NAME};
use clawft_kernel::workload_governance::gate::DEFAULT_THRESHOLD;
use clawft_kernel::workload_governance::{WorkloadGate, WorkloadPermitRule};
use clawft_kernel::{GateBackend, GateDecision};
use serde_json::{Value, json};

const PACKAGE: &str = "pkg-a";
const KINDS: [&str; 3] = ["cog", "inference", "agent"];
const ACCELS: [&str; 2] = ["accel.gpu.metal", "accel.npu.x"];

fn signer() -> String {
    "a".repeat(64)
}

fn artifact() -> String {
    "b".repeat(64)
}

/// The revocation lists a case can run against.
struct Lists {
    _dirs: Vec<tempfile::TempDir>,
    /// One per reference kind, with that reference revoked.
    revoked: Vec<Arc<RevocationList>>,
    unreadable: Arc<RevocationList>,
}

fn lists() -> Lists {
    let mut dirs = Vec::new();
    let revoked = [
        (RevocationKind::Package, PACKAGE.to_owned()),
        (RevocationKind::SignerKey, signer()),
        (RevocationKind::ArtifactHash, artifact()),
    ]
    .into_iter()
    .map(|(kind, id)| {
        let dir = tempfile::tempdir().expect("temp dir");
        let list = RevocationList::new(dir.path().join("revoked.json"));
        list.revoke_subject_by(kind, &id, "drt", "drt")
            .expect("revoke");
        dirs.push(dir);
        Arc::new(list)
    })
    .collect();
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join(SUBJECTS_FILE_NAME), "{not json").expect("write");
    let unreadable = Arc::new(RevocationList::load(dir.path().join("revoked.json")));
    assert!(
        unreadable.subjects_error().is_some(),
        "the damaged list must report it"
    );
    dirs.push(dir);
    Lists {
        _dirs: dirs,
        revoked,
        unreadable,
    }
}

fn bit(s: &str) -> bool {
    match s {
        "0" => false,
        "1" => true,
        _ => panic!("not a flag: {s}"),
    }
}

fn items(s: &str) -> Vec<&str> {
    if s == "-" {
        Vec::new()
    } else {
        s.split(',').collect()
    }
}

fn number(s: &str) -> usize {
    s.parse().expect("number")
}

fn permit(index: usize, line: &str) -> WorkloadPermitRule {
    let f: Vec<&str> = line.split_whitespace().collect();
    let [
        actions,
        kinds,
        principals,
        trust,
        tier,
        network,
        secrets,
        emulated,
        accels,
        cost,
    ] = f[..]
    else {
        panic!("permit fields: {line}");
    };
    let actions = if actions == "*" {
        vec!["workload.*"]
    } else {
        items(actions)
    };
    let kinds: Vec<&str> = if kinds == "*" {
        vec!["*"]
    } else {
        items(kinds).iter().map(|k| KINDS[number(k)]).collect()
    };
    serde_json::from_value(json!({
        "id": format!("permit-{index}"),
        "actions": actions,
        "kinds": kinds,
        "principals": items(principals).iter().map(|p| format!("p{p}")).collect::<Vec<_>>(),
        "min_package_trust": trust,
        "min_node_tier": tier,
        "max_network": network,
        "allow_secrets": bit(secrets),
        "allow_emulated": bit(emulated),
        "accelerators": items(accels).iter().map(|a| ACCELS[number(a)]).collect::<Vec<_>>(),
        "max_resource_cost": number(cost) as f64 / 10.0,
    }))
    .expect("permit rule")
}

/// The gate context for an effect line, naming the package through the
/// reference `which` when `present`.
fn context(line: &str, present: bool, which: usize) -> Value {
    let f: Vec<&str> = line.split_whitespace().collect();
    let [kind, trust, tier, network, secrets, emulated, accel, cost] = f[..] else {
        panic!("effect fields: {line}");
    };
    let mut w = json!({
        "kind": KINDS[number(kind)],
        "package_trust": trust,
        "node_tier": tier,
        "network": network,
        "secrets": bit(secrets),
        "emulated": bit(emulated),
        "resource_cost": number(cost) as f64 / 10.0,
    });
    if accel != "-" {
        w["accelerator"] = json!(ACCELS[number(accel)]);
    }
    if present {
        match which {
            0 => w["package_id"] = json!(PACKAGE),
            1 => w["signer_keys"] = json!([signer()]),
            _ => w["artifact_hashes"] = json!([artifact()]),
        }
    }
    json!({ "workload": w })
}

/// The model's name for a gate decision.
fn verdict(d: &GateDecision) -> &'static str {
    let reason = match d {
        GateDecision::Permit { .. } => return "permit",
        GateDecision::Defer { .. } => return "defer",
        GateDecision::Deny { reason, .. } => reason,
        // The enum may grow; a new decision matches no model verdict.
        _ => return "unrecognised",
    };
    [
        ("unknown workload action", "unknownAction"),
        ("revocation list unreadable", "unreadable"),
        ("names no package", "noRefs"),
        ("is revoked:", "revoked"),
        ("require a pinned node", "secretsNeedPin"),
        ("default deny:", "noPermit"),
        ("rule 'WORKLOAD-EFFECT-CEILING'", "ceiling"),
    ]
    .into_iter()
    .find(|(text, _)| reason.contains(text))
    .map_or("unrecognised", |(_, name)| name)
}

#[test]
fn the_gate_decides_what_the_model_decides() {
    let lists = lists();
    let mut checked = 0;
    let mut wrong = Vec::new();
    for (n, line) in include_str!("data/workload_drt_v1.txt").lines().enumerate() {
        let mut parts = line.split(" ; ");
        let want = parts.next().expect("verdict");
        let head: Vec<&str> = parts.next().expect("head").split_whitespace().collect();
        let [op, human, checks, action, who] = head[..] else {
            panic!("head fields: {line}");
        };
        let effect = parts.next().expect("effect");
        let refs: Vec<&str> = parts.next().expect("refs").split_whitespace().collect();
        let [present, revoked, readable] = refs[..] else {
            panic!("refs fields: {line}");
        };

        // Which reference carries the package, and, when it is not revoked, a
        // list that revokes a different kind of reference instead.
        let which = n % 3;
        let list = if !bit(readable) {
            &lists.unreadable
        } else if bit(revoked) {
            &lists.revoked[which]
        } else {
            &lists.revoked[(which + 1) % 3]
        };
        let mut gate = if bit(checks) {
            WorkloadGate::new(DEFAULT_THRESHOLD, bit(human), list.clone())
        } else {
            WorkloadGate::exempt(DEFAULT_THRESHOLD, bit(human), "drt")
        };
        for (i, p) in parts.enumerate() {
            gate = gate.with_permit(permit(i, p)).expect("valid permit");
        }

        let ctx = context(effect, bit(present), which);
        let agent = format!("p{who}");
        let got = match op {
            "check" => gate.check(&agent, action, &ctx),
            "teardown" => gate.check_teardown(&agent, action, &ctx),
            _ => panic!("op: {line}"),
        };
        checked += 1;
        if verdict(&got) != want {
            wrong.push(format!("line {}: {line}\n  gate: {got:?}", n + 1));
        }
    }
    assert_eq!(checked, 9544, "the vector file is complete");
    assert!(
        wrong.is_empty(),
        "{} of {checked} differ, first:\n{}",
        wrong.len(),
        wrong.iter().take(8).cloned().collect::<Vec<_>>().join("\n")
    );
}
