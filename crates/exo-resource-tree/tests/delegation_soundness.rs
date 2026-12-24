//! A delegation must grant only what its issuer signed away.

use chrono::{Duration, Utc};
use ed25519_dalek::SigningKey;
use exo_resource_tree::permission::{CapabilityChecker, Decision, Principal};
use exo_resource_tree::{Action, DelegationCert, ResourceId, Role, validate_chain};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn id(path: &str) -> ResourceId {
    ResourceId::new(path)
}

#[test]
fn a_stranger_cannot_extend_a_chain_by_using_the_grantee_name() {
    let (root, mid, stranger) = (key(1), key(2), key(9));
    let first = DelegationCert::grant_delegable(
        "root",
        "mid",
        id("/apps"),
        &root,
        &mid.verifying_key(),
        None,
        None,
    );
    let forged = DelegationCert::grant("mid", "thief", id("/apps"), &stranger, None, Some(&first));

    let chain = [first, forged];
    assert!(validate_chain(&chain, &root.verifying_key(), Utc::now()).is_err());
}

#[test]
fn a_link_cannot_widen_its_parent_scope() {
    let (root, mid) = (key(1), key(2));
    let first = DelegationCert::grant_delegable(
        "root",
        "mid",
        id("/apps"),
        &root,
        &mid.verifying_key(),
        None,
        None,
    );
    let chain = |scope: &str| {
        let next = DelegationCert::grant("mid", "leaf", id(scope), &mid, None, Some(&first));
        validate_chain(&[first.clone(), next], &root.verifying_key(), Utc::now())
    };

    assert!(chain("/apps/secret").is_ok());
    for outside in ["/", "/apps-other", "/kernel"] {
        assert!(chain(outside).is_err(), "{outside} is not within /apps");
    }
}

#[test]
fn a_leaf_grant_cannot_be_passed_on() {
    let (root, mid) = (key(1), key(2));
    let first = DelegationCert::grant("root", "mid", id("/apps"), &root, None, None);
    let next = DelegationCert::grant("mid", "leaf", id("/apps"), &mid, None, Some(&first));

    assert!(validate_chain(&[first, next], &root.verifying_key(), Utc::now()).is_err());
}

#[test]
fn a_self_signed_certificate_grants_nothing() {
    let checker = CapabilityChecker::new();
    let cert = DelegationCert::grant("admin", "thief", id("/"), &key(9), None, None);
    checker.add_delegation(id("/"), cert);

    let decision = checker.check_permission(
        &Principal::new("thief"),
        &Role::Viewer,
        &Action::Admin,
        &id("/x"),
    );
    assert_eq!(decision, Decision::Deny);
}

#[test]
fn a_name_cannot_move_into_the_next_field() {
    let signer = key(1);
    let cert = DelegationCert::grant("a|b", "c", id("/x"), &signer, None, None);
    let mut moved = cert.clone();
    moved.grantor = "a".to_owned();
    moved.grantee = "b|c".to_owned();

    assert!(moved.verify_signature().is_err());
}

#[test]
fn a_cached_answer_does_not_cross_roles() {
    let checker = CapabilityChecker::new();
    let who = Principal::new("agent");
    let policy = exo_resource_tree::permission::AclPolicy {
        principal: Some(who.clone()),
        role: Some(Role::Admin),
        action: Action::Write,
        effect: exo_resource_tree::permission::Effect::Allow,
    };
    checker.add_policy(id("/x"), policy);

    assert_eq!(
        checker.check_permission(&who, &Role::Admin, &Action::Write, &id("/x")),
        Decision::Allow
    );
    assert_eq!(
        checker.check_permission(&who, &Role::Viewer, &Action::Write, &id("/x")),
        Decision::Deny
    );
}

#[test]
fn a_deny_on_a_parent_reaches_a_child_already_answered() {
    let checker = CapabilityChecker::new();
    let who = Principal::new("agent");
    checker.grant(id("/"), who.clone(), Action::Write);
    assert_eq!(
        checker.check_permission(&who, &Role::Viewer, &Action::Write, &id("/a/b")),
        Decision::Allow
    );

    checker.deny(id("/a"), who.clone(), Action::Write);

    assert_eq!(
        checker.check_permission(&who, &Role::Viewer, &Action::Write, &id("/a/b")),
        Decision::Deny
    );
}

#[test]
fn an_expired_delegation_is_not_served_from_the_cache() {
    let root = key(1);
    let checker = CapabilityChecker::new().with_trust_anchor(root.verifying_key());
    let expires = Utc::now() + Duration::milliseconds(200);
    let cert = DelegationCert::grant("root", "agent", id("/x"), &root, Some(expires), None);
    checker.add_delegation(id("/x"), cert);
    let who = Principal::new("agent");
    let before = checker.check_permission(&who, &Role::Viewer, &Action::Write, &id("/x"));
    assert_eq!(
        before,
        Decision::Delegate,
        "the certificate was honoured while valid"
    );

    std::thread::sleep(std::time::Duration::from_millis(300));

    assert_eq!(
        checker.check_permission(&who, &Role::Viewer, &Action::Write, &id("/x")),
        Decision::Deny
    );
}
