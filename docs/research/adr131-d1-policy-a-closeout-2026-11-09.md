# ADR-131 D1: verifier policy A ported into the drive (closeout, 2026-11-09)

Branch `feat/adr131-d1-policy-a`, off `feat/adr131-d1-cold` (5b769b62e). Local only: not merged, not pushed. Card t214s955.

## What changed (`tools/seed-drive-d1`)
- `src/verify_policy.rs` (new): `VerifyPolicy`, ported from the aepod write-up / mesh-mock ad8e0ce into the drive crate on top of the mock's public `sc::Ver` (the local mock checkout has no `verify_policy`; it was not modified). `SEEDDRIVE_VERIFY_PIN` = comma-separated 64-hex fingerprints, required. `SEEDDRIVE_VERIFY` unset/`on` = strict; exactly `off` = lab escape (stderr warning, no head state); anything else is an error. Head state in `<state>/head-state.json`, written only after the head, every manifest and every blob verified.
- `src/drive.rs`: both `ver=None` sites (cold join, refresh) now use `VerifyPolicy::from_env(&self.state)?.ver(g)?`, one policy and one state file.
- `src/coldjoin.rs`: the overlapped cold join (my earlier speedup) never verified anything, so it now takes `Option<&Ver>` and does what the mock's `join_verified` does: `check_head`, post-cutover rule, per-manifest `.sig2`/`.sig` check, lineage if enabled, `commit()` last. Manifest entries and the result carry `sig_verified` / `sig_suite`.
- `scripts/policy_a_e2e.py`: end-to-end cases against a loopback fake store.

## Tests
- Crate tests (`cargo test --release`, internal-disk target): 94 passed, 0 failed (3 new: good pin, bad/blank/malformed pin, lab escape is exactly `off`).
- End-to-end, `policy_a_e2e.py` on the loopback gcsfake store, `drive-test/` prefix, pinned to the throwaway key's fingerprint (ed25519; fingerprint only, key never read or printed by the script): ALL PASS.
  - good pin: cold join (fast engine and mock engine) `sig_verified: true`, suite `ed25519`, head state seq 1; refresh to seq 2 `sig_verified: true`, state seq 2 (refresh 24 ms, head check 1 ms on loopback).
  - bad pin (unknown fingerprint): refused "pinned key ... not found under keys/", nothing materialised. Malformed pin and missing pin: refused, nothing materialised.
  - rollback: a state that already accepted seq 999 refuses the head: "head refused: rollback, seq 2 is lower than the last accepted 999"; output and state unchanged.
  - lab escape: `off` joins with `sig_verified: false`, suite `none`, warning printed, no state file; `OFF`, `0`, `false`, `no` are errors.
- Cold join timing, internal disk, loopback store, 5914 files / ~107 MB (verification cost only; no network): fast engine 0.83-0.84 s verified vs 0.83-0.94 s unverified; mock engine 1.25-1.33 s verified vs 1.11-1.35 s. Load 9.6-10.7. Verification is not measurable here.

## Blocker: the real-store rerun
`gcloud` reauthentication expired ("Reauthentication failed. cannot prompt during non-interactive"), so the real GCS `drive-test/` and production-head rerun of cold join and refresh on the internal disk could not be done. Last real numbers (before policy A, internal disk): cold 3.2-4.6 s (gate 15 s), refresh head check 63 ms. Policy A adds one `keys/` listing plus a few key and signature GETs per join, and the key fetch again on each refresh poll. Expected cost is small but unmeasured on the real network. Needs `! gcloud auth login`; then run `SEEDDRIVE_VERIFY_PIN=<fingerprint> ` cold join and refresh from `~/weftos-d1-internal-cold` (`cold_ab_int.py`, `quiet_window.py --only refresh`), pinned to the drive-test throwaway key (`~/weftos-d1-internal-cold/pin.txt`, fingerprint only).

## Notes for the owner
- The `drive-test/` chain the earlier real-store tests used was seeded with a head and an unsigned seed manifest; under strict policy a chain must have a `.sig` per manifest (the synth publishers write none; the SC integrate does). On the loopback fake I signed each manifest with a scratch helper outside the repo. The real `drive-test/` chain needs the same before a strict join passes.
- Production fingerprint provisioning (config file vs unit environment vs drive manifest) is still undecided.
- `--require-pq` is not wired to a drive env var; v2-signed (dual) chains work (cutover follows the head) but were not exercised (the bulk publisher writes no `.sig2`).
- Not touched: production bucket, any signed head outside `drive-test/`, other branches.
