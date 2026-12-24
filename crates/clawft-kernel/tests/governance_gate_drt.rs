//! Differential random testing of `GovernanceGate` with an operator exemption
//! against `gateFixed` (`formal/WeftGov/Exempt.lean`), board card 9306d28b.
//!
//! The same vector file as `governance_drt.rs`. Both places the gate applies a
//! grant are exercised: `check_detailed` and `check`. A second run replaces the
//! `"effect"` entry with malformed and partial ones (card 664c81f2).

use clawft_kernel::gate::{GateBackend, GateDecision, GovernanceGate};
use clawft_kernel::{GovernanceRequest, GovernanceRule};

#[path = "support/drt_cases.rs"]
mod drt_cases;
#[path = "support/drt_effects.rs"]
mod drt_effects;
#[path = "support/drt_rules.rs"]
mod drt_rules;
#[path = "support/drt_vectors.rs"]
mod drt_vectors;
#[path = "support/g0_domain.rs"]
mod g0_domain;

use drt_cases::{Case, case_at};
use drt_effects::{effect_for, malformed};
use drt_rules::{ACTION, THRESHOLD, code, engine_verdict};
use drt_vectors::{G0_EVALUATIONS, Vectors, bad_blocks, vectors};
use g0_domain::{permutations, requests, rule_sets};

fn context_of(request: &GovernanceRequest) -> serde_json::Value {
    let mut ctx = serde_json::Map::new();
    for (k, v) in &request.context {
        ctx.insert(k.clone(), v.clone().into());
    }
    let effect = serde_json::to_value(&request.effect).expect("effect serialises");
    ctx.insert("effect".into(), effect);
    ctx.into()
}

/// The gate's verdict digit, with `exempted` granted by the operator. `check`
/// and `check_detailed` must agree on it.
fn gate_verdict(
    human: bool,
    rules: &[GovernanceRule],
    request: &GovernanceRequest,
    exempted: &str,
) -> u8 {
    let ctx = context_of(request);
    gate_verdict_in(human, rules, request, exempted, &ctx)
}

/// [`gate_verdict`] with the gate context given by the caller.
fn gate_verdict_in(
    human: bool,
    rules: &[GovernanceRule],
    request: &GovernanceRequest,
    exempted: &str,
    ctx: &serde_json::Value,
) -> u8 {
    let gate = rules.iter().cloned().fold(
        GovernanceGate::new(THRESHOLD, human).exempt_action(exempted),
        GovernanceGate::add_rule,
    );
    let detailed = gate
        .check_detailed(&request.agent_id, &request.action, ctx)
        .expect("the governance gate reports details");
    let verdict = code(&detailed.decision);
    let checked = match gate.check(&request.agent_id, &request.action, ctx) {
        GateDecision::Permit { .. } => 0,
        GateDecision::Defer { .. } => 2,
        GateDecision::Deny { .. } => 3,
        other => panic!("gate decision the model does not know: {other:?}"),
    };
    // `check` has no warning arm: a permit with a warning is a permit.
    let want = if verdict == 1 { 0 } else { verdict };
    assert_eq!(checked, want, "check and check_detailed disagree");
    verdict
}

fn exempted(case: &Case) -> &'static str {
    if case.exempt == 1 {
        ACTION
    } else {
        "tool.other"
    }
}

fn real(c: &Case) -> u8 {
    gate_verdict(c.human == 1, &c.rules(), &c.request(), exempted(c))
}

/// The real gate's verdict for `c` with `effect` as the context entry.
fn with_effect(c: &Case, effect: Option<serde_json::Value>) -> u8 {
    let request = c.request();
    let mut ctx = context_of(&request);
    let entries = ctx.as_object_mut().expect("the context is an object");
    match effect {
        Some(effect) => entries.insert("effect".into(), effect),
        None => entries.remove("effect"),
    };
    gate_verdict_in(c.human == 1, &c.rules(), &request, exempted(c), &ctx)
}

/// The old reading, where an unreadable effect was zero.
fn unreadable_reads_as_zero(c: &Case) -> u8 {
    let effect = effect_for(c).filter(|_| c.effect != 2);
    with_effect(c, effect)
}

/// `gateCurrent`, the F1 hazard, built on the real engine: the grant overrides
/// every block, hard or not.
fn exemption_beats_everything(c: &Case) -> u8 {
    let engine = engine_verdict(c.human == 1, &c.rules(), &c.request());
    if c.exempt == 1 && engine >= 2 {
        0
    } else {
        engine
    }
}

#[test]
fn gate_gold_slice_matches_the_model() {
    let v = vectors();
    for (i, enc, want) in &v.gold {
        let c = case_at(v.seed, *i);
        assert_eq!(&c.encode(), enc, "PRNG or encoding drift at case {i}");
        assert_eq!(
            real(&c),
            want[1],
            "case {i} ({enc}): model and gate disagree"
        );
    }
}

#[test]
fn gate_matches_gate_fixed_on_the_g0_domain() {
    let v: Vectors = vectors();
    let (mut evaluations, mut mismatches, mut first) = (0usize, 0usize, None);
    for (set, rules) in rule_sets() {
        let orders = permutations(&rules);
        for human in [false, true] {
            for (name, req) in requests() {
                let key = (set.to_owned(), human, name.to_owned());
                let [open, granted] = v.g0[&key];
                for order in &orders {
                    let got = [
                        gate_verdict(human, order, &req, "tool.other"),
                        gate_verdict(human, order, &req, &req.action),
                    ];
                    evaluations += 1;
                    if got != [open, granted] {
                        mismatches += 1;
                        first.get_or_insert_with(|| {
                            format!("{key:?}: model {:?}, rust {got:?}", [open, granted])
                        });
                    }
                }
            }
        }
    }
    println!("DRT gate g0 evaluations={evaluations} x2 mismatches={mismatches}");
    assert_eq!(evaluations, G0_EVALUATIONS);
    assert_eq!(mismatches, 0, "first: {first:?}");
}

#[test]
fn gate_matches_gate_fixed_on_random_cases() {
    let v = vectors();
    let bad = bad_blocks(&v, 1, v.blocks.len(), real);
    println!("DRT gate random cases={} bad_blocks={}", v.cases, bad.len());
    assert!(
        bad.is_empty(),
        "model and gate disagree in blocks {bad:?} of {} cases each",
        v.block_size
    );
}

#[test]
fn harness_catches_an_exemption_that_overrides_a_hard_deny() {
    let v = vectors();
    let bad = bad_blocks(&v, 1, 4, exemption_beats_everything);
    assert_eq!(
        bad,
        vec![0, 1, 2, 3],
        "every sampled block should expose F1"
    );
}

#[test]
fn gate_matches_gate_fixed_with_malformed_and_partial_effects() {
    let v = vectors();
    let bad = bad_blocks(&v, 1, v.blocks.len(), |c| with_effect(c, effect_for(c)));
    println!(
        "DRT gate malformed-effect cases={} bad_blocks={}",
        v.cases,
        bad.len()
    );
    assert!(
        bad.is_empty(),
        "model and gate disagree in blocks {bad:?} of {} cases each",
        v.block_size
    );
}

#[test]
fn every_malformed_shape_gets_the_over_threshold_verdict() {
    let v = vectors();
    let mut checked = 0usize;
    for (i, enc, want) in &v.gold {
        let c = case_at(v.seed, *i);
        if c.effect != 2 {
            continue;
        }
        for shape in malformed() {
            let got = with_effect(&c, Some(shape.clone()));
            assert_eq!(got, want[1], "case {i} ({enc}) with effect {shape}");
            checked += 1;
        }
    }
    assert!(checked > 0, "the gold slice has no over-threshold case");
}

#[test]
fn harness_catches_an_unreadable_effect_read_as_zero() {
    let v = vectors();
    let bad = bad_blocks(&v, 1, 4, unreadable_reads_as_zero);
    assert_eq!(
        bad,
        vec![0, 1, 2, 3],
        "every sampled block should expose the fail-open reading"
    );
}
