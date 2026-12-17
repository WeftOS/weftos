use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use clawft_types::mesh_bot::{
    ApprovalClass, ApprovalDecision, ApproverSet, BotUri, GrantRequest, GrantVerdict, Grantor,
    SignedApproval,
};
use ed25519_dalek::SigningKey;
use serde_json::Value;

use super::*;

#[derive(Default)]
pub(super) struct Rec(pub(super) Mutex<Vec<(String, Value)>>);

impl BotJournal for Rec {
    fn record(&self, kind: &str, payload: Value) {
        self.0.lock().unwrap().push((kind.into(), payload));
    }
}

impl Rec {
    pub(super) fn kinds(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .iter()
            .map(|(k, _)| k.clone())
            .collect()
    }
}

pub(super) fn uri(s: &str) -> BotUri {
    BotUri::parse(&format!("weftos://mesh.bot.{s}")).unwrap()
}

pub(super) fn owner_key() -> SigningKey {
    SigningKey::from_bytes(&[3; 32])
}

pub(super) fn owner_id() -> String {
    clawft_types::project::cert::key_id(&owner_key().verifying_key().to_bytes())
}

pub(super) fn owner() -> Grantor {
    Grantor::Owner { key_id: owner_id() }
}

pub(super) fn registry(dir: &std::path::Path) -> (Arc<GrantRegistry>, Arc<Rec>) {
    let set = ApproverSet::from_keys(&[(owner_key().verifying_key().to_bytes(), "owner")]);
    let rec = Arc::new(Rec::default());
    (
        Arc::new(GrantRegistry::open(dir, Arc::new(set), rec.clone()).unwrap()),
        rec,
    )
}

// ── identity ─────────────────────────────────────────────────────────

#[test]
fn bot_key_is_stable_across_reopen_and_private() {
    let d = tempfile::tempdir().unwrap();
    let a = BotKeyStore::open(d.path())
        .unwrap()
        .load_or_create(&uri("dev"))
        .unwrap();
    let b = BotKeyStore::open(d.path())
        .unwrap()
        .load_or_create(&uri("dev"))
        .unwrap();
    assert_eq!(a, b, "same key id after restart (MB-3)");
    let other = BotKeyStore::open(d.path())
        .unwrap()
        .load_or_create(&uri("doc"))
        .unwrap();
    assert_ne!(a.key_id, other.key_id);
    let key_path = d
        .path()
        .join(identity::KEYS_DIR)
        .join(identity::key_file_name(&uri("dev")));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    // The index carries only public material.
    let idx = std::fs::read_to_string(d.path().join(identity::IDENTITIES_FILE)).unwrap();
    let seed = std::fs::read(&key_path).unwrap();
    assert!(!idx.contains(&clawft_types::project::canon::hex_encode(&seed)));
    // Debug never prints key material.
    let s = BotKeyStore::open(d.path()).unwrap();
    assert!(!format!("{s:?}").contains(&clawft_types::project::canon::hex_encode(&seed)));
}

#[test]
fn replaced_key_file_is_refused_not_adopted() {
    let d = tempfile::tempdir().unwrap();
    let store = BotKeyStore::open(d.path()).unwrap();
    store.load_or_create(&uri("dev")).unwrap();
    let key_path = d
        .path()
        .join(identity::KEYS_DIR)
        .join(identity::key_file_name(&uri("dev")));
    std::fs::write(&key_path, [9u8; 32]).unwrap();
    let e = BotKeyStore::open(d.path())
        .unwrap()
        .load_or_create(&uri("dev"))
        .unwrap_err();
    assert!(matches!(e, IdentityError::Mismatch { .. }), "{e}");
}

#[test]
fn key_file_name_does_not_carry_the_uri() {
    let n = identity::key_file_name(&uri("sansone.steward"));
    assert!(n.starts_with("bot-") && n.ends_with(".key") && !n.contains("sansone"));
}

// ── grants ───────────────────────────────────────────────────────────

#[test]
fn silence_means_no_and_auto_grant_allows() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    assert!(matches!(
        g.check("bot1", "fs.read", None, now),
        GrantVerdict::Deny { .. }
    ));
    g.grant(&owner(), "bot1", &GrantRequest::auto("fs.read"), None, now)
        .unwrap();
    assert_eq!(g.check("bot1", "fs.read", None, now), GrantVerdict::Allow);
    assert!(matches!(
        g.check("bot2", "fs.read", None, now),
        GrantVerdict::Deny { .. }
    ));
}

#[test]
fn never_capabilities_cannot_be_granted_or_used() {
    let d = tempfile::tempdir().unwrap();
    let (g, rec) = registry(d.path());
    let now = Utc::now();
    for cap in clawft_types::mesh_bot::grant::NEVER {
        let e = g
            .grant(&owner(), "bot1", &GrantRequest::auto(cap), None, now)
            .unwrap_err();
        assert!(matches!(e, GrantError::Never(_)), "{cap}: {e}");
        assert!(matches!(
            g.check("bot1", cap, None, now),
            GrantVerdict::Deny { .. }
        ));
    }
    // A wildcard over a hard limit is refused too.
    assert!(
        g.grant(&owner(), "bot1", &GrantRequest::auto("repo.*"), None, now)
            .is_err()
    );
    assert!(rec.kinds().iter().all(|k| k == grants::EVENT_GRANT_REFUSED));
}

#[test]
fn go_class_cannot_be_lowered_to_auto() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    let stored = g
        .grant(
            &owner(),
            "bot1",
            &GrantRequest::auto("merge.protected"),
            None,
            now,
        )
        .unwrap();
    assert_eq!(stored.class, ApprovalClass::Go);
    assert_eq!(
        g.check("bot1", "merge.protected", Some("sha:abc"), now),
        GrantVerdict::NeedsGo {
            object: "sha:abc".into()
        }
    );
}

#[test]
fn expired_grants_lapse() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    let mut r = GrantRequest::auto("fs.read");
    r.expires_at = Some(now + Duration::minutes(5));
    g.grant(&owner(), "bot1", &r, None, now).unwrap();
    assert_eq!(g.check("bot1", "fs.read", None, now), GrantVerdict::Allow);
    assert!(matches!(
        g.check("bot1", "fs.read", None, now + Duration::minutes(6)),
        GrantVerdict::Deny { .. }
    ));
}

#[test]
fn no_self_grant_and_bots_delegate_only_what_they_hold() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    let cos = Grantor::Bot {
        key_id: "cos".into(),
    };
    assert_eq!(
        g.grant(&cos, "cos", &GrantRequest::auto("fs.read"), None, now)
            .unwrap_err(),
        GrantError::SelfGrant
    );
    // Without grant.write the CoS cannot delegate.
    g.grant(&owner(), "cos", &GrantRequest::auto("fs.*"), None, now)
        .unwrap();
    assert!(matches!(
        g.grant(&cos, "dev", &GrantRequest::auto("fs.read"), None, now)
            .unwrap_err(),
        GrantError::CannotDelegate(..)
    ));
    // With grant.write it can hand on a subset, but grant writes are GO
    // class: only with an owner GO naming this exact grant.
    g.grant(
        &owner(),
        "cos",
        &GrantRequest::auto("grant.write"),
        None,
        now,
    )
    .unwrap();
    let req = GrantRequest::auto("fs.read");
    assert!(matches!(
        g.grant(&cos, "dev", &req, None, now).unwrap_err(),
        GrantError::NeedsGo(_)
    ));
    let wrong = SignedApproval::sign(
        &owner_key(),
        &grants::grant_subject("dev"),
        "grant of something else",
        ApprovalDecision::Allow,
        now,
        Duration::minutes(5),
        "0000000000000000000000000000000a",
    );
    assert!(matches!(
        g.grant(&cos, "dev", &req, Some(&wrong), now).unwrap_err(),
        GrantError::NeedsGo(_)
    ));
    let go = SignedApproval::sign(
        &owner_key(),
        &grants::grant_subject("dev"),
        &grants::grant_object("cos", &req),
        ApprovalDecision::Allow,
        now,
        Duration::minutes(5),
        "0000000000000000000000000000000b",
    );
    g.grant(&cos, "dev", &req, Some(&go), now).unwrap();
    assert_eq!(g.check("dev", "fs.read", None, now), GrantVerdict::Allow);
    // ...and never something it does not hold.
    assert!(
        g.grant(
            &cos,
            "dev",
            &GrantRequest::auto("net.egress.any"),
            Some(&go),
            now
        )
        .is_err()
    );
    // An unknown owner key cannot grant.
    let fake = Grantor::Owner {
        key_id: "ffffffffffffffffffffffffffffffff".into(),
    };
    assert!(matches!(
        g.grant(&fake, "dev", &GrantRequest::auto("fs.read"), None, now)
            .unwrap_err(),
        GrantError::NotOwner(_)
    ));
}

#[test]
fn grants_persist_and_revocation_is_owner_only_and_chained() {
    let d = tempfile::tempdir().unwrap();
    let now = Utc::now();
    {
        let (g, _) = registry(d.path());
        g.grant(&owner(), "bot1", &GrantRequest::auto("fs.read"), None, now)
            .unwrap();
    }
    let (g, rec) = registry(d.path());
    assert_eq!(g.check("bot1", "fs.read", None, now), GrantVerdict::Allow);
    assert!(g.revoke("not-owner", "bot1", "fs.read").is_err());
    assert_eq!(g.revoke(&owner_id(), "bot1", "fs.read").unwrap(), 1);
    assert!(matches!(
        g.check("bot1", "fs.read", None, now),
        GrantVerdict::Deny { .. }
    ));
    assert_eq!(rec.kinds(), vec![grants::EVENT_REVOKE.to_string()]);
}

/// Replay: an owner GO is single use, so after the owner revokes a delegated
/// grant the same GO cannot bring it back (also across a reopen).
#[test]
fn a_used_go_cannot_recreate_a_revoked_delegation() {
    let d = tempfile::tempdir().unwrap();
    let now = Utc::now();
    let cos = Grantor::Bot {
        key_id: "cos".into(),
    };
    let req = GrantRequest::auto("fs.read");
    let go = SignedApproval::sign(
        &owner_key(),
        &grants::grant_subject("dev"),
        &grants::grant_object("cos", &req),
        ApprovalDecision::Allow,
        now,
        Duration::minutes(5),
        "0000000000000000000000000000000c",
    );
    {
        let (g, _) = registry(d.path());
        g.grant(&owner(), "cos", &GrantRequest::auto("fs.*"), None, now)
            .unwrap();
        g.grant(
            &owner(),
            "cos",
            &GrantRequest::auto("grant.write"),
            None,
            now,
        )
        .unwrap();
        g.grant(&cos, "dev", &req, Some(&go), now).unwrap();
        assert_eq!(g.revoke(&owner_id(), "dev", "fs.read").unwrap(), 1);
        let e = g.grant(&cos, "dev", &req, Some(&go), now).unwrap_err();
        assert!(
            matches!(&e, GrantError::NeedsGo(m) if m.contains("already used")),
            "{e}"
        );
    }
    let (g, _) = registry(d.path());
    let e = g.grant(&cos, "dev", &req, Some(&go), now).unwrap_err();
    assert!(
        matches!(&e, GrantError::NeedsGo(m) if m.contains("already used")),
        "after reopen: {e}"
    );
    assert!(matches!(
        g.check("dev", "fs.read", None, now),
        GrantVerdict::Deny { .. }
    ));
}

/// Escalation in time: a delegated grant cannot outlive the grantor's own.
#[test]
fn a_delegation_cannot_outlive_the_grantors_grant() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    let cos = Grantor::Bot {
        key_id: "cos".into(),
    };
    let mut held = GrantRequest::auto("fs.*");
    held.expires_at = Some(now + Duration::hours(1));
    g.grant(&owner(), "cos", &held, None, now).unwrap();
    g.grant(
        &owner(),
        "cos",
        &GrantRequest::auto("grant.write"),
        None,
        now,
    )
    .unwrap();
    for (expires, nonce) in [
        (None, "0000000000000000000000000000000d"),
        (
            Some(now + Duration::hours(2)),
            "0000000000000000000000000000000e",
        ),
    ] {
        let mut req = GrantRequest::auto("fs.read");
        req.expires_at = expires;
        let go = SignedApproval::sign(
            &owner_key(),
            &grants::grant_subject("dev"),
            &grants::grant_object("cos", &req),
            ApprovalDecision::Allow,
            now,
            Duration::minutes(5),
            nonce,
        );
        assert!(
            matches!(
                g.grant(&cos, "dev", &req, Some(&go), now).unwrap_err(),
                GrantError::CannotDelegate(..)
            ),
            "{expires:?}"
        );
    }
    let mut req = GrantRequest::auto("fs.read");
    req.expires_at = Some(now + Duration::minutes(30));
    let go = SignedApproval::sign(
        &owner_key(),
        &grants::grant_subject("dev"),
        &grants::grant_object("cos", &req),
        ApprovalDecision::Allow,
        now,
        Duration::minutes(5),
        "0000000000000000000000000000000f",
    );
    g.grant(&cos, "dev", &req, Some(&go), now).unwrap();
}

/// Wrong signer class: a GO signed by a bot key (not in the approver set)
/// does not authorise a delegation, even when it names the exact grant.
#[test]
fn a_go_signed_by_a_bot_key_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let now = Utc::now();
    let cos = Grantor::Bot {
        key_id: "cos".into(),
    };
    g.grant(&owner(), "cos", &GrantRequest::auto("fs.*"), None, now)
        .unwrap();
    g.grant(
        &owner(),
        "cos",
        &GrantRequest::auto("grant.write"),
        None,
        now,
    )
    .unwrap();
    let req = GrantRequest::auto("fs.read");
    let bot_signed = SignedApproval::sign(
        &SigningKey::from_bytes(&[11; 32]),
        &grants::grant_subject("dev"),
        &grants::grant_object("cos", &req),
        ApprovalDecision::Allow,
        now,
        Duration::minutes(5),
        "00000000000000000000000000000010",
    );
    let e = g
        .grant(&cos, "dev", &req, Some(&bot_signed), now)
        .unwrap_err();
    assert!(
        matches!(&e, GrantError::NeedsGo(m) if m.contains("not an owner key")),
        "{e}"
    );
}
