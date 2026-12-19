# Lane land-vendornames progress (0.8.6, card aa0d4f64)

Branch `lane/086-vendornames`, cut from `target-0.8.6` (f13c8b221). Local commits only; nothing pushed.

## What was done

Re-port of `w2/vn-weftos-vendor-names` (cut from 4f4c5c362, 1,133 commits behind) onto the 0.8.6 base.
The four source commits were cherry-picked with directory-rename detection off
(`git -c merge.directoryRenames=false cherry-pick --no-commit`). Six files conflicted and were resolved
by hand. The result was then checked with the vendor-marks gate, and what the gate flagged was fixed
mechanically (listed below). No hand editing of the 1,000 other commits' worth of drift was needed.

Conflict resolutions:
- `voice/hosted_realtime.rs`: keeps the base's hand-written `Debug` with `[REDACTED]` (FU-5) and its test,
  renamed to `HostedRealtimeConnectParams`.
- `weftos-store/tests/s2_worktree.rs`: keeps the base's split into `s2_worktree_*.rs`; the fixture path
  strings in the split files were renamed by script.
- `package.json`, `.gitignore`, `docs/adr/README.md`, `docs/src/.../clawft/index.mdx`: base text kept, the
  names applied on top. `package.json` only changed one phrase in `rufloPinNote` (the deps lane edits
  `rufloPin` in the same object).
- `teamspec.rs`: base had already hoisted `Declared<T>`; base kept.
- `agents/catalog.json`: regenerated with `node scripts/agents-catalog.mjs` (digest), `--check` passes.

Added on top of the branch (review findings):
- `clawft-llm/src/router.rs`: the deprecated model prefix `xai/<model>` still routes to the hosted provider
  (`route` and `strip_prefix`), with a test. Without it a configured `xai/...` model was silently sent to
  the default provider.
- ADR-074 and ADR-075 (files renamed by role): `Updated` line notes the rename.
- `CHANGELOG.md` Unreleased entry.
- Allowlist entries for what the gate found on the 0.8.6 base that the old branch did not know about.

## Verification (all on this Mac, `CARGO_TARGET_DIR` on the external drive)

| Check | Result |
|---|---|
| `scripts/build.sh check` | clean (workspace, per-package feature sets, wasm ecc assertion) |
| `scripts/build.sh clippy clawft-types clawft-llm clawft-core clawft-services clawft-cli clawft-kernel clawft-weave weftos-cos weftos-store weftos` (-D warnings, all targets, --no-deps) | rc=0 |
| `scripts/build.sh clippy clawft-channels --features voice-hosted` | rc=0 |
| test clawft-types | 695 passed |
| test clawft-llm | 232 passed, 1 skipped (includes the new prefix test) |
| test clawft-core `--lib` filter llm_adapter | 42 passed |
| test clawft-services `--lib` filter session_cap | 15 passed |
| test clawft-channels `--features voice-hosted --lib` | 459 passed, 3 skipped |
| test clawft-kernel `--test golden_snapshots` | 14 passed |
| test clawft-kernel `--lib` filter infer_proxy | 129 passed |
| test clawft-weave `--lib` filters agent_install / infer_cfg / infer_remote / project_profile | 5, 4, 5, 5 passed |
| test weftos (whole crate, includes init_hosts) | 110 passed |
| test weftos-store `s2_worktree`, `_share`, `_promote_retry`, `_handoff` | 37 passed |
| test weftos-cos `--lib` filter inbox | 5 passed |
| test clawft-cli filter mcp | 120 passed |
| node tests: agents-team-validate (25), agents-validate (10) | pass; `tapestry-team-bus.interop` 2 skipped (needs a live ruflo) |
| `node scripts/agents-catalog.mjs --check` | up to date |
| `scripts/vendor-marks-check.sh` on the final tree | clean, exit 0 |
| same, with `let provider = "xai";` planted in a new tracked-candidate file | FAIL, exit 1 (file:line and term only) |
| `scripts/vendor-marks-check.sh --self-test` | ok (clean passes; 5 planted terms and a file name fail) |
| `scripts/diff-gate.sh` (base target-0.8.6) | 31 findings, all covered by the drafted rows file, none beyond it |

Not run: full workspace tests (owner rule), browser/WASM targets, Windows clippy, container builds, the
live-key voice test (`#[ignore]`, needs a real key and endpoint), any run of the changed
`weftos init --tapestry` against a real Tapestry host.

## Diff gate

Rows drafted, not applied: `/Volumes/ai-models/weftos-worktrees/lane-logs/086/rows-vendornames-2026-12-19.toml`
(1 net row for the renamed `hosted_realtime.rs`, 7 blob-scoped sensitive-crate rows in clawft-kernel and
clawft-weave). They are comment/example/alias-only edits there. `.github/workflows/pr-gates.yml` gains one
step; it passes on the existing unscoped ci-workflow row. Rows are blob-scoped: re-pin after any further
edit of a listed file, and after the rebase if another lane touches them.

## Owner decisions (behaviour that is more than a rename)

1. **No built-in vendor endpoint or model.** The branch removes the default hosted API base
   (`providers.hosted`), the default model, the key-prefix detection, and the default voice endpoint and
   realtime model. A user who relied on only `XAI_API_KEY` and the defaults now gets the local voice path
   and no hosted provider until `providers.hosted.apiBase` / `voice.hosted.endpoint` and model are set.
   The old key, mode values, env var and `xai/` model prefix are still read. To keep identical behaviour
   the old defaults would have to come back as a deprecated fallback (allowlisted alias lines in
   `voice.rs`, `provider.rs`, `config.rs`). Not done here: it re-adds the vendor endpoint to code.
2. **Written names change.** Config, audit and token records are now written with the new names
   (`hosted`, `hosted_s2s`, `tapestry`). Old files read fine; an older binary reading a file written by
   this one will not know the new values (forward compatibility only).
3. **`.grok/` to `.tapestry/` project directory** and `weftos init --tapestry` output paths. An existing
   `.grok/` is not migrated. The Tapestry fork's own working branches use `.tapestry`/`TAPESTRY_HOME`, but
   the pinned checkout used for `xai-tool-protocol` (rev 30302eb1) still reads `.grok`. Confirm which the
   hosts in the field run. `weftos-store` `EDITOR_AGENT_DIRS` already lists `.tapestry` but not `.grok`.
4. **`docs/grok-build-fork/` is not renamed** (only the one design note moved to `docs/tapestry-fork/`).
   A directory rename now collides with the mesh-bots lanes that add files there. Suggest a single
   `git mv` after they land; then drop the docs entries from the allowlist.
5. **MCP tool schema** `work.kickoff` host enum is now `claude | codex | tapestry` (deprecated `grok` is
   still accepted by the CLI it shells out to).
6. **`xai-tool-protocol` / `xai-tool-types`** are crate names of the fork git dependency; they stay and are
   allowlisted as third-party names (weft-computer-hub, clawft-weave Cargo.toml, both lockfiles).

## Overlap with other lanes

- mesh bots (clawft-weave, bots/*): `crates/clawft-weave/src/{agent_install,infer_cfg,infer_remote,infer_remote_tests,project_profile}.rs`,
  `crates/clawft-weave/Cargo.toml` is NOT edited (allowlisted only); `docs/grok-build-fork/*` NOT edited.
- rvf (clawft-cow-memory, kernel persistence): none touched. `crates/clawft-kernel`: `infer_proxy/hosted.rs`,
  `infer_proxy/tests_hosted.rs`, `workload_kind/leader.rs` (comments and test fixtures only) and the
  golden snapshot `default_config.snap`.
- deps (lockfiles): no lockfile edited; `package.json` one phrase in `rufloPinNote`; `crates/clawft-channels/Cargo.toml`
  feature `voice-xai` renamed `voice-hosted` (no dep change).
- release-prep: `CHANGELOG.md` Unreleased section, `config/vendor-marks-allowlist.txt` is new.
- Renamed dirs and files (rebase hazards for anyone editing them): `.grok/` to `.tapestry/`,
  `docs/grok/` to `docs/tapestry/`, `.metaharness/hosts/grok` to `tapestry`, `scripts/grok-*` to `scripts/tapestry-*`,
  `voice/xai_*.rs` to `voice/hosted_*.rs`, `init/render_grok.rs` to `render_tapestry.rs`, ADR-074/075/guide/research files.

## rust-review summary

Library/application mix, edition 2024. Clippy and tests were run (above).
- Must fix: none found beyond item 1 above (a behaviour decision, not a defect).
- Should fix: none outstanding. Fixed in this lane: silent misrouting of `xai/` models
  (`clawft-llm/src/router.rs:164`, rule: keep public behaviour identical).
- Consider: `hosted_api_key_from_env` prints its one-line deprecation notice with `eprintln!`
  (`clawft-types/src/config/voice.rs:185`; `log`/`tracing` preferred, clawft-types has no such dependency, so
  left); `VoiceHostedConfig::realtime_url` returns an empty `String` for "not configured" where
  `Option<String>` would be the Rust shape (`voice.rs:237`, public signature, left to keep the API).
- Good: aliases are read-only and covered by tests (`legacy_voice_names_still_parse`, provider fallback
  alias, `ClientLabel` alias, router prefix); the API key is never logged; the credential `Debug`
  redaction survived the port.
