# Plan: dual-sign COG-008 cog repository entries (card 85849e4e, audit F5, P1)

Lane `lane/086-cog008`, based on `lane/086-final` (ec9748e0a), 2026-12-21. Plan only: no code, no key,
no push. Sources: `docs/research/pq-exposure-audit-2026-12.md` (F5, F8, F11), ADR-063 (dual signing,
amendment 4), ADR-105 (cog sources), ADR-129 (`weftos-pq-sign`), and the pinned `weftos-cogs` release
v0.1.4 (`643b89f`), read from the local Cargo git checkout (read-only).

## 0. Corrections to the card's premises

1. **The verifier is not in this repository.** `crates/weftos-cog-repo` no longer exists here. The
   COG-008 code (`cog-repo`, `cog-sources`, `cog-host`, `cog-market`) lives in the public
   `WeftOS/weftos-cogs` repo and WeftOS consumes it as a git dependency at `Cargo.toml:503-505`
   (rev `643b89f1a02d08c9b15ca4696f09554a241331bb`). So the verifier-side change cannot be made or
   tested on this branch. This lane therefore ships the plan only. The WeftOS-side changes are small
   consumer edits listed in section 6; they are planned, not made, because the lane brief limits
   code to the verifier.
2. **Key custody is a controlled host, not a CI secret, for cogs.** `weftos-cogs/.github/workflows/build.yml`
   says "This public workflow does not have WEAVELOGIC_RELEASE_KEY" (COG-012 Q1) and
   `scripts/release-gate.sh` signs with `--key <pem>` on a controlled host. `WEAVELOGIC_RELEASE_KEY`
   as a CI secret is the `weaver update` path (`scripts/release/sign-release.sh`). The same Ed25519 key
   signs both. The ML-DSA key follows the cog custody model (a 0600 file on the controlled host).
3. **`weftos-pq-sign` does not build for `wasm32-unknown-unknown`.** Checked today:
   `cargo check -p weftos-pq-sign --target wasm32-unknown-unknown` fails in `getrandom 0.4.3`
   ("wasm32-unknown-unknown are not supported by default; enable the wasm_js feature"). `cog-repo`'s
   library is used by the browser `cog-manager` (wasm, `default-features = false`). The PQ code must sit
   behind a cargo feature that the wasm consumer leaves off.
4. **There are three verification sites, not two** (the card names two): `cog-sources`
   `install.rs`, `cog-host` `lib.rs` (the appliance `POST /install`) and the `cog-repo` CLI
   (`verify`, `install`). All three need the change.
5. `weftos-pq-sign` 0.8.5 is published on crates.io (created 2026-12-19), so `weftos-cogs` can depend on
   it by version without a path or git dependency.

## 1. Current entry format and verification path (v0.1.4)

Citations are `weftos-cogs` @ `643b89f` unless a path starts with `crates/clawft-` or `Cargo.toml`
(this repo).

Entry format:
- `registry.json` schema 1: `Registry { schema, repo, updated, cogs }`, `CogEntry` with
  `artifacts: BTreeMap<arch, Artifact>` (`cog-repo/src/lib.rs:26-52`).
- `Artifact { path, size, sha256, sig, manifest_path }` (`lib.rs:88-99`). `sig` is Ed25519 over the raw
  binary bytes, 128 hex. No `deny_unknown_fields`, so a reader built from this struct ignores new
  fields. The id, version and arch are **not** inside anything signed; only the bytes are.
- `registry.json` itself is not signed. `release-manifest.json` records its sha256 and carries a detached
  Ed25519 `.sig` (`cog-repo/src/attest.rs:39-54`, `docs/cogs/cog-sources.md:216-218`), but the install
  path does not fetch or check it.
- Signer: `weft-cog-repo sign` refuses unless the key equals the pinned key (`cog-repo/src/main.rs:154-166`),
  and refuses payloads that are not ELF/Mach-O/wasm or that start with `weftos-release-`
  (`lib.rs:107-138`).
- Pin: `WEAVELOGIC_PUBKEY_HEX` (`lib.rs:21`), `weavelogic_key()` (`lib.rs:141-147`). Private sources pin
  Ed25519 keys in `pinned_keys` (`cog-sources/src/config.rs:100-115`); `weftos` sources use the compiled-in
  key plus the extra WeftOS signer set (`WEFTOS_PINNED_SIGNERS`, empty today,
  `crates/clawft-kernel/src/workload_pkg/trust.rs:18`).

Verification path:
- `verify_artifact` checks size, sha256, then Ed25519 (`lib.rs:184-209`); `verify_artifact_unrevoked`
  refuses a revoked key first (`lib.rs:213-223`). `RevokedKeys` is keyed by Ed25519 key hex
  (`cog-repo/src/revoked.rs`).
- `weaver cog install` -> `cog_cmd.rs:467` `fetch_verified` -> `cog-sources/src/install.rs:178-216`
  (`verify_with_any`, `install.rs:223-248`). Provenance is written with `trust: "ed25519-signed"`
  (`install.rs:205`; field doc `install.rs:49`), `signer_key_id` is `ed25519:` plus 16 hex
  (`install.rs:104-108`). `install_into_host` maps `trust` to the host label and signed flag
  (`install.rs:261-265`): any unknown trust string falls to the Cognitum, unsigned arm.
- Appliance: `cog-host` `install_with` verifies `req.sig` against `weavelogic_key()` when `req.signed`
  (`cog-host/src/lib.rs:157-168`); `InstallReq` has no arch and no PQ field (`lib.rs:103-122`).
  The browser manager uploads the registry's `sig` here.
- CLI: `weft-cog-repo verify` and `install` (`cog-repo/src/main.rs:418-480`, `:482`, `:529`).
- WeftOS consumers of the trust string: `crates/clawft-kernel/src/workload_pkg/pack.rs:38`
  (`SHAREABLE_TRUST = ["ed25519-signed", "source-build"]`, enforced at `pack.rs:249-252`; a new label
  would be refused for `--redistributable`), `crates/clawft-kernel/src/mesh_artifact_pkg.rs:84`
  (only matches `cognitum`), `crates/clawft-weave/src/commands/cog_cmd.rs:467-471` and
  `crates/weft-licence/src/registry.rs:97` (both build a `FetchCtx` struct literal).

## 2. Dual-signature design

Reuse `weftos_pq_sign::DualSignature` and `mldsa65` (ADR-129), the **bound v3 suite**
(`DualSignature::sign_bound`, verified with `verify_pq_required`; v2, legacy and ML-DSA-stripped
signatures are refused by that call, `dual.rs:396-450`). Same pattern as ADR-063 amendment 4.

### 2.1 What is signed

Keep `Artifact.sig` exactly as is (Ed25519 over the raw binary), so old clients keep verifying.
Add one optional field, `Artifact.pq_sig: Option<String>` (`serde(default, skip_serializing_if =
"Option::is_none")`), the base64 of `DualSignature::to_bytes()` (about 3.4 KB raw, 4.5 KB base64).
It signs a **statement**, not the binary:

```
weftos-cog-artifact-v1\n
id=<cog id>\n
version=<version>\n
arch=<registry arch key>\n
size=<decimal bytes>\n
sha256=<64 lowercase hex>\n
```

with FIPS 204 context `weftos/cog-repo/artifact/v1`. `bound_signing_bytes` prefixes the bound
domain, so neither half can be replayed as a raw-binary signature or as a
`weftos-release-v1` release signature (a binary must start with an executable magic, `check_signable`).
This also binds id, version and arch, which the legacy signature never did. The Ed25519 half of the dual
signature is made with the same pinned Ed25519 key. SHA-256 binds the bytes (collision/second-preimage
resistance is not the weak point under a CRQC).

A new client in PQ mode needs **both**: the legacy `sig` verifies (unchanged path) and `pq_sig`
verifies under `(pinned Ed25519 key, pinned ML-DSA-65 key)`. An attacker must break both algorithms.

### 2.2 Pins

- New file `crates/cog-repo/pq/weavelogic-cog-ml-dsa-65.vk` (1952 raw public-key bytes), compiled in with
  `include_bytes!`, plus `WEAVELOGIC_PQ_PUBKEY_SHA256_HEX` and a unit test that the file hashes to the
  constant (a swapped pin fails the build). Full 32-byte hash, not a 16-hex id (audit F11).
- `weftos` sources: compiled-in Ed25519 + ML-DSA pin. `private` sources (phase 2): optional
  `pinned_pq_keys` (hex) and `pq = "off" | "accept" | "required"` in `[[cog_source]]`; `keygen --pq` and
  `sign` for private repos write `pq_public_key` in `repo.toml`.
- Extra WeftOS signer anchors (`WEFTOS_PINNED_SIGNERS`, empty) have no PQ pin. A test asserts that every
  extra anchor has one before `Required` can be compiled in.
- Revocation: a `signer_key` entry whose id is `ml-dsa-65:<sha256 of the vk>` revokes the PQ key
  (`RevokedKeys` gains the check). A revoked Ed25519 pin already fails the dual verify.

### 2.3 Policy and the cutover rule ("pq required" epoch)

```
enum PqPolicy { Accept, Required }
```

| `pq_sig` | policy / ratchet | result |
|---|---|---|
| present, both halves verify | any | accept, trust `ed25519+ml-dsa-65` |
| present, any half bad (wrong key, stripped ML-DSA, v2/legacy suite, statement mismatch) | any | refuse (`PqRejected`), even under `Accept` |
| absent | `Required`, or the source's ratchet is set, or the registry declares `pq_required` | refuse (`PqRequired`, a `Downgrade` when the ratchet caused it) |
| absent | `Accept`, ratchet clear | accept, trust `ed25519-signed` |

Where "epoch" lives, in three layers (like `chain_pq.rs:19-31`):
1. **Compiled policy.** `pub const WEAVELOGIC_PQ_POLICY: PqPolicy` in `cog-repo`. `Accept` in the
   verifier-first release, `Required` in a later one. This is the authoritative epoch for fresh clients:
   the unsigned registry cannot lower it. Older clients stay Ed25519-only; they cannot be fixed after the
   fact (same argument as F4).
2. **Registry flag.** `Registry.pq_required: bool` (serde default false, omitted when false), set when
   every entry is dual-signed. Unsigned, so it is only a *ratchet input* (it can raise the bar, never
   lower it); it is also recorded in `release-manifest.json`, which is signed.
3. **Local ratchet.** A client records, per source name, the first time it verifies a dual artifact or
   sees `pq_required = true` (`PqSeen`, a small JSON file in the runtime dir, written by the caller, so
   the library stays free of I/O: `FetchCtx.pq_seen`). After that an Ed25519-only artifact from that
   source is a `Downgrade` even under `Accept`. This closes the soak window between "verifier shipped"
   and "policy flipped".

Residual risk to state to the owner: a client at `Accept` with a clear ratchet, talking to an attacker who
controls the registry host and holds a forged Ed25519 signature, is still fooled. That is the window
between phases 1 and 3, and it ends when the fleet runs the `Required` build.

### 2.4 Provenance and labels

- `Provenance.trust` gains `"ed25519+ml-dsa-65"` and `signer_pq_key_id: Option<String>`
  (`ml-dsa-65:<64 hex of sha256(vk)>`). `signer_key_id` is unchanged.
- `install_into_host` (`install.rs:261-265`) must map `ed25519+ml-dsa-65` to `(WeaveLogic, signed)`.
  Forgetting this silently labels a dual-signed cog as unsigned Cognitum. A test pins it.
- WeftOS `pack.rs:38` `SHAREABLE_TRUST` must accept the new label **before** a client that emits it is
  deployed, or `weaver workload pack --redistributable` starts refusing freshly installed WeaveLogic cogs.

### 2.5 Feature layout and API stability

- `cog-repo` feature `pq` (dependency `weftos-pq-sign = "0.8.5"`, `default-features = false`); `cli`
  implies it; `cog-sources` and `cog-host` enable it; `cog-manager` (wasm) does not. Without `pq` the
  crate compiles as today and `pq_sig` is carried but not verified (the wasm manager never verifies
  signatures; the host does).
- Keep `weftos-pq-sign` types out of the public API (take and return bytes and crate-local newtypes).
  WeftOS builds the same crate from a path while `weftos-cogs` would pull it from crates.io; Cargo then
  compiles two copies, which is harmless only if no type crosses the boundary.
- Adding a public field to `Artifact` and `FetchCtx` is a semver break: release as `weftos-cogs` 0.2.0
  (owner tags). `InstallReq` gains `pq_sig` and `arch` with serde defaults (old managers keep working
  under `Accept`).
- ML-DSA-65 verify cost on the armv7 appliance is unmeasured; measure in the test-node step.

## 3. Key generation and custody (owner steps)

Nothing below is run by an agent. The key is a new ML-DSA-65 key for cog signing; recommendation is a
**separate** key from the F4 `weaver update` ML-DSA key (the Ed25519 half stays the shared pinned key).
The command is the `pq-keygen` subcommand added by the weftos-cogs change (it wraps
`weftos_pq_sign::keyfile::save_new`: `create_new`, mode 0600, refuses to overwrite, refuses a symlink,
never prints the secret). It prints only the public key hex and its sha256, and writes the raw public key
to `--pub-out`.

Run on the controlled signing host, from a checkout of the weftos-cogs branch that contains the change,
outside any git work tree for the secret path:

```
cargo build --release -p cog-repo
umask 077
mkdir -p "$HOME/secure"
./target/release/weft-cog-repo pq-keygen --out "$HOME/secure/weavelogic-cog-release.mldsa65" --pub-out crates/cog-repo/pq/weavelogic-cog-ml-dsa-65.vk
stat -f '%Lp' "$HOME/secure/weavelogic-cog-release.mldsa65"
shasum -a 256 crates/cog-repo/pq/weavelogic-cog-ml-dsa-65.vk
```

On Linux use `stat -c '%a'` and `sha256sum`. Expected: mode `600`, and the two sha256 values equal. Then:

1. Record only the public-key sha256 (not the key) in the weftos-cogs decision record and in an ADR-105
   amendment here. The secret file path is never pasted into chat, tickets, shell history shared with
   others, or any tracked file. Do not export the key through an environment variable; the signer reads a
   file path (`--pq-key <file>`, or `WEAVELOGIC_PQ_KEY_FILE=<path>`, a path and not the content).
2. Back up the file the same way the Ed25519 PEM is backed up (offline, owner only). A lost ML-DSA key
   means a pin rotation release; a leaked one means revocation (section 2.2) and a new pin.
3. How the key reaches any CI secret store, if the owner decides cogs should be signed in CI at all (today
   they are not), is the owner's step. Nothing in this plan requires it.

If the signing host is not the host that built `pq-keygen`, copy only the public `.vk` file back to the
checkout that gets committed.

## 4. Exact change in the public `weftos-cogs` repo (described, not made)

Never touch its remote from a lane. Everything below is one reviewed change set, then an owner-run
push, tag and release.

`crates/cog-repo`
- `Cargo.toml`: feature `pq`; `cli = [..., "pq"]`; dependency `weftos-pq-sign`; version 0.2.0.
- `src/lib.rs`: `Artifact.pq_sig`; `Registry.pq_required`; `PqPolicy`; `WEAVELOGIC_PQ_POLICY`;
  `weavelogic_pq_key()`; `artifact_statement(id, version, arch, &Artifact) -> Vec<u8>`;
  `sign_artifact_pq(...)`; `verify_artifact_pq(bytes, id, version, arch, &Artifact, &Pins, policy,
  &PqSeen, &RevokedKeys) -> Result<PqVerified, PqError>` which calls the unchanged
  `verify_artifact_unrevoked` first, then the PQ check per the table in 2.3. `PqError` is a
  `thiserror` enum with stable codes (`pq_required`, `pq_rejected`, `pq_downgrade`, `pq_key_revoked`).
  `verify_artifact` keeps its signature.
- `src/revoked.rs`: ML-DSA key revocation entry.
- `src/main.rs`: `pq-keygen --out <file> --pub-out <file>`; `sign --pq-key <file>` (guard: the key's vk
  must equal the pinned vk, like `main.rs:165`; writes `pq_sig` per artifact, sets `pq_required` with
  `--require-pq`); `verify --require-pq`; `check-matrix` fails if a `pq_sig` is missing under
  `--require-pq`; `install` reports `ed25519+ml-dsa-65`.
- `src/attest.rs`: a second detached file `<doc>.sig.pq` (DualSignature, context
  `weftos/cog-repo/release-doc/v1`) beside the existing `.sig`; `verify-file --require-pq`.
- `pq/weavelogic-cog-ml-dsa-65.vk` and the sha256 constant (after section 3).
- `src/private.rs`: phase 2 (private-source PQ pins), same release or the next.

`crates/cog-sources`
- `install.rs`: call `verify_artifact_pq` in `verify_with_any`; `Provenance.signer_pq_key_id`;
  `trust = "ed25519+ml-dsa-65"`; `install_into_host` label mapping; a stable refusal code per `PqError`.
- `FetchCtx` gains `pq: PqPolicy` and `pq_seen: &PqSeen`; add `PqSeen` load/save helpers for the caller.
- `config.rs`: `pq` and `pinned_pq_keys` for private sources (phase 2).

`crates/cog-host`
- `InstallReq { pq_sig: Option<String>, arch: String }` (serde defaults); `install_with` verifies the
  dual signature when `signed`, under the compiled policy. The cog-manager client forwards `pq_sig` and
  `arch` from the registry entry.

Scripts and docs
- `scripts/release-gate.sh` passes `--pq-key` and `--require-pq` (phase 3); `scripts/release-verify.py`
  checks `pq_sig` presence and the `.sig.pq` files; `docs/cogs/cog-sources.md` documents the epoch;
  a new COG decision record states the key id sha256 and the cutover rule.

## 5. Rollout order

Phase 0 (owner): section 3. Publish the public key and its sha256 (decision record, ADR-105 amendment).

Phase 1 (verifier first, `PqPolicy::Accept`): release weftos-cogs 0.2.0 with the pins, dual verify,
ratchet and provenance; **no signer change yet**, registry unchanged. Here: bump the three `rev` pins
(`Cargo.toml:503-505`) and the version comments, add `ed25519+ml-dsa-65` to `SHAREABLE_TRUST`, update the
two `FetchCtx` literals, and wire `PqSeen` load/save in `cog_cmd.rs` and `weft-licence`. Ship through a
WeftOS release; rebuild and redeploy `cog-host` on appliances and the manager web page. Soak until the
owner is satisfied the fleet runs it (decision D6). Rows needed here (diff gate): `Cargo.toml`
(`deps`, git rev), `Cargo.lock`, and the sensitive-crate files touched.

Phase 2 (dual-sign): the controlled host runs `release-gate.sh --key <ed25519.pem> --pq-key <file>`;
registry now carries `pq_sig` and `pq_required = false`. Old clients ignore the field and verify `sig`.
New clients report `ed25519+ml-dsa-65`. Run `weft-cog-repo verify --require-pq` on the published tree
before announcing it.

Phase 3 (require): weftos-cogs release flips `WEAVELOGIC_PQ_POLICY` to `Required` and the signer sets
`pq_required = true` in the registry and the signed `release-manifest.json`; WeftOS bumps the rev
again. After this a stripped `pq_sig` is refused by every client that has the phase 1 or phase 3 build;
phase 1 clients that have seen a dual artifact refuse via the ratchet.

Order within a phase: consumers before producers (WeftOS accepts the label, then clients emit it, then
the signer starts producing it).

## 6. WeftOS-side change list (planned, small, no key needed)

- `Cargo.toml:503-505`: rev and version comments at phase 1 and again at phase 3 (diff gate: `deps`).
- `crates/clawft-kernel/src/workload_pkg/pack.rs:38`: `SHAREABLE_TRUST` gains `"ed25519+ml-dsa-65"`;
  test next to `workload_pkg/tests.rs:694`: a provenance with the new trust passes
  `--redistributable`, an unknown one still fails.
- `crates/clawft-weave/src/commands/cog_cmd.rs:467` and `crates/weft-licence/src/registry.rs:97`: new
  `FetchCtx` fields; `cog_cmd.rs:471` prints the PQ key id.
- `docs/adr/adr-105-cog-sources.md`: amendment (trust values, epoch, key fingerprint), and
  `docs/cogs/cog-sources.md` if present.
- Guard test: every `WEFTOS_PINNED_SIGNERS` entry needs a PQ pin before `Required` (2.2).

## 7. Test plan

Test keys are generated inside the tests (`ed25519_dalek::SigningKey::from_bytes(&[n; 32])`,
`mldsa65::SigningKey::from_seed(&[n; 32])`); the real pins are never loaded except by the pin-hash test.
Each test below fails if the dual check is removed or weakened; the last section is the mutation proof.

`cog-repo` (library):
1. `dual_entry_verifies`: sign with both halves; verifies; trust `ed25519+ml-dsa-65`.
2. `ed25519_only_entry_accepted_under_accept`: no `pq_sig`, policy `Accept`, ratchet clear; accepted as
   `ed25519-signed`.
3. `ed25519_only_entry_refused_under_required`: `PqRequired`.
4. `bad_ml_dsa_half_refused_even_under_accept`: flip one byte of the ML-DSA signature.
5. `stripped_ml_dsa_half_refused`: `ml_dsa65 = None` in a bound-suite signature (`PqAbsent`).
6. `v2_and_legacy_suites_refused`: unbound v2 and legacy placeholder suites are not post-quantum.
7. `statement_binds_id_version_arch_size_sha`: a valid `pq_sig` moved to another id, version, arch or
   sha256 is refused (four sub-cases).
8. `wrong_ml_dsa_key_refused`: signed by another ML-DSA key.
9. `legacy_sig_must_still_verify`: valid `pq_sig`, tampered binary signature: refused.
10. `ratchet_refuses_downgrade_under_accept`: after a dual artifact for source S is seen, an
    Ed25519-only artifact from S is `Downgrade`; a different source is unaffected.
11. `registry_flag_raises_the_bar_never_lowers_it`.
12. `old_reader_ignores_pq_sig`: deserialize new registry JSON into a local copy of the v0.1.4
    `Artifact` struct and verify with the v0.1.4 `verify_artifact`; passes. This is the
    backward-compat proof.
13. `new_reader_reads_old_registry`: a v0.1.4 `registry.json` parses and verifies under `Accept`.
14. `revoked_pq_key_refused`.
15. `pinned_vk_file_matches_constant` (the only test that reads the real pin).

`cog-sources`:
16. `fetch_verified_reports_dual_provenance`: `trust == "ed25519+ml-dsa-65"`, `signer_pq_key_id` set,
    `placement_eligible`.
17. `install_into_host_labels_dual_cog_weavelogic`: label and signed flag as for `ed25519-signed`.
18. `required_policy_refuses_ed25519_only_weftos_cog`: through `fetch_verified`; `private` source
    untouched in phase 1.

`cog-host`:
19. `signed_install_requires_pq_under_required` and `signed_install_accepts_dual`.

CLI (`weft-cog-repo`):
20. `pq_keygen_writes_0600_and_refuses_overwrite` (unix), prints no secret bytes (assert the output
    contains neither the seed nor the key-file bytes).
21. `sign_with_pq_key_then_verify_require_pq`; stripping any `pq_sig` makes `verify --require-pq` fail;
    `sign` refuses an ML-DSA key whose vk is not the pinned one.

WeftOS (phase 1 here): the `pack.rs` test in section 6, plus an end-to-end `weaver cog install` from a
local directory repo signed with test keys through a `private` source (needs phase 2 private support) or
a unit-level `fetch_verified` test with injected pins.

Mutation proof (run with the `prove-it-bites` skill before merge; expected failures): make the PQ verify
a no-op: 3, 4, 5, 6, 7, 8, 18, 19 fail; drop the statement fields: 7 fails; drop the ratchet check: 10
fails; drop the `install_into_host` mapping: 17 fails; drop `verify_artifact_unrevoked` on the legacy
half: 9 fails.

Done condition from the card: a cog installs on a test node whose `provenance.json` reads
`ed25519+ml-dsa-65`, and the same registry with `pq_sig` removed is refused after phase 3.

## 8. Not covered by this plan (record so it is not lost)

- The agent `manifest.json` shipped with each cog is unsigned (the statement could carry its sha256;
  deliberately left out to keep the first change reviewable).
- `cogpkg` package signing and `WEFTOS_PINNED_SIGNERS` (ADR-100, kernel) are separate Ed25519 trust roots;
  they fall under F7 (`pq-signed-records-migration`).
- `weaver update` (F4) is its own card.
- 16-hex key ids shown to operators (F11): `signer_key_id` is unchanged; the new PQ id is full length.

## 9. Owner decisions

D1. Separate ML-DSA key for cogs, or share the F4 release key? Recommended: separate.
D2. Custody: controlled host with a 0600 file (matches COG-012 Q1), or also CI? Recommended: controlled
    host only; the signer reads a path, never key bytes from an environment variable.
D3. Suite: bound v3 (recommended) or v2 (not recommended: its tag is unsigned, `verify_pq_required` refuses it).
D4. Sign a statement that binds id, version, arch, size and sha256 (recommended), or the raw binary again?
D5. Epoch mechanism: compiled policy plus registry flag plus local ratchet (recommended), or compiled
    policy only? The ratchet adds a state file in the runtime dir.
D6. Soak between phase 1 and phase 3: which fleet members must run the verifier first (weaver, appliance
    `cog-host`, manager web page), and for how long?
D7. Private-source PQ (`pinned_pq_keys`) in the same release (recommended phase 2 of the work) or later?
D8. Release number: weftos-cogs 0.2.0 (semver break on `Artifact` and `FetchCtx`), who tags and pushes
    (owner only).
D9. `weftos-pq-sign` from crates.io 0.8.5 (recommended) versus a git or path dependency; accept two
    compiled copies in the WeftOS build, with no pq-sign types in the cog crates' public API?
D10. ML-DSA key revocation entry format (`ml-dsa-65:<sha256>`), in the first release?
D11. Dual-sign `release-manifest.json` and `provenance.intoto.json` (`.sig.pq`) in the same change
     (recommended) or later?
D12. Accept the registry growth (about 4.5 KB base64 per artifact per arch)?
D13. Gate for `Required`: every extra WeftOS signer anchor must have a PQ pin (currently none exist).
D14. Accept that clients older than phase 1 stay Ed25519-only for good, and that old appliance
     managers cannot install once `Required` is on.
D15. Diff-gate rows for the phase 1 rev bump and the `pack.rs` / `cog_cmd.rs` / `registry.rs` edits
     (the lane cannot pin blobs that do not exist yet).
