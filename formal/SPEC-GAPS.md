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
- Chain linking, fork refusal, reserved sources — plan target A4.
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

### Open defects found by the model (Rust not changed)
- **A3-1: an overlay can loosen a parent deny into an escalation.** `merge` (`governance_overlay.rs`,
  the loop under "Review M1") skips every parent rule tagged `OVERLAY_APPROVAL_TAG`, whatever its
  kind. The engine honours that tag on GENERAL rules only; a blocking `BrowserPolicy` or
  `BindingThread` rule with it is an ordinary block, so the parent alone denies. When the overlay
  sets `human_approval_required = true` and the parent had not, that rule stays soft and the verdict
  becomes `EscalateToHuman`. Case: parent rule `BP-002` (browser policy, blocking, approval tag), no
  limits; overlay `[limits] human_approval_required = true`; a browser asks for `tool.agent_spawn`.
  Lean: `overlay_merge_can_loosen`. Rust: `raising_human_approval_keeps_a_tagged_parent_deny`
  (ignored, fails). No in-tree code outside tests builds such a rule, but the tag is a free string and
  neither `verify_parent_policy` nor `merge` refuses it. Fix: keep the tag only when `rule_type` is
  `General` (`hardenFixed`; `overlay_mergeFixed_tightens` then holds with no hypothesis). After the
  fix, define `merge` as `mergeWith hardenFixed` and regenerate the vectors, which otherwise fail.
- **A3-2: `effective_hash` depends on some listing orders.** Generated rule ids carry a position:
  `id[n]` for the n-th glob of an entry, `overlay.approval[i]` for the i-th approval entry without an
  id. Reordering those moves `effective_hash` (the chain's `rule_hash`) although `overlay_hash`
  stays the same. Not a loosening. Rust:
  `effective_hash_ignores_the_order_of_globs_and_unnamed_approvals` (ignored, fails).

### What the theorems do and do not say
- `overlay_merge_tightens` compares two engines given the same request, score and agent. `Safe` is
  its only hypothesis: if the overlay raises the human-approval flag, no blocking browser or
  binding-thread rule of the parent carries the approval tag. Strictness is
  Deny > EscalateToHuman > PermitWithWarning > Permit.
- `overlay_merge_tightens_gate` assumes the same operator exemptions on both sides and covers refusals,
  not the warning label.
- "Parent alone" means the signed parent policy as the merge reads it, with the engine defaults for
  absent limits. That the policy equals what the user daemon runs is not proved.
- **The overlap refusal is a diagnostic, not the safety property.** An accepted approval glob shares no
  action with a parent deny that `parent_view` sees (active, blocking, `force_on_match`, general,
  no tool selector, a non-empty action selector). It does not see an empty or absent action selector,
  a tool selector, a threshold-only rule, or a browser or binding-thread rule, so such overlays are
  accepted (`overlap_check_misses_denies`). The parent's deny still stands (`parent_deny_stands`,
  under `Safe`). It ignores principals, so it can also refuse an overlap that no request could hit.

### Abstractions
| Abstracted | Rust | Consequence |
|---|---|---|
| thresholds and score | `f64`, `GovernanceScorerModel` | IEEE-754 bit patterns of non-negative numbers, compared as `Nat`; a NaN or negative score exceeds nothing. `-0.0` is read as `0.0`. How the score is computed is outside, but it must be the same on both sides |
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
  `sop_category` of every parent Blocking / Critical rule that is not an approval rule, of every kind,
  with `OVERLAY_DENY_TAG`. F1 therefore also cancels operator exemptions for those rules: the child
  gate refuses an exempted action that such a rule fires on, where the parent's gate would grant it.
  Tightening only (`overlay_merge_tightens_gate`); `harden` in `Overlay.lean` says which rules get the tag.
- **The hard-deny tag is unauthenticated.** `OVERLAY_DENY_TAG` is a plain string in
  `GovernanceRule::sop_category`. `RuleDistribution::merge` accepts an unsigned record with any tag
  (signatures only gate superseding). An unsigned gossip record carrying it on a blocking rule makes a
  gate that loads it refuse a matching action despite an exemption. Tightening only, but any peer whose
  records are merged can cancel an operator grant. No in-tree code outside the module and its tests
  builds or receives a `RuleGossipEnvelope` today, so this applies once a transport is wired up.

## Trust base
Lean kernel (mitigated by a multi-kernel check, Phase 1 criterion 2), the theorem STATEMENTS and
definitions (need a second reviewer against `docs/governance/r9-g3-rule-order-review.md`), the
model-to-code link above, and the axioms `propext`, `Quot.sound`, `Classical.choice` only
(`tools/axiom-audit.sh` enforces this over every declaration of the library, rejects project `axiom`s
and bans `sorry` / `native_decide`). The audit reads the compiled files Lake produced; it does not
replay them through a second kernel.
