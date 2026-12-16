# CI container images

The CI image chain for the weftos-ci host (rootless podman). These Containerfiles reproduce the live image
`localhost/tapestry/build:1.95-ci-wasm` and add two extra tags. The live image is not rebuilt or replaced by
anything in this directory: `build.sh` skips a tag that already exists.

How the images are used: `scripts/ci/run-in-container.sh` starts a throwaway container from
`$CI_IMAGE` (default `localhost/tapestry/build:1.95-ci-wasm`). Runner setup:
`docs/deployment/weftos-ci-runner.md`.

## The chain

| Level | Tag | Containerfile | Adds |
|---|---|---|---|
| base | `localhost/tapestry/build:1.95` | `Containerfile.base` | `protobuf-compiler cmake clang pkg-config` on `rust:1.95-trixie` |
| nextest | `...:1.95-ci` | `Containerfile.nextest` | `ripgrep bubblewrap strace iproute2 lsof jq`, cargo-nextest 0.9.104 |
| wasip1b | `...:1.95-ci-wasip1b` | `Containerfile.wasip1b` | wasm32-wasip1 and aarch64 targets, clippy, rustfmt, a `1.95` toolchain symlink, python3-cryptography |
| wasm | `...:1.95-ci-wasm` | `Containerfile.wasm` | wasm32-wasip2, wasm32-unknown-unknown, wasm-bindgen-cli, Node.js |
| tools | `...:1.95-ci-wasm-tools` | `Containerfile.tools` | `bc`, `binaryen` (wasm-opt), `zip`, `time` (GNU, /usr/bin/time) |
| fuzz | `...:1.95-ci-wasm-fuzz` | `Containerfile.fuzz` | pinned nightly toolchain with rust-src, cargo-fuzz |

`tools` and `fuzz` are new tags layered on the live default image. Jobs that need them set `CI_IMAGE`; the
wrapper stops with a clear message when the tag is missing (a missing `bc` can let a size gate pass on empty
numbers, so there is no silent fallback to the default image).

The first four levels are derived from `podman history` of the live image, so each Containerfile holds the
commands that produced its layer. `Containerfile.wasip1b` has no original on the host and is reconstructed from
the history lines; compare a rebuilt image's `podman history` and `rustup target list --installed` against the
live one before relying on it for something new.

## Build

On the weftos-ci host, as the CI user, from a repo checkout:

```sh
ci/containers/build.sh --dry-run all         # print the podman commands
ci/containers/build.sh tools                 # build one additive level
ci/containers/build.sh fuzz
ci/containers/build.sh --check-pins          # needs no podman: wasm-bindgen pin vs Cargo.lock
TAG_SUFFIX=-test ci/containers/build.sh wasm # build a trial tag, run a job with CI_IMAGE=...-test
FORCE=1 ci/containers/build.sh wasm          # replace an existing tag (do this on purpose)
```

On a fresh host build `all` once; afterwards only the levels that changed.

## Pins

| Pin | Where | Rule |
|---|---|---|
| Upstream Rust base | `RUST_BASE_DIGEST` in `build.sh` (`rust:1.95-trixie`, `sha256:443dd9a3...b63c3539c`) | Digest, not the floating tag. Bump on purpose with the Rust toolchain pin (`rust-toolchain.toml`). |
| Rust toolchain | the `1.95` in the tag and `rust-toolchain.toml` | The image tag moves with the toolchain: `1.96` gets new tags. |
| wasm-bindgen-cli | the literal version in the `cargo install wasm-bindgen-cli` line of `Containerfile.wasm` | Must equal the `wasm-bindgen` version in `Cargo.lock`. `build.sh --check-pins` and `scripts/build.sh check-wasm-bindgen-pin` enforce it. |
| Node.js | `ARG NODE_VERSION` and `ARG NODE_SHA256` in `Containerfile.wasm` | The download is verified against the SHA-256. |
| cargo-nextest | `Containerfile.nextest` | Version in the command line. |
| Nightly toolchain and cargo-fuzz | `ARG NIGHTLY`, `ARG CARGO_FUZZ_VERSION` in `Containerfile.fuzz` | Dated nightly; move it deliberately. |

When a pin moves: edit the pin (the `ARG` or the literal version), run `build.sh --check-pins`, build with `TAG_SUFFIX=-test`, run the affected
jobs through `scripts/ci/run-in-container.sh` with `CI_IMAGE` set to the trial tag, then build the real tag with
`FORCE=1`.

## What is not in the image

`gh`, `wasm-pack`, headless Chrome and chromedriver, `xvfb`, Docker, sudo. Jobs that need them stay on
GitHub-hosted runners (the list is in `docs/deployment/weftos-ci-runner.md`, section 12). Tools a job needs
once (for example `cargo-audit`, `wasm-tools`) are installed at job time into the shared cargo home with
`scripts/ci/ensure-cargo-tool.sh <crate> <version>`.
