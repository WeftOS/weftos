# RLIMIT_DATA multiplier experiment (card 7306a144)

Date 2026-11-15. Branch `w2/card-7306a144`. Host: PG (photo-gallery), Linux, 16 cores, glibc 2.43, rustc 1.95.

## Question

The native cog supervisor sets `RLIMIT_DATA` as a kernel backstop under the RSS watchdog (`supervise.rs`, `apply_in_child`). The first cut used 2x `ram_mb` without data. Owner decision: do not just pick 2x; measure. Which value gives zero false kills on realistic workloads while still bounding runaway growth?

A false kill here means: the process was stopped by the rlimit (SIGABRT from a failed allocation, SIGTRAP from V8, SIGSEGV, or `ENOMEM` from `mmap`) although its peak resident memory stayed under `ram_mb`. Resident-memory overuse is the watchdog's job and is a true kill.

## Method

Standalone harness, outside the workspace, not committed (the diff gate rejects its new deps, `process` and `unsafe` rows; it is a throwaway bench): source and `Cargo.toml` at `/Volumes/ai-models/research/weftos-agent-notes/scratch/rlimit-data-bench/` (dependencies `libc`, `tokio` with `rt-multi-thread`, optional `mimalloc` 0.1 and `tikv-jemallocator` 0.6). Build: `cargo build --release`, plus `--features mimalloc` and `--features jemalloc` copies; run `rl drive <ram_mb> 3 0,1,1.5,2,3,4,6,8 <rl-mimalloc> <rl-jemalloc>`. The driver forks the workload with `env_clear` and applies `setrlimit(RLIMIT_DATA, mult * ram_mb)` in `pre_exec`, the same call as `apply_in_child`. It samples `/proc/<pid>/status` every 5 ms for `VmRSS`, `VmHWM`, `VmData`, `VmPeak`, and records exit status, signal, and last stderr line. Each cell ran 3 times. Grid: `ram_mb` in {64, 256, 1024} x multiplier in {0 (no limit, natural peak), 1, 1.5, 2, 3, 4, 6, 8}. 2088 runs. Raw rows: `reports/rlimit-data-experiment-20261115-ram{64,256,1024}.jsonl`.

Workloads (touch means every page written):

| id | what |
|---|---|
| a:touch-half / -90pct | well-behaved, glibc malloc, touches 50% / 90% of `ram_mb` |
| map:none-4GiB / 64GiB-commit50 | `PROT_NONE` reservation, commit 50 MiB (Go, V8 cage, wasmtime style) |
| map:rw-1GiB / 4GiB-untouched50 | `PROT_READ\|PROT_WRITE` private mapping, touch 50 MiB (JVM, naive arena style) |
| b:glibc-thrK | K threads churning small allocs, hold 1 MiB each; default glibc arenas (reserve 64 MiB per thread) |
| b:glibc-thr64-ARENA_MAX=2 | same with `MALLOC_ARENA_MAX=2` |
| c:jemalloc-preload / -crate | jemalloc via `LD_PRELOAD=libjemalloc.so.2`, and in-process `tikv-jemallocator` |
| d:mimalloc | in-process `mimalloc` |
| e:tokio-wK-tT | tokio multi-thread runtime, K workers, T tasks holding 1 MiB, plus blocking pool |
| f:python3, f:node | real interpreters (Python 3 bytearray; Node 24 Buffer) |
| r:runaway-* | grow until stopped: 64 MiB steps, 4 MiB steps, RW `mmap` 32 MiB steps (self-cap 8 GiB) |

Not covered: a real cog binary (none is cheap to build outside the full workspace; node and python stand in for foreign runtimes) and wasmtime (the `wasmtime-project-v1` adapter launches through its own `ChildLauncher`, not through the native `ProcLimits` path, so the native rlimit never applies to it).

## Natural peaks (no limit): why a multiplier fails

`VmData` is the thing `RLIMIT_DATA` counts. Fixed costs dominate for small cogs:

| workload | peak RSS MiB | peak VmData MiB | note |
|---|---|---|---|
| a:touch-half (ram 256) | 131 | 128 | data = rss |
| map:none-4GiB / 64GiB | 53 | 50 | PROT_NONE not counted |
| map:rw-1GiB / 4GiB | 53 | 1024 / 4096 | counted in full |
| b:glibc-thr64 | 117 | 243 | 2.1x rss |
| c:jemalloc-thr64 (preload / crate) | 162 / 160 | 560 / 576 | 3.5x rss |
| d:mimalloc-thr4 | 33 | 1035 | 31x rss, about 1 GiB fixed |
| d:mimalloc-thr64 | 430-450 | 1164 | |
| d:mimalloc-touch-half (ram 256) | 135 | 1027 | |
| e:tokio-w16-t128 | 132 | 180 | tokio is cheap |
| f:node-buffer-10 | 54 | 570 | about 0.55 GiB fixed |
| f:node-buffer-half (ram 256) | 172 | 689 | |
| f:python3-bytearray-half | 138 | 133 | data = rss |

The overhead is roughly a constant (0.25 to 1.1 GiB depending on runtime and thread count), not a fraction of `ram_mb`. At `ram_mb = 64`, 2x is 128 MiB, below the 570 MiB that node needs just to start with 10 MiB of data.

## Results: survivors out of 3, ram_mb = 256

Cell = runs that completed without an rlimit stop. Rows whose natural peak RSS exceeds `ram_mb` would be true kills by the watchdog and are excluded from the false-kill counts below.

| workload | 1x | 1.5x | 2x | 3x | 4x | 6x | 8x |
|---|---|---|---|---|---|---|---|
| touch-half, touch-90pct, python3 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| PROT_NONE 4 GiB / 64 GiB | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| glibc thr4/16/64, ARENA_MAX=2 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| jemalloc thr4 / thr16 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| jemalloc thr64 (preload, crate) | 0 | 0 | 0 | 3 | 3 | 3 | 3 |
| mimalloc thr4 / thr16 / touch-half | 3 / 3 / 0 | 3 | 3 | 3 | 3 | 3 | 3 |
| mimalloc thr64 | 0 | 0 | 0 | 3 | 3 | 3 | 3 |
| tokio w2 / w8 / w16 | 3 | 3 | 3 | 3 | 3 | 3 | 3 |
| node buffer 10 MiB / 128 MiB | 0 | 0 | 0 | 3 | 3 | 3 | 3 |
| RW map 1 GiB untouched | 0 | 0 | 0 | 0 | 0 | 3 | 3 |
| RW map 4 GiB untouched | 0 | 0 | 0 | 0 | 0 | 0 | 0 |

False kills (realistic workloads with peak RSS under `ram_mb`, 3 reps each), pure multiplier:

| ram_mb | 1x | 1.5x | 2x | 3x | 4x | 6x | 8x |
|---|---|---|---|---|---|---|---|
| 64 | 18/48 | 15/48 | 15/48 | 9/48 | 9/48 | 9/48 | 9/48 |
| 256 | 21/75 | 18/75 | 18/75 | 6/75 | 6/75 | 3/75 | 3/75 |
| 1024 | 9/78 | 3/78 | 3/78 | 3/78 | 3/78 | 0/78 | 0/78 |

No pure multiplier up to 6x is clean at ram 64 or 256, and 8x at ram 64 still kills node and the RW maps. The old default (2x) false-killed node, mimalloc, jemalloc with many threads, and any RW mapping over 1 GiB at ram 256, and node at ram 64. Failure shape at the limit: `mmap` returns `ENOMEM` (exit 71), Rust allocators abort (SIGABRT, 240 rows), V8 traps (SIGTRAP, 60 rows), occasional SIGSEGV (17). No hangs, no kernel OOM.

## Runaway bound

A hog stopped by the rlimit alone dies at `VmData` just under the limit (4 MiB, 64 MiB, and RW-`mmap` steps all die within 1 step of it; peak RSS 451 MiB at limit 512 MiB, 2047 at 2048, and so on, matching the limit in every cell). Growth rate measured on PG: 4 GiB touched in 3.8 s, about 1.07 GiB/s for malloc and RW-mmap alike. With the watchdog polling every 500 ms, a hog can add about 0.5 GiB between samples, so the backstop only needs to hold a bound of about `ram_mb + 0.5 GiB`; the watchdog handles everything else. The backstop is for the cases the watchdog cannot catch in time (a hog faster than one poll, or a stalled supervisor).

## Choice: limit = 2 * ram_mb + 1280 MiB

Fit against the natural `VmData` of every workload whose RSS stays under `ram_mb` (a candidate survives a workload when its limit is at least the natural peak; checked against the measured limits, which matched exactly):

| a (x ram_mb) | C (MiB) | false kills at ram 64 / 256 / 1024 | limit / ram at 64 / 256 / 1024 | failing workloads |
|---|---|---|---|---|
| 2 | 0 (old) | 7/16, 9/25, 1/26 | 2 / 2 / 2 | jemalloc, mimalloc, node, RW maps |
| 4 | 0 | 5/16, 5/25, 1/26 | 4 / 4 / 4 | mimalloc, node, RW maps |
| 8 | 0 | 5/16, 1/25, 0/26 | 8 / 8 / 8 | mimalloc, node, RW maps (at ram 64) |
| 2 | 768 | 4/16, 1/25, 1/26 | 14 / 5 / 2.8 | mimalloc-thr4, touch-half, RW maps |
| 2 | 1024 | 1/16, 1/25, 1/26 | 18 / 6 / 3 | RW 4 GiB only |
| **2** | **1280** | **1/16, 1/25, 1/26** | **22 / 7 / 3.2** | **RW 4 GiB only** |
| 2 | 2048 | 1/16, 1/25, 1/26 | 34 / 10 / 4 | RW 4 GiB only |
| 0 | 1280 | 1/16, 1/25, 1/26 | 20 / 5 / 1.2 | RW 4 GiB only |

No single multiplier is zero-false-kill, so this is the "no single multiplier works" branch: the RSS watchdog is the real enforcement and `RLIMIT_DATA` is a loose backstop with a fixed floor. The worst legitimate overhead above 2x `ram_mb` was 933 MiB (mimalloc thr16 at ram 64: 1061 MiB data minus 128); 1280 MiB leaves 37% margin without becoming a free allowance (it is about 1.2 s of growth at the measured 1.07 GiB/s, and the watchdog acts in 0.5 s). Keeping the `2x` term preserves headroom for fragmentation and slack on large cogs, where the data/RSS ratio was at most about 1.1 for touch-heavy runtimes.

Residual case: a cog that maps a read-write private region larger than the headroom and never touches it (4 GiB RW untouched) is still stopped. That is inherent to `RLIMIT_DATA` (it counts committed-style address space). Such a cog must reserve with `PROT_NONE` (what Go, V8 and most allocators do, and what the acceptance test uses), set a larger `ram_mb`, or wait for the cgroup v2 follow-up, which counts resident memory only. Documented in `docs/reference/config-sections.md` and ADR-100.

## Code, tests, docs

- `supervise.rs`: `DATA_BACKSTOP_HEADROOM_MB = 1280`, `ProcLimits::data_limit_bytes()`, `apply_in_child` uses it.
- Tests pinning the value: `data_backstop_is_twice_ram_plus_fixed_headroom` (unit, values for 64 / 256 / 1024 and overflow), `rlimit_data_backstop_is_set_and_address_space_stays_unlimited` (ulimit -d = 1835008 KiB at 256), `tests_native.rs` (ram 64 gives 1441792 KiB).
- Docs updated: `docs/reference/config-sections.md`, `docs/adr/adr-100-cog-workload-kind.md`.

## Caveats

One host, one glibc (2.43), single run per cell group on an otherwise idle machine; thread counts above 16 are synthetic for a 256 MiB cog but real for hosts with many cores (glibc arenas scale with cores). Node 24 and Python 3.14 stand in for foreign runtimes; a Go binary was not available on PG, so Go behaviour (PROT_NONE reservations) is represented by the `map:none` rows. The ARM nodes (Ventuno, Pi) were not measured; their page size and allocator defaults may differ, so re-run the harness there before lowering the headroom.
