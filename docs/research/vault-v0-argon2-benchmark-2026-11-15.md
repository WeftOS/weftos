# Vault V0: Argon2id benchmark and recommended parameters

Date: 2026-11-15. Board card a6f0b37d (Vault V0). Feeds the passcode wrapper in
`docs/research/vault-v0-format-spec-2026-11-15.md`. Research only; no product code.

Short answer: use `m = 65536 KiB (64 MiB), t = 3, p = 1` as the fixed v1 passcode wrapper cost, with
`m = 47104 KiB (46 MiB), t = 2, p = 1` as the lowest acceptable fallback. Nothing in this lane could measure a
phone or a real Pi-class core, so the "slowest supported device" part of the target is an assumption
that must be checked (section 5).

## 1. What was measured, and what was not

| Host | What it is | Measured |
|---|---|---|
| This Mac | Apple M5 Max, 18 cores, 128 GiB, macOS (aarch64 native) | yes |
| `weftos-arm64` (via `orb -m weftos-arm64`) | OrbStack Linux VM, Debian trixie aarch64, 18 vCPUs on the same M5 Max, Rust 1.95.0 | yes, pinned to one vCPU with `taskset -c 2` |
| Pi-class device | Pi 5 (A76) or Pi Zero 2 W (A53) | **no**. The Pi 5 was lost on 2026-10-02 and the Pi Zero 2 W (cog0) is a live node I was not asked to touch |
| Phones (Android, iPhone) | | **no**. No phone was available to this lane |

Important: the ARM VM runs on the same Apple silicon as the Mac, so it is **not a Pi-class timing proxy**. Its
numbers match the Mac's within noise (section 3). What the VM does give is a check that the crate builds and
produces the same bytes on aarch64 Linux, with a throwaway `CARGO_HOME` in the VM. It tells us nothing about slow cores.

## 2. Method

- Throwaway standalone crate `argon-bench` in the session scratchpad
  (`/private/tmp/claude-501/-Users-mathewbeane-weftos/16ca73dd-6b54-4b60-8d10-f1344e1490c6/scratchpad/argon-bench/`),
  not part of the workspace (`[workspace]` stub in its Cargo.toml), `argon2 =0.5.3`, `lto = true`, `opt-level = 3`.
- Mac build: `CARGO_TARGET_DIR` on `/Volumes/ai-models/weftos-worktrees/argon-bench-target`, `-j 4`. That target
  directory is deleted after the run. (Writing directly under `/Volumes/ai-models/` was refused by permissions, so
  the target dir sits under the `weftos-worktrees` folder.)
- VM build: `CARGO_HOME=/tmp/argbench/ch` inside the VM (throwaway, not the Mac's home), `-j 4`.
- Argon2id v0x13, 32-byte output, 16-byte fixed salt, fixed fake passcode, one warm-up, then 5 timed runs;
  the table reports the **median of 5**. Wall clock around `hash_password_into`.
- Grid: memory 19, 46, 64, 128 MiB; t = 1, 2, 3; p = 1, 2, 3, 4 (48 cells per host).
- The `argon2` crate used here has no `parallel` feature, so lanes run one after another on one thread. Time does
  not depend on `p` in these results (it only moves with noise). A multi-threaded implementation (for example the
  reference C library on a phone) would run lanes in parallel and finish sooner with `p > 1`; this bench does not
  say how much.

## 3. Results (median of 5, milliseconds)

### 3.1 Mac (Apple M5 Max, native aarch64)

| m (MiB) | t | p=1 | p=2 | p=3 | p=4 |
|---|---|---|---|---|---|
| 19 | 1 | 11 | 12 | 10 | 11 |
| 19 | 2 | 22 | 26 | 20 | 36 |
| 19 | 3 | 32 | 32 | 29 | 35 |
| 46 | 1 | 25 | 26 | 26 | 27 |
| 46 | 2 | 57 | 53 | 56 | 57 |
| 46 | 3 | 100 | 85 | 69 | 69 |
| 64 | 1 | 34 | 32 | 33 | 36 |
| 64 | 2 | 71 | 73 | 62 | 73 |
| 64 | 3 | 107 | 104 | 99 | 98 |
| 128 | 1 | 70 | 68 | 70 | 64 |
| 128 | 2 | 152 | 143 | 156 | 140 |
| 128 | 3 | 204 | 319 | 348 | 260 |

### 3.2 ARM VM `weftos-arm64` (same SoC, one vCPU, Linux aarch64)

| m (MiB) | t | p=1 | p=2 | p=3 | p=4 |
|---|---|---|---|---|---|
| 19 | 1 | 12 | 10 | 10 | 10 |
| 19 | 2 | 20 | 21 | 21 | 19 |
| 19 | 3 | 29 | 27 | 28 | 28 |
| 46 | 1 | 23 | 31 | 30 | 29 |
| 46 | 2 | 54 | 55 | 61 | 60 |
| 46 | 3 | 86 | 81 | 87 | 83 |
| 64 | 1 | 40 | 42 | 42 | 40 |
| 64 | 2 | 82 | 82 | 78 | 86 |
| 64 | 3 | 130 | 118 | 115 | 125 |
| 128 | 1 | 84 | 83 | 83 | 84 |
| 128 | 2 | 167 | 170 | 175 | 173 |
| 128 | 3 | 235 | 242 | 251 | 264 |

Spread (min to max of the 5 runs, Mac, ms) for p=1 and p=4:

| m (MiB) | t | p=1 min..max | p=4 min..max |
|---|---|---|---|
| 19 | 1 | 10..28 | 11..13 |
| 19 | 2 | 20..40 | 20..85 |
| 19 | 3 | 28..42 | 28..42 |
| 46 | 1 | 22..40 | 26..30 |
| 46 | 2 | 49..84 | 54..108 |
| 46 | 3 | 74..131 | 67..74 |
| 64 | 1 | 27..36 | 34..37 |
| 64 | 2 | 66..78 | 62..79 |
| 64 | 3 | 96..110 | 89..111 |
| 128 | 1 | 64..74 | 62..70 |
| 128 | 2 | 137..157 | 134..175 |
| 128 | 3 | 196..224 | 214..291 |

Notes on the data:

- Cost is close to linear in `m x t`: about 0.53 to 0.73 ms per MiB-pass on the Mac (median 0.56) and 0.50 to 0.68 on
  the VM (median 0.62). A rule of thumb for this class of core: unlock seconds = 0.0006 x m(MiB) x t x s, where `s` is
  how many times slower a device is than an M5 Max core.
- The Mac `128 MiB, t=3, p>=2` cells (260 to 348 ms against 204 ms at p=1) are noisy outliers with wide min..max;
  I did not rerun them. Treat the p=1 column as the clean reading.
- Mac and VM agree within about 20 percent in the clean p=1 cells, as expected for the same chip.

## 4. Recommended parameter set

| Item | Value | Why |
|---|---|---|
| Default | `m = 65536 KiB (64 MiB), t = 3, p = 1` | RFC 9106's second recommended profile uses 64 MiB, t=3 (with p=4); OWASP's current floor is 19 MiB t=2 p=1, so this is well above the floor. 107 ms on the Mac, 130 ms on the VM |
| Lowest acceptable (policy floor for a measured slow device) | `m = 47104 KiB (46 MiB), t = 2, p = 1` | At or above the OWASP alternatives; 57 ms Mac, 55 ms VM |
| Heavier (a vault used only on fast machines, owner choice) | `m = 131072 KiB (128 MiB), t = 3, p = 1` | 204 ms Mac, 235 ms VM. Not recommended as a shared default: phones may refuse a 128 MiB allocation |
| Lanes | `p = 1` | Single-threaded implementations gain nothing from more lanes, and `p = 1` needs no thread support on phones or WASM. An attacker with a GPU is not slowed by lanes anyway; memory and passes carry the cost |
| Per-device calibration | not in v1 | The keybag is shared by every device that unlocks the vault, so the weakest device sets the cost. Parameters are stored in the wrapper, so they can rise later by re-wrapping |

How this maps to the target (about 0.5 to 1 s on the slowest supported device): the default costs 0.11 to 0.13 s on an
M5-class core, so it lands in 0.5 to 1 s on a device about 4 to 9 times slower. That is plausible for a mid-range phone
or a Pi-class core, but **it is not measured**. If the slowest device is only 2 to 3 times slower, the default unlocks in
0.25 to 0.4 s and there is room to raise `m` or `t`; if it is 12 times slower or more, step down to the floor.

Memory: 64 MiB at `p=1` is a single 64 MiB allocation. Argon2id's cost is dominated by memory bandwidth, which is also
what limits a cheap attacker, so keep `m` as high as the weakest device tolerates before raising `t`.

## 5. What is still needed before the numbers are final

1. Run the same bench binary on a real Pi-class core and on the owner's Android phone (an NDK or Termux build of the same
   crate, or the platform's Argon2 library for the real app). Phones are not available to this lane.
2. Add the measured slowdown factor `s` to this doc, pick the default from it, and change section 3.1 of the spec if the
   default moves.
3. On Android, check peak memory and whether a 64 MiB allocation can fail under low-memory pressure; the floor profile is the fallback.

The bench crate stays in the scratchpad. It is a standalone crate, so it can be copied to a Pi or built for Android with
no workspace changes.

## 6. Cross-checks and dependency facts

- The Argon2id output for the spec's fake passcode (`m=65536, t=3, p=1`) was recomputed with OpenSSL 4.1.0
  (`openssl kdf ... ARGON2ID`) and is byte-identical to the RustCrypto result.
- `argon2 0.5.3`, licence MIT OR Apache-2.0. Locking it adds two packages to the workspace `Cargo.lock`, `argon2 0.5.3` and
  `password-hash 0.5.0`; everything else it needs is already locked (it reuses `blake2 0.10.6`). `argon2 0.6.0` would add a
  second `blake2` major and is not proposed. Details and the exact diff-gate rows are in the proposal file
  `/Volumes/ai-models/research/weftos-agent-notes/scratch/mathew-proposal-20261115-vault-v1-argon2-row.md` (not
  applied; only the owner edits `config/diff-gate-approvals.toml`).
- Gate simulation: in a throwaway detached worktree of `origin/target-0.8.5` I added the workspace entries and a stub
  `weftos-vault` crate. With no rows the gate reported 7 `new-dep` failures; with the proposed rows appended it reported
  7 approved, and the only remaining failure was the `approvals-change` rule for editing the approvals file itself, which
  is expected and owner-only. The worktree was removed; the real approvals file was not touched.
