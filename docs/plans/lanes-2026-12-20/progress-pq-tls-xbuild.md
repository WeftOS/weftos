# Lane 086-pq: Linux and Docker builds of the aws-lc-rs TLS change

Date 2026-12-21. Subject: commit b5b3e3892 (rustls `aws_lc_rs` + `prefer-post-quantum`, quinn
`rustls-aws-lc-rs`; new crates aws-lc-rs 1.20.0, aws-lc-sys 0.48.0, cmake 0.1.58, dunce 1.0.5)
at branch tip fc64cffca. Nothing was pushed, tagged or deployed. The binaries were not run
on arm; only the x86_64 ones were executed.

## Result

Every Linux release target and the Docker image build with the change. Not covered here:
macOS (both triples) and Windows msvc (checked separately).

| Target | Mechanism | Command (in the CI container) | Result |
|---|---|---|---|
| x86_64-unknown-linux-gnu | dist profile, native | `cargo build --locked --profile dist -p clawft-cli --features tract-embeddings`, then `-p clawft-weave --features tract-embeddings`, then `-p weftos` | pass; weft, weaver, weftos run `--version` (weftos has no `--version` flag) |
| x86_64-unknown-linux-musl | `apt-get install musl-tools` + `rustup target add`, as release.yml does | same, `--target x86_64-unknown-linux-musl` | pass; static-pie |
| aarch64-unknown-linux-gnu | cross: `gcc-aarch64-linux-gnu`, `CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER` (the licence-cross recipe) | same, `--target aarch64-unknown-linux-gnu` | pass; ELF aarch64, not run |
| aarch64-unknown-linux-musl | cross: `cargo zigbuild` (the `router-leaf` recipe in scripts/build.sh) | same with `cargo zigbuild` | pass; static, not run |
| weft-gui-egui | dist profile, `-p clawft-gui-egui --features native` | x86_64-gnu, x86_64-musl, aarch64-gnu | pass (3 of 3) |
| armv7-unknown-linux-gnueabihf: weft-licence | `licence-cross` recipe: `--release -p weft-licence --features net`, `gcc-arm-linux-gnueabihf` | cross | pass; also aarch64-gnu pass |
| armv7: aws-lc-sys, aws-lc-rs, clawft-kernel | `--release -p <pkg> --target armv7-unknown-linux-gnueabihf` | cross | pass (35 s, 7 s, 264 s) |
| armv7: weftos-dash-reporter | `--release` | cross | pass |
| Docker (Dockerfile, both stages, x86_64 musl on `rust:1.93-alpine`) | `podman build -f Dockerfile` | the root Dockerfile unchanged | pass; image 130 MB; `weft --version`, `weaver --version` run |

Tests in the same x86_64-gnu container (dev profile): `clawft-kernel --lib tls_provider`
4 passed, 1 ignored (live network probe); `--lib mesh_quic` 6 passed.

CI mechanism read from run 50501534721 (v0.8.5): `dist build --target=<triple>` on native
runners (ubuntu-22.04 for x86_64, ubuntu-22.04-arm for aarch64), `apt-get install musl-tools`
for the two musl targets, no cross tool. xpc is x86_64 only with no qemu binfmt, so the two aarch64
targets were cross-compiled here instead of built natively. The armv7 cog cross image
(`weavelogic-cogs-cross:1.97.1-r2`) is arm64-only and cannot run on xpc, so its recipe (Debian
cross gcc plus rustup target) was replicated in the CI image.

Important for armv7 and the cogs: `weft-licence --features net` and `weftos-dash-reporter` do not
pull aws-lc at all when built with `-p` (cog-sources brings rustls with ring); their armv7 builds
prove only that the commit did not break them. aws-lc-sys itself was proved on armv7 through the
kernel build.

## Size and time against the base

Base = 5c191659e (the commit before the TLS change, so the identity commit is in both).
`lane/086-final` has since moved to ec9748e0a with unrelated lane merges, so it was not used.
Same container, same flags (dist profile, tract-embeddings), stripped.

| Binary | base bytes | tip bytes | delta |
|---|---|---|---|
| weft x86_64-gnu | 41,219,728 | 43,993,312 | +2,773,584 (+6.7%) |
| weaver x86_64-gnu | 71,632,560 | 74,398,040 | +2,765,480 (+3.9%) |
| weft x86_64-musl | 41,393,728 | 44,146,496 | +2,752,768 (+6.7%) |
| weaver x86_64-musl | 71,768,256 | 74,566,080 | +2,797,824 (+3.9%) |
| weftos (both) | 5,211,288 / 5,346,816 | identical | 0 |

Other tip sizes: aarch64-gnu weft 34.9 MB, weaver 59.1 MB; aarch64-musl weft 32.9 MB, weaver 56.7 MB;
weft-gui-egui 12.0 MB (x86_64-gnu); armv7 weft-licence 2.95 MB.

Build time, x86_64-gnu, base and tip run at the same moment on the same host: weft 882 s vs 897 s,
weaver 1419 s vs 1419 s, weftos 127 s vs 127 s, whole job 2428 s vs 2443 s (+0.6%).
The musl base ran later under less load (653 / 1010 s), so its times are not comparable. aws-lc-sys
alone compiled in 35 s (armv7 cross, release). The LTO link of weaver dominates the job.

## Toolchain needs

- No change to the Dockerfile, release.yml, the CI image or any cross config.
- aws-lc-sys 0.48.0 chose its cc builder on every target built (x86_64 and aarch64 gnu and musl,
  armv7): no CMakeCache anywhere, so cmake was never invoked and the `cmake` crate is only a
  build-dependency that is compiled and unused. No Go. NASM is needed only on Windows x86_64
  (checked separately).
- A C compiler on the build host is required: gcc on the GitHub runners, `musl-gcc` from
  musl-tools on the musl runners (already installed), `zig cc` under cargo-zigbuild, gcc 15 in
  `rust:1.93-alpine` (already there).
- armv7 has no pre-generated bindings in aws-lc-sys, but the build still used the cc builder
  without bindgen or libclang (the cogs cross image has no cmake and none was needed).
- Docker build side note, not from this change: `rust-toolchain.toml` pins 1.95, so rustup inside the
  1.93-alpine builder downloads 1.95 at build time; one DNS failure was retried by rustup.

## Host faults found

- `/data` on aepod-xpc (holds podman storage and `~/ci-jobs`) is 100% full: 365 GB of stale lane
  directories (rc2-names 67 GB, leaf-robust 55 GB, rc3-gate 49 GB, rotate-resign 46 GB, w2c1-rev 34 GB, others).
  `podman run` fails there with "no space left on device". Nothing of other lanes was removed. This lane used a
  private podman root on `/` with `additionalimagestores` pointing at the shared image store,
  and the same slot locks. The `sync -f` fault did not appear.
- All job dirs, targets, the temporary source copies and the podman root on xpc were removed.
  Logs are in `/Volumes/ai-models/research/weftos-agent-notes/scratch/ci/logs/pq-xbuild/` and the scripts in
  `.../scratch/ci/pq-xbuild/`.

## Not verified

- x86_64-apple-darwin, aarch64-apple-darwin (no builder here), x86_64-pc-windows-msvc (separate check).
- Native aarch64 builds and any run of an arm binary.
- A signed release build through `dist` itself; the commands above are the per-package equivalents.
- The Seed and cog binaries in the cogs repository, which are outside this tree.
