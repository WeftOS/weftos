# WeftOS secrets in GCP Secret Manager (pointer and inventory)

Owner direction, 2026-12-12: keep WeftOS secrets in GCP Secret Manager, as Cognitum does. Board key `harness:weftos-secrets-gcp-secret-manager`.

The working layout, script and run steps live in the Bot Link repo, which owns the Worker the first secret feeds:

- Layout and use: `docs/secrets-archive.md` in the Bot Link repo
- Script: `scripts/gcp-secrets-archive.sh` in the Bot Link repo (`plan`, `push`, `verify`, `worker`). It never prints a value, passes `--account` and `--project` on every call, and does not change the active gcloud account.

This page does not repeat them. It records the WeftOS-side rules and the inventory.

## Layout in one paragraph

Project `weavelogic-internal`, user-managed replication in `us-east1`. Names are `weftos-<area>-<name>`, lowercase with hyphens. Labels on every secret: `app=weftos`, `area=<...>`, `class=secret|config`, `source=...`. Access is the owner only; a service account gets `roles/secretmanager.secretAccessor` on one secret, never on the project.

## Inventory

Names only; no value appears here. "Archived" means the Secret Manager entry exists in the map of the script; it does not mean the push has run (see Status).

| Area | Value | Secret name | Class | Where it lives now | Notes |
|---|---|---|---|---|---|
| pqe | `HUB_ONLINE_SEED` | `weftos-pqe-hub-online-seed` | secret | `.env.cloudflare` in the Bot Link repo (0600, gitignored); `pqe-hub` Worker secret | First entry. |
| pqe | `BOOTSTRAP_TOKEN` | none | secret | `.env.cloudflare`; `pqe-hub` Worker | One-time. Deleted after the first enrolment. Deliberately not archived. |
| pqe | trial root private key | `weftos-pqe-trial-root-key` (reserved) | secret | not created yet | Waits for the `link-root` tool. |
| sso | `GOOGLE_SIGNIN_CLIENT_ID` | `weftos-sso-google-signin-client-id` | config | the local `.env` of the WeftOS checkout | Not secret; stored beside the secret. |
| sso | `GOOGLE_SIGNIN_CLIENT_SECRET` | `weftos-sso-google-signin-client-secret` | secret | the local `.env` of the WeftOS checkout | |
| sso | `GOOGLE_SIGNIN_OAUTH_CALLBACK_URL` | `weftos-sso-google-signin-oauth-callback-url` | config | the local `.env` of the WeftOS checkout | |
| seed | cone signing key | `weftos-seed-cone-signing-key` | secret | Secret Manager | Exists already. |
| seed | cone Tailscale auth key | `weftos-seed-cone-tailscale-authkey` | secret | Secret Manager | Exists already. |
| mesh | RustFS credentials | `swarm-mesh-rustfs-*` | secret | Secret Manager | Exists already; see the fetch rule below. |

Not yet inventoried (the ticket asks for every secret): Tapestry provider API keys and the Tapestry vault material, Bot Link tokens beyond the pqe pair, GitHub and registry tokens used by CI, and the dashboard board credential. Each needs a read of where it is configured, not of its value; that is a follow-up, not done in this change.

## Rules for code that reads a secret

1. Fail loudly. Never `export X=$(curl ...)` or `X=$(gcloud ... access ...)` and carry on: the command substitution hides a non-zero exit. The 2026-12-11 swarm-mesh RustFS restart started without credentials that way. Fetch into a variable, test the exit status and that the value is non-empty, then export.
2. Never echo, log or put a value in an argument list (it shows in `ps`). Pipe it to the consumer on stdin (`gcloud secrets versions access latest --secret=NAME | consumer`).
3. One secret per service account grant.

## Rotation

1. Add a new version (`gcloud secrets versions add NAME --data-file=-`, value on stdin). Do not disable the old version yet.
2. Push the new value to every consumer (for a Worker secret: `scripts/gcp-secrets-archive.sh worker VAR_NAME` in the Bot Link repo).
3. Confirm the consumer works on the new value.
4. Disable the old version (`gcloud secrets versions disable N --secret=NAME`). Destroy it only after a quiet period of at least a week.
5. Rollback at any point before step 4: `gcloud secrets versions enable N --secret=NAME` and re-push the old value to the consumer.

## Status and what is open

- Layout, naming, labels, the script and the Worker push path: written (Bot Link repo).
- `push` and `verify` have not been run from this lane: the owner's gcloud session is expired and the owner rule is that agents do not run gcloud here. The "one secret migrated end to end, with a rollback note" acceptance is therefore open. The rollback note is the Rotation section above plus: the local `.env.cloudflare` stays until `verify` reports `OK`; do not delete it before.
- "Done when: owner signs off the layout" is the owner's call.
