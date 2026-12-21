# v0.8.6-rc.1 tag runbook

Written 2026-12-21 on `lane/086-rc1-bump` (cut from `origin/target-0.8.6` at `6ccbccc7e`). Nothing in this
document has been run against the network; the workflow facts come from reading
`.github/workflows/*.yml`, `scripts/release/*`, `docs/deployment/release.md` and the `weaver update`
sources, and from one local `dist plan --tag=v0.8.6-rc.1` run (section 1). The bump commit is
`chore(release): bump to 0.8.6-rc.1` on the lane branch. Nothing has been tagged, pushed or signed.

## 1. State when this was written

| Item | State | How known |
|---|---|---|
| Workspace version on the base | `0.8.5` (`[workspace.package]` in the root `Cargo.toml`), not `0.8.5-rc.2`; the `rc.2` text is only in dated docs and `scripts/bench/baseline.json` | `git grep`, `git show 223e8eacc` |
| Tags present locally | `v0.8.5` (annotated, on `c56b4637a`), `v0.8.5-rc.1`; no `v0.8.6-*` | `git tag --list` |
| Bump commit | one commit, 16 files: workspace version, 44 workspace pins, 7 member manifests, 31 catalog entries, `facts.json`, two ADR quotes, four lockfiles (76 + 5 + 1 + 1 workspace-member lines, no third-party crate moved) | `git show --stat` |
| Diff gate on the bump | `failed: 0`, `findings: []` against `origin/target-0.8.6` | `scripts/diff-gate.sh --json` |
| `dist plan --tag=v0.8.6-rc.1` (local, offline) | exit 0; `announcement_is_prerelease: true`; 4 apps (`clawft-gui-egui`, `clawft-weave`, `clawft-cli`, `weftos`); 7 build legs (Linux gnu and musl on x86_64 and aarch64, macOS x86_64 and aarch64, Windows msvc); 71 artifacts | local run |
| Release notes for the tag | `dist` found no `## [0.8.6-rc.1]` heading and used the `[Unreleased]` section as the body (today one entry: the vendor-name pass). The 0.8.5-rc.1 and 0.8.4-rc.N cut commits added a dated rc section instead; the rc.2 bump left `[Unreleased]` alone | `dist plan` JSON, `git show bac799ca6` |
| Self-hosted CI runner | not checked here; registration is the owner's | not determined |
| Secret `WEAVELOGIC_RELEASE_KEY` in environment `weftos-cogs` | not checked here (names are readable only with admin rights); the 0.8.5 runbook recorded it present on 2026-10-28 | not determined |

If more lanes land on `origin/target-0.8.6` before the tag, the bump commit must be re-applied on the final
tip: run the bump script again (section 4, step 1). It is idempotent and rewrites only the files it lists.

## 2. Who may run what

| Action | Agent / lead lane | Owner only |
|---|---|---|
| Read-only checks: `git`, `dist plan`, workflow reading, `gh ... view` reads | yes | |
| Run the bump script, commit locally on a lane branch | yes | |
| `scripts/build.sh check`, `clippy`, `gate`, `release-dry-run` (detach long runs) | yes | |
| `scripts/diff-gate.sh` runs and draft rows into a scratch file | yes | |
| Create the local annotated tag `v0.8.6-rc.1` | only after the owner says go for that commit | |
| Write `config/diff-gate-approvals.toml` or `config/diff-gate-owner-ledger.toml`; set `DIFF_GATE_OWNER_APPROVED`, the repository variable or the `diff-gate-approved` label | never | yes |
| Push a branch to `origin` (the public repository) | | yes |
| Push the tag | | yes |
| Approve the `host` job in environment `weftos-cogs` | | yes |
| Register the self-hosted `weftos-ci` runner; set or rotate secrets | | yes |
| Edit or delete the GitHub Release, delete the tag on `origin`, delete a ghcr package version | | yes |
| Dispatch any workflow (`gh workflow run`) | | yes |

## 3. Preconditions

1. The commit to tag is on `origin/target-0.8.6` (or a branch the owner names) and PR Gates are green on it.
   PR Gates run on the self-hosted `weftos-ci` runner; if it is not registered the gates queue and never
   report. The tag workflows themselves use GitHub-hosted runners (`ubuntu-22.04`, the macOS and Windows
   matrix legs) and need no self-hosted runner.
2. The diff gate passes for the final tip against `origin/target-0.8.6` (`failed: 0`). The bump adds none of
   its own findings. Any approval rows that other lanes need go in ledger-first, by the owner.
3. Environment `weftos-cogs` exists, holds `WEAVELOGIC_RELEASE_KEY`, has a required reviewer who is present,
   and allows tags matching `v*` (`v0.8.6-rc.1` matches). The `host` job waits for that reviewer.
4. `WEAVELOGIC_RELEASE_KEY` is the seed of the key pinned as `WEFTOS_RELEASE_PUBKEY_HEX` in
   `crates/clawft-weave/src/commands/update_signature.rs`; `scripts/release/sign-release.sh` aborts
   otherwise. The match cannot be checked from here.
5. `master` is not involved: an rc is not promoted and the target branch is not rolled.

## 4. Exact commands, in order

`origin` is the public repository. A pushed tag publishes every commit reachable from it.

### Step 1: final tip carries the bump (agent or owner, local)

```bash
git fetch origin
git switch lane/086-rc1-bump          # or the branch that holds the final tip
git log --oneline origin/target-0.8.6..HEAD
# If origin/target-0.8.6 moved: rebase or merge it in, then re-apply the bump (idempotent):
#   <lane-logs>/086/rc1/bump.sh "$PWD" --check
#   git diff --stat            # expect nothing if the bump is already in the tree
grep -m1 '^version' Cargo.toml        # version = "0.8.6-rc.1"
git grep -n -F '"0.8.5"' -- Cargo.toml crates/*/Cargo.toml tools/*/Cargo.toml agents/catalog.json   # expect no output
cargo metadata --locked --offline --format-version 1 >/dev/null && echo lock-ok
```

### Step 2: local gates (agent may run; detach anything long)

```bash
scripts/build.sh check
scripts/build.sh clippy
DIFF_GATE_BASE=origin/target-0.8.6 scripts/diff-gate.sh --json --base origin/target-0.8.6 --head HEAD
scripts/build.sh gate                          # full phase gate; includes check 0 (diff gate) and the vendor-name check
scripts/build.sh release-dry-run               # host-triple packaging rehearsal, a full LTO build
dist plan --tag=v0.8.6-rc.1 --output-format=json | jq '{announcement_tag, announcement_is_prerelease}'
```

`gate` runs the workspace test suite and takes about an hour. The owner rule is targeted tests only on the
Mac, so run it detached, or on the CI host.

### Step 3: push the bump (owner)

The tip must reach `origin` before the tag, because the tag workflows check out the tag and the release
commit must already be reviewed history.

```bash
# fast-forward the target branch, if it has not moved:
git push origin <final-tip-sha>:refs/heads/target-0.8.6
# or open a pull request from the lane branch and merge it through PR Gates.
```

Ledger-first: only needed when the final tip adds approval rows (it does not for the bump alone). Then the
owner appends rows to `config/diff-gate-approvals.toml` and the matching sha256 entries to
`config/diff-gate-owner-ledger.toml` and pushes that commit to the base branch first, so the gate reads the
entries at the base tip. Hash rows with `scripts/diff-gate.sh --ledger-hash <file>`.

Wait for PR Gates (or the push-triggered gate run) to go green on the pushed tip.

### Step 4: create the tag (owner, or an agent on the owner's explicit go)

```bash
git tag -a v0.8.6-rc.1 -m "Release v0.8.6-rc.1" <final-tip-sha>
git cat-file -t v0.8.6-rc.1                      # tag
git rev-parse v0.8.6-rc.1^{commit}               # must equal <final-tip-sha>
git show --stat v0.8.6-rc.1 | head -20
git show v0.8.6-rc.1:Cargo.toml | grep -m1 '^version'    # version = "0.8.6-rc.1"
```

The tag must equal the workspace version without the `v`. `release.yml` accepts `v[0-9]+.[0-9]+.[0-9]+*`
(line 71) and `sign-release.sh` accepts the same set (line 29), so `-rc.1` passes both.

### Step 5: push the tag (owner; the single irreversible trigger)

```bash
git push origin refs/tags/v0.8.6-rc.1      # one tag by name; never `git push --tags`
```

### Step 6: approve the signing job (owner)

The `host` job needs `plan`, the local artifact matrix, the global artifacts and `build-wasi` to have
succeeded, then waits for the `weftos-cogs` reviewer. The matrix took 57 to 66 minutes for 0.8.5.

```bash
gh run list --repo WeftOS/weftos --workflow Release --limit 3
gh api repos/WeftOS/weftos/actions/runs/<RUN_ID>/pending_deployments        # read: shows the environment id
# approve in the Actions page ("Review deployments"), or:
gh api -X POST repos/WeftOS/weftos/actions/runs/<RUN_ID>/pending_deployments \
  -F 'environment_ids[]=<ENV_ID>' -f state=approved -f comment='rc.1'
```

## 5. What each workflow does for a tag with a `-` suffix

| Workflow | Runs for `v0.8.6-rc.1`? | Effect |
|---|---|---|
| `Release` (`release.yml`, cargo-dist 0.31.0) | yes | `plan`, 7 build legs, `build-wasi`, global artifacts, then `host` (needs reviewer approval). `host` signs (`weftos-release.json` and `.sig`) and creates the GitHub Release with `--prerelease` because `announcement_is_prerelease` is true. Body is the `[Unreleased]` CHANGELOG section. |
| `publish-homebrew-formula` (inside `Release`) | skipped | its `if` is `is-prerelease != 'true' \|\| publish-prereleases == 'true'`; `publish-prereleases` is not set in `[workspace.metadata.dist]` (`release.yml` line 433) |
| `Publish Crates` (`publish-crates.yml`) | triggered, job skipped | line 19: `if: github.event_name == 'workflow_dispatch' \|\| (startsWith(github.ref, 'refs/tags/v') && !contains(github.ref, '-'))`. Nothing reaches crates.io. A manual `workflow_dispatch` bypasses this condition, so nobody dispatches it for the rc. |
| `Release SBOM`, `Release (Knowledge Base)`, `Browser WASM` (tag job) | yes | each waits for the Release to exist (`wait-for-release.sh`) and uploads its assets |
| `Release (Docker)` | yes, after `Release` succeeds | builds amd64 and arm64, pushes `ghcr.io/weftos/weftos:0.8.6-rc.1`; `docker-tags.sh` prints `latest` only for a plain `X.Y.Z`, so `:latest` does not move |
| `Site facts` (`publish` job) | yes, after `Release` succeeds | regenerates `facts.json` from the tag and attaches it to the Release |
| `Release Gate` | only on failure | when `Publish Crates` or `Release (Docker)` ends in failure it adds a "Release incomplete" footer and sets prerelease (already set for an rc) |
| Diff gate | no | a tag push runs none |

Tag patterns read: `release.yml` `v[0-9]+.[0-9]+.[0-9]+*`; `release-kb.yml`, `release-sbom.yml`,
`wasm-browser.yml` `**[0-9]+.[0-9]+.[0-9]+*`; `publish-crates.yml` `v*`.

## 6. What to watch

1. `plan` is green and lists 4 apps and 7 legs (an empty matrix fails the run).
2. All 7 `build-local-artifacts` legs and `build-wasi` are green. The 0.8.5-rc.1 attempt failed on Windows
   msvc, aarch64-apple-darwin and browser WASM, which were fixed before 0.8.5; check those three first.
3. `host` is waiting for approval, then green; the log line `sign-release: signed N assets of v0.8.6-rc.1`.
4. The Release page shows `Pre-release`, archives for all 7 targets, `weftos-release.json`,
   `weftos-release.json.sig`, `dist-manifest.json`, the WASI module, then (later) SBOMs,
   `weftos-docs-v0.8.6-rc.1.rvf`, browser WASM files and `facts.json`.
5. `Publish Crates` shows as skipped, not failed.
6. `Release (Docker)` is green and its smoke test passes; `docker manifest inspect
   ghcr.io/weftos/weftos:0.8.6-rc.1` resolves; `:latest` still points at the 0.8.5 digest.
7. Verify the signature by hand (recipe in `docs/deployment/release.md`, "Release signature").

## 7. How the fleet picks up the rc

`weaver update` reads only `https://github.com/WeftOS/weftos/releases/latest/download/dist-manifest.json`
(`update_release.rs`, `manifest_url`). GitHub's "latest" is the newest release that is not a prerelease, and
`Release` creates this one as a prerelease. So `weaver update` and `weaver update --check` keep reporting
v0.8.5 and do not offer the rc. `scripts/install.sh` also asks for the latest release and skips it.
There is no channel or tag flag in `UpdateFlags`.

Ways to run the rc, owner's choice:

1. Per-package installer or archive from the release, by tag. Installer name pattern from
   `docs/deployment/release.md`: `<package>-installer.sh` (for example `clawft-weave-installer.sh`); confirm
   the exact asset names on the release page. For a manual install, check the archive against its `.sha256`
   and `weftos-release.json` (whose signature item 7 of section 6 verifies), then replace `weaver`, `weft` and
   `weftos` and restart the daemon.
2. Container: `ghcr.io/weftos/weftos:0.8.6-rc.1`.
3. Make the rc the "latest" release, so `weaver update` offers it to every node that runs it:
   `gh release edit v0.8.6-rc.1 --repo WeftOS/weftos --prerelease=false`. This also changes what
   `scripts/install.sh` installs for new users. Undo with `--prerelease`. The `Release Gate` footer never
   clears the flag, so a later failure would set it back by itself.

Behaviour once a node runs the rc: its version string is `0.8.6-rc.1`; `parse_semver` orders it above 0.8.5
and below a later stable `0.8.6`. While "latest" is still v0.8.5, `weaver update` on the rc node says
"This build is newer than the latest release; not downgrading" and stays put. `weaver update
--allow-downgrade` installs the 0.8.5 release if you want to go back.

## 8. Rolling back a bad rc

| What | Reversible | How (owner) |
|---|---|---|
| Tag on `origin` | yes | `git push --delete origin v0.8.6-rc.1`, then `git tag -d v0.8.6-rc.1` locally |
| GitHub Release and assets | yes | `gh release delete v0.8.6-rc.1 --repo WeftOS/weftos --yes` (add `--cleanup-tag` to drop the tag in the same call). The signature goes with the release; sigstore attestations remain in the public log. |
| crates.io | nothing was published | the publish job is skipped for a `-` tag |
| Homebrew tap | nothing was published | |
| Docker `0.8.6-rc.1` | partly | delete that package version in GitHub Packages; `:latest` was never moved |
| Nodes already on the rc | yes | `weaver update --allow-downgrade` while "latest" is v0.8.5 |
| The bump commit on the target branch | yes | revert the commit, or leave it and cut `v0.8.6-rc.2` from a new bump |

Prefer a new tag (`v0.8.6-rc.2`, a fresh bump) over re-pushing `v0.8.6-rc.1` once any node may have installed
it. If the run failed before the Release was created (no `gh release create` ran), deleting the tag and
pushing it again is safe: nothing persisted outside the workflow runs. A failed `host` job can be re-run from
the Actions page without a new tag; it asks for approval again.

## 9. Not determined here

- Whether the self-hosted runner is registered and PR Gates are green on the final tip.
- Whether `WEAVELOGIC_RELEASE_KEY` matches the pinned public key, and who the `weftos-cogs` reviewer is.
- Whether the Windows msvc, aarch64-apple-darwin and browser WASM legs pass on this tip; no cross build was run.
- The exact installer asset names for this tag (read from `release.md`, not from a release).
- Whether the owner wants a dated `## [0.8.6-rc.1]` CHANGELOG section instead of the `[Unreleased]` fallback
  (the body is currently one entry long).
