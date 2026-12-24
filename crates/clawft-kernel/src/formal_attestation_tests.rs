use super::*;

fn file(path: &str) -> HashedFile {
    HashedFile {
        path: path.into(),
        sha256: "ab".repeat(32),
    }
}

fn verdict(checker: &str, result: CheckResult) -> CheckerVerdict {
    CheckerVerdict {
        checker: checker.into(),
        version: "4.36.0".into(),
        result,
    }
}

fn good() -> ProofAttestation {
    ProofAttestation {
        schema: SCHEMA,
        commit: "0123456789abcdef0123456789abcdef01234567".into(),
        subject: vec![file("crates/clawft-kernel/src/governance.rs")],
        spec: vec![file("formal/WeftGov/Verdict.lean")],
        theorems: vec!["WeftGov.hard_is_deny".into()],
        axioms: vec!["propext".into(), "Quot.sound".into()],
        lean: "leanprover/lean4:v4.36.0".into(),
        checkers: vec![verdict("lean-kernel", CheckResult::Accepted)],
    }
}

#[test]
fn a_good_attestation_is_recorded_under_its_reserved_source() {
    let chain = ChainManager::new(0, 1000);
    let event = good().record(&chain).expect("records");
    assert_eq!((event.source.as_str(), event.kind.as_str()), (SOURCE, KIND));
    let stored: ProofAttestation =
        serde_json::from_value(event.payload.expect("payload")).expect("reads back");
    assert_eq!(stored, good());
}

type Break = fn(&mut ProofAttestation);

#[test]
fn an_unfit_attestation_appends_nothing() {
    let cases: [(Break, AttestationError); 12] = [
        (|a| a.schema = 2, AttestationError::Schema(2)),
        (
            |a| a.commit = "HEAD".into(),
            AttestationError::NotADigest("commit"),
        ),
        (|a| a.subject.clear(), AttestationError::Empty("subject")),
        (
            |a| a.spec[0].sha256 = "AB".repeat(32),
            AttestationError::NotADigest("spec"),
        ),
        (
            |a| a.subject[0].path = "/etc/passwd".into(),
            AttestationError::Path("/etc/passwd".into()),
        ),
        (
            |a| a.subject[0].path = "crates/../../x".into(),
            AttestationError::Path("crates/../../x".into()),
        ),
        (|a| a.theorems.clear(), AttestationError::Empty("theorems")),
        (
            |a| a.theorems[0] = "t".repeat(257),
            AttestationError::TooLarge("theorems"),
        ),
        (
            |a| a.axioms.push("sorryAx".into()),
            AttestationError::Axiom("sorryAx".into()),
        ),
        (|a| a.checkers.clear(), AttestationError::Empty("checkers")),
        (
            |a| a.checkers.push(verdict("nanoda", CheckResult::Rejected)),
            AttestationError::Rejected("nanoda".into()),
        ),
        (
            |a| a.checkers[0].result = CheckResult::Declined,
            AttestationError::NoneAccepted,
        ),
    ];
    let chain = ChainManager::new(0, 1000);
    let before = chain.tail(0).len();
    for (break_it, why) in cases {
        let mut a = good();
        break_it(&mut a);
        assert_eq!(a.record(&chain).map(|e| e.sequence), Err(why));
    }
    assert_eq!(chain.tail(0).len(), before);
}

#[test]
fn an_unknown_field_is_refused() {
    let mut value = serde_json::to_value(good()).expect("encodes");
    value["approved"] = serde_json::json!(true);
    assert!(serde_json::from_value::<ProofAttestation>(value).is_err());
}

/// Only the daemon's own verb may write the source. A peer's copy may still
/// replicate: it is evidence, and nothing folds it.
#[test]
fn the_source_is_closed_to_callers_and_open_to_replication() {
    assert!(crate::chain::is_caller_reserved_source(SOURCE));
    assert!(!crate::chain::is_reserved_source(SOURCE));
    assert!(!crate::chain::is_local_only(SOURCE, KIND, None));
}
