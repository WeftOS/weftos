# What the proofs in `formal/` do NOT cover

"Proved" means "proved against this Lean model". Read this list before quoting a theorem.
Source plan: `docs/research/lean-governance-proofs-2026-12-08.md` (§7). Card: board `616b9f15`.

## Model-to-code gap
- The Lean model is **hand-written**, not extracted from the Rust. It is tied to the rule loop and
  decision table of `GovernanceEngine::evaluate_flagged` (`crates/clawft-kernel/src/governance.rs`;
  `evaluate` and `evaluate_for_caller` delegate to it) by differential random testing
  (`crates/clawft-kernel/tests/governance_drt.rs` and `governance_gate_drt.rs`, verdict kind only),
  and to `RuleDistribution::merge` by `rule_merge_drt.rs` (one rule id, up to six records and nine
  deliveries per case), and to `governance_overlay::merge` by `overlay_merge_drt.rs`.
- DRT is testing, not proof. Its random cases use one request shape (a browser agent spawn with a
  binding-thread mismatch, three effect levels), at most 8 rules, no learned scorer, no rate limit.
  It does not test `apply_browser_policy_rule` / `apply_binding_thread_rule` / selector matching
  beyond the variants needed to make each boolean true or false.
- A Rust change to the engine or the merge can silently diverge from the model. Rebuild the proofs and rerun
  DRT on every commit that touches `governance.rs`, `rule_distribution.rs`, `gate.rs`,
  `governance_overlay.rs`.

## Abstractions in the verdict model (`WeftGov/Verdict.lean`)
| Abstracted | Rust | Consequence |
|---|---|---|
| selector filtering | `rule.selectors_match(request)` | the theorems of `Verdict`, `Merge` and `Exempt` hold for the rules AFTER filtering; `Overlay.lean` models the filter itself |
| browser / binding predicates | `apply_browser_policy_rule`, `apply_binding_thread_rule` | one boolean `pred` per rule; what makes it fire is unproved |
| risk threshold | `magnitude > self.risk_threshold`, `f64`, optional learned `GovernanceScorerModel` | one boolean `thr`; floats and the scorer are outside the proofs |
| `Critical` severity | treated like `Blocking` by every arm | merged into `Sev.blocking` |
| decision text | `blocking_reason` is **order dependent by design** ("first blocking rule supplies the text", binding-thread canonical reason) | the theorems cover the decision KIND only, never the reason string |
| `Vec` of active rules | `self.active_rules()` | a list without ids; order and duplicates are proved irrelevant (`evaluate_ext`) |

## Not modelled at all
- Rate limiting / per-principal and per-peer quota (WEFT-148; a quota miss is a `Deny`).
- `evaluate_in_environment` (can only tighten to `Deny`; monotone, add later).
- `GovernanceGate` chain logging, `TileZeroGate`, permit tokens.
- The overlay runtime around the merge (`overlay_runtime.rs`, `overlay_trust.rs`): signatures, version pins, reload, gate swap.
- Concurrency, the mesh transport, key material.

## Merge model (`WeftGov/Merge.lean`)
- A record id is a `Nat` **assumed to determine the record**. In Rust it is SHA-256 over a canonical,
  length-prefixed encoding; collision resistance and the encoding's injectivity are assumed here and
  only unit-tested there (`every_field_changes_the_record_id`).
- Signature validity and signer authorisation are one boolean `sigOk`. Ed25519, key custody and who
  is in the set are outside the proofs. Convergence holds between nodes with the **same** authorised
  set; a node with fewer keys stays stricter.
- One rule id. The Rust keeps ids apart, so a claim cannot reach another rule id (unit-tested).
- `Store.rules` maps every live id to a rule. The differential test drops inactive and unselected
  records instead (`Store.rules?`); `evaluate_rules?_eq` proves the two give the same verdict.
- `mixed_unauthorised_never_loosens` compares a delivery against the signed traffic alone. It does not
  say the signed traffic itself tightens: an authorised signature can loosen.
- `unauthorised_never_loosens` is about the merge. It says nothing about a deny that a hostile peer
  adds (any unsigned peer can tighten), about records that never arrive, or about memory: records are
  never dropped.
- At the gate the theorem covers refusals, not the warning label: a grant on an exempted action turns
  a deny into a plain permit, so an added blocking rule can remove a warning (`gate_grant_erases_warning`).
- `escalate` is not modelled. It never forwards; a local deny stands (unit-tested).

## Overlay merge (`WeftGov/Overlay*.lean`, A3)

### Fixed
- **A3-1: an overlay could loosen a parent deny into an escalation** (board card `8c9a26e0`, fixed).
  `merge` (`governance_overlay.rs`, the loop under "Review M1") skipped every parent rule tagged
  `OVERLAY_APPROVAL_TAG`, whatever its kind, while the engine honours that tag on GENERAL rules only.
  It now keeps the tag only on a `General` rule (`hardenFixed`), and `overlay_merge_tightens` holds
  with no hypothesis. The old step is kept as `hardenOld` / `mergeOld`;
  `overlay_mergeOld_can_loosen` shows that it loosened, and `overlay_merge_drt.rs` catches it as a
  mutant. Rust: `raising_human_approval_keeps_a_tagged_parent_deny`.
- **Unnamed approvals in two overlays collided** (fixed). A parent merged from an overlay already
  holds `overlay.approval[i]`, so a second overlay with an unnamed approval was refused as an id
  collision and the project kernel could not boot. The merge now takes `overlay.approval[i]#2`,
  `#3` and so on (`unnamed_approval_id`, `freeApprovalId`). No id of a merge that was accepted
  before changes. That the Rust loop and the model's bounded search agree is checked by
  `overlay_merge_drt.rs`, not proved.

### Open defect found by the model (Rust not changed)
- **A3-2: `effective_hash` depends on some listing orders.** Generated rule ids carry a position:
  `id[n]` for the n-th glob of an entry, `overlay.approval[i]` for the i-th approval entry without an
  id (with a `#n` suffix when the parent holds it). Reordering those moves `effective_hash` (the chain's `rule_hash`) although `overlay_hash`
  stays the same. Not a loosening. Rust:
  `effective_hash_ignores_the_order_of_globs_and_unnamed_approvals` (ignored, fails).

### What the theorems do and do not say
- `overlay_merge_tightens` compares two engines given the same request, score and agent. It has no
  hypothesis on the parent or the overlay. Strictness is
  Deny > EscalateToHuman > PermitWithWarning > Permit.
- `overlay_merge_tightens_gate` assumes the same operator exemptions on both sides and covers refusals,
  not the warning label.
- "Parent alone" means the signed parent policy as the merge reads it, with the engine defaults for
  absent limits. That the policy equals what the user daemon runs is not proved.
- **The overlap refusal is a diagnostic, not the safety property.** An accepted approval glob shares no
  action with a parent deny that `parent_view` sees (active, blocking, `force_on_match`, general,
  no tool selector, a non-empty action selector). It does not see an empty or absent action selector,
  a tool selector, a threshold-only rule, or a browser or binding-thread rule, so such overlays are
  accepted (`overlap_check_misses_denies`). The parent's deny still stands (`parent_deny_stands`).
  It ignores principals, so it can also refuse an overlap that no request could hit.
- **The overlay theorems cover the engine and `GovernanceGate`, not `WorkloadGate`.** `WorkloadGate`
  (`workload_governance/gate.rs`) reads the same merged rules differently: a rule in the workload
  default-deny category is left out of its engine and applies only when no workload permit matches.
  The model has neither permits nor that category, so nothing here says what a merge does to a
  workload decision. Hardening the default deny like any other rule made it refuse every
  `workload.*` action, permit or not; the merge now tags it `OVERLAY_DEFAULT_DENY_TAG`, which the
  engine treats as a hard deny and `WorkloadGate` as the default deny. Covered by
  `governance_overlay_workload_tests` only.

### Abstractions
| Abstracted | Rust | Consequence |
|---|---|---|
| thresholds and score | `f64`, `GovernanceScorerModel` | IEEE-754 bit patterns of non-negative numbers, compared as `Nat`; an unreadable or non-finite score (`none`) is over every threshold, as in the engine, and a negative one exceeds nothing. `-0.0` is read as `0.0`. How the score is computed is outside, but it must be the same on both sides |
| strings | UTF-8 `str` | lists of characters; same equality and prefixes |
| browser / binding predicates | `apply_browser_policy_rule`, `apply_binding_thread_rule` | any function of kind, id, description and request; the merge changes none of these |
| `tool` selector input | `context["tool"]`, else `context["gate_action"]` | one resolved string |
| refusals | `OverlayError` | accepted or refused; which error is reported is not modelled |
| parse errors, `schema`, unknown keys | `OverlayFile::from_toml`, `extra` | one boolean `wellFormed`; that serde rejects unknown nested keys is not modelled |
| hashes | canonical JSON, SHA-256 | arbitrary functions, so `effectiveHash_perm` is about order only: nothing is claimed about collisions or about the hash covering every field |
| limits | `max_processes`, `spawn_budget` | proved to go down in the merge result; that the kernel enforces them (`Prepared::apply_limits`) is not |

The differential test draws at most 4 parent rules, 2 deny and 2 approval entries with 1-2 globs from
fixed tables, and requests from a browser with a binding mismatch only. It does not draw Unicode,
long principals or a learned scorer.

## Exemption model (`WeftGov/Exempt.lean`)
- **F1 is fixed** (card `9306d28b`): `gate.rs` implements `gateFixed`, checked by differential test
  `governance_gate_drt.rs` at both places a grant applies. `gateCurrent` is the old behaviour.
- **Not in the model: rate limiting.** A quota refusal (per principal or per peer) happens before
  any rule runs, and `gate.rs` never lets an exemption override it (card `bb0ecb37`). The model has
  no quota, so `gateFixed` neither states nor contradicts this; it is covered by the unit tests
  `an_operator_exemption_never_overrides_the_rate_limit` and
  `a_rate_limited_grant_cannot_slip_past_a_hard_deny`.

## Behaviour outside the model (review, 2026-12-23)
- **An unreadable effect counts as over the threshold** (board card `664c81f2`, fixed). The model
  takes `thr` as given and says nothing about how Rust derives it. In Rust a PRESENT
  `context["effect"]` that is not an object, or a present dimension that is not a number (`null`
  included), is read as NaN; a NaN or infinite dimension makes the engine treat the score as over
  every threshold (learned scorer included), and a binding-thread rule treats an unreadable
  `security` as a mismatch. An ABSENT effect or dimension is still zero, because in-tree producers
  send partial objects. `http_api::extract_effect_vector` reads its keys the same way. Tested by
  `gate_effect_tests` and by the malformed-effect run in `governance_gate_drt.rs`.
  Still open: **unknown keys inside `effect` are ignored**, so `{"rsik": 0.9}` reads as zero; and a
  NaN `risk_threshold` set by a non-overlay caller is not rejected at construction, so no finite
  score is over it.
- **An overlay can add hard denies to parent rules.** When an overlay raises
  `limits.human_approval_required` and the parent had not, `governance_overlay::merge` replaces the
  `sop_category` of every parent Blocking / Critical rule, of every kind, except a General approval
  rule, with `OVERLAY_DENY_TAG` (`OVERLAY_DEFAULT_DENY_TAG` for the workload default deny; the model
  has one hard-deny tag for both). F1 therefore also cancels operator exemptions for those rules: the child
  gate refuses an exempted action that such a rule fires on, where the parent's gate would grant it.
  Tightening only (`overlay_merge_tightens_gate`); `hardenFixed` in `Overlay.lean` says which rules get the tag.
- **The hard-deny tags are unauthenticated.** `OVERLAY_DENY_TAG` and `OVERLAY_DEFAULT_DENY_TAG` are
  plain strings in `GovernanceRule::sop_category`. `RuleDistribution::merge` accepts an unsigned record with any tag
  (signatures only gate superseding). An unsigned gossip record carrying it on a blocking rule makes a
  gate that loads it refuse a matching action despite an exemption. Tightening only, but any peer whose
  records are merged can cancel an operator grant. No in-tree code outside the module and its tests
  builds or receives a `RuleGossipEnvelope` today, so this applies once a transport is wired up.

## Chain model (`WeftGov/ChainEvent.lean`, `Chain.lean`, `ChainReplica.lean`)

### Open defects found by the model (2026-12-23)
Each has a failing `#[ignore]` test in `crates/clawft-kernel/tests/chain_replica_gaps.rs`. Source lines
are at `25aa01144`. When one is fixed: remove the `#[ignore]`, change the model, regenerate the vectors.

| | Defect | Where | Effect |
|---|---|---|---|
| C1 | The hash covers `timestamp.timestamp()`, whole seconds, although `ChainEvent::hash` and `compute_event_hash` say it covers all fields | `chain.rs:456` | a relay, or anyone who can edit the JSON chain file, changes the sub-second time of a signed event undetected; equal heads do not mean equal timestamps |
| C2 | `idempotency_key` is outside the hash (documented) but is taken from the peer (not documented) | kept at `chain.rs:2209`, read at `1627` | a planted key makes the receiver's `append_idempotent` return the peer's event and drop its own. No production caller of `append_idempotent` today |
| C3 | `source` and `kind` may contain NUL, the separator byte | `chain.rs:452`, `454`; no check at any door | one signature covers two different `(source, kind)` splits, so nodes can hold different events under one head hash |
| C4 | `chain` / `pq.cutover` is folded as authority from any event but is on neither reserved list | `chain.rs:274`, `296`, folded at `193` and `2577` | a replicated marker makes a node without an ML-DSA-65 key refuse every later `save_to_rvf`. An honest dual-signing peer's own marker does the same |
| C5 | `verify_integrity` checks neither consecutive sequences nor one chain id | `chain.rs:2322` | `from_events` and the file loaders accept a log with a hole or with mixed chains. `Sound` is then false at the start, and no theorem about the log applies |
| C6 | a `Some(Value::Null)` payload hashes as `null` but reads back as `None` | `chain.rs:410` | an event the node wrote itself no longer verifies: the saved chain does not load and the event never replicates |
| C7 | the payload hash is over re-serialised JSON, and `serde_json` without `float_roundtrip` parses some floats one step off | `chain.rs:410`; `chain_wal.rs:172`; `mesh_runtime.rs:1716`, `1725` | 96 of 1,000 ordinary scores are refused in replication. The write-ahead log is JSON as well: after a restart that replays such an event, the node refuses its own log and boot fails (`boot.rs:1437`) |

C1 to C3 are theorems too (`uncovered_fields_are_free`, `proof_ignores_uncovered_fields`,
`nul_moves_the_boundary`): they describe the code as it is. `equal_head_equal_history` therefore speaks of
`covered` fields and takes `NulFree` as a hypothesis the kernel does not enforce. Without `NulFree`,
`only_the_boundary_is_ambiguous` shows the split between source and kind is the only thing that can move.

### Assumed
- `NoCollision` for SHAKE-256, and `Unforgeable` for Ed25519 / ML-DSA-65. Both are hypotheses of the
  theorems that need them. Key resolution, pinning and the downgrade rule are one abstract check.
- The chain starts `Sound`. `ChainManager::new` gives that; `from_events` and the loaders do not (C5).
- Payload equality needs that the canonical JSON determines the value and is stable; C6 and C7 show it is not
  stable across a round trip. The vectors use small integer payloads only.

### Not covered
- **Which names ought to be reserved.** The theorem is about the two lists as written. C4 was found by
  reading the folds of `cutover_in_events`; the other components that fold chain events were not all audited.
  `KERNEL_SOURCES` (`governance` and others) are accepted from peers by design.
- `attach_wal`, checkpoints and their signatures, witness entries, `append_idempotent`, subscribers.
- `payloadHash` and `eventHash` refusals of `append_replica_verified`: `verify_batch` always refuses first,
  so no public door reaches them and the differential test never sees them.
- A batch can apply part of itself before it stops: at a reserved event by design.
- Sequence `u64::MAX`: replication saturates there (modelled); a local append adds 1 unchecked (excluded by
  `sound_localAppend`).
- Availability. Nothing says an honest event is accepted, only what an accepted one satisfies. A node whose
  chain has forked stays behind for ever.
- Concurrency: each append is one step, because the Rust holds the chain lock across it.

## Limits found by the second review of A3 and A4 (2026-12-24)
- **The overlay theorems cover `GovernanceEngine` and the governance gate only.** The model's `Tag` has
  no `workload.default_deny`, so neither the proofs nor the differential test see `WorkloadGate`. An
  overlay that requires human approval currently makes that gate refuse every place and stop.
- **Unnamed approvals in the user and project overlays collide** (`IdCollision overlay.approval[0]`).
- **A reload does not reach everything.** A tightened overlay does not rebuild the inference workload
  gate, and no rebuild of the cogbus policy snapshot was found, until restart.
- **`effective_hash` also moves** when only the letter case of an entry id changes (`overlay_hash` does not).
- **`reserved_never_replicated` is about the reserved lists, which are incomplete.** Replicated events are
  also believed by the client-store gate (`store.client.gate.*`, can grant Admin), placement
  `config.set`, any payload carrying `tree_root_hash`, and `spatial_bvh` `bvh.*`. The theorem does not
  mean "no authority event is replicated".
- **Replication is not wired in production:** `set_chain_replication` is called only from tests.
- **A replicated batch is not one step.** `mesh_runtime.rs` verifies once and takes the chain lock per
  event, so a local append in between leaves part of the batch applied.

## Trust base
Lean kernel (mitigated by a multi-kernel check, Phase 1 criterion 2), the theorem STATEMENTS and
definitions (need a second reviewer against `docs/governance/r9-g3-rule-order-review.md`), the
model-to-code link above, and the axioms `propext`, `Quot.sound`, `Classical.choice` only
(`tools/axiom-audit.sh` enforces this over every declaration of the library, rejects project `axiom`s
and bans `sorry` / `native_decide`). The audit reads the compiled files Lake produced; it does not
replay them through a second kernel.
