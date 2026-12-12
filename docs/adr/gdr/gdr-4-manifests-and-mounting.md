# GDR-4: Manifests and mounting

- **Status**: Accepted (2026-12-12, owner, as drafted)
- **Deciders**: owner
- **Parent**: [ADR-134](../adr-134-cog-codex.md) (section 3 apps, 4.2 panel manifest, section 8 I/O manifest), [GDR-1](gdr-1-compositional-ui-canon.md) (ADR-015 copy and its amendments), [GDR-3](gdr-3-composable-boundaries.md)
- **Input**: `docs/architecture/cp-mountable-apps.md` section 10 in platform-infra (the control panel's field list,
  sent to the cog session on 2026-12-11), `crates/clawft-app` (`manifest.rs`, `validation.rs`, `lifecycle.rs`)

## Context

Three artefacts describe the same composition from three sides, and a fourth consumer (the control panel, a web
host) has needs the first three do not cover. Without one rule for how they relate, each host grows its own
manifest, which is the outcome ADR-134 exists to prevent.

- `cog.toml` says what runs (ADR-100, codex section 8).
- `panel.toml` says what is shown and what it may ask for (codex 4.2).
- `weftos-app.toml` says which cogs, wiring and panels make one app (ADR-015, extended by ADR-134).
- A host such as the control panel also needs database tables, migrations, workflows, navigation entries, pages,
  public routes and an agent API per operation. None of the first three has a place for them.

## Decision

**M1. Three manifests, references run one way.** `weftos-app.toml` lists cogs and panels by id. A `panel.toml`
names the topics it reads and the ops it may send, never a cog or an app. A `cog.toml` names neither a panel nor an
app. The validator checks every reference resolves and rejects a cycle.

**M2. The app manifest is ADR-015's, extended.** The file name is `weftos-app.toml`. Surfaces are declared as
`surface_refs`, as the code reads them (`clawft-app/src/manifest.rs`); the ADR-015 text saying `surfaces` is
corrected in its GDR-1 copy. Added by ADR-134 and adopted here: `[[cogs]]` (`id`, `version`, `config{}`),
`[[wiring]]` (`from`, `to`), `[[panels]]` (`id`). Existing ADR-015 fields keep their meaning.

**M3. Cross-checks the validator must make** (these are the C1 corpus in GDR-5):
- every `[[panels]]` id resolves to a `panel.toml`; every `[[cogs]]` id to a `cog.toml`;
- every panel `reads` kind is produced by a listed cog output, an adapter the host has, or (control panel) a read op;
- every `[[wiring]]` endpoint is a declared output and a declared input of matching schema;
- each panel's `requires` is a subset of the app's `permissions` and of caps the app may be granted;
- `surface_refs` resolve and every node type is a canon row (GDR-1 R2);
- no panel `influences` an op the app's cogs and host do not declare.

**M4. Host tables.** A table not defined by ADR-015 or ADR-134 belongs to a host. A host reads the tables it knows
and ignores the others, so one manifest can mount in several hosts. A strict mode rejects unknown tables, and
installs use it for the host's own name only. Defined now:
- `[domain]`: the explicit ADR-010 table (context, aggregates, collections with geometry, commands, invariants,
  events, bridges). **Proposed for every host**, not only the control panel, because codex P10 already requires a
  cog's contract to be read this way; writing it down lets a default surface be generated and checked.
- `[web]`, `[service]`: control-panel tables (pages, public routes, `host_api`, `requires_roles`; ops with `effect`,
  surfaces and `needs_human`, caps, data schema and migrations, workflows, events, egress `uses[]`, per-env
  `[service.config.<key>]`, health). The field list is `cp-mountable-apps.md` section 10.2 and is not repeated here.
- `[package]`: `license`, `license_owner`, `signature`.
- Workflows: `[[service.workflows]]` carries `name` and `definition` (a path to a weftos-flow definition: data the engine interprets, with step ops the app declares in `[[service.ops]]`). The control panel's current `module` form (a TypeScript Workflow SDK function) is the legacy form and is dropped when the app moves to weftos-flow. Reason, from the owner (2026-12-11): flow definitions are more extensible, because an app, a cog or an agent can contribute one without shipping code into the host.
- One entry-point kind is added to ADR-015: `web-nav` (section, label, glyph, order, route).
- `subscriptions` and a panel's `reads` accept `op:<id>` (a read op of the host) beside cogbus kinds.

**M5. A host-native app is not a cog.** The codex forbids logic, state and interface in a cog (C1 to C3). A
control-panel app may own data, ops and workflows because it is a package of the host, not a cog (owner decision
D8). It still obeys GDR-3 X9: first-party code runs in the host process; anything else runs out of process behind
the hub. ADR-134 gets a line saying so when this record is accepted.

**M6. Lifecycle.** An app moves through `validated -> installed -> enabled -> mounted`, and back down
(`unmounted`, `disabled`, `uninstalled`). Install validates the manifest and records the permission grants
(`net:`, `fs:`, caps) on the signed ledger. Enable and disable are ledger entries. Mount is per session and checks
the principal's grants (GDR-3 X6). The manifest never places a cog: placement stays with `weaver workload place`
and governance (ADR-134 section 3). A removal is a ledger entry before the rows disappear, the same rule the
control panel applies to roles.

**M7. Compatibility is declared.** A manifest carries `wsp_version` (ADR-005), `canon` (a version of the GDR-1
table of record) and, for a host table, that host's `host_api`. A host refuses a manifest that needs a newer value
than it implements, and says which. Migrations in `[service.data]` carry down files.

**M8. Signing.** An app package is signed like a cog package (owner decision D5; COG-008 status was not
established in this review). An unsigned package installs only in a development host with an explicit flag.

**M9. Naming.** Ids are IRIs (`app://`, `panel://`, `cog://`). Capabilities are `cap:<domain>.<verb>`, one
namespace (D7). A capability named in a panel's `requires` is the same string the control panel's agent API checks
(`card.write`, `worksheet.write`, ...). Existing names are kept.

## Consequences

- `clawft-app` gains the three tables (M2), `[domain]` as optional, and the M3 checks. It is the one crate that
  changes for manifests.
- The control panel's manifest is a `weftos-app.toml` with `[web]` and `[service]`; the egui host ignores those
  tables and mounts the same `[[panels]]`. This is what makes "one app, two hosts" real.
- `[domain]` becomes the input for generated default surfaces (ADR-016) and for GDR-5 C7 (the second renderer).
- Some control-panel needs stay host-only (migrations, workflows, public routes). That is deliberate: they are not
  part of what a panel or a cog is.

## Alternatives considered

- **One manifest for everything.** Rejected: a cog is built and signed on its own schedule, and a panel ships with
  its crate.
- **A second manifest format for the control panel.** Rejected: ADR-134 says the control-panel design aligns to the
  codex rather than defining a second one.
- **Put host needs in `cog.toml`.** Rejected: C3, a cog has no interface.

## Open questions (owner)

1. D5 to D8 (signing, web form, one `cap:` namespace, host-native apps) decide M5, M8 and M9.
2. Is `[domain]` required once an app declares `surface_refs`, or optional? Proposal: optional, and generated
   surfaces need it.
3. Does ADR-100 gain place-time topic parameters (ADR-134 question 5)? Not needed by this record.

## Non-claims

Does not define the ops table, the ledger entry formats, or how a package is built and released.
