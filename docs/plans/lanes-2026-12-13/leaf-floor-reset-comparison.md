# Leaf replay-floor reset: the RC's `leaf.reset_floor` against the held WO-132 `leaf.floor.reset`

Lane weft-batch6, 2026-12-16. Owner queue decision 9. **Owner-visible decision: this touches a
trust boundary** (a floor reset lowers a monotonic replay counter, which is a downgrade-attack
surface).

## Decision

**Keep the RC's design (`leaf.reset_floor`, cards e821c460 and 24e03d8e). Port three things from
the held design. Record the three held commits as superseded.**

Reasons, in order of weight:

1. The RC covers behaviour the held design never had: it refuses a connected leaf and a leaf
   connection that has not yet named itself, requires `--confirm`, makes the chain record durable
   before it removes anything, records a failed removal, and also resets the leaf's signed
   substrate-envelope sequence mark (card 24e03d8e). The held design predates that card (it was
   written 2026-11-13, the RC design 2026-11-16 and 2026-11-17 with a review round). Taken alone,
   the held design would leave a reflashed leaf that publishes to the substrate refused as stale
   after its floor reset.
2. The RC's two-step shape (an offline re-issue and `enroll --replace`, then a daemon call that
   only removes the floor) means a stolen Admin credential on its own cannot lower a floor: the new
   certificate has to be on the registry disk already. The held RPC takes the certificate as a
   parameter and enrols it itself, so the daemon call carries more power.
3. The held design is better on three points, and they are exactly what the RC lacked. Those are
   ported (below). They are small and local, so porting them costs less than porting the held
   design and then re-adding everything in reason 1.

What was wrong in the RC (found by reading both, each now has a test that fails without the fix):

| # | RC defect | Held design | Fix on this lane |
|---|-----------|-------------|------------------|
| 1 | **Downgrade.** `check_reset` required only that the enrolled certificate differs from the one that committed the floor. A registry rolled back to an older certificate (restore from backup, mistaken `enroll --replace`) passed, and the reset then let every frame recorded under that older certificate verify and be accepted again, from `seq == 1`. `provision --leaf-seed` issues random serials, so serials give no order either. | Needs a different serial and a strictly later `issued_at`: "no rollback to an older certificate". | The floor records the committing certificate's `issued_at`. `check_reset` refuses unless the enrolled certificate was issued strictly later (`LeafError::CertNotNewer`, RPC kind `leaf_cert_not_newer`). |
| 2 | **Forgeable audit record.** The reset is recorded under chain source `leaf`. That source was not reserved, and `chain.append` is a `Write` method, so any Write caller could append `leaf` / `leaf.floor.reset` and fake a reset record. | Source `leaf.admin`, listed in `KERNEL_SOURCES`, which `chain.append` and the chain bridge refuse. | Source renamed to `leaf.admin` and added to `KERNEL_SOURCES`. |
| 3 | Test gap: nothing pinned that the Noise `CAP_LEAF` route is untouched by, and cannot be used to undo, a reset. | `mesh_noise_leaf_reset_tests.rs` (4 tests). | Ported and adapted (see Tests). |

## Implementations side by side

| Aspect | RC: `leaf.reset_floor` | Held: `leaf.floor.reset` (12c9b03ef, 27a0c8563, f5badbb80) |
|--------|------------------------|-------------------------------------------------------------|
| RPC and params | `leaf.reset_floor {leaf_id, confirm: true}` -> `{leaf_id, old_seq, old_envelope_seq, reset}` | `leaf.floor.reset {leaf_id, cert, project_cert?, reason}` -> `{leaf_id, old_floor_seq, new_floor_seq, serials, issuer_key_id, resumed, chain_seq, chain_hash}` |
| CLI | `weaver leaf reset-floor --leaf-id <id> --confirm`; re-issue with `provision --leaf-seed` and `enroll --replace` | `weaver leaf reissue` (offline, from the public artifact and the parent key, no leaf seed) then `weaver leaf reset-floor --public <leaf.json> --reason <text>` |
| What it does to the floor | Removes the floor file (next frame must be `seq == 1`). | Replaces the enrollment, then writes a floor of seq 0 bound to the new serial. |
| Who may call | Admin capability; user-level Admin outside a project (`scope_gate`); local socket or an owner-scope bearer token. | Admin on the local socket; any bearer token refused (as for `project.anchor.reset`). |
| Proof the old frames cannot replay | The enrolled certificate differs from the floor's committing certificate, so frames signed under the old certificate fail `enrolled.cert == frame.cert`. Newer-ness was NOT checked (defect 1). | Enrolment is replaced in the call; the new certificate must be newer and match key, issuer, tenant and machine key; its signature, window and scope chain are checked. |
| Connected or half-connected leaf | Refused (`leaf_connected`, `leaf_connecting`), under the same lock that serialises frame delivery. | Not checked. The enrollment is replaced under the delivery lock; a connected leaf's frames under the old certificate then fail as not enrolled. |
| Operator intent | `--confirm` ("the pad was reflashed"). | Presenting a fresh parent-signed certificate, and a required `reason`. |
| Chain, what is written | Source was `leaf` (now `leaf.admin`). `leaf.floor.reset` with leaf id, caller (`by`), connection, project, `authenticated`, old seq and digest, time. `leaf.floor.reset_failed` when the removal fails. No event on a refusal. | Source `leaf.admin`. `.requested` first, then `leaf.floor.reset` (old and new floor, serials, issuer key id, reason) or `.refused`. |
| Chain durability | The reset record is made durable on disk BEFORE the floor is removed; if that fails nothing is removed (`leaf_chain_not_durable`). | Appends only. No explicit durability step before the files change. A crash after the enrollment write leaves the floor unreset (fails closed) and the retry finishes it. |
| No chain | Refused (`leaf_no_chain`). | Refused. |
| Crash behaviour | The record is durable before the removal; a crash after the record but before the removal leaves a recorded reset with the floor still present; repeating the command succeeds. | Enrollment is written before the floor: a crash between them leaves the new certificate enrolled with the old floor, fails closed, and the same request resumes. |
| Substrate envelope seq | Reset too (`reset_signed_author`), `old_envelope_seq` reported. | Not handled (the card did not exist). |
| Preview | None; `old_seq` is returned after the fact. | None. |
| Legacy floor (no cert binding) | Refused until one more frame commits (`leaf_floor_unbound`). | Treated as belonging to the enrolled certificate; never lowered under the same certificate. |

## Replay and rollback safety

The leaf link is plaintext and frames carry no clock or epoch, so a lowered counter re-opens every
frame the leaf ever signed under the enrolled certificate. Both designs rely on the same fact: the
enrolled certificate is part of every accepted frame, so a different enrolled certificate makes
every earlier captured frame fail as not enrolled. That only holds if the enrolled certificate can
never go back to one whose frames an observer holds.

- Held: enforces that at reset time (`issued_at` strictly later, different serial).
- RC before this lane: did not. The new test
  `an_older_certificate_cannot_be_re_enrolled_and_then_reset_to_replay_its_frames` re-enrols
  certificate 1 after certificate 2, resets, and (without the fix) the reset succeeds.
- RC now: the floor stores `cert_issued_at`; the reset needs the enrolled certificate's
  `issued_at` strictly greater.

Remaining limits, stated plainly:

- `issued_at` is set by the issuer's clock. A parent key holder can back-date a certificate. That
  holder can already do anything the leaf can; the rule protects against stale registry state, not
  against the parent key.
- A floor written by the first cut of the RC reset has the certificate digest but no issue time. It
  falls back to the digest rule (`CertUnchanged`) until its next committed frame writes the issue
  time. Failing closed there would strand a reflashed leaf that cannot commit another frame. The
  window affects only floors written between 8e68e2535 and this change.
- A floor with no certificate binding at all stays refused until one more frame commits (unchanged).
- Two certificates issued in the same second: the second is not newer and is refused; wait a
  second and re-issue.
- The daemon cannot tell a reflash from an attack; the operator decides (`--confirm`).

## Who may call it

Unchanged from the RC: `Capability::Admin`, user-level Admin outside a project. A bearer token with
the owner scope can call it; the held design refused all tokens. Not ported, deliberately: a
token alone cannot lower a floor in the RC, because the new certificate must already be enrolled on
the registry disk (a local filesystem write); the daemon call only removes the floor. If the owner
wants the stricter rule it is one check (`token_authority::SECRET_PREFIX`, as in `anchor_rpc.rs`)
and one test. Listed under "Decisions needed".

## Failure modes (RC, after this lane)

| Condition | Result | Chain | Floor |
|-----------|--------|-------|-------|
| Bad leaf id, no `--confirm` | `leaf_bad_id`, `leaf_not_confirmed` | none | kept |
| No leaf listener | `leaf_no_ingress` | none | kept |
| Leaf connected or a connection not yet identified | `leaf_connected`, `leaf_connecting` | none | kept |
| No chain | `leaf_no_chain` | none | kept |
| Enrolled certificate unchanged | `leaf_cert_unchanged` | none | kept |
| Enrolled certificate not issued later (rollback) | `leaf_cert_not_newer` | none | kept |
| Floor with no certificate binding | `leaf_floor_unbound` | none | kept |
| Leaf not enrolled | `leaf_not_enrolled` | none | kept |
| Chain record cannot be made durable | `leaf_chain_not_durable` | `leaf.floor.reset_failed` | kept |
| Removal fails | `leaf_reset_failed` | `leaf.floor.reset` (durable), then `leaf.floor.reset_failed` | kept |
| No floor stored | success, `reset: false` | none | none |

## Tests

RC before this lane: 5 kernel tests (`mesh_leaf_floor_tests`), 10 daemon tests
(`leaf_floor_rpc_tests`: authorisation, confirm, connected, connecting, certificate rules, durable
record, failed removal, no chain, bad id, no listener), 1 scope-gate test, 1 CLI test, 1 substrate
test for the envelope sequence.

Held: 9 kernel tests, 4 daemon integration tests, 2 CLI tests, 4 Noise-route tests. Coverage the RC
lacked, and what happened to it:

| Held test | Disposition |
|-----------|-------------|
| rollback / older certificate refused (`an_unchanged_reused_or_older_certificate_is_not_a_reset`) | Ported in RC form: kernel test `an_older_certificate_cannot_be_re_enrolled_and_then_reset_to_replay_its_frames`, plus `a_certificate_issued_at_the_same_second_is_not_newer`, and the daemon test `a_registry_rolled_back_to_an_older_certificate_cannot_be_reset`. |
| audit source cannot be forged through `chain.append` | Ported: `the_reset_audit_source_is_reserved_against_callers`, `leaf.admin` added to the `kernel_sources_are_reserved_against_callers_but_replicate` list and to the `chain.append` reserved-source loop in `tests/project_cert_rpc.rs`. |
| Noise `CAP_LEAF` route unaffected by a reset (4 tests) | Ported, adapted to the RC API: `mesh_noise_leaf_reset_tests.rs`. |
| crash between enrollment and floor, resume | Not applicable: the RC enrols outside the daemon. The RC's equivalent (a crash after the durable record) is covered by `a_failed_removal_is_recorded_after_the_reset_record_is_on_disk`. |
| different key / issuer / tenant / machine key cannot take over | Not applicable in the RC reset (the daemon does not enrol). The same checks are made per frame by `authorized`, and by `enroll` against the pinned parent, machine and scope. |
| token refused, `reason` required | Not ported (see "Who may call it" and "Decisions needed"). |

Added on this lane: 3 kernel tests (rollback, same second, issue-time fallback), 2 daemon tests
(rollback over the RPC, reserved source), 4 Noise-route tests. See the progress note for the run
output and the revert-once result.

## Wire and RPC compatibility

- Nothing in the tree calls either method except the `weaver leaf reset-floor` verb. The two
  designs cannot both ship: both want the verb `weaver leaf reset-floor` with different flags.
- The RC method name and params are unchanged. The new refusal kind `leaf_cert_not_newer` is an
  addition. The reply shape is unchanged.
- The chain source changes from `leaf` to `leaf.admin`. Events already written by an earlier RC
  daemon under `leaf` stay on its chain and are not re-labelled. `leaf.admin` joins
  `KERNEL_SOURCES`: a project kernel that replays a chain trusts that source the way it trusts
  `governance`; no code reads `leaf.admin` events as authority today.
- On disk, the floor file gains an optional `cert_issued_at`. Older readers ignore the field
  (the type does not deny unknown fields). The held design's floor format (`cert_serial`) is not
  read by the RC; the RC treats a floor without `cert` as unbound.
- `docs/reference/rpc.md` needs no change (method names are the same); the held `rpc.md`
  regeneration (f5badbb80) adds `leaf.floor.reset` and is superseded with the rest.

## The held commits

`12c9b03ef`, `27a0c8563` (Noise pin tests; its tests are ported) and `f5badbb80` (rpc.md for
`leaf.floor.reset`) are **superseded**. They stay on `w2/wo132-stack` and `w2/wo132-stack-a19`;
nothing should merge them. Left for later and not ported, because each adds a new CLI verb or a
required argument and so a gate row and an owner call:

- `weaver leaf reissue`: an offline re-issue from the public artifact and the parent key, without
  the leaf seed. The RC's `provision --leaf-seed` makes the operator handle the leaf's secret seed
  to re-issue, which the certificate does not need. A real usability and handling improvement.
- A required `reason` on the reset, written to the chain.
- A `.requested` / `.refused` pair on the chain (the RC records only successes and failed removals).

## Decisions needed (owner)

1. Confirm: keep `leaf.reset_floor`, supersede the held WO-132 commits (this document).
2. Chain source `leaf` becomes `leaf.admin`, reserved in `KERNEL_SOURCES` (a shipped audit label
   changes; a `chain.rs` blob, so a diff-gate row).
3. Should a bearer token be refused for this method, as for `project.anchor.reset`? Not done (see
   "Who may call it").
4. Should `weaver leaf reissue` (no leaf seed) and a required `reason` be taken from the held stack
   as a follow-up?
