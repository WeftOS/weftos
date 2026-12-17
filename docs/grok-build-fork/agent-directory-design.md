# Agent directory: design note

- **Status**: Built on `feat/agent-directory`, 2026-11-07 (two follow-ups the same day). Card c3d1051d.
- **Surface**: MCP `control` profile tools `agent_list` and `agent_get` (attach mode).
- **Code**: `crates/weftos/src/agent_directory.rs` (the join and the etag; shared by the CLI and
  the daemon, re-exported from `crates/clawft-cli/src/commands/agent_directory.rs`),
  `mcp_attach.rs` (tools), `crates/clawft-weave/src/agent_sources_rpc.rs` (`agent.sources`, mesh
  fetch), `crates/clawft-weave/src/agent_directory_rpc.rs` (`agent.directory`). Card c1192c85.

## Identity

An agent's key is `weftos://agent/<id>`. `<id>` is the package id (`agents/<id>/`) for a declared
agent, the `agent_id` string for a running one (the name it was spawned under, which is the
definition id by convention), and the exposure's `agent` field for an exposed one. Characters
outside `[A-Za-z0-9._-]` are percent-encoded. The key holds no pid, node or boot number, so a
daemon restart gives the same entry; a pid is an attribute of a running instance.

Not keys: `AgentRegistry` UUIDs (restart-reset), pids, key material. Per-agent pubkeys stay an
attribute for a later phase: declared and exposed agents have none.

## Mesh: no node qualifier on the key

Decision: one key per definition, with an instance list. In a mesh view every `running[]` and
`exposed[]` row carries `node`; the key stays `weftos://agent/<id>`. Reasons: the directory
answers "what is this agent and where does it run", so a per-node key would split one agent
into N entries and `agent_get developer` would need a node first; a restart or a move to
another node keeps the entry; and a durable placed bot already has its own node-bound name
(`weftos://mesh.bot.*`, from mesh bots Phase A, ported onto the 0.8.5 candidate on
`lane/port-mesh-bots` and not yet merged, joined by its `definition`).
Cost: a caller wanting one node reads `node` on the rows. Local-only views carry no `node`.

## Declared side: packages and teams (Agent Directory decision, ADR-112)

Follows the Agent Directory decision (`docs/research/agent-directory/adr-draft-agent-directory.md`,
Accepted 2026-09-28) and ADR-112 (define a team once, apply it, run it). A **package**
(`agents/<id>/`: persona, skills, `weftos-package.yaml`) is one declared agent. A **team**
(`agents/teams/<team>/team.yaml`) composes packages and shared skills. `agents/catalog.json` is
a generated index and is not read at all.

Both are loaded through `weftos::init::source::AgentSource` (checkout `agents/`, or
`embedded()` outside one). Two small read-only helpers were added next to it in
`crates/weftos/src/init/` (with tests): `AgentSource::all_package_ids` and `team_ids`, and
`package::team_decl` / `package_skills`. `package_ids` still hides inactive packages; the
directory needs them, so it uses `all_package_ids`.

- An agent entry comes from a package. Packages of kind `skill` or `template` are not agents
  and are left out (`sources.declared.non_agent_packages` names them, e.g. `lead-doctrine`).
- Each entry carries `skills.own` (dirs under `<id>/skills/`) and `skills.requires` (manifest
  `requires`), and `teams[]`: one membership per team that lists it, with `team`, `lead`
  (true only if the team's `lead` is this package), `active`, `phase`, `position`, `nickname`,
  the team's `shared_skills` (these load into the lead session, per SCHEMA.md, not into the
  member), `applied` and `declared_not_enforced`.
- Teams are not agents. They are a top-level `teams` section of `agent_list` (name, schema,
  description, lead, shared_skills, members, `applied`, `declared_not_enforced`), chosen over nesting
  because a team is not a key in the `weftos://agent/` namespace and the per-entry membership
  already answers "which teams is this agent in".
- Enforcement label (updated 2026-11-14, WO-118): for a `schema: 1` team `weftos init`
  applies every declared field or refuses the run, so those fields sit under `applied` and
  `declared_not_enforced` is empty. For a legacy team (no `schema`) the rest of this bullet
  still holds: `weftos init` honours only `lead`, `members[].agent`, `members[].active`
  and `shared_skills`. Everything else the file declares (`model_tier`, `authority`, `owner`,
  `must_not`, `tiers`, `one_job`, `tools`, and team-level `edges`, `write_authority`,
  `team_rules`, `presets`, `hosts`) appears only under `declared_not_enforced`: declared data,
  not applied by anything.

## Sources and the join

| Source | Read from | Contributes |
|---|---|---|
| declared | the package and team tree through `AgentSource` | version, kind, trust tier, `state`, skills, team memberships |
| running | `agent.list` per node | one `running[]` row per instance |
| exposed | `expose.list` per node | `exposed[]` rows that name an agent |

The tree is the checkout's `agents/` (nearest at or above the cwd with a package, or
`$WEFTOS_AGENTS_DIR`, which must be usable: a bad value is an error, never a fallback). With
no checkout the embedded tree is used. `sources.declared` says `origin` (`disk` or
`embedded`), `location`, `commit`, and the counts for agents and teams. A team file that fails
to parse makes `sources.declared.teams` `{ok:false, error}`; agent rows still load. Declared
is local only; peers' trees are not read.

Exposure to agent: an exposure's `agent` field (ADR-120, updated 2026-11-07) is the only
link, plus a fallback for older exposures: a `harness` exposure `harness.<id>` links to
`<id>`, marked `linked_by: harness-id-fallback`. A malformed `agent` field is a `warnings`
entry; the fallback is not tried when the field is present.

Each entry: `status`, `from`, `declared`, `running`, `exposed`, `notes`. `agent_get` (bare id
or URI) adds `sources`. Both take `mesh` (default false: this node only).

## Mesh fetch

`agent_list {mesh:true}` calls the daemon RPC `agent.sources {mesh:true}` (Admin: it contacts
peers). The daemon returns this node's block, then asks each known peer for the read-only
node-admin method `agent.sources` on the signed `workload.ctl` wire (same wire and controller-key
rule as `dashboard.status` and the bot directory). A read-only method needs a peer at tier
`paired` or above; the peer must list this node's key as a controller. A peer that does not
answer is a block `{node_id, ok:false, error}`, shown in `sources.nodes[]` with its error; it
fails nothing and nothing is shown for it from memory. If the whole mesh call cannot be made
(older daemon, no Admin) the tool errors instead of answering with the local view.

## `agent.directory` (daemon RPC with an etag)

`agent.directory {since_etag?, mesh?}` runs the same join inside the daemon (the join moved to
the `weftos` crate, which both the CLI and `clawft-weave` already depend on; no new crate or
dependency edge). It reads this node's block through the `agent.sources` code path, loads the
declared tree like the MCP tools do (`$WEFTOS_AGENTS_DIR`, else the nearest `agents/`, else the
embedded tree), and answers:

- `{etag, directory}`: `directory` is exactly what `agent_list` returns (same shape, same
  statuses and notes; without `mesh` rows carry no `node`);
- `{etag, not_modified: true}` when `since_etag` equals the current etag. No directory body.

Class: Read for this node; `mesh: true` needs Admin (it contacts peers), refused otherwise like
`agent.sources`. A malformed `since_etag` or `mesh` is refused, never defaulted. Both are
classified in `capability.rs` (Read) and `scope_gate.rs` (user-level, like `agent.sources`).
A peer that does not answer is named in `directory.sources.nodes[]` with its error and its
agents show `unknown`; it is never an empty list. If nothing at all can be read the call errors.

Etag: `dir1-` plus the first 16 bytes (hex) of the SHA-256 of the canonical directory (object
keys sorted). It changes when an agent starts or stops (pid, state), an exposure changes (state,
audience, announced, added or removed), a peer goes down or comes back, or a declared package
changes. The last is covered by `sources.declared.tree_sha256`, a digest over every file of the
package tree, so an edit that leaves the parsed fields alone (a persona, a skill) still moves the
etag. The live exposure counters `served` and `refused` are shown but excluded from the hash:
they move on every request and would make every poll a change.

## When sources disagree

| Case | `status` | `notes` |
|---|---|---|
| declared, nothing running or exposed | `declared` (`inactive` if the package says so) | none |
| declared, but its team marks it `active: false` | unchanged (team data is shown, not used for status) | none |
| running (any node) | `running` | `undeclared` if not in the tree; `inactive_but_running` |
| exposure on at a node with no instance there | `running` or `stopped` | `exposed_not_running` |
| exposure off or paused, nothing running | `stopped` | none |
| nothing running seen, but a node was unreadable | `unknown` | `running_unknown`, naming the nodes |

If every source fails the tool errors, never an empty list.

## Open

- A spawn name that differs from the definition id shows as undeclared (accepted for now).
- `agent.sources` and the bot directory both list peers; `directory_peer_ids` in
  `workload_place_rpc.rs` duplicates `peer_node_ids` on the mesh-bots branch. Keep one when
  they merge. The two also both extend `workload_ctl::msg::method::NODE_ADMIN`.
