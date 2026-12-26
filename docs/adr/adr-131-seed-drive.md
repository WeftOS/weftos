# ADR-131: The seed drive: a project mounted as a materialised native tree over the seed store, with the seed cone as the primary file holder and PG as standby and backup

- **Status**: Accepted (2026-11-10, owner). Was Proposed (2026-11-01). The design is accepted; the seed-drive tool (D1, `tools/seed-drive-d1` with `tools/weftos-seed-store`) is merged into the release candidate through `integration/post-085` plus the Windows line from `w2/adr131-local-pin` (owner decision 2026-12-14, branch `lane/post085-land`, local); its diff-gate rows are drafted for the owner and not yet appended.
- **Date**: 2026-11-01
- **Updated**: 2026-11-10: accepted by the owner ("that adr needs to be accepted and then all that stuff merged into release and marked as such"). Landed on target-0.8.5 under it (pushed to `origin/target-0.8.5` in c00fe351b, 2026-11-10 ~22:40 ET): Tapestry R8 user-daemon journal access (`fix/r8-user-daemon-journal` 06bf25a85, 487a3d638: Admin-only `chain.append`, `chain.checkpoint`, `chain.get`, `chain.get_range` at user level), the store's per-object executable attribute (`feat/store-file-mode` 367bed4e7, merge 72a98d05c: scoped views keep the execute bit; unblocks Tapestry E3), and the ADR-126 and combined-readiness docs record (`docs/adr126-catchup-20261109` 4da5f3135).
- **Updated**: 2026-12-24 (wiring): the sparse calls and the pool now have daemon and CLI verbs (`store.drive.sparse|hydrate|evict|pool-gc`). This replaces the last three sentences of the note above: the pool is collected on request (`pool-gc`), RustFS drives skip the second GET through a per-key ETag map in the pool, and `shared_cas` over RPC is a flag on the drive verbs for a directory the daemon names (a view spec still cannot set it).
- **Updated**: 2026-12-25 (no limits, owner: "millions of files should be fine, and unlimited sizes are fine given the drive space"): the drive library sets no file-size, file-count or total-size limit by default. Transfers are streamed (ranged GETs down, multipart up) and run 8 at a time, progress is saved during a large run, and a file that should have synced and did not makes the verb report `unsynced` and the CLI exit non-zero. `Limits` stays for a caller that wants ceilings. Worktree publish and scoped views are unchanged. Open: the directory store (`FsBackend`) scans a directory per get and put and re-hashes on list, so it does not scale to millions of files the way RustFS does.
- **Updated**: 2026-12-25 (explicit exclusions only, owner: "We do not need to exclude files automatically, we can have an ignore file to track this, with globs etc, but it must be explicit, not just infered"): the drive carries every file, including the names and contents it used to hold back (secrets, `.git`, editor and agent folders, OS metadata). Only `.weftignore` at the root of the tree leaves something out, plus the drive's own state. The risk is accepted and documented: without rules, secrets reach the store and a pull can write hooks that run code. Scoped views keep their fixed rules (`Filter::Guarded`). Symlinks (same day): the drive on macOS and Linux carries a link as an object holding the target, marked `x-amz-meta-weft-link`; targets are stored as written and never followed. The drive sync does not apply §4's rule that refuses absolute or outward links for client projects (under explicit-exclusions-only it places them as written); whether it should is open. A link that replaced a synced folder is held back and reported, so nothing is deleted through it. Open: scoped views and Windows do not make links.
- **Updated**: 2026-12-25 (mount points): **Mount points are held.** A folder below the drive root on another device than the root is not walked, and no push, pull, hydrate, evict or resolve sends, deletes, places or moves anything under it; its index entries stay as they are and runs report it (`mount_point`) unless `.weftignore` names it. A path found held stays held for the rest of the run, and every write, rename and removal looks again immediately before it, so a mount that appears mid-run is noticed. The index remembers it: a remembered folder stays held until every file synced under it is there as the index has it. One that was removed is let go (which deletes what was synced under it) only by a push that walks the whole tree and finds no mount point that may be the same one under a new name, that is, one the index did not remember or has nothing synced under; a pull, a push of named paths, evict and hydrate keep it held. Files edited under the folder since their last sync keep it held too: the way out is to move the folder out of the drive, push, move it back and push, which deletes and re-uploads them. A mount that was both first synced and removed before any run remembered it cannot be told from deleted files, and nor can a parent renamed into an ignored folder, which is not walked. Unix only; bind mounts from the same file system and single mounted files are not noticed.
- **Updated**: 2026-12-26 (delete safety): four cases where the drive could delete or overwrite a file the user still had are closed. A delete is written to `.drive/delete.intent.jsonl` before the store is asked for it; one asked for and not recorded is never repeated, its index entry is dropped instead, so it is undone if the store had not made it. A pull writes down what it is about to remove. A file is looked at again immediately before it is replaced or removed. Which two names are one file is asked of the disk (device and inode), so a change of case or Unicode form is not taken for a delete. Open: a write landing between the last look and the call, or through a file already held open, can still be lost.
- **Deciders**: owner
- **Prior decisions**: the decision store, consulted on 2026-11-01, holds nothing on a client-facing mount; ADR-126, ADR-128 and ADR-130 are the records on this topic.
- **Research**: `docs/research/seed-drive-design-2026-11-01.md` (evidence, platform documentation, code citations, verified versus inferred).
- **Builds on**:
  - ADR-130: the GCS seed store, the seed cone (SC), signed heads, the lease, the waker, create-only upload URLs;
  - ADR-128: RVF layered trees, copy-on-write branches, the flat `(depth, name)` merge, the ring write-behind; this ADR answers its gate G2 (the mount route) for client nodes;
  - ADR-126: the mesh object store (RustFS), kept as the optional L1 tier;
  - ADR-129: `weftos-pq-sign`, the Ed25519 + ML-DSA-65 dual signature;
  - ADR-057: per-path read access; ADR-103: the per-user daemon and machine mesh service; ADR-114: `weftos://` names.
- **Changes**: ADR-128 G2 is answered for client nodes (a materialised tree, not FUSE). ADR-130 §9 (client data) is made concrete. The layer entry format gains attributes (mtime, directories, chunk lists). ADR-128 and ADR-130 carry Updated notes pointing here.

## Context

The owner, 2026-11-01: "we need to understand how to build the drive, so we can make SC the primary file holder." Earlier direction (2026-10-29): "a copy from remote to local should never need to happen"; git can live elsewhere; RVF carries metadata; "weftos can wrap both".

What the measurements already say:

| Fact | Source |
|---|---|
| Native macFUSE makes stat-heavy work slow: warm `git status` on WeftOS 2.1 to 2.5 s against 0.09 to 0.22 s on local disk; Linux kernel tree 31 to 34 s against 0.31 s. The cost is the macFUSE round trip per `lstat`, not metadata latency (0.16 ms) | JuiceFS spike, T1 "Mac native (macFUSE)" |
| The same FUSE mount inside a Linux VM is fine: warm `git status` 0.11 s (WeftOS) | JuiceFS spike |
| APFS clones of a content-addressed cache give a working tree with no bytes moved: the Mac adopted its checkout in 12 s and fetched 18 KB | Mesh mock, scenario 5 |
| An unprivileged user-namespace overlayfs over per-layer directories works on a host with no reflinks and no root | Mesh mock, "What differed" |
| A warm join of a new head is 0.45 to 0.54 s and three to five GETs; a cold base join is 14.0 s on the Mac, 3.8 s on the CI host | ADR-130 gates 3 and 5, dual signing |
| Last client upload to new head visible: 1.1 to 1.4 s with the SC awake; 72 s when it has to be woken | ADR-130 gate 5, production build |
| Layers carry no mtime, so a restored `target/` rebuilds | Mesh mock, open findings |
| Conflicts must be records, never silent drops | ADR-128 §7, mesh mock finding 8, ADR-130 gate 5 |

So the drive cannot put a FUSE round trip under every `stat` on the Mac, and the store already gives a cheap way to build a real local tree.

## Decision

### 1. The drive is a materialised native tree, kept in step with the seed store by a drive daemon

**The seed drive** is a directory at a fixed path per project (for example `~/weft/<project>` on a laptop, the project's existing path on a server). Every file in it is a **real file on the local file system**, so `stat`, `open`, `read`, `mmap`, `fsync` and `rename` are native. A per-user drive daemon (part of the WeftOS daemon, ADR-103) does four things around it:

1. **Materialise.** Files are placed from a local content-addressed cache (CAS) by copy-on-write clone (`clonefile` on APFS, `FICLONE` on XFS or btrfs), so placing a file moves no bytes. A blob enters the CAS once, is hash-checked once, and is kept for good (content-addressed objects never change).
2. **Capture.** A file-system watcher (FSEvents, inotify or fanotify, ReadDirectoryChangesW) marks changed paths; a scan against a `(size, mtime, hash)` index confirms them; changed contents are snapshotted and appended to the ring (ADR-128).
3. **Seal and send.** At a checkpoint (quiescence, an explicit `weft drive seal`, or a timer) the daemon seals a signed layer and uploads it to the inbox (§3.3).
4. **Refresh.** On a new signed head it applies the delta to the paths the user has not changed locally, and turns overlaps into visible conflicts (§3.5, §3.6).

FUSE is not on the hot path on any client. It stays available on Linux for server-side views (§2).

### 2. Per platform

| Platform | Primary | Cold data | Not chosen, and why |
|---|---|---|---|
| **macOS** (this Mac: macOS 27.0.1, APFS, macFUSE 5.4.0 kext loaded) | **Materialise plus watch.** APFS `clonefile` from a CAS on the same volume; FSEvents plus the index scan; git's built-in fsmonitor on the tree | **Sparse by path** in v1: dependency trees and large data are not placed until asked for (`weft drive fetch <path>`, or a rule file), and are listed in `.weft/sparse`. A File Provider replicated extension (dataless files that materialise on open) is the later route for cold data | **macFUSE:** T1 measured 10 to 25 times local for warm `git status`, and a kext needs reduced security on Apple Silicon. **FSKit** (macOS 15.4+, and macFUSE 5's `-obackend=fskit`): no readdirplus (one getattr per entry), no extended attributes, no byte-range locks, no per-file fsync callback, a reported 2 to 4 times the CPU of the kext, and a data-corruption mitigation as recently as the macFUSE 5.5.0 pre-release. Both stay on watch for a read-only "browse any head" view |
| **Linux** (the CI host, PG, the SC, the ARM VM) | **Materialise plus watch** for a working tree: reflink where the file system has it, otherwise a materialised read-only base plus an **unprivileged overlayfs** upper per branch (the mock's route). On overlay, the upper directory *is* the change set, so capture is a scan of the upper, with inotify for timing | **fanotify pre-content events** (`FAN_PRE_ACCESS`, Linux 6.14+, needs `CAP_SYS_ADMIN`) fill placeholder files on first read where the daemon has that capability (PG, the SC). Sparse by path elsewhere | **FUSE3** is allowed as a secondary route for read-mostly server views (many branches on one host): in-VM T1 was 0.11 s warm. Long attribute and entry caches, and FUSE passthrough (`FOPEN_PASSTHROUGH`, needs `CAP_SYS_ADMIN`) for data. Not used for agent working trees |
| **Windows** (lowest priority; not prototyped) | **Projected File System (ProjFS)**: NTFS placeholders hydrated on first read, the VFS for Git pattern, so `stat` is native NTFS | ProjFS placeholders are the cold path by construction | **WinFsp** is a FUSE-style user-mode file system and carries the same per-call cost question as macFUSE; fallback only. The Cloud Files API is the alternative if hydration progress and offline state are needed |

**Why materialise rather than mount.** The tools that matter (git, cargo, rust-analyzer, IDE indexers, node) are stat-heavy; a native tree gives them native speed, native write semantics and full offline use. What the drive gives up is instant presence of every byte of a huge tree: cold paths are sparse or placeholders. That matches the measurement that the store wins on adoption and warm joins, not on cold full-tree joins (mesh mock scenario 5; ADR-130 gate 9 cost control 4).

**On "no copy from remote to local".** The drive keeps the owner's rule where it matters: nothing is cloned or re-downloaded as a whole. A blob crosses the network once per device, only when a path that needs it is placed, and it is never copied again locally (clones, overlay lowers, placeholders). Adopting an existing checkout moves almost nothing (12 s, 18 KB in the mock).

### 3. The data path, end to end

```
 device                                   GCP                                    other devices
 ------                                   ---                                    -------------
 app writes file (native fsync)
 watcher -> index scan -> snapshot (clone)
 ring append (group commit)  -> local
 checkpoint: seal layer, device-signed
 PUT create-only  ------------------->  inbox bucket  --notify-->  SC (woken by waker if stopped)
   (URL from SC, or waker under A+)                                verify device registry
                                                                    flat (depth,name) merge
                                                                    conflicts/ records
                                                                    seal, repack, dual-sign
                                        seed bucket  <-- create-only objects, head CAS
                                        head finalize --Pub/Sub--> site relay (PG daemon) --mesh--> drive daemon
                                                                                                  verify head (pins, seq, chain)
                                                                                                  warm join (delta manifest)
                                                                                                  prefetch, clone into place
```

#### 3.1 Open and read

- A placed path is a native file. A sparse path is fetched on request; a placeholder (Linux fanotify, Windows ProjFS, later macOS File Provider) is filled on first access.
- **Fetch:** range-read the blob from its pack through a signed GET URL (kept alive, one round trip plus about 25 ms of service time: 58 ms from the CI host, 102 ms from the Mac, ADR-130 gate 3), check its SHAKE-256 against the manifest, write it to the CAS, clone it into place. Verified once, cached forever. Whole packs are fetched when two or more wanted blobs share one.
- **Prefetch on refresh:** the daemon fetches every blob a new head changes under the placed paths before applying it, so switching to a new head is a local operation.

#### 3.2 Write and capture

- Applications write the native file. Their `fsync` is the local file system's. Nothing on the write path waits on the network.
- The watcher marks paths. FSEvents coalesces and can drop events (`MustScanSubDirs`), so a dropped or overflowed event becomes a subtree rescan against the index, as git's fsmonitor does.
- **Snapshot before hash.** A changed file is first cloned to a private snapshot (APFS clone or reflink: atomic, no bytes moved), then hashed and appended from the snapshot, so a file being written while it is captured is never hashed half-written. Without reflinks the daemon copies, then re-checks `(size, mtime)` and retries if the file moved.
- Blobs under 256 KiB go to the ring (`RING_SMALL_MAX`); larger ones go into the CAS and upload loose; files over 64 MiB are split by content-defined chunking so an edit re-sends only changed chunks (the integrator's entry type already has a chunk list, `Attrs.chunks`).
- **Two durability levels, shown in `weft drive status`:** *local* (the file system has it, and the ring after its group commit) and *published* (in a signed head). A layer is never signed into a head before its objects are in GCS (ADR-130 §10).

#### 3.3 Seal and upload

- Checkpoints, not saves: by default a layer is sealed after 2 s of quiet on the tree, on `weft drive seal`, before a refresh that touches changed paths, and on shutdown. One layer per checkpoint; its parent is the head the tree is based on.
- The layer is signed with the **device key** (§5.1): Ed25519 + ML-DSA-65 from the start, so clients need no later cut-over.
- **Upload** goes to `incoming/<device>/<layer>/{pack,layer.json}` through create-only URLs (`x-goog-if-generation-match: 0`), size-bound with `x-goog-content-length-range` (the gate 5 hardening item).
- **Who mints the URLs (the A+ question).** Today only the SC mints them, so a device facing a stopped SC waits about 72 s. **Recommendation: A+ with a separate inbox bucket.** Each tenant gets an inbox bucket next to its seed bucket. The waker, after verifying a signed wake request from an enrolled device, mints create-only, size-bound, 15-minute PUT URLs under that device's own prefix in the **inbox bucket only**. Its service account holds `storage.objects.create` on the inbox bucket and nothing on the seed bucket: a compromised waker can add junk to an inbox (costing money, refused by the SC) but cannot read, overwrite or publish anything. The inbox notification wakes the SC as `incoming/` does today. If the owner declines A+, the drive still works: sealed layers wait in the local ring and upload when the SC is up (offline is a normal state, §3.7).

#### 3.4 Integrate, sign, notify

Unchanged from ADR-130: the SC verifies each layer against the device registry, merges in flat `(depth, name)` order with `git merge-tree`, records conflicts, seals the master layer, repacks, publishes create-only, and moves the project's head by generation compare-and-swap with a dual-signed head (chain = the project id). Measured: last upload to new head 1.1 to 1.4 s with the SC awake.

**Notification to devices.** Devices have no GCP identity, so they cannot hold a Pub/Sub subscription. Recommendation: **one subscriber per site**, the WeftOS daemon on PG (or the SC itself), rebroadcasts "head of project P moved to seq N" over the mesh (ADR-103). The relay is untrusted: a device verifies the head's dual signature, seq and chain as any reader does (ADR-130), so a lying relay can only delay. As a fallback each device polls the head through a read URL every 30 to 60 s (one GET, about 50 to 80 ms kept alive). Workload Identity Federation for heavy readers stays the ADR-130 target. The freeze gap ADR-130 left open (a replaying bucket hides new heads) is closed for drives by a staleness bound: a drive warns when its accepted head is older than the relay's last announced seq, or older than a bound when the SC is known to be up.

#### 3.5 Refresh

On a new head the daemon fetches the delta manifest (a warm join: 0.45 to 0.54 s, three to five GETs), prefetches blobs for placed paths, then for each changed path:

- **not changed locally:** replace it atomically (clone to a temporary name in the same directory, set mode and mtime, `rename`), so open editors see a normal external change;
- **changed locally, and the head carries this device's own merged layer for it:** clear it from the pending set;
- **changed locally and also in the head by someone else:** leave the local file alone and mark the path *diverged*; the next sealed layer carries it and the SC merges or records a conflict. A device never merges file contents itself (mock finding 5: a client rebase moves disjoint paths only).

#### 3.6 Conflicts: records, never silent drops

- The SC writes `conflicts/<layer>/record.json` (kind, device, both sides' hunks with markers, git's messages, the merged layers that touched the file) plus the refused layer and its pack, as in gate 5, and names the conflict in the next head's manifest under the author device.
- **What the user sees:** `weft drive status` lists it; the drive writes `.weft/conflicts/<id>/` with `ours`, `theirs`, `base` and `merged` (with markers) for each file; a desktop notification; and a board card or fix-up task for agent lanes (mock finding 8).
- **Partial layers.** The refused layer's clean paths are re-sealed by the daemon as a new layer, so one conflicting file does not hold back the rest (the mock lost clean edits to whole-layer exclusion).
- **Resolution** is an ordinary edit of the conflicted file plus `weft drive resolve <id>`, which seals a layer whose parent is the head that recorded the conflict.

#### 3.7 Offline

Placed paths read and write normally offline. Sealed layers queue in the ring and on disk; on reconnect they upload in order, and any that conflict are recorded as above. Sparse or placeholder paths that were never fetched fail with a clear error (`EIO` and a `.weft/offline` notice), never a hang.

#### 3.8 Crash safety

The working tree is the user's data on the local file system; the ring is a write-behind of sealed snapshots, with replay as measured (mesh mock crash tests: four kill points, every blob read back, no double index entries). After a daemon crash: replay the ring, then rescan the tree against the persisted index, so an edit made while the daemon was down is captured by the next scan. On the Mac, plain `fsync` does not flush the drive cache; the ring's group commit uses `F_FULLFSYNC` (`MESH_RING_FULLFSYNC` in the mock, not yet measured; D1 measures it).

### 4. Entry attributes (an ADR-128 format change)

| Attribute | Rule |
|---|---|
| **mtime** | Carried in nanoseconds in the manifest's attribute table, which is signed with the manifest but **kept out of the canonical bytes that name a layer**, so identical edits still produce identical layer names. On materialise the file gets the recorded mtime. Paths with none get a deterministic mtime from the layer's logical time, so outputs are newer than their inputs. Closes the mock's `target/` rebuild finding |
| **Mode** | Tracked files follow git: executable or not (`norm_mode`). Exact permission bits are carried for untracked and dependency layers. Owner and group are never carried; the local user owns every file |
| **Directories** | Explicit entries, so empty directories survive (git has none; a drive needs them) |
| **Symlinks** | Carried as the link text. On materialise, an absolute link or one that resolves outside the project root is refused for client projects and placed as a stub with a warning |
| **Hard links** | Not preserved: placed as separate files |
| **Extended attributes** | Not carried. `com.apple.quarantine` and similar are stripped on capture |
| **Names** | Stored as NFC. A tree with two paths equal under case folding is refused on a case-insensitive volume with a conflict record, never silently merged |
| **Large files** | Over 64 MiB: content-defined chunks in `Attrs.chunks`, range-fetched lazily |

**Root-image layers** (a Linux rootfs a sandboxed computer boots from) use a separate attribute profile, `drive::image`, and leave the project-tree rules above unchanged. Absolute symlinks are kept and mean "inside the image root"; a relative link that would climb above the root is rewritten to its clamped in-image form, and materialise refuses to write through a symlink parent. Permission bits are kept, setuid and setgid are stripped by default (`SetidRule::Keep` is the explicit opt-in). Hard links are preserved as links. Owner and group are never carried or applied (the sandbox user owns every file; no chown). Device nodes, FIFOs and sockets are skipped, since `bwrap --dev` supplies `/dev`. Not yet done: CAS hashing of image content and a full distribution rootfs round trip.

### 5. Identity, separation and confidentiality

#### 5.1 Devices

- Each device generates its own dual key pair (`weftos-pq-sign`, WPQK v2) on the device; private halves stay in a 0600 file or the platform keychain.
- **Enrolment:** the device prints an enrolment request (public keys, device name, requested projects). The owner approves it with `weft drive enrol` on a trusted machine. Approval adds the device to a **signed device registry** object per tenant (`registry/devices`, dual-signed and sequenced like a head). The registry replaces the SC's `clients.json` allowlist and the waker's `waker_clients` Terraform variable, so enrolment needs no Terraform apply.
- **Revocation** is a new registry version. From then on the SC refuses that device's layers and the waker refuses its wake and URL requests. Layers it already published stay valid history.

#### 5.2 Separation

- **One chain per project.** The head's signed `chain` field (ADR-130) is the project id, so a head of one project can never be accepted as another's.
- **WeftOS-internal and public projects:** the existing seed bucket, a prefix per project (`p/<project-id>/head`, `.../manifest/`, `.../packs/`), one lease for the SC.
- **Client projects: one seed bucket and one inbox bucket per client**, with a prefix per project inside. The bucket is the IAM, encryption-key, deletion and billing boundary, so ending an engagement is one bucket pair. Project ids in object names are opaque, never client or project names.
- Client data on PG keeps the isolation rules: files under `/data1`, services as the client user.

#### 5.3 Confidentiality: encryption before upload

- **Per-project data key (DEK)**, 256-bit. Each blob record, layer document and manifest is sealed with AES-256-GCM-SIV on the device (or the importer) before it leaves. Records inside a pack are sealed one by one, so a range read decrypts on its own.
- **Object names are keyed:** a keyed SHAKE-256 of the plaintext hash under a per-project naming key, so the bucket sees neither plaintext hashes nor equality across projects. Deduplication works within a project only. Convergent encryption across projects is rejected: it lets anyone who can guess a file confirm it is present.
- **Verification is unchanged in kind:** a reader decrypts and checks the plaintext SHAKE-256 against the manifest. Heads stay plaintext and dual-signed but hold only opaque ids, a sequence and hashes. Paths live only inside encrypted manifests (ADR-128 §8).
- **Key custody:** each DEK is wrapped by a per-client key-encryption key in **Cloud KMS** (not enabled in the project yet, ADR-130 §8; enabling it is an owner step). The SC's service account gets `cryptoKeyDecrypter` on that client's key only. Devices receive the DEK at enrolment, wrapped to the device with hybrid X25519 + ML-KEM-768 (post-quantum against harvest-now-decrypt-later), so devices never call KMS. ML-KEM is a new dependency and goes through the diff gate.
- **The SC sees plaintext** while it merges. Its Local SSD is encrypted by Compute Engine and cannot take customer keys, so the SC wipes a client project's workspace on the idle exit, and the SC is a trusted node for each client it integrates. If the owner does not accept that for a client, that client integrates on PG only and never uses GCS (ADR-130 §9's second option).
- Bucket-level CMEK may be added as defence in depth; it does not replace client-side encryption.

### 6. Making the SC the primary file holder

**Target roles.** GCS holds the durable copy of every project. The SC is the only writer. PG becomes the standby writer (ADR-130 gate 7), a full verified replica of every head, the backup outside GCP, and optionally the L1 RustFS for dependency trees on the LAN.

#### 6.1 Import (per project; contents are read only by the importer process)

The importer runs on PG **as the user who owns the project directory** (the client user for `/data1/weavelogic-clients/*`, the `weftos` user for `/data1/weavelogic-internal/*`):

1. **Git projects:** read from the git object store, not the working tree: `git ls-tree -r -z HEAD` plus one `git cat-file --batch` stream, hashed, encrypted (client projects), packed. The seed manifest's git tree hash must equal `HEAD^{tree}`, the check gates 3 and 5 used.
2. **Working-tree extras and non-git directories:** a filesystem walk with an explicit include list (untracked data, models, local config the project needs). A deny list and a secret scan keep `.env` files, keys and credentials out. Dependency and build trees are left out (rebuilt, or on L1). The walk's tree hash, computed on PG, must equal the tree hash a reader computes from the published manifest.
3. **History:** git history is not converted; it stays in git. WeftOS keeps GitHub. A client project's history is uploaded as an encrypted `git bundle` in the client's bucket for the SC's integrator, or stays on PG; the owner chooses per project.
4. The importer uploads its layers through create-only URLs like any device; the SC verifies the tree hash and publishes **seq 1** of the project chain.

#### 6.2 Cutover, per project, never all at once

| Phase | What happens | Exit |
|---|---|---|
| 0. Shadow | Import; PG stays authoritative. A PG drive client re-imports changes from the PG path every few minutes, one way, and compares tree hashes | Two weeks with every comparison equal |
| 1. Freeze and flip | Writes to the PG path stop (a read-only bind mount for that project, applied through Terraform in an owner-approved window); final import; tree hash verified; the SC head becomes the source of truth | Tree hash of the head equals the PG path |
| 2. PG as a client | The PG drive daemon materialises the head **into the same path**, so PG services keep reading the path they read today. A service that writes there is captured like any device and its writes become layers | Services pass their own checks for a week |
| 3. Steady state | PG holds the standby lease role and mirrors every head and every object to its own disk (a verified pull of the bucket: the backup outside GCP) | |

**Existing PG services.** Readers see no path change. Writers move from "writes are the truth" to "writes are published within a checkpoint plus an integrate" (seconds with the SC awake, about 72 s to wake). A service that needs cross-machine read-after-write faster than that is listed in the import plan and stays PG-primary until it is changed.

**Rollback** at any phase: stop the PG drive client, lift the read-only bind, and the PG path is authoritative again. Because PG materialises every head into that path, nothing written through the SC is lost; the path is checked against the last head by tree hash. The GCS chain stays as history.

**Order:** WeftOS itself (public, already in the bucket), then other internal projects, then one client project after the owner decides §5.3 for that client.

## Alternatives considered

| Alternative | Verdict |
|---|---|
| **FUSE everywhere** (macFUSE, FUSE3, WinFsp) with metadata from RVF layers | Rejected for working trees: T1 showed the Mac's per-stat round trip, not metadata latency, is the cost. Kept for Linux server views |
| **FSKit** | Not yet: missing readdirplus, xattrs, locks and an fsync callback; higher CPU; young. Re-evaluate each macOS release |
| **macOS File Provider for the whole tree** | Rejected as the primary: it puts the tree under `~/Library/CloudStorage`, needs a signed app extension, and `fileproviderd` has public reports of stalling on large trees. Kept for cold data later |
| **NFS from a local VM** (the T1 route) | Rejected: warm Linux-tree `git status` 26.5 s over NFS on the Mac |
| **rclone mount** | Rejected for working trees: no locking, last close wins, per-client caches (rclone research). Kept for read-only browsing |
| **JuiceFS** | Rejected: it needs its own metadata engine, whose round trip is what ADR-128 replaced with local published metadata |
| **Encrypt on the writer only** (ADR-130 §9 as written) | Insufficient: devices upload layers straight to GCS, so they must encrypt before upload too |

## Gates for the prototype

Run on the existing SC and bucket, a test chain (`drive-test`) and, for D4, a throwaway test tenant bucket pair. Nothing touches `head/master` or `/data1`.

| # | Gate | Pass when | Measure |
|---|---|---|---|
| **D0** | Entry attributes v2 (§4) in the layer and manifest format | Property tests against a reference model (create, write, rename, chmod, symlink, empty directory, delete) round-trip; a restored `target/` layer gives `cargo check` with **0 units rebuilt** | rebuilt units, format size |
| **D1 (first)** | **Mac drive for WeftOS** from the seed head: materialise by clone, FSEvents capture, seal, ring | Warm `git status` **at most 2× local** (local 0.09 to 0.22 s; macFUSE was 2.1 to 2.5 s); cold base materialise at most 15 s (gate 3: 14.0 s); refresh to a new head at most 1 s; edit to sealed layer at most 3 s after quiet; `kill -9` of the daemon at four points loses no edit (the rescan finds it); `F_FULLFSYNC` ring ack measured | `git status`, `cargo check`, rust-analyzer index time on the drive against a plain checkout |
| D2 | Linux drive on the CI host (overlayfs) and the round trip | An edit on the Mac is placed on the CI host within **5 s** with the SC awake and **90 s** with it asleep; under A+ the device's upload never waits for the SC | each hop from server timestamps |
| D3 | Conflicts | Same line edited on two devices: one merges, the other gets a record in `.weft/conflicts` within one head cycle; its clean paths are re-sealed and merge; `weft drive resolve` publishes | time to surface; lost edits (must be 0) |
| D4 | Tenant separation and encryption | Test tenant: objects reveal no plaintext hash or path; a device without the DEK cannot read; a revoked device's layer is refused by the SC and its wake by the waker; the gate 8 tamper suite passes on the encrypted chain | encryption overhead on seal and join |
| D5 | Migration drill | Import of a copy of an internal project (git import plus walk) into the test chain: tree hash equal; a PG drive client materialises it into a scratch path; a rollback drill restores the scratch path by tree hash | import time, bytes, objects |
| D6 | Lazy cold data on Linux | fanotify pre-content fills placeholders on PG or the SC (kernel 6.14+ checked first) with `git status` unaffected | first-read latency |

**Kill criteria.** D1 failing on `git status` (over 2× local) or on any lost edit is a design failure. D4 leaking a path or a plaintext hash is a design failure.

**Cost.** The prototype runs on the Spot SC at $0.167 an hour: about 20 SC hours is about $3.40. A test tenant bucket pair, a KMS key ($0.06 per key version a month) and its operations, and Pub/Sub stay under $1. Egress stays in the free tier (base joins are about 107 MB). **About $5 in all.** Production adds, per client, two buckets (cents at small sizes), one KMS key, and SC hours (ADR-130's duty-cycle table).

## D1 status and blocked list (2026-11-08)

Crate: `tools/seed-drive-d1` on `feat/adr131-d1` (not pushed). **No D1 timing had been taken at this date (superseded: see "D1 status update (2026-11-09)" below)**: the Mac was at load 4 to 9 throughout, and the owner rule is to measure in a quiet window, not to call a noisy run a failure. Functional results so far are correctness only.

| Step | State | Blocked by | What unblocks it | Command once unblocked |
|---|---|---|---|---|
| Kill points 1 to 3 (`kill -9` after capture, after ring commit, after layer save) | Pass offline: 4 files each, on disk, indexed, in the CAS, in exactly one layer, 0 duplicate layers | nothing (timing not involved) | done | `scripts/offline_kill.py` |
| Kill point 4 (into a refresh) and refresh logic | Functional pass against a loopback RustFS bucket (via `tools/seed-drive-d1/scripts/gcs2s3.py`, a GCS-API facade that supplies the generation compare-and-set itself, not RustFS) with `scripts/bucket_kill4.py`: cold join, new head, refresh, SIGKILL at 120/400/900 ms, redo: local edits kept (before and after the crash), 0 duplicate layers, no upstream content sealed as a local layer, tree equals an independent join of the new head. Not run on the real chain | gcloud login (real chain) | owner runs `gcloud auth login` | the quiet-window script, stages `refresh,kill4` |
| `F_FULLFSYNC` ring ack cost | Not measured. First probe was invalid (load, and Rust `sync_all` is already `F_FULLFSYNC` on Apple targets) | quiet machine | quiet window of about 30 min | stage `fsync` (uses a real `fsync(2)` from the `devtools` build as the comparison arm) |
| Edit to sealed layer at most 3 s after quiet | Not measured | quiet machine | quiet window | stage `edit_seal` (10 trials, offline) |
| Cold materialise at most 15 s | Not measured | gcloud login and quiet machine | both | stage `cold` |
| Warm `git status` at most 2x local | Not measured | gcloud login and quiet machine | both | stage `git` (plain copy on the same volume as the control, daemon live, median of 7) |
| Refresh to a new head at most 1 s | Not measured. One loaded run showed `index_ms` of 1338, so the several full flushes in the refresh path are the first place to look | gcloud login and quiet machine; also a new head on the `drive-test/` chain | both, plus `D1_PUBLISH_CMD` | stage `refresh` |
| Entry attributes v2 (D0) | Not landed (`feat/adr131-drive` on aepod). The daemon uses the mesh-mock format | D0 | D0 lands | switch the layer format; rerun `check` |
| diff-gate | Passes with the owner's 33 approval rows (`w2/adr131-d1-rows`): 61 approved, 0 failed for the drive stack plus the metadata cache against the rows commit (2026-11-23). The drive now depends on the in-repo `tools/weftos-seed-store` instead of the mesh-mock path dependency, so the two mesh-mock findings are gone. The default build has no `unsafe` | done | done | `scripts/diff-gate.sh --base <rows commit>` |

**One command, once the login and the window exist** (run from `tools/seed-drive-d1`; builds the default and `--features devtools` binaries first, see the script header for `D1_BIN` and `D1_BIN_DEV`):

```
export CLOUDSDK_PYTHON=~/.local/share/uv/python/cpython-3.12.15-macos-aarch64-none/bin/python3.12
GCS_TOKEN=$(gcloud auth print-access-token) \
D1_PUBLISH_CMD='<gcsmesh --store-prefix drive-test/ publish-synth ...>' \
scripts/quiet_window.py
```

It runs fsync, edit_seal, kill123, cold, git, refresh, kill4 one at a time and appends the results to `/tmp/weftos-d1-status.md` plus JSON under `research/seed-drive-d1-bench/`. A stage without `GCS_TOKEN` reports BLOCKED, and a stage run on a loaded box is paused 180 s, rerun once, then reported INCONCLUSIVE(noisy), never failed.

**Running the harness.** `tools/seed-drive-d1/scripts/d1_run.py` wraps all of the above (stdlib python, run from `tools/seed-drive-d1`):

```
scripts/d1_run.py                          # dry run: plan, binaries, env, load vs the 3.0 quiet threshold, blocked stages; writes and starts nothing
scripts/d1_run.py --loopback --bucket fake # functional only, no timings: gcsfake (or --bucket rustfs: own throwaway RustFS on 19400-19499) + offline_kill 1-3 + bucket_kill4 + refresh/join; appends a FUNCTIONAL section to the status file
scripts/d1_run.py --real                   # quiet-window run: checks the load, fetches GCS_TOKEN from gcloud, derives D1_PUBLISH_CMD, execs quiet_window.py (--force overrides the load check; the run is then noisy)
scripts/d1_run.py --build                  # prints the cargo lines for the default and devtools binaries (CARGO_TARGET_DIR outside the repo); --self-test unit-tests the plan builder
```

**Redo hazard (fixed).** `refresh()` seals local edits first with a full capture. If the previous attempt crashed after the join placed new-head files but before the index was saved, the redo's capture saw those files as local edits and sealed upstream content as a local layer on the old head. `refresh.intent` now records every target head, the old base and layer, and the skip list. On a redo the capture leaves alone the join's footprint: paths in the old-to-target diff whose disk state is a target entry, a torn prefix of its blob, or missing. Content that is neither the old index content nor any target content is still a local edit, sealed and added to the skip list. After the join the footprint is settled to the final head (placed or removed, mode, index entry), so a redo is idempotent and survives the bucket head moving on. The redo also drops a torn `cache/trees/*.json` and the cached target trees, because the mock trusts a cached tree and then has no blob locations. Limits: a zero-length or truncated file that is a prefix of the new blob is taken as an interrupted copy, not as an edit; and a path the user deletes after the crash that the new head puts is re-placed. Known and unchanged: a path that is pending locally and changed in the new head is kept and re-sealed over the head (the local side wins); if the new head already holds the drive's own layer plus a later remote edit to that path, this reverts the remote edit, because the apply step cannot see the head's lineage. Fixing that needs the head to name the layers it contains (test `refresh_reseal_over_a_remote_edit_...`).

**Findings to carry into the design.**
- The mesh mock's `cow_file` placement is not atomic (remove, then clone). §3.5 needs clone-to-temp plus `rename`. The `refresh.intent` redo covers the crash case, but an open editor can see a missing file in between.
- Rust `File::sync_all` and `sync_data` issue `F_FULLFSYNC` on Apple targets, so a plain `fsync` comparison needs `libc::fsync`.
- The mock hashes with SHAKE-256/32, matching §3.1.

### Decisions D1-1 and D1-2 (owner calls, both options built)

Both are switches in `tools/seed-drive-d1/src/drive.rs` (`Policy`, `DEFAULT_POLICY`), set per process with `SEEDDRIVE_LINEAGE=local-wins|record` and `SEEDDRIVE_REDO=heuristic|strict`, no Cargo feature, no new dependency. Tests are bucket-free (`drive_tests.rs`, names `lineage_*`, `redo_*trunc*`, `redo_*delete*`, `place_*`).

**D1-1, head lineage.** *Problem:* a path pending locally and changed in the new head is kept and re-sealed over the head. If the head holds the drive's own layer plus a later remote edit to that path, the re-seal reverts the remote edit and nothing says so (`lineage_a_own_layer_then_remote_edit_is_reverted_with_no_record`). *Format:* the mock's head names one layer (`head.head` is the layer id, `manifest/<id>` is `full` or a `delta` with a single `parent`); the head object lists no contained layers, and when the SC merges it can re-seal under a new id, so a drive cannot read "my layer is in this head" from it. Naming the layers needs the SC to put the ids (or the signed sealed-ops hashes) of every merged layer into the head or manifest. *Option A (`local-wins`):* as above. *Option B (`record`, drive-side lineage):* the index keeps, per path sealed since the base, the content the drive's own latest layer gave it (`Index.sealed`, filled where a layer is adopted, cleared when the refresh completes, absent in old indexes). A pending path whose head entry equals that content means the head holds our layer: no conflict. A head entry that differs from the sealed content is a remote edit the drive has not seen (concurrent, or made after our layer; content cannot tell these apart): it is written to `conflicts.jsonl` (path, old, own and head hashes, head id) and returned in the refresh result as `conflicts`. The local file is still kept and re-sealed, so no local edit is lost and the remote blob stays in the cache and the head history; what B adds is that the revert is never silent. Tests: `lineage_b_*` (own layer then remote edit recorded and local kept; head equals our layer is not a conflict; concurrent edit, remote delete over a local edit, both-deleted, unknown own record, record survives reload and old index loads). *Recommendation:* B, and it is the default now (same file behaviour as A, all 88 tests green). *Owner flips:* `DEFAULT_POLICY.lineage`. *Owner still decides:* what a recorded conflict does (a sidecar copy of the remote version, a surfaced prompt, or SC-side lineage so the drive can tell the two cases apart and only flag the real one).

**D1-2, redo and the prefix-truncated file.** *Problem:* on a redo, a file that is a byte-prefix of the target blob (zero length included) is taken as the join's interrupted copy, and a path the user deleted after the crash that the new head places is re-placed, so a user truncation or delete is lost (`redo_a_user_truncation_..._is_lost_under_the_heuristic`, `redo_a_user_delete_..._is_replaced_under_the_heuristic`). The heuristic exists because the mock's `place` removes the destination and then clones it (`cow_file`), so a crash leaves a missing or torn file that looks the same as the user's action. *Option A (`heuristic`):* unchanged. *Option B (`strict`):* the refresh joins into a throwaway `<root>/.weft/stage` (the mock still fetches and verifies the blobs; its non-atomic placement lands in staging), then the drive places the old-to-new diff itself: clone to a temp name under `<root>/.weft/place-tmp` (same volume, never scanned), set the mode, `rename` over the destination, so a torn or missing destination cannot exist; `refresh.intent` gets `atomic: true` as the marker. A redo that finds the marker treats as the join's work only a complete target file or an applied upstream delete; a truncation or a delete is a local edit and is sealed. An intent without the marker (written by A, or before D1-2) is read with A's heuristic. The drive's own placement paths (`settle_footprint`, the prefix-neighbour step of `apply_head_diff`) now use the same atomic placement under both policies, which fixes the open-editor gap for those paths. Tests: `redo_a_user_truncation_..._is_kept_under_strict` (prefix and zero length), `redo_a_user_delete_..._is_kept_under_strict`, `redo_strict_still_treats_a_complete_placed_file...`, `redo_strict_without_the_atomic_marker_falls_back...`, `place_atomic_*`, `place_diff_atomic_*`. *Left to the mock:* `join_verified` still uses the non-atomic `cow_file` for whatever it places, so B pays one extra clone per changed file into staging (reflink on APFS, a copy elsewhere) and relies on the drive's second placement; a fetch-only join, or an atomic `place` in the mock, removes that cost. *Evidence:* `scripts/bucket_kill4.py` against a throwaway loopback RustFS passes with strict, including kill point 5, a real SIGKILL inside the place phase (`5@50`, `5@50r`, `5@200`: killed after 50, 49 and 200 placements, no upstream file sealed as local, tree equal to an independent join of the new head, no stray `place-tmp`); load ~5, functional only. The simulated torn-prefix case (`120p`) is not applicable under strict by design. *Decision (owner, 2026-11-08): B is the default* (`DEFAULT_POLICY.redo = Strict`); `SEEDDRIVE_REDO=heuristic` still selects A. The 88 targeted tests pass with Strict as the default.

**Not D1, noted for the owner.** Native Windows bucket load is aepod's lane; the L1/follower view is aepod s2's lane; the partial-tree cache is weftos-fs-research's lane.

### D1 status update (2026-11-09)

Branch `feat/adr131-d1-policy-a` (off `feat/adr131-d1-cold`), local, not pushed or merged.

**Gates, internal disk (`~/weftos-d1-internal-cold`, load 5 to 14, nothing paused):** warm `git status` 1.12x plain (pass); cold materialise 3.2 to 4.6 s (pass, gate 15 s; old join 5.2 to 5.3 s); refresh pass (head check 63 ms, head swap 145 ms); edit to sealed 44 ms median, 53 ms p95 after the quiet window (pass); `kill -9` at points 1 to 5 loses no edit and leaves no double index entry (pass). On the external volume `/Volumes/ai-models` the same cold join took 19.5 to 25 s (fail), which is volume clone and CAS-write contention, not the join. `F_FULLFSYNC` ring ack: median 10.9 ms, p95 38.6 ms (plain `fsync` 1.07 and 5.1 ms). Full table and the closeout: `docs/research/adr131-d1-policy-a-closeout-2026-11-09.md`.

**Verifier trust policy A (owner decision 2026-11-09, card t214s955).** Join and refresh no longer pass `ver = None`. A pinned signer fingerprint is required (`SEEDDRIVE_VERIFY_PIN`, comma-separated 64-hex; ed25519, plus the ml-dsa-65 fingerprint for v2 chains), strict by default, and head-state rollback protection is always on (`<state>/head-state.json`, written only after the head, every manifest and every blob verified). `SEEDDRIVE_VERIFY=off`, exactly that string, is the lab escape (warning on stderr, no state kept); any other value is an error. The overlapped cold join verifies the head and each manifest signature like the mock's join. Tests: 95 crate tests; `scripts/policy_a_e2e.py` on a loopback store (good pin, bad or missing pin, rollback, lab escape, v2 and mixed v1/v2 chains, the cutover variable), all pass. TOFU is not the default.

**Post-quantum cutover.** `SEEDDRIVE_REQUIRE_PQ`: unset or `off` follows the mock's rule (the cutover latches in the head state the first time a v2 head is accepted, then v1 heads, v1 manifest signatures and rollbacks are refused); `on` cuts over from the first join; any other value is an error. **The default is `off` (owner decision, 2026-11-09 10:22 ET):** the reader goes PQ-only after the first accepted v2 head; `on` would refuse every v1 chain, including the existing stores, so it is not the default.

**Owner decisions (2026-11-10 21:40 ET, Mathew).** (1) Pin provisioning: production pin fingerprints live in the unit environment (`SEEDDRIVE_VERIFY_PIN`); no config-file or manifest path is built. (2) D1-1: on a recorded conflict, local wins. The drive keeps and re-seals the local file, writes the conflict to `conflicts.jsonl` and returns it in the refresh result (the default `RecordConflicts` behaviour); no sidecar copy and no prompt. (3) All 16 diff-gate findings approved (new dependencies including `xattr`, `libc`, `notify`; `unsafe` in the devtools-only `devtools.rs`; `net` in `overlay_rt_tests.rs`); the lead records the rows, not this branch. (4) `weftos-mesh-mock` is to be published as a crate and the drive switched to the published version so CI checkouts resolve; preparation notes in `research/weftos-agent-notes/reports/d1-mesh-mock-publish-prep-2026-11-10.md`, nothing published yet. Until then the path dependency (`../../../../research/weftos-mesh-mock`) does not resolve in CI.

**Dependency and metadata cache (2026-11-15, rebased 2026-11-23).** Decision (4) above is met without a crates.io publish for this repository: the drive uses `tools/weftos-seed-store` (the drive-used modules of the mesh mock) by path, which resolves in any checkout. Publishing `weftos-seed-store` (and first `weftos-pq-sign`) matters only to users outside the repository, and is still the owner's call. The pq-sign pin is settled: `weftos-seed-store` requires `weftos-pq-sign = "0.8.7-rc.1"` beside its path dependency, the workspace version (the owner picked the 0.8.5 prerelease line on 2026-11-16; `w2/adr131-local-pin` carried `0.8.5-rc.1`). The seed reader keeps a bounded metadata cache under `<cache>/meta/`. It holds the manifest bytes and signature object (content-named, so immutable) and a verification marker that binds the pin set, the chain and cutover state, and the manifest hash. A cached composed tree is used only with a matching marker, so a tree cached under `SEEDDRIVE_VERIFY=off` or under old pins is verified again. `head/master` and `keys/` are always read fresh. The bound is `SEEDDRIVE_META_CACHE_MB` (default 256, `0` turns it off), evicting least recently used by mtime over `meta/` and `trees/`; the head just joined and the layer in `state.json` are never evicted. Real store, read-only: cold join 0 of 17 hits, rejoin 17 of 17 in 840 ms.

**Real-store rerun with policy A: passed** on weftos-ci 2026-11-09 at 7c0ef32aa (16 `drive-test/` manifests signed, cold join slowest 8.76 s of 15 s, `sig_verified` true, refresh rc 0, head check 68 ms). **Not done.** D2: only the head-published-to-placed hop was measured (337 to 1119 ms on a loopback VM, same clock); the Mac seal, upload, SC head and notice hops have no code path yet.

### D1 on native Windows (owner decisions 2026-11-15, Mathew)

The drive (`seed-drive-d1`) runs as a full daemon on x86_64-pc-windows-msvc, not only the read-only bucket load: join, watch, seal after quiet, hard-kill recovery and refresh. Branch `w2/adr131-windows-drive`, local. Decisions: (a) a full running drive on native Windows; (b) an **opt-in copy fallback for symlinks**, default stays a clear error; (c) **losing the exec bit on Windows is acceptable**.

- **Portable pieces.** mtime is `Metadata::modified` (ns since the epoch); modes go through `fsx::mode_of` / `set_mode` (Windows reads 0o644 and writes nothing, and a scan keeps the mode the index already holds, so a bucket's 0o755 file never looks like a mode change); relative paths are `/`-separated at every filesystem boundary (`fsx::rel_str`), including the watcher's event paths; the cold join runs the `fsx::winpath` validator (reserved names, illegal characters, case collisions, `MAX_PATH`) before writing anything; the device key comes from the OS random source and is created 0600 on unix; the write-ahead log keeps its own write offset instead of `O_APPEND` (Windows refuses `set_len` on an append-only handle); a durable commit is `File::sync_all` (`FlushFileBuffers`, and `F_FULLFSYNC` on Apple); the watcher is notify's native backend (ReadDirectoryChangesW on Windows, no extra feature). No new `unsafe`, no new crate. `libc` and `xattr` are unix-only targets of the `devtools` feature; its kill point is `std::process::abort()` on Windows.
- **Symlinks.** A symlink entry needs Developer Mode or admin, so by default it is an error naming the entry and the opt-in. With `SEEDDRIVE_WIN_SYMLINK_COPY=1` (or `up --win-symlink-copy`; only ever active on Windows) the entry is materialised as a **copy of its target's content**: the target must be a regular file of the same tree (relative, resolved lexically, link chains followed); a directory, absolute, outside-tree, dangling or looping target is an error. The index still holds the link, plus the copy's hash (`link_copies`), so a scan reads the untouched copy as "the link, unchanged". An **edited copy is never sealed** (that would turn the link into a file in the store): it is logged as `link_copy_edited` and stays local. A refresh re-copies when the target's content changed upstream, unless the copy was edited. A copy follows its target only at a refresh, not live. Deleting the copy seals the link's removal.
- **Long paths.** By default a tree path whose root-plus-path length passes 259 characters is refused before anything is written, with an error that names `SEEDDRIVE_WIN_LONG_PATHS=1`. With that opt-in (exactly `1`; Windows only, a no-op elsewhere) the validator applies the real limits instead: 255 UTF-16 units per component (NTFS) and 32767 in total; reserved names, illegal characters and case clashes stay refused. Nothing else changes in the drive: Rust's std converts an absolute path to the `\\?\` extended form on its own once it is long, so `up` makes `--root` and `--state` absolute on Windows (`std::path::absolute`) and every create, read, copy, rename and delete then goes through the long form. The verbatim form does not depend on the Windows `LongPathsEnabled` registry setting: std opens an absolute `\\?\` path whatever that value is. So the drive itself would work without it; the check below is policy, not a technical need. At startup of `up`, when `SEEDDRIVE_WIN_LONG_PATHS=1` on Windows, the drive reads `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled` (by running `%SystemRoot%\System32\reg.exe query ... /v LongPathsEnabled` and parsing the `REG_DWORD` line; no registry crate, no `unsafe`) and **refuses to start** if it is `0`, absent, or cannot be read, with an error that names both `LongPathsEnabled` and `SEEDDRIVE_WIN_LONG_PATHS` and says how to enable it (`reg add ... /v LongPathsEnabled /t REG_DWORD /d 1 /f`, or the Group Policy "Enable Win32 long paths", then restart) or to unset the env var. It fails closed on purpose (owner decision: error when long paths are requested but the OS does not allow them). What it protects is everything that is not the drive: tools that use ordinary Win32 paths (older programs, many editors, backup and antivirus tooling, Explorer shell extensions) only open files past 259 characters when the OS setting is on, so with it off a drive full of long paths would be unreadable to the rest of the machine while the drive reports success. The check is a no-op without the opt-in and on every other OS; its parser and decision (`winpath::parse_reg_dword`, `winpath::require_os_long_paths_with`) are pure and unit-tested on every platform. Other programs that cannot open long paths (older tools, Explorer shell extensions) may still not see such files, which is why the default stays at 259.
- **Not portable.** The seed-store `client` and `ring` modules (the older write path) stay unix-only; the drive does not use them (its write-ahead log is `wal.rs`). The D2 overlay round-trip tests need real symlinks, exec bits and overlayfs labels and are unix-only; `RealUpper` compiles on Windows and reads no whiteouts.

## Consequences

- Working trees run at native speed on every platform, offline included; the price is that cold data is sparse or placeholder-backed and is fetched on first use.
- The drive daemon becomes a correctness-critical component (capture, index, refresh), gated by D0, D1 and D3.
- PG stops being the store of record; it keeps the standby, replica and backup roles, and its HDD leaves the publish path.
- Client confidentiality depends on client-side encryption and on trusting the SC per client.
- The SC's uptime becomes user-visible latency for publishing (not for local work); A+ removes it from the upload path.

## Open questions for the owner

1. **A+:** may the waker mint create-only, size-bound PUT URLs into a separate inbox bucket (no access to the seed bucket)?
2. **Client data in GCS:** for each client, encrypt and publish (with the SC trusted to see plaintext while merging), or PG-only? And enable Cloud KMS for key custody?
3. **Bucket per client** (recommended) or a prefix per client in one bucket?
4. **First project** to cut over after WeftOS, and the first client project.
5. **macOS cold data:** accept sparse-by-path in v1 and build a File Provider extension later (needs an Apple Developer ID and a signed app extension)?
   Answered 2026-11-07: sparse-by-path in v1; D1 skips cold dependencies via the `@ignored` list; no File Provider extension work now.
6. **Windows:** in scope now, or after macOS and Linux?
7. **Git history for client projects:** an encrypted bundle in the client bucket, or kept on PG?
8. **Head notifications:** a relay over the mesh from one site subscriber (recommended), or WIF identities per node?
   Answered 2026-11-07: one Pub/Sub subscriber on PG rebroadcasts head moves over the mesh (the site relay); per-node WIF identities are not pursued. Build item: next-steps row 12.
9. **SC wake latency:** add a weekday pre-warm schedule so drive users rarely wait 72 s?
   2026-11-07: noted as owner-side (a Terraform schedule the owner would apply); still an owner call, not scheduled.
