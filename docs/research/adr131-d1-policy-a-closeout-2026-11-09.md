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

## Real-store rerun: PASSED on weftos-ci (2026-11-09 13:26 ET)
Run on weftos-ci (aepod-xpc) at commit 7c0ef32aa, where gcloud was already logged in; it was not blocked on Mac gcloud auth. Prefix `drive-test/` only, throwaway key pinned, no `--bulk`, `SEEDDRIVE_REQUIRE_PQ` unset (off).
- 16 drive-test manifests signed (detached `.sig`).
- Cold join gate (15 s): PASS, slowest fast-engine trial 8.76 s (others 3.83 s and 4.71 s); 9 of 9 trials rc 0; 54 files materialised.
- `sig_verified: true` on every verified (fast and mock) run; lab-escape runs report false.
- Refresh (`quiet_window.py --only refresh`): rc 0, PASS, head_check_ms 68 (pre-policy-A baseline about 63 ms).
- Reports: `d1-policy-a-realstore-weftos-ci-2026-11-09.md`, `d1-policy-a-realstore-20261109-132657.md/.json` in `research/weftos-agent-notes/reports/` (copied read-only from aepod).
- The 8.76 s is a Linux box number, not the Mac volume; the Mac internal-disk numbers above stand for the Mac.

## Notes for the owner
- The `drive-test/` chain the earlier real-store tests used was seeded with a head and an unsigned seed manifest; under strict policy a chain must have a `.sig` per manifest (the synth publishers write none; the SC integrate does). On the loopback fake I signed each manifest with a scratch helper outside the repo. The real `drive-test/` chain needs the same before a strict join passes.
- Production fingerprint provisioning (config file vs unit environment vs drive manifest) is still undecided.
- Not touched: production bucket, any signed head outside `drive-test/`, other branches.

## Follow-up (10:08 pile): v2 chains and the post-quantum cutover
- New env var `SEEDDRIVE_REQUIRE_PQ`: unset or `off` follows the mock's rule (the cutover latches in `head-state.json` the first time a v2 head is accepted; after that v1 heads, v1 manifest signatures and rollbacks are refused); `on` forces the cutover from the first join (pin both fingerprints: `SEEDDRIVE_VERIFY_PIN=<ed25519>,<ml-dsa-65>`); any other value is an error. Default is `off`, not `on`: "strict by default" is read as the strict parse plus the one-way latch. Defaulting to `on` would refuse every v1 chain, including the existing stores. **Owner confirmed 2026-11-09 10:22 ET: keep `off` by default** (the reader goes PQ-only after the first accepted v2 head); do not flip it on.
- Crate tests: 95 passed (`require_pq_is_strictly_parsed` added; env-editing tests now serialised by a lock).
- `policy_a_e2e.py` on the loopback store (prefixes under `drive-test/` only), ALL PASS, 25 cases. New:
  - good v2 chain: `sig_verified: true`, suite `ed25519+ml-dsa-65/v2`, state `pq_cutover: true` (fast and mock engines).
  - v2 chain pinned with the ed25519 fingerprint only: refused ("signed by unknown ML-DSA-65 key").
  - v2 chain with one bad signature (one character changed in a `.sig2`): refused ("dual signature: Ed25519 half does not verify"), nothing materialised, no state.
  - mixed v1/v2: v1-only parent under a v2 head refused ("has no ... (.sig2) and this reader has cut over"); parent carrying both `.sig` and `.sig2` accepted; v1 tip over a v2 parent accepted by a fresh reader (still not cut over); the same v1 head refused by a reader whose state already latched ("downgrade").
  - `SEEDDRIVE_REQUIRE_PQ=on`: refuses a v1 chain, accepts a v2 chain; `1`, `true`, `ON` are errors.
  No drive code needed fixing for v2 or mixed chains; the existing mock `Ver` rules behave as specified.
- Test chains need a `.sig`/`.sig2` per manifest; the synth publishers write none, so the e2e uses a scratch signer helper in `/Volumes/ai-models/research/weftos-agent-notes/scratch/signer` (reads key files, prints nothing secret).
- Pin provisioning options (no decision): `adr131-d1-pin-provisioning-options-2026-11-09.md`.
- Real-store cold join and refresh rerun: done, PASS on weftos-ci (see above).

## One-command real-store rerun (10:20 pile)
`/Volumes/ai-models/research/weftos-agent-notes/scratch/d1_policy_a_realstore.py [--bulk] [--trials N] [--kill4]` (needs a logged-in gcloud; already run on weftos-ci): signs every unsigned manifest under `drive-test/` with the throwaway key (that prefix only; the script refuses any other), runs the policy-A cold join (fast engine, old engine, and a `SEEDDRIVE_VERIFY=off` baseline) on the internal disk, runs `quiet_window.py --only refresh[,kill4]` with `SEEDDRIVE_VERIFY_PIN` from `pin.txt`, and writes JSON and markdown to `research/weftos-agent-notes/reports/`. `--bulk` is opt-in: it uploads a ~107 MB synthetic chain under `drive-test/` so the 15 s gate is meaningful (production's own head cannot be pinned with the throwaway key). `--loopback` dry-runs against the gcsfake and never touches GCS; proved 2026-11-09 (report `d1-policy-a-realstore-loopback-dryrun-*.md`: unsigned seed chain signed, cold join `sig_verified: true` for both engines, refresh pass).
Land dry run (no merge): clean `merge-tree` with target-0.8.5; the diff-gate would reject (new deps, devtools `unsafe`, test `net`) and the path dependency on the unversioned mock blocks CI. Report: `reports/d1-policy-a-land-dryrun-2026-11-09.md`.
