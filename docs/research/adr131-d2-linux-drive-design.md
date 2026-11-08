# ADR-131 D2: Linux drive on the CI host and the Mac-to-CI round trip (design notes)

Date: 2026-11-08. Status: design plus a no-GCP spike (`tools/seed-drive-d1/src/overlay.rs`). Source: ADR-131 §1, §2 (Linux row), §3, gate D2; plan step S7. Number labels: **ADR** = measured and recorded in ADR-130/131; **spike** = measured today on the ARM VM `weftos-arm64` (kernel 7.2.12-orbstack, not the CI host); **unmeasured** = no figure exists.

## 1. How the Linux drive materialises

1. **Base.** Place the head's files from the CAS into a base directory by `FICLONE` when the file system supports it (xfs, btrfs, ext4 is not enough). Whether the CI host's distro `weftos-ci` (WSL ext4 vhd) has reflink is **unmeasured**; assume not, and use route 2.
2. **Overlay route (default for D2).** The base is a read-only materialised directory (hard links or copies from the CAS; no bytes cross the network twice). Each working branch is an **unprivileged overlayfs**: `unshare -Urm`, `mount -t overlay -o userxattr,metacopy=off,lowerdir=<base>,upperdir=<branch>/upper,workdir=<branch>/work`. This is the mesh mock's route (`client.rs::job`). Spike: on `weftos-arm64` this mounts without root; `redirect_dir=on` is **refused** unprivileged (mount error), so a directory rename in the merged view fails with EXDEV and tools fall back to copy plus delete. The redirect code path therefore only matters for root/`trusted.` mounts (kept, tested with a fake).
3. **Cold data** (D6, fanotify pre-content) is out of scope for D2.

## 2. Capture on overlay

The upper directory **is** the change set. `UpperScan::scan(&dyn UpperFs, lower_paths, ignore)` returns sorted `Put`/`Rm` ops, one per path:

| Upper artefact | Meaning | Op |
|---|---|---|
| char device 0/0 (`FileTypeExt::is_char_device` and `rdev == 0`) | delete of a lower file or whole directory | `Rm` for the file, or for every lower file below it (needs the lower path set, the index) |
| dir with xattr `user.overlay.opaque=y` (`trusted.` on root mounts) | replaces the lower directory | `Rm` every lower file below it, then the upper's own entries as `Put` |
| dir with `overlay.redirect` | renamed lower directory (root mounts only) | `Put{Content::Lower(old)}` for each lower file below the origin, upper entries override, the whiteout at the old name supplies the `Rm`s |
| file or symlink | new or changed | `Put`; a file over a lower dir also `Rm`s the dir's files; a dir over a lower file `Rm`s the file |
| ignored path (drive `ignored`) | skipped, whole subtree | none |

Real-overlay check (spike, ARM VM): after `rm src/a`, `echo > src/new`, `rm -r keep; mkdir keep`, `chmod +x`, `mv src lib` the scan returned the expected `Rm src/a`, `Rm src/b`, `Rm keep/k`, `Put keep/n`, `Put lib/b` (mode 0755), `Put lib/new` (whiteouts 1, opaque dirs 1). Content is **not hashed** in the scan. A copy-up with no content change (chmod, touch) appears as a `Put`; the Drive drops it when its `Ent` equals the index entry, as `capture` already does.

**inotify is for timing only.** Watch the `upper/` root recursively (the `notify` crate on Linux) to start the quiet timer; never to decide *what* changed. An inotify overflow or a lost watch means "scan now", which is always safe and cheap because the scan is O(upper), not O(tree). `XATTR_PROBES` is true only in a Linux build with the `devtools` feature (libc `lgetxattr`, the one `unsafe`, cfg-gated); without it opaque dirs and redirects are invisible and the caller must not trust the scan (fall back to a full tree scan). Open: replace with the `xattr` crate (the mock already uses it; needs diff-gate approval) or a dedicated feature.

## 3. Seal and refresh: what differs from the Mac daemon

Reused unchanged: `Wal` (ring, group commit), layer signing (`sign_layer`), `Index`, snapshot-then-hash, CAS, `adopt`, `recover`, upload, `cold_join`. Abstraction needed in `drive.rs` (one trait, two impls; this is the only change to D1 code and is **not made in the worktree**, where another agent is editing it):

- `ChangeSource::candidates(dirty, full) -> Vec<Cand>`: `TreeSource` = today's `walk_dir` plus stat compare; `UpperSource` = `UpperScan` (`Put` carries the upper path to snapshot; `Content::Lower(old)` reuses the index entry, no read). `Rm` ops come straight from the scan, not from "known but missing".
- `ChangeSource::after_seal()`: Mac no-op; Linux keeps the upper until the head carries our layer, then rebases (below).
- **Refresh.** The Mac replaces files in place (clone to temp, `rename`). A mounted overlay's lower must not change underneath it. Linux refresh builds a **new base generation** (clone/link the previous base, apply the delta), then remounts the overlay with the new lower. Upper entries whose content equals the new head are dropped (merged), the rest stay (pending or diverged, ADR §3.5). For the D2 gate only the base generation matters: "placed" = the new content visible in the base on the CI host.
- Locking and crash order are the same: scan, ring commit, layer file, index save, ring reset (§3.8); `recover` rescans the upper instead of the tree.

## 4. The five hop timestamps (D2 gate: Mac edit placed on the CI host, 5 s awake / 90 s asleep)

Use server timestamps wherever a server exists; record each host's offset to the GCS `Date` header once per run, so no hop depends on the Mac and CI clocks agreeing.

| # | Hop | Where it is read |
|---|---|---|
| T0 | Mac seal (layer signed) | D1 log line `sealed` (Mac clock) and the layer's `meta.time` |
| T1 | upload done | GCS `timeCreated` of `incoming/<device>/<layer>/layer.json` (server) |
| T2 | SC head | generation time of `head/<chain>` and the head's own time (server). ADR: last upload to new head **1.1 to 1.4 s** awake; `/wake` to head **72.2 s** asleep |
| T3 | relay or poll notice | relay publish log on PG, or the CI host's poll GET time with `Date` header. Poll fallback is **30 to 60 s** by design (ADR §3.4), relay hop **unmeasured** (S8 not built) |
| T4 | placed on the CI host | daemon log after the base-generation rename completes, plus the file's mtime and content hash checked by a probe |

The asleep case is wake-bound (72.2 s ADR) plus T3 plus T4, so 90 s leaves about 18 s for notice and placement; a 30 to 60 s poll alone would break it, which is why the relay (or a 1 s poll as D1 uses) is part of the gate. Under **A+** T1 must not wait for the SC: the waker mints the create-only URL, so measure T0 to T1 asleep separately (**unmeasured**; today it waits about 72 s, ADR).

## 5. Blocked steps, and the command when unblocked

| Needs | What is missing |
|---|---|
| GCP | A test chain `drive-test` in `weavelogic-weftos-seed` (or a throwaway bucket pair); a bucket credential for both hosts (URL file or token; not in this session) |
| The SC | Running (Spot start) for the awake case; asleep case needs the idle-stop to have fired, then `/wake`. Per-chain SC (S6) for `drive-test/` prefixes; **A+ waker change (S6, owner decision + Terraform apply)** for the "upload never waits" clause |
| The CI host (`aepod-xpc`, Windows+WSL, distro `weftos-ci`, `aepod@` sudo) | A Linux build of this crate (`notify` inotify path never built; mock path dep); `unshare -Urm` and overlay with `userxattr` confirmed on that kernel (only the ARM VM was checked); reflink check on the distro's file system; a node identity registered in the device registry; the relay subscriber (S8) or the poll fallback |
| The Mac | A D1 run that has passed (the kill criterion); a Mac device key in the registry |

One command when unblocked (CI host side, after the Mac side runs `seeddrive up --store-prefix drive-test/ ...` and a probe edit):
`seeddrive up --root ~/drive/weftos --state ~/.seeddrive --bucket weavelogic-weftos-seed --auth urls:<file> --store-prefix drive-test/ --machine ci-d2 --poll-s 1` plus an `--overlay <upper>` mode, which does not exist yet (the `ChangeSource` trait above is its prerequisite).

## 6. Open questions

1. Is `xattr` (crate) allowed instead of libc under `devtools`? 2. Does the CI host kernel allow unprivileged overlay (`userxattr`)? 3. Base-generation cost on the WSL vhd (hard links vs copy), **unmeasured**. 4. Relay (S8) or 1 s poll for the gate? 5. Should a rebased upper keep diverged files in place or move them to `.weft/conflicts` (D3)? 6. `metacopy=off` and `redirect_dir=off` are assumptions of the capture; enforce at mount, and assert at scan time.
