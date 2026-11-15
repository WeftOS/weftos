//! The drive core: index, capture (snapshot before hash), seal, recovery, refresh.
use crate::overlay_rt::{ChangeSource, Dirty, TreeSource};
use crate::wal::{sync_file, Wal};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use weftos_seed_store::common::*;
use weftos_seed_store::fsx::{self, cow_file};
use weftos_seed_store::gcs::Gcs;
use weftos_seed_store::gcsflow;

#[derive(Serialize, Deserialize, Default)]
pub struct Index {
    /// The layer the next sealed layer will have as its parent.
    pub layer: String,
    /// The head the tree is based on (the last joined head).
    pub base: String,
    pub idx: BTreeMap<String, IdxEnt>,
    /// Paths changed by sealed local layers since `base` (they are not in a published head yet).
    pub pending: BTreeSet<String>,
    /// For each path sealed locally since `base`: the content the drive's own latest layer gave it (None = removed).
    /// Lets the refresh tell "the new head holds our own layer" from "the new head holds an edit we have not seen" (D1-1).
    #[serde(default)]
    pub sealed: BTreeMap<String, Option<Ent>>,
    /// Windows symlink copy fallback (`fsx::win_symlink_copy`): for each indexed symlink entry that is on disk as a copy of its
    /// target, the content hash of that copy. A scan reads such a file as "the link, unchanged" while it still holds that content.
    #[serde(default)]
    pub link_copies: BTreeMap<String, String>,
}

/// D1-1, HEAD LINEAGE. What a refresh does with a path that is pending locally and changed in the new head.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LineagePolicy {
    /// A: the local file is kept and re-sealed over the head. If the head holds our own layer plus a later remote edit,
    /// that edit is reverted without a trace in the drive.
    LocalWins,
    /// B: as A, but a head entry that equals neither the old base nor our own sealed content is a remote edit we have not
    /// seen: it is recorded in `conflicts.jsonl` and in the refresh result. A head entry equal to our sealed content means
    /// the head holds our layer; that is not a conflict.
    RecordConflicts,
}

/// D1-2, REDO. How a redo reads a file at a path the interrupted join may have touched.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RedoPolicy {
    /// A: a missing file, or a byte-prefix of the target blob (zero length included), is the join's interrupted copy.
    Heuristic,
    /// B: the refresh joins into a staging dir and places files itself by clone-to-temp plus rename, and writes
    /// `atomic: true` into `refresh.intent`. A redo that finds the marker knows no torn or missing destination can exist,
    /// so only a complete target file (or an applied upstream delete) is the join's work; anything else is a user action.
    /// An intent without the marker (written by policy A) is still read with A's heuristic.
    Strict,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Policy {
    pub lineage: LineagePolicy,
    pub redo: RedoPolicy,
}

/// THE ONE-LINE SWITCH. Defaults for a new `Drive`: B for lineage (record-only, same file behaviour as A); B for redo (strict atomic placement; option branch opt/adr131-d1-redo-strict, evidence in `scripts/bucket_kill4.py` incl. kill point 5). Override per process with `SEEDDRIVE_LINEAGE=local-wins|record` and
/// `SEEDDRIVE_REDO=heuristic|strict`, or set `Drive::policy` directly (tests).
pub const DEFAULT_POLICY: Policy = Policy { lineage: LineagePolicy::RecordConflicts, redo: RedoPolicy::Strict };

/// A remote edit the local-wins re-seal ran over (policy B records these).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub path: String,
    /// Hash in the old base (None: absent or a link).
    pub old: Option<String>,
    /// Hash the drive's own latest layer gave the path (None: it removed it, or no record).
    pub own: Option<String>,
    /// Hash the new head gives the path (None: the head removes it).
    pub head: Option<String>,
    pub own_known: bool,
    pub head_ref: String,
}

fn hash_of(e: &Option<Ent>) -> Option<String> {
    e.as_ref().map(|e| if e.hash.is_empty() { format!("link:{}", e.link.clone().unwrap_or_default()) } else { e.hash.clone() })
}

/// What `refresh.intent` records so a redo can resume without mistaking the interrupted join's files for local edits.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct RefreshIntent {
    /// Every head a join was started for (an earlier attempt's target stays here when the bucket head moved on).
    pub heads: Vec<String>,
    /// The base the index had; it is unchanged until the refresh completes.
    pub old_base: String,
    pub old_layer: String,
    /// The pending set the join was told to skip.
    pub pending: Vec<String>,
    /// Policy B marker: the attempt placed files atomically (staging join, clone-to-temp plus rename).
    #[serde(default)]
    pub atomic: bool,
}

pub struct Drive {
    pub root: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
    pub ix: Index,
    pub wal: Wal,
    key: SigningKey,
    machine: String,
    snap_n: u64,
    pub kill: u32,
    pub policy: Policy,
    /// Conflicts found by the last `apply_head_diff` (policy B).
    pub conflicts_found: Vec<Conflict>,
    placed_n: u64,
    /// Windows symlink copy fallback is on (`fsx::win_symlink_copy` at open; a test may set it on any platform): symlink entries
    /// are materialised as copies of their targets and tracked in `ix.link_copies`.
    pub link_copy: bool,
    #[cfg(test)]
    pub(crate) lab_verify: bool,
    /// Test seam: called after the snapshot clone, before the second stat (attempt number).
    #[cfg(test)]
    pub(crate) snap_hook: Option<Box<dyn FnMut(u32)>>,
}

pub fn now_ms_u() -> u64 {
    now_ms() as u64
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    fsx::mtime_ns(m)
}

/// The exec-normalised mode a scan gives the file `md` on disk. Windows has no exec bit (owner decision 2026-11-15), so the
/// mode the index already holds for the path stands (a file the bucket holds as 0o755 must not look like a mode change), and a
/// new file is 0o644.
fn disk_mode(md: &std::fs::Metadata, known: Option<&IdxEnt>) -> u32 {
    if cfg!(windows) {
        known.filter(|k| k.ent.link.is_none()).map_or(0o644, |k| k.ent.mode)
    } else {
        norm_mode(fsx::mode_of(md))
    }
}

pub fn norm_mode(m: u32) -> u32 {
    if m & 0o111 != 0 { 0o755 } else { 0o644 }
}

pub fn ignored(rel: &str) -> bool {
    rel == ".git" || rel.starts_with(".git/") || rel == ".weft" || rel.starts_with(".weft/") || git_ignored(rel)
}

fn cas_path(cache: &Path, h: &str) -> PathBuf {
    cache.join("cas").join(&h[..2]).join(&h[2..])
}

fn write_atomic(path: &Path, data: &[u8], full: bool) -> Res<()> {
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut f, data)?;
        sync_file(&f, full)?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

impl Drive {
    pub fn open(root: &Path, state: &Path, machine: &str, full: bool) -> Res<Drive> {
        std::fs::create_dir_all(state.join("layers"))?;
        std::fs::create_dir_all(state.join("snap"))?;
        let kp = state.join("key");
        let key = match std::fs::read(&kp) {
            Ok(b) => {
                let a: [u8; 32] = unhex(String::from_utf8_lossy(&b).trim()).and_then(|v| v.try_into().ok()).ok_or("bad key file")?;
                SigningKey::from_bytes(&a)
            }
            Err(_) => {
                let k = new_signing_key();
                std::io::Write::write_all(&mut fsx::create_trunc_secret(&kp)?, hex(&k.to_bytes()).as_bytes())?; // 0600 at create (unix)
                k
            }
        };
        let ix: Index = std::fs::read(state.join("index.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        let wal = Wal::open(&state.join("wal").join("ring.log"), full)?;
        let kill = std::env::var("SEEDDRIVE_KILL").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        let mut policy = DEFAULT_POLICY;
        match std::env::var("SEEDDRIVE_LINEAGE").as_deref() {
            Ok("local-wins") => policy.lineage = LineagePolicy::LocalWins,
            Ok("record") => policy.lineage = LineagePolicy::RecordConflicts,
            Ok(o) => return Err(format!("SEEDDRIVE_LINEAGE={o}: expected local-wins or record").into()),
            Err(_) => {}
        }
        match std::env::var("SEEDDRIVE_REDO").as_deref() {
            Ok("heuristic") => policy.redo = RedoPolicy::Heuristic,
            Ok("strict") => policy.redo = RedoPolicy::Strict,
            Ok(o) => return Err(format!("SEEDDRIVE_REDO={o}: expected heuristic or strict").into()),
            Err(_) => {}
        }
        Ok(Drive { root: root.to_path_buf(), state: state.to_path_buf(), cache: state.join("cache"), ix, wal, key, machine: machine.to_string(), snap_n: 0, kill, policy, conflicts_found: vec![], placed_n: 0, link_copy: fsx::win_symlink_copy(), #[cfg(test)] lab_verify: false, #[cfg(test)] snap_hook: None })
    }

    /// The verifier policy for a join or refresh: the environment's (`SEEDDRIVE_VERIFY_PIN`, `SEEDDRIVE_VERIFY=off`); a test may
    /// switch to the lab escape per drive, because the environment is process-wide and the policy tests change it.
    fn verify_policy(&self) -> Res<crate::verify_policy::VerifyPolicy> {
        #[cfg(test)]
        if self.lab_verify {
            return Ok(crate::verify_policy::VerifyPolicy::lab_off(&self.state));
        }
        crate::verify_policy::VerifyPolicy::from_env(&self.state)
    }

    pub fn log(&self, ev: &str, v: Value) {
        let line = json!({"ts_ms": now_ms_u(), "ev": ev, "d": v}).to_string();
        eprintln!("{line}");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join("log.jsonl")) {
            let _ = std::io::Write::write_all(&mut f, format!("{line}\n").as_bytes());
        }
    }

    fn kp(&self, n: u32) {
        if self.kill == n {
            self.log("kill", json!({"point": n}));
            crate::devtools::die_now();
        }
    }

    pub fn save_index(&self) -> Res<()> {
        write_atomic(&self.state.join("index.json"), &serde_json::to_vec(&self.ix)?, self.wal.full)
    }

    pub(crate) fn tree_of(&self, id: &str) -> Res<Tree> {
        Ok(serde_json::from_slice(&std::fs::read(self.cache.join("trees").join(format!("{id}.json")))?)?)
    }

    /// Build the index from a joined tree: every path placed on disk, stat only.
    fn index_from_tree(&mut self, head: &str) -> Res<usize> {
        let t = self.tree_of(head)?;
        let mut idx = BTreeMap::new();
        for (p, e) in &t {
            if let Ok(md) = std::fs::symlink_metadata(self.root.join(p)) {
                idx.insert(p.clone(), IdxEnt { ent: e.clone(), mtime_ns: mtime_ns(&md) });
            }
        }
        let mut link_copies = BTreeMap::new();
        if self.link_copy {
            for (p, e) in &t {
                if let (Some(l), Ok(md)) = (&e.link, std::fs::symlink_metadata(self.root.join(p))) {
                    if md.is_file() {
                        if let Some((_, te)) = fsx::resolve_link(&t, p, l) {
                            link_copies.insert(p.clone(), te.hash.clone());
                        }
                    }
                }
            }
        }
        self.ix = Index { layer: head.to_string(), base: head.to_string(), idx, pending: BTreeSet::new(), sealed: BTreeMap::new(), link_copies };
        self.save_index()?;
        Ok(self.ix.idx.len())
    }

    /// First start: materialise the seed head into `root` and index it.
    pub fn cold_join(&mut self, g: &Gcs) -> Res<Value> {
        let t = Instant::now();
        std::fs::create_dir_all(&self.root)?;
        self.scrub_tree_cache();
        // SEEDDRIVE_COLD=mock keeps the mock's serial join (the oracle); the default overlaps download and placement (coldjoin.rs)
        // ADR-131 verifier policy A: a pinned signer (SEEDDRIVE_VERIFY_PIN) and head-state rollback protection; `SEEDDRIVE_VERIFY=off` is the lab escape
        let pol = self.verify_policy()?;
        let ver = pol.ver(g)?;
        let mut j = if std::env::var("SEEDDRIVE_COLD").as_deref() == Ok("mock") {
            gcsflow::join_verified(g, &self.cache, &self.root, &["@ignored".to_string()], 32, ver.as_ref())?
        } else {
            let th = std::env::var("SEEDDRIVE_COLD_THREADS").ok().and_then(|v| v.parse().ok()).unwrap_or(32);
            let pl = std::env::var("SEEDDRIVE_COLD_PLACERS").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
            crate::coldjoin::cold_join_fast(g, &self.cache, &self.root, th, pl, ver.as_ref(), self.link_copy)?
        };
        let join_ms = t.elapsed().as_millis() as u64;
        let head = j["head"].as_str().ok_or("join: no head")?.to_string();
        let ti = Instant::now();
        let n = self.index_from_tree(&head)?;
        j["index_ms"] = json!(ti.elapsed().as_millis() as u64);
        j["join_wall_ms"] = json!(join_ms);
        j["wall_ms"] = json!(t.elapsed().as_millis() as u64);
        j["indexed"] = json!(n);
        Ok(j)
    }

    // ---- scanning ----

    fn walk_dir(&self, rel: &str, out: &mut BTreeSet<String>) {
        let mut stack = vec![if rel.is_empty() { self.root.clone() } else { self.root.join(rel) }];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                let Some(r) = fsx::rel_str(&self.root, &e.path()) else { continue };
                if ignored(&r) {
                    continue;
                }
                if ft.is_dir() {
                    stack.push(e.path());
                } else {
                    out.insert(r);
                }
            }
        }
    }

    /// Paths to look at for a dirty set (or the whole tree when `full`).
    fn candidates(&self, dirty: &BTreeSet<String>, full: bool) -> BTreeSet<String> {
        let mut c = BTreeSet::new();
        if full {
            self.walk_dir("", &mut c);
            c.extend(self.ix.idx.keys().cloned());
            return c;
        }
        for p in dirty {
            if ignored(p) {
                continue;
            }
            c.insert(p.clone());
            let pre = format!("{p}/");
            c.extend(self.ix.idx.range(pre.clone()..).take_while(|(k, _)| k.starts_with(&pre)).map(|(k, _)| k.clone()));
            if self.root.join(p).is_dir() {
                self.walk_dir(p, &mut c);
            }
        }
        c
    }

    /// Clone to a private snapshot, then hash the snapshot. Retries if the file moved under us.
    fn snapshot(&mut self, rel: &str) -> Res<Option<(PathBuf, String, std::fs::Metadata)>> {
        let src = self.root.join(rel);
        for attempt in 0..5u32 {
            let Ok(m1) = std::fs::symlink_metadata(&src) else { return Ok(None) };
            self.snap_n += 1;
            let snap = self.state.join("snap").join(format!("{}-{}", std::process::id(), self.snap_n));
            let _ = std::fs::remove_file(&snap);
            cow_file(&src, &snap, 0o600)?; // clone, copy if the volume cannot
            #[cfg(test)]
            if let Some(hk) = self.snap_hook.as_mut() {
                hk(attempt);
            }
            let _ = attempt;
            let Ok(m2) = std::fs::symlink_metadata(&src) else { let _ = std::fs::remove_file(&snap); return Ok(None) };
            if m1.len() != m2.len() || mtime_ns(&m1) != mtime_ns(&m2) {
                let _ = std::fs::remove_file(&snap);
                continue;
            }
            let h = hash_file(&snap)?;
            return Ok(Some((snap, h, m1)));
        }
        err(format!("{rel}: kept changing during capture"))
    }

    /// Capture dirty paths (or a full rescan), seal one layer if anything really changed.
    pub fn capture(&mut self, dirty: &BTreeSet<String>, full: bool) -> Res<Option<String>> {
        self.capture_excluding(dirty, full, &BTreeSet::new())
    }

    /// `capture`, ignoring `exclude` entirely (a refresh redo leaves paths an interrupted join may have touched alone).
    fn capture_excluding(&mut self, dirty: &BTreeSet<String>, full: bool, exclude: &BTreeSet<String>) -> Res<Option<String>> {
        let t0 = Instant::now();
        if self.ix.layer.is_empty() {
            // No baseline yet: nothing in the ring is relied on (every file is hashed again), and a torn tail left by a
            // crash before the baseline would hide every record appended after it from replay.
            self.wal.reset()?;
        }
        let mut cands = self.candidates(dirty, full);
        cands.retain(|c| !exclude.contains(c));
        let mut ops: Vec<OpW> = vec![];
        let mut touched: Vec<(String, IdxEnt)> = vec![];
        let mut small: Vec<(String, Vec<u8>)> = vec![];
        let mut big: Vec<PathBuf> = vec![];
        let (mut hashed, mut stat_only) = (0u64, 0u64);
        for rel in &cands {
            let known = self.ix.idx.get(rel).cloned();
            let md = match std::fs::symlink_metadata(self.root.join(rel)) {
                Ok(m) => m,
                Err(_) => {
                    if known.is_some() {
                        ops.push(OpW::Rm { path: rel.clone() });
                    }
                    continue;
                }
            };
            if md.is_dir() {
                continue;
            }
            if md.file_type().is_symlink() {
                let t = fsx::slash(&std::fs::read_link(self.root.join(rel))?);
                let ent = Ent { mode: 0o777, size: t.len() as u64, hash: String::new(), link: Some(t) };
                if known.as_ref().map(|k| &k.ent) != Some(&ent) {
                    ops.push(OpW::Put { path: rel.clone(), ent: ent.clone() });
                }
                touched.push((rel.clone(), IdxEnt { ent, mtime_ns: mtime_ns(&md) }));
                continue;
            }
            if let (Some(k), Some(want)) = (&known, self.ix.link_copies.get(rel)) {
                // an indexed symlink that Windows holds as a copy of its target (opt-in): the link, while the content is the copy
                if k.ent.link.is_some() && self.link_copy {
                    if k.mtime_ns == mtime_ns(&md) {
                        stat_only += 1;
                    } else if hash_file(&self.root.join(rel)).ok().as_deref() == Some(want.as_str()) {
                        touched.push((rel.clone(), IdxEnt { ent: k.ent.clone(), mtime_ns: mtime_ns(&md) }));
                    } else {
                        // edited: a regular file at a link's path would silently turn the link into a file in the store, so it is not sealed
                        self.log("link_copy_edited", json!({"path": rel, "note": "a copy of a symlink target was edited; not sealed (edit the target, or remove the entry)"}));
                    }
                    continue;
                }
            }
            if let Some(k) = &known {
                if k.mtime_ns == mtime_ns(&md) && k.ent.size == md.len() && k.ent.link.is_none() && disk_mode(&md, known.as_ref()) == k.ent.mode {
                    stat_only += 1;
                    continue;
                }
            }
            let Some((snap, h, m)) = self.snapshot(rel)? else {
                if known.is_some() {
                    ops.push(OpW::Rm { path: rel.clone() });
                }
                continue;
            };
            hashed += 1;
            let ent = Ent { mode: disk_mode(&m, known.as_ref()), size: m.len(), hash: h.clone(), link: None };
            let ie = IdxEnt { ent: ent.clone(), mtime_ns: mtime_ns(&m) };
            if known.as_ref().map(|k| &k.ent) == Some(&ent) {
                let _ = std::fs::remove_file(&snap); // touched, not changed
                touched.push((rel.clone(), ie));
                continue;
            }
            if cas_path(&self.cache, &h).exists() {
                let _ = std::fs::remove_file(&snap);
            } else if m.len() < RING_SMALL_MAX {
                let data = std::fs::read(&snap)?;
                self.wal.append(&h, &data)?;
                small.push((h.clone(), data));
                let _ = std::fs::remove_file(&snap);
            } else {
                let dst = cas_path(&self.cache, &h);
                std::fs::create_dir_all(dst.parent().unwrap())?;
                std::fs::rename(&snap, &dst)?;
                big.push(dst);
            }
            ops.push(OpW::Put { path: rel.clone(), ent });
            touched.push((rel.clone(), ie));
        }
        let scan_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if ops.is_empty() {
            for (p, e) in touched {
                self.ix.idx.insert(p, e);
            }
            if !full && !dirty.is_empty() {
                self.save_index()?;
            }
            self.log("scan", json!({"candidates": cands.len(), "hashed": hashed, "stat_only": stat_only, "ops": 0, "scan_ms": scan_ms}));
            return Ok(None);
        }
        self.kp(1); // captured into the ring, not yet committed
        let tc = Instant::now();
        let ring_commit_ms = self.wal.commit()?;
        for f in &big {
            // FlushFileBuffers needs a handle with write access; a read-only open serves where the file refuses one
            let fh = std::fs::OpenOptions::new().write(true).open(f).or_else(|_| std::fs::File::open(f))?;
            sync_file(&fh, self.wal.full)?;
        }
        let durable_ms = tc.elapsed().as_secs_f64() * 1000.0;
        self.kp(2); // durable in the ring, no layer yet
        for (h, d) in &small {
            let dst = cas_path(&self.cache, h);
            if !dst.exists() {
                weftos_seed_store::s3::cas_write(&dst, d)?;
            }
        }
        let meta = MetaW {
            author: format!("drive:{}", self.machine),
            email: format!("{}@drive.invalid", self.machine),
            time: (now_ms() / 1000) as i64,
            message: "drive seal".into(),
            machine: self.machine.clone(),
            role: "dev".into(),
            wave: 0,
        };
        let l = sign_layer(&self.key, &self.machine, vec![self.ix.layer.clone()], meta, ops);
        write_atomic(&self.state.join("layers").join(format!("{}.json", l.name)), &serde_json::to_vec(&l)?, self.wal.full)?;
        self.kp(3); // layer saved, index not yet
        self.adopt(&l, &touched);
        self.save_index()?;
        self.wal.reset()?;
        let n_ops = l.ops.len();
        self.log("sealed", json!({"layer": l.name, "ops": n_ops, "hashed": hashed, "stat_only": stat_only, "small": small.len(), "big": big.len(),
            "ring_commit_ms": ring_commit_ms, "durable_ms": durable_ms, "scan_ms": scan_ms, "capture_ms": t0.elapsed().as_secs_f64() * 1000.0, "full_fsync": self.wal.full}));
        Ok(Some(l.name))
    }

    /// Apply a sealed layer to the index (also used by recovery).
    fn adopt(&mut self, l: &LayerW, touched: &[(String, IdxEnt)]) {
        for (p, e) in touched {
            self.ix.idx.insert(p.clone(), e.clone());
        }
        for op in &l.ops {
            match op {
                OpW::Rm { path } => {
                    self.ix.idx.remove(path);
                    self.ix.link_copies.remove(path);
                    self.ix.sealed.insert(path.clone(), None);
                    self.ix.pending.insert(path.clone());
                }
                OpW::Put { path, ent } => {
                    self.ix.link_copies.remove(path);
                    if !touched.iter().any(|(p, _)| p == path) {
                        // adopted without a stat: the sentinel mtime forces the next scan to look at the file
                        self.ix.idx.insert(path.clone(), IdxEnt { ent: ent.clone(), mtime_ns: -1 });
                    }
                    self.ix.sealed.insert(path.clone(), Some(ent.clone()));
                    self.ix.pending.insert(path.clone());
                }
            }
        }
        self.ix.layer = l.name.clone();
    }

    // ---- recovery ----

    /// After a crash: replay the ring into the cache, adopt a layer that was saved but not indexed,
    /// finish an interrupted refresh, then rescan the tree against the persisted index.
    pub fn recover(&mut self, g: Option<&Gcs>) -> Res<Value> {
        self.recover_with(g, &TreeSource)
    }

    /// `recover`, with the post-crash rescan (and a redone refresh's pre-seal) taking its candidates from `src` (D2: the overlay upper dir).
    pub fn recover_with(&mut self, g: Option<&Gcs>, src: &dyn ChangeSource) -> Res<Value> {
        let t = Instant::now();
        let recs = Wal::replay(self.wal.path())?;
        let mut replayed = 0;
        for (h, d) in &recs {
            let dst = cas_path(&self.cache, h);
            if !dst.exists() {
                weftos_seed_store::s3::cas_write(&dst, d)?;
                replayed += 1;
            }
        }
        let mut adopted = vec![];
        loop {
            let next = std::fs::read_dir(self.state.join("layers"))?.flatten().filter_map(|e| std::fs::read(e.path()).ok()).filter_map(|b| serde_json::from_slice::<LayerW>(&b).ok()).find(|l| l.parents.first() == Some(&self.ix.layer) && l.name != self.ix.layer);
            let Some(l) = next else { break };
            self.adopt(&l, &[]);
            adopted.push(l.name.clone());
        }
        if !adopted.is_empty() {
            self.save_index()?;
        }
        self.wal.reset()?;
        let mut refreshed = Value::Null;
        if self.state.join("refresh.intent").exists() {
            if let Some(g) = g {
                refreshed = self.refresh_with(g, true, src)?.unwrap_or(Value::Null);
            }
        }
        let sealed = self.scan_source(src, &BTreeSet::new())?;
        let v = json!({"ring_records": recs.len(), "blobs_restored": replayed, "layers_adopted": adopted, "refresh_redone": refreshed, "rescan_sealed": sealed, "recover_ms": t.elapsed().as_millis() as u64});
        self.log("recovered", v.clone());
        Ok(v)
    }

    // ---- refresh ----

    /// The pure apply step of a refresh (no bucket): walk the old-to-new diff, skip paths with local sealed
    /// changes (they are reported as diverged and re-based on the new head's entry), update the index for the rest.
    /// The join has already placed every non-skipped file on disk. Returns (placed in index, diverged paths).
    pub(crate) fn apply_head_diff(&mut self, old_tree: &Tree, new_tree: &Tree, pending: &BTreeSet<String>) -> Res<(usize, Vec<String>)> {
        let mut placed = 0;
        let mut diverged = vec![];
        self.conflicts_found.clear();
        for op in diff_trees(old_tree, new_tree) {
            let p = op.path().to_string();
            if git_ignored(&p) {
                continue;
            }
            if pending.contains(&p) {
                if self.policy.lineage == LineagePolicy::RecordConflicts {
                    self.check_lineage(&p, old_tree, new_tree);
                }
                diverged.push(p);
                continue;
            }
            let wrongly_skipped = pending.iter().any(|q| p.starts_with(q.as_str()));
            match op {
                OpW::Rm { .. } => {
                    if wrongly_skipped {
                        let _ = std::fs::remove_file(self.root.join(&p));
                    }
                    self.ix.idx.remove(&p);
                }
                OpW::Put { ent, .. } => {
                    if wrongly_skipped {
                        let dst = self.root.join(&p);
                        if let Some(d) = dst.parent() {
                            std::fs::create_dir_all(d)?;
                        }
                        self.place_atomic_in(Some(new_tree), &ent, &dst)?;
                    }
                    if let Ok(md) = std::fs::symlink_metadata(self.root.join(&p)) {
                        self.ix.idx.insert(p, IdxEnt { ent, mtime_ns: mtime_ns(&md) });
                        placed += 1;
                    }
                }
            }
        }
        // diverged paths: the new head's version is the base; the local file is re-sealed against it
        for p in &diverged {
            match new_tree.get(p) {
                Some(e) => {
                    self.ix.idx.insert(p.clone(), IdxEnt { ent: e.clone(), mtime_ns: -1 });
                }
                None => {
                    self.ix.idx.remove(p);
                }
            }
        }
        Ok((placed, diverged))
    }


    /// D1-1 (policy B): a pending path that the new head changed. If the head's entry is our own latest sealed content the
    /// head holds our layer; otherwise it holds an edit the drive has not seen (a concurrent one, or one made after our
    /// layer): record it. The re-seal that follows still keeps the local file, so nothing local is lost.
    fn check_lineage(&mut self, p: &str, old_tree: &Tree, new_tree: &Tree) {
        let head = new_tree.get(p).cloned();
        let own = self.ix.sealed.get(p).cloned();
        if own.as_ref() == Some(&head) {
            return;
        }
        self.conflicts_found.push(Conflict {
            path: p.to_string(),
            old: hash_of(&old_tree.get(p).cloned()),
            own: own.as_ref().and_then(hash_of),
            head: hash_of(&head),
            own_known: own.is_some(),
            head_ref: self.ix.base.clone(),
        });
    }

    /// Append `conflicts_found` to `<state>/conflicts.jsonl` (synced) so a record survives the re-seal. `head_ref` is the head.
    pub(crate) fn persist_conflicts(&self, head: &str) -> Res<()> {
        if self.conflicts_found.is_empty() {
            return Ok(());
        }
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(self.state.join("conflicts.jsonl"))?;
        for c in &self.conflicts_found {
            let mut c = c.clone();
            c.head_ref = head.to_string();
            std::io::Write::write_all(&mut f, format!("{}\n", serde_json::to_string(&c)?).as_bytes())?;
        }
        sync_file(&f, true)?;
        Ok(())
    }

    // ---- atomic placement (D1-2) ----

    fn tmp_dir(&self) -> PathBuf {
        self.root.join(".weft").join("place-tmp")
    }

    fn stage_dir(&self) -> PathBuf {
        self.root.join(".weft").join("stage")
    }

    /// Put `e` at `dst` so that `dst` is always either what it was or the complete new entry: clone from the cache to a
    /// temp name under `<root>/.weft/` (same volume, ignored by the scan), set the mode, rename over `dst`.
    #[cfg(test)]
    pub(crate) fn place_atomic(&mut self, e: &Ent, dst: &Path) -> Res<()> {
        self.place_atomic_in(None, e, dst)
    }

    /// `place_atomic` with the tree `e` belongs to, which the Windows symlink copy fallback resolves a link's target in
    /// (None: the base tree).
    pub(crate) fn place_atomic_in(&mut self, tree: Option<&Tree>, e: &Ent, dst: &Path) -> Res<()> {
        if let Some(d) = dst.parent() {
            std::fs::create_dir_all(d)?;
        }
        let td = self.tmp_dir();
        std::fs::create_dir_all(&td)?;
        self.placed_n += 1;
        let tmp = td.join(format!("{}-{}", std::process::id(), self.placed_n));
        let _ = std::fs::remove_file(&tmp);
        let rel = fsx::rel_str(&self.root, dst).unwrap_or_default();
        if let Some(l) = &e.link {
            let base;
            let tree = match tree {
                Some(t) => t,
                None => {
                    base = self.tree_of(&self.ix.base).unwrap_or_default();
                    &base
                }
            };
            match fsx::place_link(tree, &self.cache, &rel, l, &tmp, self.link_copy)? {
                Some(h) => self.ix.link_copies.insert(rel, h),
                None => self.ix.link_copies.remove(&rel),
            };
        } else {
            cow_file(&cas_path(&self.cache, &e.hash), &tmp, e.mode)?;
            self.ix.link_copies.remove(&rel);
        }
        if self.kill == 5 && std::env::var("SEEDDRIVE_KILL5_RENAME").is_ok() && self.placed_n >= kill5_at() {
            crate::devtools::die_now(); // test-only: the clone is complete in place-tmp, the rename has not happened
        }
        std::fs::rename(&tmp, dst)?;
        if self.kill == 5 && std::env::var("SEEDDRIVE_KILL5_RENAME").is_err() && self.placed_n >= kill5_at() {
            crate::devtools::die_now(); // test-only: exactly kill5_at() files are in place, the rest are not
        }
        Ok(())
    }

    /// Policy B's own placement of an old-to-new diff after a staging join: every non-pending Put is cloned and renamed
    /// into place, every non-pending Rm removed. Paths under a pending path are left to `apply_head_diff`.
    pub(crate) fn place_diff_atomic(&mut self, old_tree: &Tree, new_tree: &Tree, pending: &BTreeSet<String>) -> Res<usize> {
        let mut n = 0;
        for op in diff_trees(old_tree, new_tree) {
            let p = op.path().to_string();
            if git_ignored(&p) || pending.contains(&p) || pending.iter().any(|q| p.starts_with(q.as_str())) {
                continue;
            }
            let dst = self.root.join(&p);
            match op {
                OpW::Rm { .. } => {
                    let _ = std::fs::remove_file(&dst);
                }
                OpW::Put { ent, .. } => {
                    self.place_atomic_in(Some(new_tree), &ent, &dst)?;
                    n += 1;
                }
            }
        }
        Ok(n)
    }

    /// Windows symlink copy fallback: a link entry that did not change can still need a new copy, because the file it points at
    /// did. Re-place each recorded copy whose target's hash differs in `new_tree`, unless the copy was edited locally (then it is
    /// left alone and logged) or the path has pending local changes.
    pub(crate) fn resync_link_copies(&mut self, new_tree: &Tree, pending: &BTreeSet<String>) -> Res<()> {
        if !self.link_copy {
            return Ok(());
        }
        let stale: Vec<(String, Ent)> = self
            .ix
            .link_copies
            .iter()
            .filter(|(p, _)| !pending.contains(*p))
            .filter_map(|(p, have)| {
                let e = new_tree.get(p)?;
                let (_, te) = fsx::resolve_link(new_tree, p, e.link.as_deref()?)?;
                (&te.hash != have).then(|| (p.clone(), e.clone()))
            })
            .collect();
        for (p, e) in stale {
            let dst = self.root.join(&p);
            if self.link_copies_edited(&p, &dst) {
                self.log("link_copy_edited", json!({"path": p, "note": "its target changed upstream; the locally edited copy was left alone"}));
                continue;
            }
            self.place_atomic_in(Some(new_tree), &e, &dst)?;
            if let Ok(md) = std::fs::symlink_metadata(&dst) {
                self.ix.idx.insert(p, IdxEnt { ent: e, mtime_ns: mtime_ns(&md) });
            }
        }
        Ok(())
    }

    /// Is the copy at `dst` no longer what the drive placed for the link `p`?
    fn link_copies_edited(&self, p: &str, dst: &Path) -> bool {
        self.ix.link_copies.get(p).is_some_and(|want| hash_file(dst).ok().as_ref() != Some(want))
    }

    // ---- refresh redo ----

    fn intent_path(&self) -> PathBuf {
        self.state.join("refresh.intent")
    }

    /// The interrupted refresh recorded by `refresh.intent`, if it still applies. A legacy intent (the bare head id) is
    /// read as "target head only". An intent for a refresh that already reached the index is dropped.
    fn load_redo(&mut self) -> Option<RefreshIntent> {
        let raw = std::fs::read_to_string(self.intent_path()).ok()?;
        let mut i: RefreshIntent = serde_json::from_str(&raw).unwrap_or_else(|_| RefreshIntent { heads: vec![raw.trim().to_string()], old_base: self.ix.base.clone(), old_layer: self.ix.layer.clone(), pending: self.ix.pending.iter().cloned().collect(), atomic: false });
        i.heads.retain(|h| !h.is_empty());
        if i.old_base != self.ix.base || i.heads.is_empty() {
            // the index already moved past this refresh (crash between save_index and removing the intent), or it is junk
            let _ = std::fs::remove_file(self.intent_path());
            return None;
        }
        Some(i)
    }

    /// The mesh-mock's join writes `cache/trees/<id>.json` with a plain write and trusts it on the next run, so a crash
    /// mid-write leaves a torn file that makes every later join fail to parse. It is a derived cache: drop what does not parse.
    pub(crate) fn scrub_tree_cache(&self) -> usize {
        let Ok(rd) = std::fs::read_dir(self.cache.join("trees")) else { return 0 };
        let mut n = 0;
        for e in rd.flatten() {
            let ok = std::fs::read(e.path()).ok().map(|b| serde_json::from_slice::<Tree>(&b).is_ok()).unwrap_or(false);
            if !ok && std::fs::remove_file(e.path()).is_ok() {
                self.log("tree_cache_scrubbed", json!({"file": e.file_name().to_string_lossy()}));
                n += 1;
            }
        }
        n
    }

    /// A cached target tree short-circuits the mock's join before it learns the blob locations from the manifest, so a
    /// redo that finds the tree cached (written before the crash) but the blobs not fetched fails with "no location for
    /// blob". Drop the target trees (never the base) so the redo's join re-reads their manifests.
    pub(crate) fn drop_target_trees(&self, heads: &[String], base: &str) {
        for h in heads.iter().filter(|h| h.as_str() != base) {
            let _ = std::fs::remove_file(self.cache.join("trees").join(format!("{h}.json")));
        }
    }

    /// Does the file at `rel` hold exactly `e` (symlink target or content hash)?
    fn disk_matches(&self, rel: &str, e: &Ent) -> bool {
        let p = self.root.join(rel);
        let Ok(md) = std::fs::symlink_metadata(&p) else { return false };
        match &e.link {
            Some(t) if md.is_file() => self.link_copy && self.ix.link_copies.get(rel).is_some_and(|w| hash_file(&p).ok().as_ref() == Some(w)),
            Some(t) => md.file_type().is_symlink() && std::fs::read_link(&p).map(|x| fsx::slash(&x) == t.as_str()).unwrap_or(false),
            None => md.is_file() && md.len() == e.size && hash_file(&p).map(|h| h == e.hash).unwrap_or(false),
        }
    }

    /// A file that is a strict byte prefix of `e`'s blob: what a copy interrupted by the crash leaves behind.
    fn torn_prefix_of(&self, rel: &str, e: &Ent) -> bool {
        if e.link.is_some() {
            return false;
        }
        let p = self.root.join(rel);
        let Ok(md) = std::fs::symlink_metadata(&p) else { return false };
        if !md.is_file() || md.len() >= e.size {
            return false;
        }
        let (Ok(have), Ok(blob)) = (std::fs::read(&p), std::fs::File::open(cas_path(&self.cache, &e.hash))) else { return false };
        let mut head = vec![0u8; have.len()];
        std::io::Read::read_exact(&mut { blob }, &mut head).is_ok() && head == have
    }

    /// Paths whose on-disk state the interrupted join may have produced: removed, placed (whole or torn), or deleted
    /// ahead of the copy. Content that is neither the old index content nor any target head's content is NOT in the set:
    /// that is a local edit made after the crash and must be sealed and kept.
    pub(crate) fn join_footprint(&self, old_tree: &Tree, heads: &[String], pending: &BTreeSet<String>, proven_atomic: bool) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for h in heads {
            let Ok(nt) = self.tree_of(h) else { continue }; // no tree cached: that join placed nothing
            for op in diff_trees(old_tree, &nt) {
                let p = op.path().to_string();
                if git_ignored(&p) || pending.contains(&p) || pending.iter().any(|q| p.starts_with(q.as_str())) || out.contains(&p) {
                    continue;
                }
                let on_disk = std::fs::symlink_metadata(self.root.join(&p)).is_ok();
                let cands: Vec<Option<Ent>> = heads.iter().filter_map(|k| self.tree_of(k).ok()).map(|t| t.get(&p).cloned()).collect();
                let hit = if proven_atomic {
                    // placement was atomic: a path is either untouched, complete, or removed by an applied upstream delete.
                    // A missing file at a path the heads put, or any partial file, is a user's action.
                    cands.iter().flatten().any(|c| self.disk_matches(&p, c)) || (!on_disk && cands.iter().any(|c| c.is_none()))
                } else {
                    !on_disk || cands.iter().flatten().any(|c| self.disk_matches(&p, c) || self.torn_prefix_of(&p, c))
                };
                if hit {
                    out.insert(p);
                }
            }
        }
        out
    }

    /// Make the files in `footprint` equal the final head (place or remove) and index them. Idempotent.
    pub(crate) fn settle_footprint(&mut self, footprint: &BTreeSet<String>, new_tree: &Tree, pending: &BTreeSet<String>) -> Res<()> {
        for p in footprint {
            if pending.contains(p) || pending.iter().any(|q| p.starts_with(q.as_str())) {
                continue;
            }
            let dst = self.root.join(p);
            match new_tree.get(p) {
                Some(e) => {
                    if !self.disk_matches(p, e) {
                        if let Some(d) = dst.parent() {
                            std::fs::create_dir_all(d)?;
                        }
                        self.place_atomic_in(Some(new_tree), e, &dst)?;
                    } else if e.link.is_none() {
                        fsx::set_mode(&dst, e.mode)?;
                    }
                    if let Ok(md) = std::fs::symlink_metadata(&dst) {
                        self.ix.idx.insert(p.clone(), IdxEnt { ent: e.clone(), mtime_ns: mtime_ns(&md) });
                    }
                }
                None => {
                    let _ = std::fs::remove_file(&dst);
                    self.ix.idx.remove(p);
                }
            }
        }
        Ok(())
    }

    /// The capture a refresh starts with. With no earlier attempt (`heads` empty) it is a plain full capture; on a redo
    /// it leaves the interrupted join's footprint alone. Returns (sealed layer, footprint).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn seal_before_refresh(&mut self, old_tree: &Tree, heads: &[String], recorded: &[String]) -> Res<(Option<String>, BTreeSet<String>)> {
        self.seal_before_refresh_with(old_tree, heads, recorded, false)
    }

    /// A full-scan capture whose candidates come from `src`: everything under `TreeSource`, the upper dir's paths under an overlay.
    /// `exclude` is left alone (a refresh redo's join footprint).
    pub(crate) fn scan_source(&mut self, src: &dyn ChangeSource, exclude: &BTreeSet<String>) -> Res<Option<String>> {
        let lower: BTreeSet<String> = self.ix.idx.keys().cloned().collect();
        match src.dirty(&lower)? {
            Dirty::Full => self.capture_excluding(&BTreeSet::new(), true, exclude),
            Dirty::Paths(p) => self.capture_excluding(&p, false, exclude),
        }
    }

    /// `proven_atomic`: the interrupted attempt's intent carries the `atomic` marker and this drive runs `RedoPolicy::Strict`.
    pub(crate) fn seal_before_refresh_with(&mut self, old_tree: &Tree, heads: &[String], recorded: &[String], proven_atomic: bool) -> Res<(Option<String>, BTreeSet<String>)> {
        self.seal_before_refresh_src(old_tree, heads, recorded, proven_atomic, &TreeSource)
    }

    pub(crate) fn seal_before_refresh_src(&mut self, old_tree: &Tree, heads: &[String], recorded: &[String], proven_atomic: bool, src: &dyn ChangeSource) -> Res<(Option<String>, BTreeSet<String>)> {
        let footprint = if heads.is_empty() {
            BTreeSet::new()
        } else {
            let pend: BTreeSet<String> = self.ix.pending.iter().chain(recorded.iter()).cloned().collect();
            self.join_footprint(old_tree, heads, &pend, proven_atomic)
        };
        let sealed = self.scan_source(src, &footprint)?;
        Ok((sealed, footprint))
    }

    /// Move to a newer head if there is one. Returns the timing record when it did.
    ///
    /// Redo: if `refresh.intent` survives from an interrupted attempt, the files the join already placed are not local
    /// edits, so the pre-refresh capture leaves them alone (see `join_footprint`) and they are settled afterwards.
    pub fn refresh(&mut self, g: &Gcs, force: bool) -> Res<Option<Value>> {
        self.refresh_with(g, force, &TreeSource)
    }

    /// `refresh`, with the pre-refresh seal taking its candidates from `src` (D2: the overlay upper dir).
    pub fn refresh_with(&mut self, g: &Gcs, force: bool, src: &dyn ChangeSource) -> Res<Option<Value>> {
        let t0 = Instant::now();
        let th = Instant::now();
        let Some((h, _gen)) = gcsflow::read_head(g)? else { return Ok(None) };
        let head_ms = th.elapsed().as_millis() as u64;
        let redo = self.load_redo();
        let is_redo = redo.is_some();
        if is_redo {
            self.scrub_tree_cache();
        }
        if h.head == self.ix.base && !force && redo.is_none() {
            return Ok(None);
        }
        let old = self.ix.base.clone();
        let old_tree = self.tree_of(&old)?;
        // seal local edits first, so nothing unsealed is in the way; on a redo, not what the old join put there
        let strict = self.policy.redo == RedoPolicy::Strict;
        let proven_atomic = strict && redo.as_ref().map(|r| r.atomic).unwrap_or(false);
        let (mut heads, recorded) = redo.map(|r| (r.heads, r.pending)).unwrap_or_default();
        let _ = std::fs::remove_dir_all(self.stage_dir());
        let _ = std::fs::remove_dir_all(self.tmp_dir());
        let (sealed, footprint) = self.seal_before_refresh_src(&old_tree, &heads, &recorded, proven_atomic, src)?;
        if !heads.contains(&h.head) {
            heads.push(h.head.clone());
        }
        let pending: BTreeSet<String> = self.ix.pending.union(&recorded.into_iter().collect()).cloned().collect();
        let intent = RefreshIntent { heads, old_base: old.clone(), old_layer: self.ix.layer.clone(), pending: pending.iter().cloned().collect(), atomic: strict };
        write_atomic(&self.intent_path(), &serde_json::to_vec(&intent)?, true)?;
        sync_dir(&self.state);
        if self.kill == 4 {
            let ms: u64 = std::env::var("SEEDDRIVE_KILL4_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(120);
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(ms));
                crate::devtools::die_now();
            });
        }
        if is_redo {
            self.drop_target_trees(&intent.heads, &old);
        }
        let mut skip: Vec<String> = pending.iter().cloned().collect();
        skip.push("@ignored".into());
        let tj = Instant::now();
        // strict: the mock joins into a throwaway staging dir (it fetches and verifies the blobs; its non-atomic placement
        // lands in staging, never in the tree) and the drive places the diff itself, atomically
        let out = if strict { self.stage_dir() } else { self.root.clone() };
        // the same policy and head-state file as the cold join (ADR-131 verifier policy A)
        let ver = self.verify_policy()?.ver(g)?;
        let mut j = gcsflow::join_verified(g, &self.cache, &out, &skip, 32, ver.as_ref())?;
        let join_ms = tj.elapsed().as_millis() as u64;
        let ti = Instant::now();
        let new_tree = self.tree_of(&h.head)?;
        if strict {
            self.place_diff_atomic(&old_tree, &new_tree, &pending)?;
            let _ = std::fs::remove_dir_all(self.stage_dir());
        }
        let (placed, diverged) = self.apply_head_diff(&old_tree, &new_tree, &pending)?;
        self.resync_link_copies(&new_tree, &pending)?;
        self.settle_footprint(&footprint, &new_tree, &pending)?;
        self.ix.layer = h.head.clone();
        self.ix.base = h.head.clone();
        self.ix.pending.clear();
        self.ix.sealed.clear();
        self.persist_conflicts(&h.head)?;
        self.save_index()?;
        let _ = std::fs::remove_file(self.intent_path());
        let index_ms = ti.elapsed().as_millis() as u64;
        // re-seal diverged local edits on the new head
        let mut resealed = None;
        if !diverged.is_empty() {
            resealed = self.capture(&diverged.iter().cloned().collect(), false)?;
        }
        j["head_check_ms"] = json!(head_ms);
        let v = json!({"from": old, "to": h.head, "seq": h.seq, "placed_in_index": placed, "diverged": diverged, "conflicts": self.conflicts_found, "sealed_before": sealed, "resealed": resealed,
            "redo_footprint": footprint.len(), "head_check_ms": head_ms, "join_ms": join_ms, "index_ms": index_ms, "refresh_ms": t0.elapsed().as_millis() as u64, "join": j});
        self.log("refreshed", v.clone());
        Ok(Some(v))
    }

    // ---- checks ----

    /// Kill-test verification: every expected (path, content hash) is on disk, in the index, in the cache
    /// (or the ring), and a sealed layer carries it.
    pub fn check(&self, expect: &BTreeMap<String, String>) -> Res<Value> {
        let mut layers: Vec<LayerW> = std::fs::read_dir(self.state.join("layers"))?.flatten().filter_map(|e| std::fs::read(e.path()).ok()).filter_map(|b| serde_json::from_slice(&b).ok()).collect();
        layers.sort_by_key(|l| l.meta.time);
        let in_layers: BTreeSet<(String, String)> = layers.iter().flat_map(|l| l.ops.iter()).filter_map(|o| if let OpW::Put { path, ent } = o { Some((path.clone(), ent.hash.clone())) } else { None }).collect();
        let (mut lost, mut ok) = (vec![], 0);
        for (p, want) in expect {
            let on_disk = hash_file(&self.root.join(p)).ok();
            let idx_ok = self.ix.idx.get(p).map(|e| &e.ent.hash == want).unwrap_or(false);
            let cas_ok = cas_path(&self.cache, want).exists();
            let layer_ok = in_layers.contains(&(p.clone(), want.clone())) || self.ix.base_has(p, want, &self.cache);
            if on_disk.as_deref() == Some(want) && idx_ok && cas_ok && layer_ok {
                ok += 1;
            } else {
                lost.push(json!({"path": p, "on_disk": on_disk.as_deref() == Some(want), "indexed": idx_ok, "blob_cached": cas_ok, "in_layer": layer_ok}));
            }
        }
        let mut seen = BTreeMap::new();
        for l in &layers {
            *seen.entry(serde_json::to_string(&l.ops)?).or_insert(0u32) += 1;
        }
        let dup_layers = seen.values().filter(|n| **n > 1).count();
        Ok(json!({"expected": expect.len(), "ok": ok, "lost": lost, "layers": layers.len(), "duplicate_layers": dup_layers, "index_entries": self.ix.idx.len()}))
    }
}

impl Index {
    fn base_has(&self, p: &str, want: &str, cache: &Path) -> bool {
        std::fs::read(cache.join("trees").join(format!("{}.json", self.base))).ok().and_then(|b| serde_json::from_slice::<Tree>(&b).ok()).and_then(|t| t.get(p).map(|e| e.hash == want)).unwrap_or(false)
    }
}

/// Kill point 5 (devtools only): die inside strict's place phase after this many placements (`SEEDDRIVE_KILL5_AT`, default 50).
fn kill5_at() -> u64 {
    std::env::var("SEEDDRIVE_KILL5_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(50)
}

pub fn sync_dir(p: &Path) {
    if let Ok(f) = std::fs::File::open(p) {
        let _ = sync_file(&f, true);
    }
}


#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "portable_tests.rs"]
mod portable_tests;
