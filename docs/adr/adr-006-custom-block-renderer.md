# ADR-006: Custom Block Renderer (json-render Pattern, Not Dependency)

**Date**: 2026-03-28
**Status**: Superseded by egui shell (2026-04-28)
**Updated**: 2026-12-04
**Deciders**: Sprint 11 Symposium Track 4 (UI/UX Design)

## Context

Two open-source projects validate the JSON-descriptor-to-UI pattern: vercel-labs/json-render (spec-centric, catalog + registry, 15+ render targets) and google/a2ui (protocol-centric, streaming typed messages). WeftOS needs `$state` resolution from the kernel, governance gating on every action, and multi-target rendering (React, Terminal/Ink, Mentra HUD, MCP, PDF, Shell). Taking json-render as a direct dependency would constrain the kernel integration surface.

## Decision

Build a custom block renderer that follows the json-render pattern (flat adjacency list, catalog with Zod validation, component registry) and incorporates A2UI's streaming protocol (surface lifecycle, incremental data updates), but do not take json-render or a2ui as npm dependencies. The WeftOS kernel command set is the action catalog; the Zustand StateStore maps to the kernel's ServiceApi.

## Consequences

### Positive
- Full control over `$state` resolution to kernel state paths
- Governance gating integrated at the action dispatch level
- Multi-target rendering from a single descriptor (React, Terminal, HUD, MCP, PDF)
- Agents generate JSON descriptors validated against Zod schemas, not arbitrary TSX code
- Descriptor format is semver'd independently from renderer implementations

### Negative
- Must implement and maintain a custom renderer instead of using a maintained library
- Risk of diverging from the json-render spec as it evolves
- More upfront engineering effort

### Neutral
- The descriptor schema (v0.2.0) is documented in the block catalog specification
- The pattern is validated by two major projects with 13K+ stars each

## Implementation status (2026-12-04)

- A custom React renderer was built (`gui/src/engine/BlockRenderer.tsx`, `gui/src/engine/BlockRegistry.ts`, 12 block components under `gui/src/blocks/`) with no json-render or a2ui dependency. It was deleted with the Tauri shell in `8f0afa235` (2026-10-18).
- Its sibling ADR-013 (JSON block descriptor) was marked superseded on 2026-04-28 (WEFT-242). The replacement is the egui canon primitives in `crates/clawft-canon/` and the surface IR composer in `crates/clawft-surface/`, rendered by `crates/clawft-gui-egui/`.
- No Zod catalog or Zustand StateStore remains in the tree. Zustand went with `gui/package.json` in `8f0afa235`.
