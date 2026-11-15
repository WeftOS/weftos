# Sandbox survey across hosts (2026-11-15)

Card 4dbc483c (Tapestry decision Q9, bwrap/Landlock backend). Read-only probes plus throwaway smoke tests in a temp dir that was removed; nothing installed, no sysctl or service touched. The CI host column is copied from `sandbox-survey-ci-host-2026-11-07.md` (branch `origin/docs/e5c19c-sandbox-survey`, 8d50c2fca) and was not re-probed. PG and the ARM VM were probed on 2026-11-15. The SC was not reached.

## Table

| Item | CI host (WSL2 on xpc, 2026-11-07) | PG (2026-11-15) | ARM VM `weftos-arm64` (2026-11-15) | SC (Spot VM) |
|---|---|---|---|---|
| Kernel | 6.18.54.1-microsoft-standard-WSL2 | 7.0.0-43-generic (x86_64, Ubuntu 26.04.1) | 7.2.12-orbstack (aarch64, Debian 13) | not reached |
| Landlock ABI | 7 | 8 | 10 | not reached |
| Unprivileged userns | works; `max_user_namespaces` 386194; no AppArmor sysctl | `unshare -Urm` **fails** (`write failed /proc/self/uid_map`); `kernel.apparmor_restrict_unprivileged_userns=1`; `unprivileged_userns_clone=1`; `max_user_namespaces` 718210 | works; `max_user_namespaces` 64271; no AppArmor (LSMs: capability, landlock, yama, bpf) | not reached |
| bwrap | 0.11.1 | 0.11.1 (`/usr/bin/bwrap`) | 0.12.0 (`/usr/bin/bwrap`; installed 2026-11-02 with lead approval) | not reached |
| bwrap `--overlay` | works | works (write landed in the upper dir) | works (write landed in the upper dir) | not reached |
| Overlayfs inside a userns | works | **fails** (same uid_map error, namespace never forms) | works | not reached |
| Smoke: `bwrap --unshare-all --ro-bind / / true` | pass | pass (rc 0) | pass (rc 0) | not reached |
| fanotify (kernel 6.14+, ADR-131 D6) | not probed | `fanotify_init(FAN_REPORT_FID)` succeeds as an unprivileged user; kernel 7.0 | `fanotify_init` succeeds (probed with the aarch64 syscall number 262); kernel 7.2 | not reached |

## Notes

**CI host.** Unchanged from the earlier doc: all rows pass, and the earlier survey also ran a Landlock write-restriction smoke test (ABI 7, writes outside the granted dir denied). That Landlock smoke was not re-run on the other hosts here.

**PG.** Kernel moved from 7.0.0-38 (2026-11-02 host survey) to 7.0.0-43; every other row matches the 2026-11-02 survey. Ubuntu 26.04 restricts unprivileged user namespaces through AppArmor, so a launcher that calls `unshare`/`clone(CLONE_NEWUSER)` itself is refused. bwrap works because Ubuntu ships its `bwrap-userns-restrict` AppArmor profile. fanotify is usable unprivileged with FID reporting, so ADR-131 D6 has the kernel support on PG. Implication: on PG the overlay must be created by bwrap (`--overlay-src` / `--overlay`), and Landlock has to be applied inside the bwrap child, not around it.

**ARM VM.** Everything the sandbox route needs is present, and Landlock ABI 10 is the newest of the probed hosts. Both bwrap and a plain `unshare` + `mount -t overlay` launcher work, so this host does not constrain the launcher design. The `sysctl` binary is absent, so sysctls were read from `/proc/sys`; the two Ubuntu-specific ones do not exist. The first fanotify probe here returned ENOSYS only because it used the x86_64 syscall number; the rerun with the aarch64 number succeeded. The disk was 97% full in the 2026-11-02 survey and was not re-measured.

**SC.** Not reached. The tailnet node `weftos-seed-cone-1` (100.100.224.117) shows offline, last seen 1 day ago. The SC is a Spot VM that idle-stops after 900 s and is woken by the signed waker or by starting the instance (ADR-130). Waking it is a state change on a billed GCP resource, which the read-only survey rules exclude, so it was not started. Still needed: kernel, Landlock ABI, userns/AppArmor policy, bwrap, and fanotify (ADR-131 D6 needs kernel 6.14+) on the SC, to be taken the next time it is awake for another reason, or with an explicit go to start it. The same probe script (kernel, Landlock syscall 444 version query, `/proc/sys` reads, bwrap smoke, `fanotify_init` syscall 300 on x86_64) runs unchanged over `tailscale ssh`.

## What this implies for the Linux sandbox route

1. One launcher design covers three hosts: bwrap with `--overlay-src`/`--overlay`. It works on every probed host including PG; a custom `unshare`-based launcher only works on the CI host and the ARM VM.
2. Landlock is available everywhere probed (ABI 7 to 10), so the file-system rules are portable. Network rules (ABI 4+) and scoping (ABI 6+) are present on all three.
3. Apply Landlock inside the bwrap child. Not yet tested on any host, nor are Landlock read-restriction rules.
4. The unknown is the SC. Until it is probed, the SC cannot be assumed to support the sandbox route or fanotify.
