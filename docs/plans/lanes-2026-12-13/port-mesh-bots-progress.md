# Lane port-mesh-bots: progress

- **Card**: 734e1b92 (mesh bots Phase A).
- **Task**: port `feat/mesh-bots-phase-a` (four commits) onto the 0.8.5 release candidate
  `c50a38c78` on branch `lane/port-mesh-bots`. Re-applied, not merged. Nothing pushed.
- **Design note**: [../../grok-build-fork/phase-a-design.md](../../grok-build-fork/phase-a-design.md)
  (§9 covers the port).

## Per-commit outcome

| Old commit | Outcome |
|---|---|
| 638f09c95 wire types and design note | Ported. Changed: a grant's object scope is a boundary, not a string prefix, and `..` is never in scope. |
| ce828bff0 signed approvals on Defer | Ported (the release candidate's broker had not changed). Changed: random defer-id prefix per broker, bounded nonce store that fails closed, chain record for every signed allow. |
| e0384e082 identity, grants, gate, directory, `agent` kind | Ported, merged with the candidate's `computer` and `tapestry-leader` kinds. Changed: single-use GO nonces (persisted), delegations bounded by the grantor's expiry, no object truncation, two-object contexts denied, digest on long GO objects, controller grant sets replaceable. |
| 266d4217e bot host, `mesh.bot.*` RPC, `weaver bot` | Ported beside the candidate's Tapestry bot host, which already owns `mesh_bot_host.rs`, `mesh_bot_rpc.rs` and `mesh.bot.call`. The Phase A files are `native_bot_*.rs`. Changed: no bot host without a chain; a start order replaces the controller grant set, a failed start or a stop clears it. |

The candidate's Tapestry host does not cover Phase A (different bot, single route); the U1 plan
already expected these four routes to be added beside it. Where the two overlap (standing
approvals), they stay separate stores.

## Adversarial pass on the signed-Defer path and grants

| Attack | Result | Evidence |
|---|---|---|
| Forged signature | Refused | `tampered_signature_is_refused`, `allow_signed_by_a_non_owner_key_is_refused` (broker); `a_go_signed_by_a_bot_key_is_refused` (grants) |
| Replayed approval | Refused, also after a restart | `a_used_approval_nonce_cannot_be_replayed`, `a_restarted_broker_mints_a_fresh_defer_id_space`, `a_used_go_cannot_recreate_a_revoked_delegation`, `a_full_nonce_store_refuses_and_expired_nonces_are_pruned` |
| Approval for a different request | Refused | `approval_for_another_object_or_defer_is_void`, `approval_presented_on_another_conversation_is_refused`, `a_signed_deny_cannot_be_presented_as_an_allow`, `long_go_objects_that_share_a_prefix_stay_distinct` |
| Expired approval | Refused, waiter stays pending | `expired_approval_is_refused_and_the_waiter_stays_pending`; TTL cap in `SignedApproval::verify` |
| Wrong signer class | Refused | Only keys in the owner-edited `approvers.json` verify; bot key refused in both paths (tests above) |
| Bot granting itself | Refused | `no_self_grant_and_bots_delegate_only_what_they_hold` |
| Grant escalation | Refused | `scoped_grant_cannot_be_widened_by_prefix_or_dot_dot`, `gate_scope_cannot_be_escaped_by_long_paths_or_two_objects`, `a_delegation_cannot_outlive_the_grantors_grant`, `never_capabilities_cannot_be_granted_or_used`, `go_class_cannot_be_lowered_to_auto`, `a_restart_replaces_the_controller_grant_set_and_stop_clears_it` |
| Missing chain record | Bot host refuses to start without a chain; every signed allow is recorded | `no_chain_means_no_bot_host`, `every_signed_allow_outcome_is_recorded` |

Written reasons (no test possible or needed):

- `Grantor::Owner` is a claimed key id, not a signature. No RPC builds it; the only production
  grantor is `Controller`, built by the host from the verified requester.
- A GO-class bot action is never executed: the kernel agent loop answers `Defer` by refusing.
- The chat-agent effect gate passes no object or path, so a scoped grant denies there.
- If `approvers.json` is set but the chain is off, the daemon logs a warning and signed allows
  are not recorded (owner decision 3 below).
- Not established: whether a bot with an unscoped file-write grant could edit
  `<runtime>/approvers.json`. The bot's own gate still applies the inner governance gate, so it
  can do no more than an ordinary agent on that node; owner decision 2 below.

## Bite checks (each fix removed once, its test failed)

Run on weftos-ci by a script that mutates one fix, runs its test, and restores the file:
scope-boundary, defer-id-base, approval-recorder, nonce-store-cap, broker-signature,
broker-nonce-replay, go-nonce-burn, delegation-expiry, bot-key-go, self-grant, never-floor,
controller-set, gate-two-objects, go-object-digest, chain-required. Results are in the final
lane report.

## Owner decisions needed

1. Keep the native `mesh.bot.start|stop|list|lookup` under the same `mesh.bot.` prefix as the
   Tapestry `mesh.bot.call`, or rename one family?
2. Should `approvers.json` live outside the runtime directory (or behind a protected-path rule),
   so no agent with file tools can reach it?
3. With approvers set but the chain off: warn (current) or refuse signed allows?
4. Should the builtin `agent` workload kind also serve the Tapestry bot-proto's delegated
   `agent` work, or stay native-only?
5. 0.8.5-rc.2 or 0.8.6 (lane view: 0.8.6; see the lane report).
