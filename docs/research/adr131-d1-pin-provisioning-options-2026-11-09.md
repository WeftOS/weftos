# ADR-131 D1: where pinned signer fingerprints get provisioned (options, no decision)

Context: policy A (adopted) needs `SEEDDRIVE_VERIFY_PIN`, one or more SHA-256 fingerprints of the store's signing keys (ed25519 always; ml-dsa-65 too once heads are v2). The pin must reach the drive out of band, never from the store it protects. Today only the environment variable exists. This note compares where the value should live. Mathew picks.

## A. Unit environment (what exists now)
`SEEDDRIVE_VERIFY_PIN` in the service unit or launchd plist (`EnvironmentFile`/`EnvironmentVariables`).
- For: nothing to build; follows the other `SEEDDRIVE_*` knobs; the unit is root-owned, so a user process cannot change it; rotation is a unit edit plus a restart; fits Terraform/AI-managed host setup.
- Against: visible in `ps e`/`launchctl print` to local users; per-host drift if units are hand-edited; the lab escape (`SEEDDRIVE_VERIFY=off`) sits in the same place, so the unit must be reviewed for it; no per-drive pin on a multi-drive host unless units are per drive.

## B. Config file (`/etc/weftos/seed-drive.toml` or `~/.weftos/seed-drive.toml`)
A file the drive reads at start, holding `pins = [...]`, optional `require_pq`.
- For: one place for several settings; can carry comments and a rotation overlap window (old and new pin listed with a note); easy to diff and to template; permissions 0644 root-owned are auditable.
- Against: new code and a new parse path to get right (this is the trust anchor); a user-writable path (home directory) lets any process of that user replace the pin, so it must be root-owned or the pin check weakens; precedence rules with the env var must be written down (env wins? file wins?).

## C. Drive manifest (the manifest/state the drive was created with)
The fingerprint is recorded when the owner or a seed creates the drive, in drive state.
- For: pin travels with the drive; per-drive pins; matches "a drive is created by someone who already knows its signer" (policy write-up).
- Against: it is state the drive itself writes, so a lost or edited state file silently changes or drops the anchor (the TOFU-style weakness policy A rejects) unless the manifest is itself signed by something already trusted; rotation means rewriting drive state; the verifier would then read its trust root from the same directory it keeps rollback state in.

## Notes common to all
- Whatever source is chosen, keep: strict by default, no pin means no join, lab escape announced, rotation = list both fingerprints during the overlap.
- Rollback state (`head-state.json`) is separate from the pin and stays in the drive state dir; do not merge the two.
- A and B can layer: file supplies the default, env overrides, and the effective pin set is logged at start (fingerprints only).

## Recommendation (for Mathew to accept or reject)
Keep A for now (it works today and matches how the rest of the drive is configured), and add B only if several settings accumulate; avoid C unless the manifest gets its own signature. No code change is needed to choose A.


## Decision (2026-11-10 21:40 ET, Mathew)
Production pin fingerprints live in the unit environment (`SEEDDRIVE_VERIFY_PIN`). The config-file and drive-manifest options are not built.
