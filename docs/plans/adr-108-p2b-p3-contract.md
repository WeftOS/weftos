# ADR-108 P2b + P3: wire contract between the lanes (2026-10-08)

Four lanes build pairing (P2b), git-remote install (P3a) and mesh install (P3b)
at the same time. This file fixes the shapes they meet at. Change it only with
the lead's agreement, and record the change here.

The code half of the install contract is
[`crates/clawft-weave/src/project_install.rs`](../../crates/clawft-weave/src/project_install.rs)
(`InstallRequest`, `ProjectFetcher`, `fetch_order`).

## Rule that binds every payload

The dashboard refuses any `node_actions.payload` whose field names contain
`token`, `secret`, `key` or `password` (migration `202610050010_node_actions.sql`).
So: `peer_node`, never `node_key`; `fingerprint`, never `pubkey`.

## 1. The node's mesh identity in the heartbeat (P2b lane, Rust)

Every beat carries `report.mesh_identity` (omitted when the mesh is off):

```json
"mesh_identity": {"node": "<mesh node id, as in workload-peers.json>",
                  "fingerprint": "<first 16 hex of SHA-256 of the Ed25519 public key>",
                  "advertise": "100.90.170.87:9470"}
```

`advertise` is the address peers should dial (tailnet first; never a loopback
address). The dashboard reads it from `nodes.last_report`; no migration.

## 2. Pairing (P2b)

**Request.** `weaver mesh pair request --with <dashboard node name|mesh node id> [--project <ULID>...]`
records a pending request on this node, and an install whose `primary` is not a
paired peer records one automatically. Each beat carries the pending requests
(at most 8):

```json
"pair_requests": [{"request_id": "<uuid v4>", "with_node": "<mesh node id of the other side>",
                   "projects": ["<ULID>"], "fileservers": ["pg"], "requested_at": "<rfc3339>"}]
```

`fileservers` is optional (WO-070): the fileserver targets the request is for
(`pg`, `seedcone`, ...; lower-case `a-z 0-9 . _ -`, at most 64 characters each, at
most 16, no duplicates). Absent or empty means PG only, and a node omits it when
empty, so a dashboard that does not know the field ignores it. `weaver mesh pair
request --fileserver <name>` (repeatable) sets it. The dashboard titles the card
`{Project} - {node} | Request to Join PG` for a PG-only request and
`{Project} - {node} | Request to Join` otherwise, with a fileservers section.
The field is display only: it changes no pairing, trust or authorization.

**Dashboard.** The heartbeat ingest upserts these into `pair_requests`
(workspace, requesting dashboard node, request_id, with_node, projects, status
`pending|approved|rejected|revoked`). The Installations page lists pending
requests with **both** fingerprints (from each node's `mesh_identity`) and the
project scope; a member approves or rejects. Approval queues one `pair` action
to each node.

**`pair` action payload** (to each side):

```json
{"op": "add" | "remove",
 "request_id": "<uuid>",
 "peer_node": "<the other side's mesh node id>",
 "fingerprint": "<the other side's fingerprint>",
 "advertise": "<the other side's advertise address>",
 "role": "primary" | "member",
 "projects": ["<ULID>"]}
```

`role` is the other side's role. The node checks that `fingerprint` matches
`peer_node` before writing anything. On `add`:

- the **member** side writes the primary into `workload-peers.json` at tier
  `pinned`, with `advertise` as its address;
- the **primary** side writes the member into `workload-peers.json` at tier
  `paired` and adds a fetch grant (below). It never makes the member a
  controller.

`remove` undoes both and takes effect when the action runs. Every add or remove
is chained (`mesh.pair.add`, `mesh.pair.remove`) with the request id and the
dashboard action id. The result is `{"peer_node", "fingerprint", "tier",
"projects"}`; no key material.

## 3. Fetch grants (written by P2b, enforced by P3b)

`project-fetch.json`, next to `workload-peers.json`, mode 0600:

```json
{"version": 1,
 "grants": [{"peer_node": "<mesh node id>", "projects": ["<ULID>"],
             "granted_at": "<rfc3339>", "source": "dashboard-pair:<action id>"}]}
```

Default deny: `project.fetch` serves a request only when the calling peer is in
`workload-peers.json` (tier `pinned` or `paired`) **and** a grant names that
peer and that project. Removing the peer or the grant stops the next fetch.

## 4. Install (P3a, P3b and the dashboard)

The dashboard's `install` payload becomes:

```json
{"project_ulid": "<ULID>", "target_path": "~/Projects/<slug>",
 "sources": [{"url": "https://github.com/org/repo.git", "branch": "main", "dir": "."}],
 "primary": {"node_id": "<mesh node id of the project's primary installation>"}}
```

`sources` come from the project's `source.<i>.url|branch|dir` rows (dashboard
PR #15). `primary` is present when the project has an installation with role
`primary` whose node reports a `mesh_identity`. Either may be absent, but not
both.

The install handler (P3a) validates the payload (`InstallRequest::validate`),
picks a fetcher with `fetch_order` (mesh first, then git-remote), fetches into
an absent or empty `target_path`, then runs `weft project init --adopt <ULID>`
with a `--repo` for each sibling. The result is:

```json
{"fetcher": "mesh" | "git-remote", "root": "<absolute path>",
 "repos": [{"dir": ".", "head": "1a2b3c4d", "remote": "https://..."}],
 "bytes": 0, "archived": []}
```

**Layout.** The `.` source clones into `target_path`. A sibling `dir` clones
into `<parent of target_path>/<dir>` and is registered with `--repo`. With no
`.` source every repository clones into `<target_path>/<dir>` and `target_path`
itself is a plain directory (the workspace root; its repositories are found one
level below it, so no `--repo` is passed). Every destination, and `target_path`,
must be absent or an empty directory before anything is written; two sources
whose destinations coincide are refused. On any failure (fetch or adopt) the
install removes only what it created: destinations that were absent, the
contents of empty directories it filled, and parent directories it made. The
git-remote fetcher runs `git` with an argument vector (no shell),
`GIT_TERMINAL_PROMPT=0`, `protocol.file.allow=never`, `protocol.ext.allow=never`,
`core.fsmonitor=false`, a 15 minute limit per repository and a cap on the output
it keeps. Registration execs the `weft` binary next to `weaver` (then `PATH`)
in `target_path` with `HOME` and `WEFTOS_MANIFESTS_DIR` set from the daemon's
own paths.

`update` runs `git pull --ff-only` in each registered repository of that
project. `remove` unregisters the workspace and **never deletes files**: the
result names the path so the member deletes it by hand.

## 5. Mesh fetch (P3b)

- `project.fetch` is a node-admin method on the primary's `workload-host`, gated
  by section 3.
- `git-remote-weftos` (URL `weftos://<mesh node id>/<ULID>/<dir>`) speaks git's
  remote-helper protocol over that method, so clone and later pulls are
  incremental.
- Non-git content travels as a checksummed tar stream. Paths in the project's
  `.weftos/archive.toml` are never sent and are listed in `archived`.
- Every fetch is chained on both nodes (`project.fetch`).

The negative tests ADR-108 requires: an unlisted peer, a revoked peer, another
project's ULID, a path outside the project, and an archived path.

## 6. Read-only store browse (WO-067, 2026-11-14)

The dashboard's file view reads a node's object store (ADR-126) through two
action kinds. Both are reads; no write, delete, grant or admin kind exists.
Code: `crates/clawft-weave/src/store_browse.rs`.

**Dashboard migration.** Add `store.browse.ls` and `store.browse.get` to
`node_actions_kind_check`. Queue them through a `security definer` RPC that
sets `principal` to `member:<auth.uid()>` itself, never taking it from the
browser, and refuse direct inserts of these kinds as `expose.set` does. The
node trusts the principal it is given; it is not signed. Its own allow-list
and the store's grants limit the damage if that principal is wrong (ADR-126
section 6: a known limit until the owner decides). Pending the owner,
`store-browse.json` is also the exposure decision for these reads: the
store's ADR-120 exposure switch is not consulted.

**Sizes.** A result is at most 16384 bytes in `node_actions` (and the route
takes 20000), so the node keeps a result under 12000 bytes. A read returns
at most 8192 bytes (4096 by default) and is paged by `offset`. Field names
avoid the payload rule above: an object is `object` and a listing entry is
`name`, never `key`.

**Governance (node).** Two gates, both deny by default:

- `store-browse.json` in the runtime dir. The operator writes it; no action
  does. It has the shape `{"version": 1, "rules": [{"principal":
  "member:<id>", "store": "<store name>", "prefixes": ["docs/"]}]}`.
  - A prefix is `""` or ends with `/`.
  - A malformed rule allows nothing. An unsafe file refuses everything:
    a symlink, a FIFO or anything but a regular file, group- or
    world-writable, or owned by another user. The file is opened with
    `O_NOFOLLOW` and checked on the open descriptor.
- The store's governed path, as that principal: `list`, `head`, `get`, so
  grants, suspension and the activity log apply. It never uses the operator
  listing.
- The backend must describe and list without reading object bytes
  (RustFS). The local file backend is refused with `unsupported`.

Principals must be `member:`. Names are refused, never rewritten, when they
are:

- absolute, or contain `..` or `.`;
- contain an empty segment, a control character or a backslash;
- over 512 bytes, or have a segment over 255 bytes.

**`store.browse.ls`** payload: `{principal, store?, prefix?, after?, limit?,
folders?}`.

- Without `store`, the result is `{principal, stores: [{store, roots,
  present}], truncated}`.
- With `store`, the result is `{principal, store, prefix, objects: [{name,
  size, etag}], folders, hidden, truncated, next_after}`.
- `limit` defaults to 100, at most 500. `after` is the previous
  `next_after`: an object name, or a folder (one trailing `/`) when the
  page collapsed folders and ended on one.

**`store.browse.get`** payload: `{principal, store, object, offset?,
length?}`.

- The result is `{principal, store, object, size, etag, offset, length,
  eof, too_large, binary, encoding, content, withheld}`.
- `offset` and `length` are what was returned. They move onto UTF-8
  boundaries and shrink to fit the result budget.
- `encoding` is `utf-8`, or `null` when the content is binary or withheld.
- `withheld: true` (with `withheld_reason: "dashboard_filter"`) when the
  text would trip the field-name filter: `content` and `encoding` are
  `null`, and the rest of the metadata stays so the page can step past the
  window. The text is never sent in another encoding.
- An object over 8 MiB is described (`too_large: true`), not read.

**Errors.** The result is `{error, code, kind, roots?}`, with `code` one of:

- `invalid_payload`, `invalid_path`, `prefix_denied` (carries `roots`),
  `policy_error`;
- `refused`, `unknown_store`, `not_found`, `unavailable`, `unsupported`
  (the local file backend), `store_error`.

This section is the binding summary. Where it and the code disagree, the code
and its tests (`store_browse_tests.rs`, `store_browse_action_tests.rs`,
`store_browse_fix_tests.rs`) win,
and this section is corrected.

## Changes

- **2026-10-08 (P2b lane).** `mesh_identity` gains `ed25519` (the node's
  signing key, 64 hex) and the `pair` payload gains `peer_ed25519` (the other
  side's, required). The node id is `node_id_from_pubkey` of the key the node's
  `workload-host` signs with (the node key, or the control key in service mode,
  ADR-106 phase 3), and the key is not derivable from the id, while
  `workload-peers.json` pins a tier to a key. The receiver verifies that
  `peer_ed25519` derives `peer_node` and that `fingerprint` is its first 16 hex
  before writing. The dashboard copies `ed25519` from one node's `mesh_identity`
  into the other node's `pair` payload as `peer_ed25519` (no field name contains
  `key`). `mesh_identity.advertise` may be absent when the node has no
  non-loopback address to offer.
- **2026-10-08 (P2b lane).** The `pair` result also carries `op` (`add` |
  `remove`) beside `peer_node`, `fingerprint`, `tier`, `projects`.
- **2026-10-08 (P2b lane).** A `project-fetch.json` grant may carry
  `peer_ed25519` (the peer's signing key) so the P3b gate can match the signer
  of a request, not only the node id it derives. Readers must ignore unknown
  keys; the writer keeps entries and keys it does not know.
- **2026-10-08 (P2b lane).** `weaver mesh pair request --with` takes the mesh
  node id only (a dashboard node name cannot be resolved on the node).
- **2026-11-14 (WO-067).** Section 6 adds the read-only `store.browse.ls` and
  `store.browse.get` kinds (node side on `w2/wo067-daemon`; the dashboard
  migration adding them to `node_actions_kind_check` is the dashboard lane's).
- **2026-11-14 (WO-067 review).** Folder cursors accepted; the policy file is
  opened with `O_NOFOLLOW` and checked on the descriptor; the file backend
  is refused (`unsupported`); filtered text is withheld instead of sent as
  base64; the trust and exposure limits are stated.
