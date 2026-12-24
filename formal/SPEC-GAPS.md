# What the proofs in `formal/` do NOT cover

"Proved" means "proved against this Lean model". Read this list before quoting a theorem.
Source plan: `docs/research/lean-governance-proofs-2026-12-08.md` (§7). Card: board `616b9f15`.

## Model-to-code gap
- The Lean model is **hand-written**, not extracted from the Rust. It is tied to the rule loop and
  decision table of `GovernanceEngine::evaluate_flagged` (`crates/clawft-kernel/src/governance.rs`;
  `evaluate` and `evaluate_for_caller` delegate to it) by differential random testing
  (`crates/clawft-kernel/tests/governance_drt.rs` and `governance_gate_drt.rs`, verdict kind only),
  and to `RuleDistribution::merge` by `rule_merge_drt.rs` (one rule id, up to six records and nine
  deliveries per case).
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
| selector filtering | `rule.selectors_match(request)` | proofs hold for the rules AFTER filtering; the filter itself is unproved |
| browser / binding predicates | `apply_browser_policy_rule`, `apply_binding_thread_rule` | one boolean `pred` per rule; what makes it fire is unproved |
| risk threshold | `magnitude > self.risk_threshold`, `f64`, optional learned `GovernanceScorerModel` | one boolean `thr`; floats and the scorer are outside the proofs |
| `Critical` severity | treated like `Blocking` by every arm | merged into `Sev.blocking` |
| decision text | `blocking_reason` is **order dependent by design** ("first blocking rule supplies the text", binding-thread canonical reason) | the theorems cover the decision KIND only, never the reason string |
| `Vec` of active rules | `self.active_rules()` | a list without ids; order and duplicates are proved irrelevant (`evaluate_ext`) |

## Not modelled at all
- Rate limiting / per-principal and per-peer quota (WEFT-148; a quota miss is a `Deny`).
- `evaluate_in_environment` (can only tighten to `Deny`; monotone, add later).
- `GovernanceGate` chain logging, `TileZeroGate`, permit tokens.
- Overlay merge (`governance_overlay.rs` `merge`, tighten-only) — plan target A3.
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

## Exemption model (`WeftGov/Exempt.lean`)
- **F1 is fixed** (card `9306d28b`): `gate.rs` implements `gateFixed`, checked by differential test
  `governance_gate_drt.rs` at both places a grant applies. `gateCurrent` is the old behaviour.
- **Not in the model: rate limiting.** A quota refusal happens before any rule runs. `gate.rs` lets
  an exemption override it, as before, EXCEPT when any active blocking hard-deny rule selects the
  request (whatever its effect threshold or predicate would have said). That is stricter than
  `gateFixed` and covered only by the unit test `a_rate_limited_grant_cannot_slip_past_a_hard_deny`.

## Behaviour outside the model (review, 2026-12-23)
- **An unreadable effect reads as zero** (board card `664c81f2`). `GovernanceGate::extract_effect`
  (`gate.rs`) deserialises `context["effect"]` with `.ok().unwrap_or_default()`, so one wrong-typed
  dimension turns the whole vector into zeros. A NaN dimension behaves likewise without a learned
  scorer: `magnitude > risk_threshold` is false (JSON cannot carry NaN; it would come from code that
  builds the `EffectVector`). The model takes `thr` as given, so no theorem notices. General rules
  without `force_on_match` then do not fire, and a binding-thread rule, which reads the effect, can
  miss too. `http_api::extract_effect_vector` likewise reads an unreadable key as `0.0`.
- **An overlay can add hard denies to parent rules.** When an overlay raises
  `limits.human_approval_required` and the parent had not, `governance_overlay::merge` replaces the
  `sop_category` of every parent Blocking / Critical rule that is not an approval rule, of every kind,
  with `OVERLAY_DENY_TAG`. F1 therefore also cancels operator exemptions for those rules: the child
  gate refuses an exempted action that such a rule fires on, where the parent's gate would grant it.
  Tightening only. The overlay merge is not modelled, so no theorem says which rules carry the tag.
- **The hard-deny tag is unauthenticated.** `OVERLAY_DENY_TAG` is a plain string in
  `GovernanceRule::sop_category`. `RuleDistribution::merge` accepts an unsigned record with any tag
  (signatures only gate superseding). An unsigned gossip record carrying it on a blocking rule makes a
  gate that loads it refuse a matching action despite an exemption. Tightening only, but any peer whose
  records are merged can cancel an operator grant. No in-tree code outside the module and its tests
  builds or receives a `RuleGossipEnvelope` today, so this applies once a transport is wired up.

## Chain model (`WeftGov/ChainEvent.lean`, `ChainNames.lean`, `Chain.lean`, `ChainReplica.lean`)

**Chain replication is not wired in production.** `set_chain_replication` and
`handle_chain_sync_outcome` are called only by tests, so what follows about peers describes the code,
not a running node.

### Open defects found by the model (2026-12-23)
Each has a failing `#[ignore]` test in `crates/clawft-kernel/tests/chain_replica_gaps.rs`. Source lines
are at `25aa01144`. When one is fixed: remove the `#[ignore]`, change the model, regenerate the vectors.

| | Defect | Where | Effect |
|---|---|---|---|
| C1 | The hash covers `timestamp.timestamp()`, whole seconds, although `ChainEvent::hash` and `compute_event_hash` say it covers all fields | `chain.rs:456` | a relay, or anyone who can edit the JSON chain file, changes the sub-second time of a signed event undetected; equal heads do not mean equal timestamps |
| C5 | `verify_integrity` checks neither consecutive sequences nor one chain id | `chain.rs:2322` | `from_events` and the file loaders accept a log with a hole or with mixed chains. `Sound` is then false at the start, and no theorem about the log applies |
| C7 | the payload hash is over re-serialised JSON, and `serde_json` without `float_roundtrip` parses some floats one step off | `chain.rs:410`; `chain_wal.rs:172`; `mesh_runtime.rs:1716`, `1725` | 96 of 1,000 ordinary scores are refused in replication. The write-ahead log is JSON as well: after a restart that replays such an event, the node refuses its own log and boot fails (`boot.rs:1437`) |

### Fixed

| | Defect | Fix | Behaviour now |
|---|---|---|---|
| C2 | a peer's `idempotency_key`, outside the hash, was stored, so a planted key made `append_idempotent` return the peer's event and drop its own | replication stores the event without a key. `replication_cannot_swallow_an_append`; `planted_key_swallows_an_append` is the old rule | no de-duplication across nodes by a replicated key. A key planted before the fix and still in a JSON chain file or write-ahead log cannot be told from the node's own (RVF files drop all keys) |
| C3 | `source` and `kind` could contain NUL, the byte that separates them in the hash, so one signature covered two splits | replication refuses such a name (`NulInName`), local appends replace NUL with U+FFFD, the caller doors refuse it. `run_nulFree`, `localAppend_nulFree`; `nul_splits_one_head` is the old rule | the hash format is unchanged and the loaders check no names, so stored chains load as before. A stored event that already has a NUL no longer replicates, and the peer's batch fails there |
| C4 | a replicated `chain` / `pq.cutover` marker was folded as authority, so a node without an ML-DSA-65 key refused every later save | `pq.cutover` is in `RESERVED_KINDS`: refused from replication and the caller doors under any source. `replication_cannot_stop_saves`; `unreserved_cutover_stops_saves` is the old rule | **replication from a dual-signing peer stops at that peer's own marker.** Nodes dual-sign by default, and the marker is near the start of the chain. Chain sync is not called in production yet; following such a peer needs authority events to be verified or stored without authority |
| C6 | a `Some(Value::Null)` payload was hashed as `null` but read back as `None` | a `null` in a stored or replicated event is now read as written (`present_payload`), and a local append stores it as none. `null_read_as_none_breaks_recompute`, `old_null_read_refuses_an_honest_event`, `localAppend_old_read` | a chain saved with such an event loads again, payload included. New local events have no `null` payload, so an older node can read them |
| folds | replicated events were believed by folds that no list covered: `store.client` (a peer got client-store Admin), `placement` `config.set` (vocabulary rollback floor), any `tree_root_hash` and `tree` checkpoints (the resource-tree check at boot), `spatial_bvh` (the spatial index), `identity.key_rotation` (refuses a later Ed25519 rotation), `project.genesis` (suppresses the node's own) | replication refuses them (`is_local_only`); the local writers and caller doors are unchanged. `local_only_never_replicated`; `listed_names_admit_a_store_grant` is the old rule | **replication stops at the first such event.** Kernel chains carry `tree_root_hash` in their boot events, so following a real peer stops near its start |

The node's own first dual-signed save, the write-ahead log and the chain loaders have no name check, so
chains that hold a marker still load. A follower that accepted a peer's marker before the fix keeps it.

C1 is a theorem too (`uncovered_fields_are_free`, `proof_ignores_uncovered_fields`): it describes the
code as it is. `equal_head_equal_history` therefore speaks of `covered` fields. It takes `NulFree` as a
hypothesis; `run_nulFree` gives it for every replicated event, not for one stored before C3 was fixed.
There `only_the_boundary_is_ambiguous` shows the split between source and kind is the only thing that can
move.

### Assumed
- `NoCollision` for SHAKE-256, and `Unforgeable` for Ed25519 / ML-DSA-65. Both are hypotheses of the
  theorems that need them. Key resolution, pinning and the downgrade rule are one abstract check.
- The chain starts `Sound`. `ChainManager::new` gives that; `from_events` and the loaders do not (C5).
- Payload equality needs that the canonical JSON determines the value and is stable; C7 shows it is not
  stable across a round trip. The vectors use small integer payloads and `null` only.

### Not covered
- **Open owner decision: an allow-list of replicable sources.** Replication takes every name except the
  ones listed, so a new fold is believed from a peer until someone lists it. An allow-list would fail
  closed. The theorems are about the lists as written; which folds read them was found by reading the
  code. `KERNEL_SOURCES` (`governance` and others) are accepted from peers by design.
  `verify_lineage`, `aggregate_scorecard`, `fold_node_states` and `verify_governance_genesis` read
  replicable events too; no production code calls them.
- The caller doors (`chain.append`, the tracing bridge, a wasm guest) do not refuse the local-only
  names. This model is about replication only.
- `attach_wal`, checkpoints and their signatures, witness entries, subscribers. Of `append_idempotent`
  only the key lookup is modelled, and it is not differentially tested.
- `payloadHash` and `eventHash` refusals of `append_replica_verified`: `verify_batch` always refuses first,
  so no public door reaches them and the differential test never sees them.
- **A batch is not atomic** (`handle_chain_sync_outcome`). It stops cleanly at a reserved or local-only
  event, and fails at any other refusal; either way what it applied before stays.
  `applyBatch_history_is_the_signers_prefix` says that part is still the signer's history.
- Sequence `u64::MAX`: replication saturates there (modelled); a local append adds 1 unchecked (excluded by
  `sound_localAppend`).
- Availability. Nothing says an honest event is accepted, only what an accepted one satisfies. A node whose
  chain has forked stays behind for ever.
- Concurrency: each append is one step, because the Rust holds the chain lock across it.

## Trust base
Lean kernel (mitigated by a multi-kernel check, Phase 1 criterion 2), the theorem STATEMENTS and
definitions (need a second reviewer against `docs/governance/r9-g3-rule-order-review.md`), the
model-to-code link above, and the axioms `propext`, `Quot.sound`, `Classical.choice` only
(`tools/axiom-audit.sh` enforces this over every declaration of the library, rejects project `axiom`s
and bans `sorry` / `native_decide`). The audit reads the compiled files Lake produced; it does not
replay them through a second kernel.
