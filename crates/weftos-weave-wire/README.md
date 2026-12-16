# weftos-weave-wire

The wire shapes of the WeftOS weave socket, in one small crate that does no I/O and links no
WeftOS runtime code. A client (Tapestry's `weft-journal`) and the daemon (`clawft-weave`) can
both be tested against it.

- Framing: one JSON request line `{"method","params","auth","proto"}`, one JSON reply line
  `{"ok", "result" | "error", "error_kind"?}` (`line`).
- Methods: `chain.append`, `chain.get`, `chain.get_range`, `chain.checkpoint`,
  `governance.check`, `agent.sources`, `agent.directory`.

Params types refuse unknown fields where the daemon does. Result types ignore unknown fields,
so a newer daemon does not break an older client.

The golden request and reply lines live in `crates/clawft-weave/tests/fixtures/wire/` (the
master; Tapestry holds a byte-identical twin). `tests/golden.rs` checks every fixture against
these types.
