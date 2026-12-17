use chrono::{Duration, TimeZone, Utc};
use ed25519_dalek::SigningKey;

use super::*;

const NONCE: &str = "0123456789abcdef0123456789abcdef";

fn key(b: u8) -> SigningKey {
    SigningKey::from_bytes(&[b; 32])
}

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 6, 12, 0, 0).unwrap()
}

// ── uri ──────────────────────────────────────────────────────────────

#[test]
fn uri_accepts_top_level_and_namespaced_names() {
    let u = BotUri::parse("weftos://mesh.bot.cos").unwrap();
    assert_eq!(u.name(), "cos");
    assert_eq!(u.namespace(), "");
    let u = BotUri::parse("weftos://mesh.bot.sansone.steward").unwrap();
    assert_eq!(u.name(), "steward");
    assert_eq!(u.namespace(), "sansone");
    assert_eq!(
        BotUri::from_segments(&["a", "b-2"]).unwrap().as_str(),
        "weftos://mesh.bot.a.b-2"
    );
}

#[test]
fn uri_refuses_other_spellings() {
    for bad in [
        "weftos://mesh.bot.",
        "weftos://mesh.bot.Cos",
        "weftos://mesh.bot.a..b",
        "weftos://mesh.bot.-a",
        "weftos://mesh.bot.a/../b",
        "weftos://mesh.bots.a",
        "mesh.bot.a",
        "weftos://mesh.bot.a.b.c.d.e.f.g.h.i",
    ] {
        assert!(BotUri::parse(bad).is_err(), "{bad}");
    }
    let long = format!("weftos://mesh.bot.{}", "a".repeat(64));
    assert!(BotUri::parse(&long).is_err());
}

#[test]
fn uri_round_trips_through_serde_and_refuses_bad_json() {
    let u = BotUri::parse("weftos://mesh.bot.dev").unwrap();
    let s = serde_json::to_string(&u).unwrap();
    assert_eq!(s, "\"weftos://mesh.bot.dev\"");
    assert_eq!(serde_json::from_str::<BotUri>(&s).unwrap(), u);
    assert!(serde_json::from_str::<BotUri>("\"weftos://x\"").is_err());
}

// ── grants ───────────────────────────────────────────────────────────

#[test]
fn floor_puts_hard_limits_in_never_and_o6_go_list_in_go() {
    for c in grant::NEVER {
        assert_eq!(policy_floor(c), ApprovalClass::Never, "{c}");
    }
    for c in grant::GO {
        assert_eq!(policy_floor(c), ApprovalClass::Go, "{c}");
    }
    assert_eq!(policy_floor("fs.read"), ApprovalClass::Auto);
    assert_eq!(policy_floor("channel.append"), ApprovalClass::Auto);
}

#[test]
fn floor_of_a_wildcard_is_the_strictest_it_covers() {
    // `repo.*` would cover `repo.trunk.write`.
    assert_eq!(policy_floor("repo.*"), ApprovalClass::Never);
    assert_eq!(policy_floor("deploy.*"), ApprovalClass::Go);
    assert_eq!(policy_floor("fs.scope.*"), ApprovalClass::Auto);
}

#[test]
fn capability_patterns_match_on_segment_boundaries() {
    assert!(capability_matches("fs.scope.*", "fs.scope.worktree"));
    assert!(!capability_matches("fs.scope.*", "fs.scope"));
    assert!(!capability_matches("fs.scope.*", "fs.scopex.a"));
    assert!(capability_matches("bot.spawn", "bot.spawn"));
    assert!(!capability_matches("bot.spawn", "bot.spawner"));
    assert!(validate_capability("infer.role.*").is_ok());
    assert!(validate_capability("*").is_err());
    assert!(validate_capability("a..b").is_err());
    assert!(validate_capability("A.b").is_err());
}

#[test]
fn grant_scope_and_expiry() {
    let g = Grant {
        capability: "fs.write".into(),
        class: ApprovalClass::Auto,
        object_scope: Some("/work/bot-a/".into()),
        expires_at: Some(now() + Duration::hours(1)),
        grantor: Grantor::Owner { key_id: "k".into() },
        granted_at: now(),
    };
    assert!(g.covers("fs.write", Some("/work/bot-a/x.rs")));
    assert!(!g.covers("fs.write", Some("/work/bot-b/x.rs")));
    assert!(!g.covers("fs.write", None));
    assert!(g.live(now()));
    assert!(!g.live(now() + Duration::hours(2)));
}

/// Grant escalation: a scope is a boundary, not a string prefix, and a
/// `..` segment never stays inside it.
#[test]
fn scoped_grant_cannot_be_widened_by_prefix_or_dot_dot() {
    let g = Grant {
        capability: "fs.write".into(),
        class: ApprovalClass::Auto,
        object_scope: Some("/work/bot-a".into()),
        expires_at: None,
        grantor: Grantor::Owner { key_id: "k".into() },
        granted_at: now(),
    };
    assert!(g.covers("fs.write", Some("/work/bot-a")));
    assert!(g.covers("fs.write", Some("/work/bot-a/src/x.rs")));
    assert!(
        !g.covers("fs.write", Some("/work/bot-ab/x.rs")),
        "sibling prefix"
    );
    assert!(
        !g.covers("fs.write", Some("/work/bot-a/../bot-b/x.rs")),
        "climb out"
    );
    assert!(!g.covers("fs.write", Some("/work/bot-a/..")), "climb out");
    assert!(object_in_scope("proj:", "proj:abc"));
    assert!(
        !object_in_scope("", "anything"),
        "empty scope covers nothing"
    );
}

#[test]
fn start_order_validates_definition_and_grants() {
    let mut o = BotStartOrder {
        uri: BotUri::parse("weftos://mesh.bot.dev").unwrap(),
        definition: "developer".into(),
        definition_version: None,
        engine: BotEngine::Native,
        grants: vec![GrantRequest::auto("fs.read")],
    };
    assert!(o.validate().is_ok());
    o.definition = "dev; rm -rf /".into();
    assert!(o.validate().is_err());
    o.definition = "developer".into();
    o.grants.push(GrantRequest::auto("Bad.Cap"));
    assert!(o.validate().is_err());
    // Unknown fields are refused on the wire.
    let j = serde_json::json!({"uri":"weftos://mesh.bot.dev","definition":"d","extra":1});
    assert!(serde_json::from_value::<BotStartOrder>(j).is_err());
}

// ── approvals ────────────────────────────────────────────────────────

fn owner_set() -> ApproverSet {
    ApproverSet::from_keys(&[(key(1).verifying_key().to_bytes(), "owner")])
}

fn signed(k: &SigningKey, subject: &str, object: &str, d: ApprovalDecision) -> SignedApproval {
    SignedApproval::sign(k, subject, object, d, now(), Duration::minutes(10), NONCE)
}

#[test]
fn owner_signed_approval_verifies() {
    let a = signed(
        &key(1),
        "defer:d1",
        "tool write_file {}",
        ApprovalDecision::Allow,
    );
    a.verify(
        &owner_set(),
        "defer:d1",
        "tool write_file {}",
        ApprovalDecision::Allow,
        now(),
    )
    .unwrap();
}

#[test]
fn approval_from_a_key_outside_the_set_is_refused() {
    let a = signed(&key(2), "defer:d1", "o", ApprovalDecision::Allow);
    let e = a
        .verify(
            &owner_set(),
            "defer:d1",
            "o",
            ApprovalDecision::Allow,
            now(),
        )
        .unwrap_err();
    assert!(matches!(e, ApprovalError::UnknownApprover(_)), "{e}");
}

#[test]
fn tampered_or_mis_signed_approval_is_refused() {
    let mut a = signed(&key(1), "defer:d1", "o", ApprovalDecision::Allow);
    a.statement.expires_at = "2026-11-07T12:00:00Z".into();
    let e = a
        .verify(
            &owner_set(),
            "defer:d1",
            "o",
            ApprovalDecision::Allow,
            now(),
        )
        .unwrap_err();
    assert_eq!(e, ApprovalError::BadSignature);

    // Owner's pubkey but another key's signature.
    let mut b = signed(&key(2), "defer:d1", "o", ApprovalDecision::Allow);
    b.approver_pubkey = signed(&key(1), "x", "y", ApprovalDecision::Allow).approver_pubkey;
    b.statement.approver_key_id = owner_set().approvers.keys().next().unwrap().clone();
    let e = b
        .verify(
            &owner_set(),
            "defer:d1",
            "o",
            ApprovalDecision::Allow,
            now(),
        )
        .unwrap_err();
    assert_eq!(e, ApprovalError::BadSignature);
}

#[test]
fn approval_is_void_for_another_subject_object_or_decision() {
    let a = signed(&key(1), "defer:d1", "object-1", ApprovalDecision::Allow);
    let s = owner_set();
    assert_eq!(
        a.verify(&s, "defer:d2", "object-1", ApprovalDecision::Allow, now())
            .unwrap_err(),
        ApprovalError::WrongSubject
    );
    assert_eq!(
        a.verify(&s, "defer:d1", "object-2", ApprovalDecision::Allow, now())
            .unwrap_err(),
        ApprovalError::WrongObject
    );
    assert!(matches!(
        a.verify(&s, "defer:d1", "object-1", ApprovalDecision::Deny, now())
            .unwrap_err(),
        ApprovalError::WrongDecision(_)
    ));
}

#[test]
fn approval_outside_its_window_or_too_long_is_refused() {
    let a = signed(&key(1), "s", "o", ApprovalDecision::Allow);
    let s = owner_set();
    assert_eq!(
        a.verify(
            &s,
            "s",
            "o",
            ApprovalDecision::Allow,
            now() + Duration::minutes(11)
        )
        .unwrap_err(),
        ApprovalError::Expired
    );
    assert_eq!(
        a.verify(
            &s,
            "s",
            "o",
            ApprovalDecision::Allow,
            now() - Duration::minutes(10)
        )
        .unwrap_err(),
        ApprovalError::Expired
    );
    let long = SignedApproval::sign(
        &key(1),
        "s",
        "o",
        ApprovalDecision::Allow,
        now(),
        Duration::days(2),
        NONCE,
    );
    assert_eq!(
        long.verify(&s, "s", "o", ApprovalDecision::Allow, now())
            .unwrap_err(),
        ApprovalError::TooLong
    );
}

#[test]
fn approval_json_refuses_unknown_fields() {
    let a = signed(&key(1), "s", "o", ApprovalDecision::Allow);
    let mut v = serde_json::to_value(&a).unwrap();
    v["statement"]["approved"] = serde_json::json!(true);
    assert!(serde_json::from_value::<SignedApproval>(v).is_err());
}
