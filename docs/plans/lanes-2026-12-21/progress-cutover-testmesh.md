# Lane 086-cutover-test: PQ cutover verb on an isolated test mesh (2026-12-21)

Branch `lane/086-cutover-test`, code under test `origin/target-0.8.6` = 6ccbccc7e. Report only; no source change.
Nothing real was touched: every identity below was generated for the test, in a container with `--network none`,
with `HOME` and `WEFTOS_RUNTIME_DIR` pointing inside the job directory. No real daemon, no standard port, none of
the spike containers or the spike weaver. The job directory was deleted at the end.

## Result in one paragraph

`weaver identity cutover user|node` behaves as documented on throwaway identities: the dry run changes nothing,
`--yes` without a prior dry run writes a version-2 record that the new verifier accepts, a second run says
"already cut over", a missing ML-DSA-65 key is refused, a different ML-DSA-65 key than the one bound is refused,
and an Ed25519-only rotation afterwards is refused. A v0.8.5 verifier rejects both records (fails closed); a verifier
from 5f412b596 accepts them. One claim in the verb's own report is slightly too strong: on the user side a `--yes`
second run (and a `--yes` refusal) rewrites the pid in `chain/chain.lock`; nothing else changes. Peers were not
tested: this is a verifier-level proof plus daemon boots, not a two-daemon exchange.

## What was built and how

All builds in the CI container image `localhost/tapestry/build:1.95-ci` (rootless podman, `--network none` for every
scenario run), detached through the lane job runner, `--locked`.

| Build | Source | Binaries |
|---|---|---|
| new | 6ccbccc7e (origin/target-0.8.6) | `weaver`, plus two helpers below |
| old | v0.8.5 = c56b4637a (the released verifier peers run today) | `weaver`, `cutover_probe` |
| mid | 5f412b596 (target-0.8.6 minus the cutover verb; has the v2 verifier, base 51522db28) | `cutover_probe` only |

Profile: `release` with `CARGO_PROFILE_RELEASE_LTO=false`, `CODEGEN_UNITS=16`, `OPT_LEVEL=1`, `STRIP=false`
(the repo's release profile is LTO plus one codegen unit; this is the fastest profile that worked). `cargo build
--release -p clawft-weave --bin weaver` took about 6 minutes for each of new and old. The `weaver` binaries are not
the shipped release binaries; the code is the same, the optimisation is not. First 16 hex of sha256: new weaver
`8223d3acf7d511dc`, old weaver `863dbdd4b869e715`. `weaver --version`: new `0.8.5 (6ccbccc7 ...)`, old `0.8.5 (unknown ...)`
(the workspace version is still 0.8.5 on target-0.8.6).

Two small helper programs were added to the job's copy of the tree only (not to this branch):

- `tm_keygen <path> [--no-pq|--pq-only]`: writes a random 32-byte Ed25519 seed (0600) and a random ML-DSA-65 key file
  beside it through `weftos_pq_sign::keyfile::save_new` (same on-disk format the daemon writes). Prints paths only.
- `cutover_probe user <manifests dir> <user.key> | node <chain export>`: the same source compiled against each tree. It
  calls the tree's own `RotationLog::read`, `RotationRecord::verify`, `UserKeyHistory`, `verify_key_rotation_event` and
  `KeyRotationVerifier::apply_rotation` (with the peer trusting the node's old key) and prints Ok or the error text.

Both helpers print no key material. A scan of every log for runs of 40 or more hex characters found none.

Hash method for "changed nothing": sha256 over every entry's type, mode and path plus sha256 of every file's bytes,
first 16 hex shown. Where `chain/chain.lock` is excluded, the text says so.

## What passed (new build, 6ccbccc7e)

Hashes are before -> after. "U" is the user identity (`$HOME/.weftos`), "N" the node identity (`<runtime>/node.key`).

| Check | User | Node |
|---|---|---|
| Dry run (no flag) changes nothing | U1 `ad274b4d503124fd` -> same | N1 `12380b58a6f3ac00` -> same |
| `--dry-run` changes nothing (node with `--grace-period-secs 3600`: plan shows `grace 3600s`) | U1 same hash | N1 same hash |
| `--yes` after a dry run writes the record | U1b -> `3d47c2eb84324048`, 1 record, `v=2` | N1b -> `205b7ede9a6324dc`, event is line 2 of `chain/local.jsonl` |
| `--yes` with NO prior dry run on a fresh identity | U3 `f271200c3e85564f` -> `263449d391cca904` | N3 `c46bf29df1fe9db8` -> `0b082e2212291621` |
| New verifier accepts the record | probe: `read: OK 1 record(s), versions [2]`, `verify: OK`, `history: OK` | probe: `verify_key_rotation_event: OK`, `apply_rotation (peer trusts the old key): OK` |
| Second run: `--yes`, no flag, `--dry-run` all print "already cut over ... nothing to do" | U3b: no-flag and `--dry-run` unchanged; `--yes` changed only `chain/chain.lock` (see finding 1) | N3b: all three unchanged `0b082e2212291621` |
| Refused when the ML-DSA-65 key is absent, dry run and `--yes` | U2 `471b138fa51aa1a6` unchanged, no key created | N2 `78ddc8e8773d06d3` unchanged, no key created |
| Refused when another ML-DSA-65 key than the one bound is held (copy of the cut-over identity, key file replaced) | U5: dry run unchanged; `--yes` changed only `chain.lock` | N5 `ccd33f294917abf5` unchanged |
| Ed25519-only rotation after cutover refused | `weaver migrate user-key --rotate` (and `--dry-run`) | `weaver kernel rotate-key` (and `--dry-run`) |
| Plan names the ML-DSA-65 key by a 16-hex fingerprint, files by path | yes | yes |

Error texts (new build):

```
no ML-DSA-65 key for the user chain at <home>/.weftos/user.mldsa65 (or beside chain.key); start the user daemon once so it creates one, then run this again
no ML-DSA-65 key at <runtime>/node.mldsa65; start the node daemon once so it creates one, then run this again
the rotation history binds a different ML-DSA-65 key to user key <id> than the one held (<fp>); refusing to trust it
the chain export binds a different ML-DSA-65 key to this node than the one held (<fp>); refusing
Error: rotation record 2: legacy or Ed25519-only signature after the ML-DSA-65 cutover          (migrate user-key --rotate)
Error: key rotation refused: the node already cut over to ML-DSA-65 (downgrade); use a PQ rotation   (kernel rotate-key)
```

Files the verb leaves behind (both modes 0600, never deleted by code): user `user.key.retired-1`,
`projects/user-key-rotations.jsonl`, and with a real `chain.rvf` also `chain/chain.rvf.pre-rotate-1`; node
`node.key.retired-<unix time>`, `chain/local.jsonl`.

### With a real user chain (the case progress-pqverb listed as not run)

A user daemon was booted once on a throwaway home (creates a real `chain/chain.rvf`), then cut over (S1). The dry run
listed `re-sign .../chain.rvf under the new key, keeping the original at ...chain.rvf.pre-rotate-1` and changed nothing
(hash unchanged). After `--yes` the new daemon booted: `Chain restored from RVF (seq=108, chain_id=0, checkpoint
Ed25519 + ML-DSA-65 verified)`. The node verb on a throwaway runtime followed by a new daemon boot also worked: the boot
line showed the node id the verb printed.

### Local rollback and crash recovery (before any peer has seen the record)

- R1 user: after a cutover on a home with a real chain, `mv user.key.retired-1 user.key`, `mv chain/chain.rvf.pre-rotate-1
  chain/chain.rvf`, `rm projects/user-key-rotations.jsonl` returned the tree to hash `cdc5d600f14497bc` (identical to
  before the cutover, lock files excluded). The daemon booted from it (`Chain restored ... verified`) and the dry run
  worked again.
- R2 node: `mv node.key.retired-* node.key` and removing `chain/local.jsonl` (it did not exist before) returned the tree
  to hash `d4381050e7884797`.
- R3 node, crash window: with the event already in the export, `node.key.next` staged and the old `node.key` in place,
  `--yes` finished the swap (`node.key` byte-equal to the staged seed, retired copy byte-equal to the old seed, export
  still holds one cutover event), and a further run said "already cut over".

## What a verifier that predates the cutover does (mixed version)

Same files, three verifiers (`cutover_probe`, same source against each tree):

```
v0.8.5 (c56b4637a)  user : RotationLog::read: ERR rotation log <manifests>/user-key-rotations.jsonl: line 1: unknown
                           field `new_mldsa65_vk`, expected one of `v`, `seq`, `old_pubkey`, `old_key_id`, `new_pubkey`,
                           `new_key_id`, `rotated_at`, `prev`, `sig_old`, `sig_new` at line 1 column 605; refusing to
                           verify until it is repaired
v0.8.5              node : line 2: verify_key_rotation_event: ERR key rotation verification failed: old-key signature invalid
5f412b596           user : read OK, versions [2], verify OK, history OK
5f412b596           node : verify_key_rotation_event OK, apply_rotation OK
6ccbccc7e           user, node: same as 5f412b596
```

So the boundary is 51522db28: v0.8.5 and earlier fail closed on both records; 5f412b596 and later accept them.

Real binaries, not only the probe, on cut-over state (copies; the old binary changed nothing):

- Old `weaver migrate user-key --rotate --dry-run` on a cut-over user home: `Error: rotation log ...: line 1: unknown field
  `new_mldsa65_vk` ... refusing to verify until it is repaired`; rc 1; tree unchanged.
- Old user daemon booted on a copy of a cut-over home (rollback case, S1c): it boots (`Chain restored ... verified`,
  same user.key and user.mldsa65), and logs `WARN anchor reconcile skipped error=rotation log ...: line 1: unknown field
  `new_mldsa65_vk` ...`. So the daemon survives but its anchor reconcile is skipped.
- Old node daemon booted on a copy of a cut-over node runtime (D2): boots and runs under the new node id; no complaint about
  `chain/local.jsonl` (it did not log reading it either).
- Old `weaver kernel rotate-key --dry-run` on a cut-over node (N6): it has no downgrade guard and happily builds an
  Ed25519-only rotation. New peers would refuse that as a downgrade; do not run `rotate-key` from an old binary on a
  cut-over node.

Inference, not run: a v0.8.5 peer that receives the node event rejects it (`old-key signature invalid`), so it keeps
trusting the old node key and does not learn the new one; once the node signs with the new key that peer cannot
verify it. The reverse fails the same way for the user record. Nothing in this test exercised a real peer.

## Findings

1. **Should fix (accuracy of the claim, harmless in effect).** `identity cutover user --yes` takes the chain lock before
   it reaches the already-cut-over check, so a second `--yes` run rewrites the holder pid in `chain/chain.lock` (the
   scenario saw pid 288 become 434). Same for `--yes` runs that end in a refusal (`migrate user-key --rotate`
   after cutover, mismatched key). The dry run, the no-flag run and the missing-key refusal never touch it. Everything
   else is byte-identical (hash with the lock file excluded `54eb12459c8b6a95` before and after). `progress-pqverb.md`
   says a second run "writes nothing"; true except for this file. Fix: probe, do not acquire, until a change is certain,
   or word the claim to exclude the lock.
2. **Should fix (cosmetic).** Running `identity cutover user --yes` while the user daemon runs refuses correctly and
   changes nothing, but the message prints the Rust debug form: `Error: InUse("chain <path> is in use by another kernel
   (pid 346); refusing to share a chain. Give this kernel its own: start with --new-chain ..."); stop the user daemon
   first ...`. It reads as a leaked enum.
3. **Should fix (safety).** `identity cutover node --yes` does not refuse while the node daemon is running (tested:
   daemon up, cutover `--yes` ran, `node.key` swapped on disk, the running daemon kept the old node id in memory).
   Same as the existing `kernel rotate-key`; the runbook below stops the node daemon first.
4. **Consider.** In the crash-resume state the node dry run still describes "append an identity.key_rotation event",
   although a resume only finishes the key swap (the event is already in the export).
5. **Consider.** On a throwaway user home whose daemon never wrote an identity journal, the new daemon logs `anchor
   reconcile failed ... identity journal .../projects/identity.journal.jsonl: is missing although this install has used
   it; refusing to issue or verify until it is repaired (run project.identity.repair ...)` after a rotation. The control
   (S2, an ordinary Ed25519-only rotation) logs the same, so it is not specific to the cutover, and it may only be a
   product of the fixture. The runbook checks that the real home has that file.
6. A flagged limit of this run: the CI host had a storage fault when the jobs started (see below); every number above
   comes from runs after it cleared, but its history is a reason to treat binaries and results from that host with some
   care. The binaries were rebuilt from source in this lane, and each run printed its binary hashes.

## What was NOT tested

- Any exchange between two daemons (hello, rotation gossip, certificate or anchor verification by a peer). Not done:
  pairing, enforced admission and the mesh transport need far more setup than the verifier-level proof, and the
  containers had no network. The peer side was exercised only through `KeyRotationVerifier::apply_rotation` and
  `RotationLog::history` in a probe.
- Whether the user daemon, after a cutover, appends the handover to its chain (`user.key.rotated`) and how a project
  kernel or `weaver mesh bind rebind` reacts. The daemon booted; the chain event was not looked for.
- A user cutover where the user key lives only in `chain.key`, a crash in the middle of the user verb, and a project
  daemon identity (only the user daemon and the node runtime root were used).
- Post-cutover rotation with the old ML-DSA-65 key (no verb yet), certificates and anchors under the new key (audit F7).
- Windows, and the shipped release binaries (these are lighter-optimised builds of the same code).

## Runbook for the real cutover

Every statement here is backed by a run above unless marked "untested".

**Before any cutover**

1. Every machine that holds a daemon or runs `weaver` against the user's data must be on 51522db28 or later (0.8.6).
   Check each with `weaver --version` (the git sha is printed). A single v0.8.5 peer will reject the node event and
   the user record (error texts above) and refuse to verify the user log.
2. Check the ML-DSA-65 keys exist: user `~/.weftos/user.mldsa65` (or beside `chain.key`); node `<runtime>/node.mldsa65`.
   The dry run refuses, with the texts above, if one is missing; a daemon start creates it. The verb never generates one.
3. Check the real user home has `~/.weftos/projects/identity.journal.jsonl` (finding 5).
4. Stop the daemon of the identity being cut over: the user verb refuses a running user daemon (tested); the node verb
   does not (finding 3), so stop it by hand.
5. Back up: copy `~/.weftos` (user) or the runtime root (node) before each cutover. The files the verb touches are
   listed above; the minimal restore sets are in R1 and R2.

**Order**

1. One node first, as a canary: a node that few things depend on. Run `weaver identity cutover node` (dry run), read the
   plan (old node id, 16-hex fingerprint of its ML-DSA-65 key, grace seconds, the paths), then `weaver identity cutover
   node --yes [--grace-period-secs N]`. The default grace is 86400 s; a longer window gives slower peers longer to
   learn the new key (the flag is carried into the event; tested with 3600).
2. Start the node daemon; the boot line `Node ML-DSA-65 key ... bound to node <id>` must show the new id the verb
   printed. Confirm on at least one peer that it accepted the new identity (peer-side check: untested here; use the
   peer's daemon log).
3. Remaining nodes, one at a time, same steps.
4. The user identity last, with its daemon stopped: `weaver identity cutover user` (dry run), then `--yes`, then
   start the user daemon, then restart each project kernel and run `weaver mesh bind rebind` if the machine mesh
   service is installed (the verb prints this; not exercised here).
5. Nothing is repeated by mistake: a second run of any step says "already cut over".

**If something goes wrong**

- The verb stopped part-way (crash, power): run the same command again; it completes (R3 for node; the user verb is
  built the same way, resume not run here).
- Nobody has seen the record yet (node daemon not restarted, user daemon not started): restore locally. User: put
  `user.key.retired-1` back as `user.key`, `chain/chain.rvf.pre-rotate-1` back as `chain/chain.rvf`, delete
  `projects/user-key-rotations.jsonl` (R1). Node: put `node.key.retired-*` back as `node.key` and restore or delete
  `chain/local.jsonl` (R2). Both returned to the identical pre-cutover state in the test.
- A peer rejected the record (older than 51522db28): the fix is to upgrade that peer, not to undo the cutover. Once any
  upgraded peer has applied a node event it pins the node's ML-DSA-65 key and refuses an Ed25519-only rotation, so
  reverting the node's key files would split the mesh (inference from the verifier rules; not run across peers). A
  longer `--grace-period-secs` is the only lever that widens the window for slow peers.
- Binary rollback after a cutover: the v0.8.5 node daemon and user daemon both boot on cut-over state (above), but the
  old user daemon skips anchor reconcile and old CLIs refuse the user log. Do not run `weaver kernel rotate-key` or
  `weaver migrate user-key --rotate` from an old binary on a cut-over identity.
- The retired keys (`user.key.retired-1`, `node.key.retired-*`) are the only copy of the old private keys. Delete them
  yourself, later, once the fleet is stable; the verb never does.

## Incident on the CI host (reported, not fixed here)

The first four container starts failed with `creating overlay mount ...: input/output error`; the host kernel log said
`overlayfs: Cannot mount volatile when upperdir has an unseen error. Sync upperdir fs to clear state.` This is the known
virtual-disk fault. `sync -f ~/.local/share/containers/storage` (the recorded remedy) reported an input/output error
itself, but after it container starts worked again, and nothing else was changed. The shared cargo cache gained a few
crates from these builds. The job directory (6.7 GB with two targets) was deleted at the end; the spike containers and
`~/spike-bin` were not touched (checked afterwards: the three spike nodes are still in the state they were in).

## Open for the owner

1. Pick the cutover date once every peer is on 0.8.6; this lane cannot judge fleet currency.
2. Whether findings 1 to 3 are fixed before the real run (finding 3 is the one that matters: stop the node daemon by hand
   until it is).
3. Whether a real two-daemon exchange test is worth building before the cutover (pairing plus enforced admission on
   throwaway runtimes), given that the verifier-level result is unambiguous.
