# Vendored: Tapestry Bots host crates

A snapshot of nine crates of the Tapestry Bots workspace, the headless bot host that the daemon
embeds (`crates/clawft-weave/src/mesh_bot_host.rs`, plan `docs/tapestry-leader/u1-bot-host-plan.md`).

| | |
|---|---|
| Source | the Tapestry repository, `bots/` workspace (read only, never pushed to from here) |
| Branch and commit | `tapestry/m3-integration` at `df64e994b242519ba6fab917aabcaabd91b54b76` |
| Date vendored | 2026-12-14 |
| Licence | Apache-2.0 (`LICENSE` here). The source `bots/` workspace declares `license = "Apache-2.0"`; it has no NOTICE file and its sources carry no per-file headers, so there is nothing else to keep |
| Wire | `bot-proto` 1.0.0, names frozen. Nothing in `bot-proto` was changed |

Crates: `bot-proto`, `bot-core`, `bot-journal`, `bot-paging`, `bot-router`, `bot-transcript`,
`bot-runner`, `bot-host`, `bot-hostd` (as a library).

Not vendored: `bot-client` (egui), `bot-conformance`, `bot-policy`, `bot-recovery`, `bot-cards`,
`bot-services`, `bot-accept-model`, `bot-m2-suite`, every `tests/` directory and fixture, and
the `bot-hostd` binary. The source's unit tests stay inside the `src/` files and are run in the
source repository, not here (`[lib] test = false`; no doctests). `cargo check` and
`clippy --all-targets` still type-check the test code, so `bot-hostd` and `bot-journal` declare
`tempfile` as a dev-dependency (the only one) for that.

## The source `src/` trees are byte-identical except for these local changes

Everything else is unchanged; `diff -r` of each crate's `src/` against the source commit shows
exactly this list. Each change is the least that keeps a network or process call out of the
daemon, or adds the seam the daemon needs.

| File | Change | Why |
|---|---|---|
| `bot-hostd/src/server.rs` | **replaced.** The loopback listener and the TCP push feed are gone. `CloseReason`, `Offer` and `EventFeed` are unchanged; `Sink` is now a detached id whose `attach` always refuses; `Feed` is an uninhabited enum | the host runs in the daemon and takes requests on a channel; polling with resume only (owner decision 5) |
| `bot-hostd/src/server/push.rs`, `client.rs`, `harness.rs`, `main.rs` | **deleted** | listener, TCP client, process harness and binary entry point |
| `bot-hostd/src/lib.rs` | `pub mod client;` and `pub mod harness;` removed, two doc lines | follows the deletions |
| `bot-hostd/src/model.rs` | the `Models::Gateway` arm returns `ModelError::Unresolved` ("not part of this build"); `LoopbackProvider` and `Source` imports removed; `bot` parameter renamed `_bot` | the model gateway client opens a TCP connection; the first release uses the script model only (owner decision 5) |
| `bot-router/src/provider/loopback.rs` | **deleted**, with its `mod` line and `pub use` in `provider.rs` (module doc trimmed); `Credential::expose` gets `#[allow(dead_code)]` | the gateway client (`TcpStream::connect`) |
| `bot-host/src/lock.rs` | `SystemProcesses` no longer runs `ps` or `kill`: `probe` answers `Unknown`, `terminate` refuses; `ps` parsing helpers and their two unit tests removed; `std::process::Command` import removed | the daemon must not spawn processes or kill another process from a lock takeover. The daemon clears a stale lock itself (`mesh_bot_host.rs`) |
| `bot-journal/src/keys.rs` | `HostKey::from_seed` and `OwnerKey::from_bytes` are `pub` (they were `pub(crate)`), with docs | the daemon derives the host's keys from its node identity instead of reading `host.keys` (owner decision 3) |

Manifests (`Cargo.toml`) are rewritten, not copied: the source ones inherit the Tapestry Bots
workspace (`edition.workspace`, `*.workspace = true` dependencies, `[lints] workspace = true`).
Here each carries the same package fields and dependency versions the source workspace pins,
path dependencies between the vendored crates, `unsafe_code = "forbid"` as a crate lint, a
`[lib]` table with `test = false` and `doctest = false`, no `[dev-dependencies]`, no `[[bin]]`,
and one pin change: `bot-paging` asks `rvf-runtime = "0.5"` where the source says `"=0.5.6"`
(WeftOS's lockfile holds 0.5.5 and the host does not need 0.5.6; no new package enters
`Cargo.lock`, only the nine `bot-*` entries).

## Refreshing

Copy the nine `src/` trees again from the new source commit, re-apply the table above, update
the commit in this file, and re-run the diff gate: every changed line in this tree is scanned.
