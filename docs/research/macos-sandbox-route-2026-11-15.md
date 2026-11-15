# macOS sandbox route for Tapestry computers (card 3014b4e6)

Date: 2026-11-15. Status: spike evidence. The owner picks the route; the recommendation below is labelled as such.

Host: this Mac, macOS 27.0.1 (26A434), arm64, 18 cores, 128 GB, OrbStack 2.2.5, VM `weftos-arm64` (Debian trixie, Linux 7.2.12-orbstack, aarch64).

Scope: measured with tiny probes (no builds, no installs, VM touched only with `true` and `uname`). Probe files lived in the session scratchpad, not in this repo. Everything marked CITED comes from repo docs or the vendor's man page, and was not re-measured here.

## 1. Comparison table

| Property | (b) Seatbelt-native (`sandbox-exec`) | (a) Linux VM (OrbStack `weftos-arm64`) |
|---|---|---|
| Write restriction | MEASURED. Profile `(deny default)` plus `(allow file-write* (subpath <work>))`: write inside the tree OK, write to a sibling directory and to `/private/tmp/...` refused ("Operation not permitted"). | CITED/design. The VM sees the Mac home by default (OrbStack file sharing), so isolation needs a VM that mounts only the tree, or bwrap/Landlock inside the VM (what the fork's Linux backend does, plan.md R9). Not measured: the rule against modifying the VM. |
| Read restriction | MEASURED. Allow-list profile (`file-read*` on `/usr`, `/bin`, `/System`, `/Library`, `/dev`, the tree): `ls ~/.ssh` refused, listing the tree OK. A broad `(allow file-read*)` profile reads everything. The fork's profile needs one more read allowance for `/` to make dyld work (handoff.md, "Broadening Seatbelt until dyld works"). | CITED. A guest sees only what the VM mounts. By default OrbStack shares the Mac home with the Linux machine, so default read isolation is weak. |
| Network | MEASURED. No `network*` allow in a deny-default profile: `curl https://example.com` fails (curl rc 6, no resolve); unsandboxed it returns 200. Seatbelt can also allow only loopback or a proxy port. | CITED. The VM has its own network stack (192.168.139.x) and NAT to the Mac LAN. Isolation needs bwrap `--unshare-net` inside the VM or a firewall; the VM boundary alone does not stop egress. |
| Process and exec control | MEASURED. `(deny process-exec*)` plus an allow-list of paths: `/usr/bin/true` ran, `/bin/ls` blocked. Children inherit the profile. Signals can be limited to `same-sandbox`. Note `/bin/sh` re-execs `/bin/bash`, so the allow-list must name the real binary. | CITED. Full Linux set: pid namespace, seccomp, cgroups, Landlock (kernel 7.2 here), all in the fork's bwrap/landlock backend (crates/codegen/tapestry-sandbox, branch w2/fork-land-0605). |
| Nested sandbox | MEASURED. Inside a deny-default profile, a second `sandbox-exec` fails: `sandbox_apply: Operation not permitted` (exit 71). Under an allow-default parent, a nested `sandbox-exec` succeeds (exit 0). So a computer cannot run its own sandboxed sub-tools unless the profile permits it. | CITED. bwrap inside the VM nests normally (user namespaces). |
| Deprecation | MEASURED. `man sandbox-exec` says `(DEPRECATED)`. No banner on stderr and the tool still applies profiles on macOS 27.0.1. CITED: Apple has marked it deprecated since macOS 10.8 and still ships it. The underlying Seatbelt/`sandbox_init` API is what Apple's own App Sandbox, and Codex and grok-build, rely on. Risk is a future removal with no replacement for unsigned CLI tools. | Not applicable. Depends on OrbStack (a third-party product) and Apple Virtualization.framework. |
| Cold start | MEASURED per command: see §2 (about 11 ms for the wrapper). No cold-start cost beyond that. | VM per-command cost 26 ms. Cold boot of the VM NOT measured (the VM was running, and stopping it is out of scope). CITED: OrbStack advertises sub-second machine start. |
| Per-command overhead | MEASURED: +8 ms median over a bare `true`. | MEASURED: 26 ms median round trip through `orb`, which includes the `orb` CLI to VM hop. |
| Linux root image (card bf59a0a7) | Not applicable. Computers are macOS processes, so they use the host toolchain. A Linux root image does not apply; Mac and Linux computers would diverge. | Native fit: the same Linux root image the xpc/PG computers use runs here. |
| Shared worktree (ADR-131) | The computer sees the same materialised tree directly (same inodes, same APFS mtimes, FSEvents). | See §3. |
| Maintenance cost | Profile text (SBPL) is a private, under-documented language. The fork already carries `base.sbpl` and tests (copied from Codex at 93b44c3a). Upstream churn follows Apple and Codex. Debugging is via sandbox deny logs. | Keep one VM image and OrbStack current; the Linux backend is shared with PG and xpc. Cost is a VM lifecycle plus the file-share path. |

## 2. Numbers and how they were measured

All numbers come from `subprocess.run` loops in Python, timed with `perf_counter`, stdout and stderr to /dev/null, one machine, one sitting, no load control. Values in ms.

| Command | n | min | median | p90 | max |
|---|---|---|---|---|---|
| bare `/usr/bin/true` | 50 | 2.0 | 2.9 | 4.0 | 6.0 |
| `sandbox-exec -f allow-all /usr/bin/true` | 50 | 9.7 | 11.0 | 12.2 | 15.0 |
| `sandbox-exec -f deny-default /usr/bin/true` | 50 | 9.7 | 11.7 | 14.6 | 26.4 |
| bare `/bin/sh -c true` | 50 | 4.0 | 5.8 | 7.1 | 9.5 |
| `sandbox-exec deny-default /bin/sh -c true` | 50 | 11.5 | 12.9 | 14.3 | 18.1 |
| `orb -m weftos-arm64 true` | 30 | 24.0 | 26.0 | 27.9 | 28.7 |
| `orb -m weftos-arm64 uname -m` | 10 | 24.2 | 26.2 | 28.0 | 30.1 |

Reading: the Seatbelt wrapper adds about 8 ms per command, independent of profile strictness (allow-all and deny-default are within noise). The VM path adds about 23 ms per command over a bare process.

Not measured, and why:
- VM cold boot: the VM was already running and the rule was no VM changes beyond `true` or `uname`.
- `git status` under each route: no materialised tree exists on the Mac yet (ADR-131 D1 branch `feat/adr131-d1-policy-a` is not landed). CITED from ADR-131: warm `git status` 0.09 to 0.22 s on local disk; 2.1 to 2.5 s over macFUSE; 0.11 s for a FUSE mount inside a Linux VM (JuiceFS spike T1). Under Seatbelt the tree is a plain APFS tree, so git sees local-disk speed plus the roughly 8 ms wrapper cost per process. Per-file syscall overhead inside a profile was not measured.
- VM reaching the tree through OrbStack's Mac share: not measured. ADR-131 rejected NFS from a VM for the Mac (26.5 s for a Linux-tree status), which is the main warning for any path that puts the working tree behind a share.
- Memory: OrbStack's processes show about 24.8 GB RSS on this host, but that includes guest memory for every running machine (`ptpmaster` also runs), so it is not attributable to one computer.

## 3. Shared worktree under ADR-131

ADR-131 materialises the tree on the Mac by APFS `clonefile`, keeps mtimes in nanoseconds from the manifest, and captures changes with FSEvents plus a scan against a `(size, mtime, hash)` index.

- Seatbelt route: the computer is a Mac process in the same tree. Nothing extra: same inodes, same mtimes, same FSEvents stream. The ADR-131 capture path works unchanged. Write scope is the `subpath` allow in the profile, which measured correctly.
- VM route, two shapes:
  1. Tree on the Mac, seen in the VM through OrbStack's file share. The Mac side has FSEvents, but file-change events for host writes inside the guest are a CITED/unverified behaviour; inotify on a host-shared mount is not guaranteed, and mtime granularity and per-stat latency depend on the share. ADR-131 measured per-stat cost as the cause of slowness on Mac FUSE, and the same shape of risk applies. Needs a measurement before it is trusted.
  2. Tree on the VM disk, CAS in the VM (what the card's option (a) says). This gets the fast in-VM numbers (0.11 s) and real inotify, but the tree is then not the Mac's materialised tree: the Mac needs a second copy or a share back, and ADR-131 capture (FSEvents) would have to run inside the VM as inotify instead. This is a different drive topology from ADR-131's "materialise plus watch" on the Mac.

## 4. Risks

Seatbelt:
- Deprecated and private-ish: removal or behaviour change in a future macOS is possible, and SBPL is not documented by Apple. The fork copies the Codex base profile, so it inherits Codex's fixes.
- The profile must allow enough for dyld and the host toolchain (one broad read allowance in the fork), so read isolation is weaker than a mount namespace: read-allow lists leak anything listed.
- Nested sandboxing fails under a deny-default profile (measured), which limits tools that sandbox their own children (browsers, some build tools).
- Mac-only toolchain: a Mac computer cannot share the Linux root image, so Mac and Linux computers differ in builds and paths.
- No cgroup-like resource limits (CPU, memory) in Seatbelt.

VM:
- Weak default isolation unless the VM is configured to mount only the tree (OrbStack shares the Mac home by default; it must be turned off or a different VM used).
- File-sharing semantics for a tree on the Mac are unmeasured and ADR-131 already rejected a VM-share route for the Mac tree.
- Extra moving parts: VM lifecycle, a third-party vendor dependency, memory held by the VM.
- 3x the per-command latency of Seatbelt (26 vs 11 ms), which matters for chatty tool calls.
- Does not satisfy the "macOS-native computers" case (apps, Xcode, Apple FM are out of reach inside Linux).

## 5. Recommendation (not a decision)

Recommendation: Seatbelt-native as the default macOS route, with the Linux VM kept as the route for computers that need the Linux root image. Reasons: Q6 in decisions-2026-11-02.md already names Seatbelt on macOS as the target; the isolation checks passed (write, read allow-list, network, exec allow-list); overhead is about 8 ms per command; the tree needs no second copy and fits ADR-131 unchanged; the fork already carries a tested Seatbelt backend. The VM stays for Linux-only workloads, with its own tree on the VM disk (shape 2), not for the Mac's own tree.

What would change this: Apple removing `sandbox-exec`, a requirement that Mac computers run the Linux root image, or a need for cgroup-style resource limits.

Follow-up if the owner agrees (not done in this spike): measure `git status` and `cargo check` under a Seatbelt profile against a plain checkout once the ADR-131 D1 tree lands, and measure VM cold boot and the OrbStack share semantics.

## 6. Owner question

Which macOS route should Tapestry computers use: Seatbelt-native for all macOS computers (recommended), the Linux VM for all, or Seatbelt by default with the VM only for computers that need the Linux root image?

## 7. Appendix: Linux VM route measurements (card 0036b581, 2026-11-15)

Host: this Mac, OrbStack 2.2.5, existing machine `weftos-arm64` (Debian trixie, arm64, 17 CPUs). No new VM, no installs, no spend. Before the stop/start runs the machine was idle: only systemd, orbstack-agent and an idle redis-server, no cargo or test jobs, no established TCP connections, load average 0.5 (1 min). Scratch clones were deleted afterwards and the machine was left running.

### 7.1 Cold boot (5 runs of `orb stop` then `orb start` until `orb run -m weftos-arm64 true` succeeds)

Ready times: 1056, 435, 420, 452, 400 ms. **Median 435 ms.** The `orb start` command itself returns in about 110 to 130 ms.

Caveat: this is an OrbStack machine restart, not a hypervisor boot. `uptime` kept counting across the runs (9:32 before, 9:35 after), so the Linux kernel stays up for the whole OrbStack VM; only the machine's init (PID 1, systemd) and its services restart (PID 1 age was 3 s after the last run). A true VM cold boot (kernel included) was not measured and would be slower. A dedicated per-computer VM would not share that kernel warm start.

### 7.2 `git status` median of 10

Tree: `git clone --depth 1` of the local tapestry fork, 4493 tracked files, 108 MB (about 4.5k files, the same count on all three sides). One warm-up run, then 10 timed `git status --porcelain` runs, median of the two middle values.

| Where git runs, where the tree lives | median | range |
| --- | --- | --- |
| In the VM, tree on the VM disk (btrfs, `/var/tmp`) | **4 ms** | 4 to 5 ms |
| In the VM, tree on the Mac, via OrbStack's share (virtiofs at `/private`, `/mnt/mac`, `/Users`) | **36 ms** | 35 to 39 ms |
| On the Mac, native APFS, same tree (reference) | **40 ms** | 35 to 48 ms |

Reading: for a tree of this size the shared mount is not a slowdown by itself (virtiofs stat cost is about the same as native macOS here), and the VM disk is roughly 9x faster. This is not the ADR-131 NFS failure mode (26.5 s for a Linux-tree status): virtiofs is not NFS. It is a 4.5k-file tree, though; the ADR-131 trees are larger, and the per-stat cost (about 8 us per file on the share) would scale linearly, so a 100k-file tree would be on the order of 0.8 s. Not measured at that size. The `/tmp` in this VM is a tmpfs, so `/var/tmp` was used for the VM-disk copy.

### 7.3 Change events on the shared mount

`inotifywait` is not installed in the VM (not installed by us). A small Python watcher ran in the VM instead: raw inotify through ctypes on the directory (modify, attrib, create, delete, move) together with a 2 ms `stat` poll of the file's mtime. The Mac side appended to the file once a second, 20 times, and recorded its own timestamp (same host clock). Pairing was by mtime value.

- **inotify on the shared mount: not delivered.** 1 event total across 20 Mac-side writes (and 0 across 5 in an earlier run). Treat inotify for host-side writes as unavailable.
- **Polling `stat`:** all 20 writes were seen as an mtime change, none lost. Latency from the Mac write to the VM seeing the new mtime: median **78 ms**, 90th percentile about 500 ms, max 510 ms, min 16 ms. The three slowest sat at about 500 ms, which looks like the share's attribute-cache window. So a watcher inside the VM must poll or rescan, and should expect up to about half a second of lag.
- The other direction (VM writes seen by Mac FSEvents) was not tested.

### 7.4 mtime fidelity

- Nanosecond mtime set on the Mac (`1700000000123456789`) reads back identically in the VM; set in the VM, it reads back identically on the Mac.
- The mtimes observed in the VM for the 20 Mac writes equal the Mac's own `st_mtime_ns` exactly.
- Whole-tree check: a hash of every file's relative path and `st_mtime_ns` (4493 files, `.git` excluded) was identical for the Mac tree, the VM's view of the share, and a `cp -a` copy on the VM disk (`30d2abdb9f6759a0`). So `(size, mtime)` index entries from ADR-131 survive both the share and a plain `cp -a` onto the VM disk.

### 7.5 What this changes in sections 3 and 4

- The "VM share semantics unmeasured" risk is now measured: stat speed is fine at this size, mtimes are exact, but there is no inotify for host writes, so the ADR-131 capture path inside the VM would be scan plus `(size, mtime, hash)` index (which ADR-131 already requires as a backstop), with FSEvents on the Mac side as the fast path.
- Shape 2 (tree on the VM disk) is 9x faster for `git status` but needs a second copy or a share back; shape 1 (tree on the Mac, shared) costs about Mac-native speed at 4.5k files. Neither measurement changes the section 5 recommendation (Seatbelt by default).
- Not measured: trees above about 5k files, `cargo` build I/O on the share, VM-to-Mac write events, a true VM kernel cold boot.
