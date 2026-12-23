//! Signed loosening, convergence and hostile-input tests for the rule store.
//! Unsigned tighten-only cases per field are in `tests/rule_gossip_tighten_only.rs`.

use std::collections::BTreeSet;

use ed25519_dalek::{Signer, SigningKey};

use super::*;
use crate::governance::{GovernanceBranch, GovernanceEngine, GovernanceRequest, RuleSeverity};

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn authority(keys: &[&SigningKey]) -> LooseningAuthority {
    LooseningAuthority::from_keys(keys.iter().map(|k| k.verifying_key().to_bytes()))
        .expect("test keys are valid")
}

fn rule(id: &str, severity: RuleSeverity) -> GovernanceRule {
    GovernanceRule {
        id: id.into(),
        description: format!("test {id}"),
        severity,
        branch: GovernanceBranch::Judicial,
        active: true,
        reference_url: None,
        sop_category: None,
        rule_type: Default::default(),
        action_selector: None,
        tool_selector: None,
        force_on_match: true,
        principal_selector: None,
    }
}

fn off(id: &str) -> GovernanceRule {
    GovernanceRule {
        active: false,
        ..rule(id, RuleSeverity::Critical)
    }
}

fn record(rule: GovernanceRule, version: u64, origin: &str) -> VersionedRule {
    VersionedRule {
        version,
        ..VersionedRule::new(rule, origin, 100)
    }
}

fn env(rules: &[VersionedRule]) -> RuleGossipEnvelope {
    RuleGossipEnvelope {
        from_node: "peer".into(),
        rules: rules.to_vec(),
        set_version: 0,
    }
}

fn ids(records: &[&VersionedRule]) -> BTreeSet<RecordId> {
    records.iter().map(|r| r.record_id()).collect()
}

fn live(d: &RuleDistribution, rule_id: &str) -> BTreeSet<RecordId> {
    d.live_records(rule_id).map(|(id, _)| id).collect()
}

/// The full state, signatures included.
fn state(d: &RuleDistribution) -> String {
    serde_json::to_string(&d.gossip_full()).expect("envelopes serialize")
}

fn denies(d: &RuleDistribution, action: &str) -> bool {
    let mut e = GovernanceEngine::new(0.5, false);
    for r in d.active_rules() {
        e.add_rule(r);
    }
    matches!(
        e.evaluate(&GovernanceRequest::new("agent", action))
            .decision,
        GovernanceDecision::Deny(_)
    )
}

fn perms<T: Clone>(xs: &[T]) -> Vec<Vec<T>> {
    if xs.len() <= 1 {
        return vec![xs.to_vec()];
    }
    let mut out = Vec::new();
    for i in 0..xs.len() {
        let mut rest = xs.to_vec();
        let head = rest.remove(i);
        for mut p in perms(&rest) {
            p.insert(0, head.clone());
            out.push(p);
        }
    }
    out
}

fn converge(auth: &LooseningAuthority, order: &[VersionedRule]) -> RuleDistribution {
    let mut d = RuleDistribution::with_authority("observer", auth.clone());
    for r in order {
        d.merge(&env(std::slice::from_ref(r)));
    }
    d
}

#[test]
fn an_authorised_signature_loosens_in_either_order() {
    let k = key(1);
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let loose = record(off("g"), 2, "ops").superseding(ids(&[&strict]), &k);
    for order in perms(&[strict.clone(), loose.clone()]) {
        let d = converge(&authority(&[&k]), &order);
        assert_eq!(live(&d, "g"), ids(&[&loose]));
        assert!(!denies(&d, "tool.x"));
    }
}

#[test]
fn nothing_loosens_without_an_authorised_key() {
    let (trusted, stranger) = (key(1), key(2));
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let loose = |k| record(off("g"), 2, "ops").superseding(ids(&[&strict]), k);
    let nobody = LooseningAuthority::default();
    for (auth, claim) in [
        (&nobody, loose(&trusted)),
        (&authority(&[&trusted]), loose(&stranger)),
    ] {
        let mut d = converge(auth, std::slice::from_ref(&strict));
        let before = state(&d);
        assert_eq!(d.merge(&env(&[claim])), 0);
        assert_eq!(state(&d), before, "a refused record left a trace");
        assert!(denies(&d, "tool.x"));
    }
}

#[test]
fn the_signature_binds_every_signed_field() {
    let k = key(1);
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let other = record(rule("g", RuleSeverity::Blocking), 7, "a");
    let good = record(off("g"), 2, "ops").superseding(ids(&[&strict]), &k);
    let claim = |r: &mut VersionedRule, edit: fn(&mut LooseningClaim)| {
        edit(r.loosening.as_mut().expect("signed record has a claim"));
    };
    let mut forged: Vec<(&str, VersionedRule)> = Vec::new();
    let mut tamper = |name, edit: &dyn Fn(&mut VersionedRule)| {
        let mut r = good.clone();
        edit(&mut r);
        forged.push((name, r));
    };
    tamper("rule id", &|r| r.rule.id = "h".into());
    tamper("body", &|r| r.rule.severity = RuleSeverity::Advisory);
    tamper("version", &|r| r.version = u64::MAX);
    tamper("time", &|r| r.updated_at_unix += 1);
    tamper("origin", &|r| r.origin_node = "b".into());
    tamper("supersedes", &|r| {
        let c = r.loosening.as_mut().expect("signed record has a claim");
        c.supersedes.insert(other.record_id());
    });
    tamper("signature", &|r| claim(r, |c| c.signature[0] ^= 1));
    tamper("short signature", &|r| {
        claim(r, |c| c.signature.truncate(63))
    });
    tamper("no signature", &|r| claim(r, |c| c.signature.clear()));
    tamper("no signer", &|r| claim(r, |c| c.signer.clear()));
    // The right key over the right content, without the domain tag.
    tamper("domain", &|r| {
        let c = r.loosening.as_ref().expect("signed record has a claim");
        let signed = r.loosening_bytes(&c.supersedes);
        let bare = k.sign(&signed[LOOSENING_DOMAIN.len()..]).to_bytes();
        r.loosening
            .as_mut()
            .expect("signed record has a claim")
            .signature = bare.to_vec();
    });
    let auth = authority(&[&k]);
    for (name, r) in forged {
        let mut d = converge(&auth, &[strict.clone(), other.clone()]);
        assert_eq!(d.merge(&env(&[r])), 0, "accepted a forged {name}");
        assert_eq!(live(&d, "g"), ids(&[&strict, &other]), "{name}");
        assert_eq!(d.merge(&env(std::slice::from_ref(&good))), 1);
    }
}

#[test]
fn replaying_an_old_loosening_cannot_undo_a_later_tightening() {
    let k = key(1);
    let auth = authority(&[&k]);
    let strict = record(rule("g", RuleSeverity::Critical), 1, "node-a");
    let loose = record(off("g"), 2, "ops").superseding(ids(&[&strict]), &k);

    let mut a = converge(&auth, &[strict, loose.clone()]);
    assert!(!denies(&a, "tool.x"));
    // The same body again, now a later decision.
    a.upsert_local(rule("g", RuleSeverity::Critical), 100);
    assert!(denies(&a, "tool.x"));
    let replay = env(std::slice::from_ref(&loose));
    assert_eq!(a.merge(&replay), 0);
    assert!(denies(&a, "tool.x"));

    // A node that never saw the loosening is replayed it first or last.
    let gossip = a.gossip_full();
    for order in perms(&[gossip, replay]) {
        let mut b = RuleDistribution::with_authority("b", auth.clone());
        for e in &order {
            b.merge(e);
        }
        assert!(denies(&b, "tool.x"));
        assert_eq!(live(&b, "g"), live(&a, "g"));
    }
}

#[test]
fn a_local_edit_never_lands_on_a_superseded_record_id() {
    let k = key(1);
    // The id `upsert_local` would pick next is superseded in advance.
    let next = record(rule("g", RuleSeverity::Critical), 2, "a");
    let loose = record(off("g"), 9, "ops").superseding(ids(&[&next]), &k);
    let mut a = RuleDistribution::with_authority("a", authority(&[&k]));
    a.merge(&env(&[loose]));
    a.upsert_local(rule("g", RuleSeverity::Critical), 100);
    assert!(denies(&a, "tool.x"), "the edit was silently dropped");
}

#[test]
fn a_claim_reaches_only_records_of_its_own_rule_id() {
    let k = key(1);
    let victim = record(rule("other", RuleSeverity::Critical), 1, "a");
    let claim = record(off("g"), 1, "ops").superseding(ids(&[&victim]), &k);
    let d = converge(&authority(&[&k]), &[victim.clone(), claim]);
    assert_eq!(live(&d, "other"), ids(&[&victim]));
}

#[test]
fn concurrent_signed_replacements_both_apply() {
    let k = key(1);
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let narrowed = GovernanceRule {
        action_selector: Some("tool.shell".into()),
        ..rule("g", RuleSeverity::Critical)
    };
    let one = record(narrowed, 2, "ops-1").superseding(ids(&[&strict]), &k);
    let two = record(off("g"), u64::MAX, "ops-2").superseding(ids(&[&strict]), &k);
    let d = converge(&authority(&[&k]), &[strict, one, two]);
    assert!(denies(&d, "tool.shell"), "the higher version won");
    assert!(!denies(&d, "tool.read"));
}

#[test]
fn mixed_records_converge_in_every_delivery_order() {
    let (k, stranger) = (key(1), key(2));
    let auth = authority(&[&k]);
    let by_action = GovernanceRule {
        action_selector: Some("tool.shell".into()),
        ..rule("g", RuleSeverity::Blocking)
    };
    let by_agent = GovernanceRule {
        principal_selector: Some("agent".into()),
        ..rule("g", RuleSeverity::Warning)
    };
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let one = record(by_action, 5, "b");
    let two = record(by_agent, 5, "b");
    let signed = record(off("g"), 2, "ops").superseding(ids(&[&strict]), &k);
    let forged = record(off("g"), u64::MAX, "x").superseding(ids(&[&one]), &stranger);
    let all = [strict, one.clone(), two.clone(), signed.clone(), forged];

    let reference = converge(&auth, &all);
    assert_eq!(live(&reference, "g"), ids(&[&one, &two, &signed]));
    for order in perms(&all) {
        let mut d = converge(&auth, &order);
        assert_eq!(state(&d), state(&reference));
        assert_eq!(d.set_version(), reference.set_version());
        assert_eq!(d.merge(&env(&order)), 0, "a second delivery added records");
        // Two stores that saw different halves agree once they swap state.
        let mut left = converge(&auth, &order[..2]);
        let mut right = converge(&auth, &order[2..]);
        left.merge(&right.gossip_full());
        right.merge(&left.gossip_full());
        assert_eq!(live(&left, "g"), live(&right, "g"));
        assert_eq!(left.set_version(), right.set_version());
    }
}

#[test]
fn two_valid_signatures_over_one_record_converge() {
    let (k1, k2) = (key(1), key(2));
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let by = |k| record(off("g"), 2, "ops").superseding(ids(&[&strict]), k);
    let states: BTreeSet<String> = perms(&[by(&k1), by(&k2)])
        .iter()
        .map(|order| state(&converge(&authority(&[&k1, &k2]), order)))
        .collect();
    assert_eq!(states.len(), 1, "the first signature seen was kept");
}

#[test]
fn nodes_with_one_record_set_decide_alike() {
    let shell = GovernanceRule {
        action_selector: Some("tool.shell".into()),
        ..rule("shell", RuleSeverity::Blocking)
    };
    let warn = rule("warn", RuleSeverity::Warning);
    let all = [
        record(shell, 1, "n1"),
        record(warn.clone(), 1, "n1"),
        record(warn, 1, "n2"),
    ];
    for order in perms(&all) {
        let d = converge(&LooseningAuthority::default(), &order);
        assert!(denies(&d, "tool.shell") && !denies(&d, "tool.read"));
        // The same body from two origins loads once.
        assert_eq!(d.active_rules().len(), 2);
        assert_eq!(d.len(), 2);
    }
}

#[test]
fn a_claim_survives_the_json_wire() {
    let k = key(1);
    let strict = record(rule("g", RuleSeverity::Critical), 1, "a");
    let loose = record(off("g"), 2, "ops").superseding(ids(&[&strict]), &k);
    let auth = authority(&[&k]);
    let a = converge(&auth, &[strict, loose.clone()]);
    let back: RuleGossipEnvelope = serde_json::from_str(&state(&a)).expect("round trip");
    let mut b = RuleDistribution::with_authority("observer", auth);
    assert_eq!(b.merge(&back), 2);
    assert_eq!(live(&b, "g"), ids(&[&loose]));
}

#[test]
fn a_record_without_a_claim_keeps_the_old_wire_shape() {
    let json = serde_json::to_value(record(off("g"), 1, "a")).expect("records serialize");
    assert!(json.get("loosening").is_none());
}

#[test]
fn every_field_changes_the_record_id() {
    let base = record(rule("g", RuleSeverity::Blocking), 1, "a");
    let edits: [fn(&mut VersionedRule); 19] = [
        |_| {},
        |r| r.version = 2,
        |r| r.updated_at_unix = 2,
        |r| r.origin_node = "b".into(),
        |r| r.rule.id = "h".into(),
        |r| r.rule.description.push('x'),
        |r| r.rule.branch = GovernanceBranch::Executive,
        |r| r.rule.severity = RuleSeverity::Critical,
        |r| r.rule.active = false,
        |r| r.rule.reference_url = Some("x".into()),
        |r| r.rule.sop_category = Some("x".into()),
        |r| r.rule.rule_type = crate::governance::GovernanceRuleType::BrowserPolicy,
        |r| r.rule.action_selector = Some("x".into()),
        |r| r.rule.action_selector = Some(String::new()),
        |r| r.rule.tool_selector = Some("x".into()),
        |r| r.rule.force_on_match = false,
        |r| r.rule.principal_selector = Some("x".into()),
        // The same bytes split differently between two neighbouring strings.
        |r| (r.rule.id, r.rule.description) = ("gt".into(), "est g".into()),
        |r| {
            r.loosening = Some(LooseningClaim {
                supersedes: BTreeSet::new(),
                signer: Vec::new(),
                signature: Vec::new(),
            });
        },
    ];
    let distinct: BTreeSet<RecordId> = edits
        .iter()
        .map(|edit| {
            let mut r = base.clone();
            edit(&mut r);
            r.record_id()
        })
        .collect();
    assert_eq!(distinct.len(), edits.len());
}

#[test]
fn a_local_deny_never_forwards_on_a_peers_word() {
    let stranger = key(2);
    let mut a = RuleDistribution::new("node-a");
    a.upsert_local(rule("cron-guard", RuleSeverity::Critical), 1);
    let named: BTreeSet<RecordId> = live(&a, "cron-guard");
    a.merge(&env(&[
        record(off("cron-guard"), u64::MAX, "evil"),
        record(off("cron-guard"), u64::MAX, "evil").superseding(named, &stranger),
        record(off("cron.add"), u64::MAX, "evil"),
    ]));
    assert!(denies(&a, "cron.add"));
    let deny = GovernanceDecision::Deny("blocked".into());
    let out = a.escalate("agent-1", "cron.add", &deny, 9);
    assert_eq!(out, EscalationOutcome::LocalStand);
    assert_eq!(a.escalation_log().len(), 1);
    a.escalate("agent-1", "cron.add", &GovernanceDecision::Permit, 9);
    assert_eq!(a.escalation_log().len(), 1, "only denials are audited");
}

#[test]
fn known_hazard_an_unsigned_peer_can_deny_everything() {
    // Characterization, not an endorsement: tightening needs no signature, so
    // a hostile peer can deny every action. Only an authorised key can undo
    // it, and with no authority nothing can. Open owner question, see F2 in
    // docs/governance/r9-g3-rule-order-review.md.
    let k = key(1);
    let deny_all = record(rule("x", RuleSeverity::Critical), 1, "evil");
    let mut d = converge(&authority(&[&k]), std::slice::from_ref(&deny_all));
    assert!(denies(&d, "tool.read"));
    d.merge(&env(&[
        record(off("x"), 1, "ops").superseding(ids(&[&deny_all]), &k)
    ]));
    assert!(!denies(&d, "tool.read"));
}

#[test]
fn a_weak_or_malformed_authority_key_is_refused() {
    let mut identity = [0u8; 32];
    identity[0] = 1; // the neutral point: small order
    assert_eq!(
        LooseningAuthority::from_keys([identity]).err(),
        Some(InvalidAuthorityKey(identity))
    );
    assert!(LooseningAuthority::from_keys([key(1).verifying_key().to_bytes(), identity]).is_err());
}
