# port-win-clippy: Windows clippy, cfg-gated unix code

Lane `port-win-clippy`, branch `lane/port-win-clippy`, from the RC tip `c50a38c78`.
Re-derived by hand on the current tip. The older `w2/weftos-win-clippy` branch was
used only as a map and was not merged.

## Goal

`cargo clippy --workspace --all-targets -- -D warnings` clean for a Windows target,
by gating unix-only code and tests with `#[cfg(unix)]` (each with a real reason), and
a `scripts/build.sh clippy-windows` command that owns the flags.

## Verification method

A real Windows-target clippy on the weftos-ci Linux host, in the CI container, with
nothing installed on the host and no root:

- Target `x86_64-pc-windows-gnu` (rust-std added by `rustup target add` inside the job).
- C build scripts (ring, wasmtime, tree-sitter, blake3) compiled with the image's
  `clang` and the Debian `mingw-w64-x86-64-dev` and `mingw-w64-common` headers, extracted
  with `dpkg-deb -x` into the lane home (`CC_x86_64_pc_windows_gnu=clang`,
  `CFLAGS_...=--target=x86_64-w64-mingw32 -isystem <extracted include dir>`).
- Command: `cargo clippy --keep-going --locked --target x86_64-pc-windows-gnu
  --workspace --exclude weftos-dash-reporter --exclude weftos-venq-xensiv
  --all-targets -- -D warnings`. Result: 0 errors, 0 warnings.
- Feature passes on top: `-p clawft-weave -p clawft-cli --features
  clawft-weave/tract-embeddings,clawft-weave/test-support` and `-p clawft-mesh-local -p
  clawft-mesh-service --features clawft-mesh-local/testing,clawft-mesh-service/testing`.
  Both clean.

Not verified: the `x86_64-pc-windows-msvc` target itself. msvc needs `lib.exe` or the
Windows SDK for the C build scripts (cargo-xwin would fetch the Microsoft SDK under a
licence acceptance, which this lane did not take on the owner's behalf). The
`cfg(windows)` lints are the same on both ABIs; `target_env`-dependent code is the part
not covered.

## What was gated, by crate

- `weftos-cogbus`: stream-proxy state (`MeshTopicHub.streams`, `StreamRemote.project`,
  `mesh_streams`, `now_ns`, stream `Geometry` helpers) and `tests_stream` are unix-only;
  the three demo examples compile to a stub `main` off unix.
- `clawft-mesh-local`: the client connection lives in a `transport` module. On unix it is
  the unix socket plus peer credential. Off unix `connect` returns
  `PeerError::Unsupported` (no Windows named-pipe identity yet); the rest of the client
  compiles. The `testing` module and `tests/client_tests.rs` are unix-only.
- `clawft-mesh-service`: the service is unix-only in Phase 3; admin view and journal
  helpers that only the unix modules use are gated, `fsutil::euid` and
  `facts::write_with_mode` have honest non-unix stubs, and the socket-based integration
  tests are `#![cfg(unix)]`.
- `clawft-kernel`: `mesh_leaf::private_dir` builds without a mode off unix; unix-only
  tests and the two examples are gated.
- `clawft-weave`: unix-only items in daemon, dashboard, project, client-store, store and
  update code are gated; test modules whose fixtures use unix permissions or sockets are
  `cfg(all(test, unix))`; unix-socket integration tests are `#![cfg(unix)]`; the two
  `harness = false` targets get a `fn main() {}` off unix. `PreBoot` (non-unix stub)
  derives `Debug`.
- `clawft-cli`, `clawft-tools`, `clawft-services`, `clawft-rpc`, `clawft-wasm-host`,
  `weftos-store`, `weft-licence`, `weftos-cos` (tests only), `weftos-worldmodel-dataset`
  (`large_enum_variant` on Windows only, `expect` with a reason): small test or import
  gates.

## `scripts/build.sh clippy-windows`

Native msvc on a Windows host (Git Bash); elsewhere the gnu cross target with mingw-w64
gcc, or clang plus `MINGW_W64_SYSROOT` (the include dir). Skips (exit 2, reported as a
skip) when the target or a Windows C compiler is missing. `clippy-windows <pkg>...`
scopes it. Excluded as unix-only by design: `weftos-dash-reporter` (deliberate
`compile_error!` off unix) and `weftos-venq-xensiv` (a Linux board daemon on unix
sockets).

## Windows CI job (not added)

No workflow change here (a CI file change needs an owner approval row). A job would run
on a `windows-latest` hosted runner (or a self-hosted Windows runner) with the stock MSVC
toolchain, the repo's pinned Rust, and Git Bash, running `scripts/build.sh clippy-windows`.
`pr-gates.yml` already has a `test-cross-os` job on `windows-latest` that could host it.

## Open points for the owner

- Whether `clippy-windows` joins `scripts/build.sh gate` (check 23 is the Windows compile
  check today). It was not wired in: a full workspace lint is slow.
- The exclude list (two crates above).
- Off unix, `mesh_leaf::private_dir` only checks that the directory exists (no ACL check),
  and `mesh-local` `connect` refuses. Both are the documented Phase 3 position, not new
  behaviour on a path Windows reached before.
