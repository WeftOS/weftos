//! ADR-131 D2 round trip: overlay upper dir -> Put/Rm ops -> sealed signed layer -> bucket -> a second
//! drive -> applied onto its base tree -> merged views byte-identical (and back).
//!
//! Nothing here changes the Mac path. The seam is `ChangeSource`: it answers "what should capture look
//! at" with either the whole tree (`TreeSource`, what the Mac daemon does) or the paths an [`UpperScan`]
//! reports (`UpperSource`). Both are fed to the unchanged `Drive::capture(dirty, full)`, which stats and
//! hashes the *merged view* (`Drive::root` is the overlay mount, or any directory showing the merged
//! result), drops puts whose entry equals the index, and turns missing known paths into `Rm`. The scan
//! therefore only has to name the right paths, which is exactly what the upper directory knows.
//!
//! The publish half plays the seed controller's part for the loopback runs: it checks the layer's
//! signature and parent, writes a pack, `layers/<name>`, a delta manifest and moves `head/master` by
//! generation compare-and-swap (the production path goes through `incoming/` and the SC).
#![allow(dead_code)]

use crate::drive::{norm_mode, Drive};
use crate::overlay::{UpperFs, UpperScan};
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use weftos_seed_store::fsx::{self, cow_file};
use weftos_seed_store::common::*;
use weftos_seed_store::gcs::{gz, Gcs, Manifest, Put};
use weftos_seed_store::gcsflow::{head_set, read_head};

// ---- the seam ----

pub enum Dirty {
    /// Look at the whole tree (and every indexed path).
    Full,
    /// Look only at these paths (and anything indexed below them).
    Paths(BTreeSet<String>),
}

pub trait ChangeSource {
    /// `lower`: the paths the drive has indexed (the base the overlay sits on).
    fn dirty(&self, lower: &BTreeSet<String>) -> Res<Dirty>;
}

/// The Mac behaviour: no help from the file system, scan everything.
pub struct TreeSource;

impl ChangeSource for TreeSource {
    fn dirty(&self, _lower: &BTreeSet<String>) -> Res<Dirty> {
        Ok(Dirty::Full)
    }
}

/// The overlay behaviour: the upper directory is the change set.
pub struct UpperSource<'a> {
    fs: &'a dyn UpperFs,
    probes_ok: bool,
}

impl<'a> UpperSource<'a> {
    /// `probes_ok`: the `UpperFs` can see opaque/redirect xattrs (`overlay::XATTR_PROBES` for `RealUpper`; a
    /// fake says what it models). When false the scan is incomplete and capture falls back to the full tree scan.
    pub fn new(fs: &'a dyn UpperFs, probes_ok: bool) -> Self {
        UpperSource { fs, probes_ok }
    }
}

impl ChangeSource for UpperSource<'_> {
    fn dirty(&self, lower: &BTreeSet<String>) -> Res<Dirty> {
        if !self.probes_ok {
            return Ok(Dirty::Full);
        }
        let s = UpperScan::scan(self.fs, lower, &crate::drive::ignored)?;
        Ok(Dirty::Paths(s.ops.iter().map(|o| o.path().to_string()).collect()))
    }
}

/// `Drive::capture` with its candidates taken from `src`. Seals one layer if anything really changed.
pub fn capture_from(d: &mut Drive, src: &dyn ChangeSource) -> Res<Option<String>> {
    let lower: BTreeSet<String> = d.ix.idx.keys().cloned().collect();
    match src.dirty(&lower)? {
        Dirty::Full => d.capture(&BTreeSet::new(), true),
        Dirty::Paths(p) => d.capture(&p, false),
    }
}

// ---- comparing trees ----

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Node {
    File { mode: u32, hash: String },
    Link(String),
}

/// Every file and symlink under `root` (relative, '/'-separated) with exec-normalised mode and content hash.
/// Empty directories are not part of a drive (the store has none), so they are not listed.
pub fn tree_digest(root: &Path) -> Res<BTreeMap<String, Node>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)? {
            let p = e?.path();
            let md = std::fs::symlink_metadata(&p)?;
            let rel = fsx::rel_str(root, &p).ok_or("path outside the root")?;
            if md.file_type().is_symlink() {
                out.insert(rel, Node::Link(fsx::slash(&std::fs::read_link(&p)?)));
            } else if md.is_dir() {
                stack.push(p);
            } else {
                out.insert(rel, Node::File { mode: norm_mode(fsx::mode_of(&md)), hash: hash_file(&p)? });
            }
        }
    }
    Ok(out)
}

/// Copy a tree (files by clone/copy, symlinks, directories). Used to build a new base generation.
pub fn copy_tree(src: &Path, dst: &Path) -> Res<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let p = e?.path();
        let to = dst.join(p.file_name().ok_or("no file name")?);
        let md = std::fs::symlink_metadata(&p)?;
        if md.file_type().is_symlink() {
            fsx::symlink(&fsx::slash(&std::fs::read_link(&p)?), &to)?;
        } else if md.is_dir() {
            copy_tree(&p, &to)?;
        } else {
            cow_file(&p, &to, norm_mode(fsx::mode_of(&md)))?;
        }
    }
    Ok(())
}

// ---- the publish half (stands in for the SC on the loopback bucket) ----

pub enum SeedEnt {
    File(Vec<u8>, u32),
    Link(String),
}

fn put_new(g: &Gcs, key: &str, data: &[u8]) -> Res<bool> {
    Ok(matches!(g.put(key, data, Some(0))?, Put::Ok(_)))
}

/// One pack object holding `blobs` back to back; returns (pack bytes, where each blob is, pack name).
fn pack_blobs(blobs: &BTreeMap<String, Vec<u8>>) -> (Vec<u8>, BTreeMap<String, Loc>, String) {
    let mut data = Vec::new();
    let mut ents = vec![];
    for (h, b) in blobs {
        ents.push((h.clone(), data.len() as u64, b.len() as u64));
        data.extend_from_slice(b);
    }
    let ph = shake_bytes(&[&data]);
    (data, ents.into_iter().map(|(h, off, len)| (h, Loc { pack: ph.clone(), off, len })).collect(), ph)
}

fn put_manifest_and_head(g: &Gcs, m: &Manifest, note: &str) -> Res<Value> {
    put_new(g, &format!("manifest/{}", m.id), &gz(&serde_json::to_vec(m)?))?;
    let r = head_set(g, &m.id, None, note)?;
    if r["result"] != "swapped" {
        return err(format!("head did not move: {r}"));
    }
    Ok(r)
}

/// Publish a full tree as the first head of a (test) chain. Returns the head id (also the manifest id).
/// Files must not be empty (the pack reader ranges over single-blob packs).
pub fn publish_seed(g: &Gcs, files: &BTreeMap<String, SeedEnt>) -> Res<String> {
    let (mut tree, mut blobs) = (Tree::new(), BTreeMap::new());
    for (p, e) in files {
        match e {
            SeedEnt::File(d, mode) => {
                let h = shake_bytes(&[d]);
                tree.insert(p.clone(), Ent { mode: norm_mode(*mode), size: d.len() as u64, hash: h.clone(), link: None });
                blobs.entry(h).or_insert_with(|| d.clone());
            }
            SeedEnt::Link(t) => {
                tree.insert(p.clone(), Ent { mode: 0o777, size: t.len() as u64, hash: String::new(), link: Some(t.clone()) });
            }
        }
    }
    let id = shake_bytes(&[b"d2rt-seed", &serde_json::to_vec(&tree)?]);
    let (data, locs, ph) = pack_blobs(&blobs);
    let mut psize = BTreeMap::new();
    if !data.is_empty() {
        put_new(g, &format!("packs/{ph}"), &data)?;
        psize.insert(ph, data.len() as u64);
    }
    let m = Manifest { v: 1, id: id.clone(), kind: "full".into(), parent: None, tree, ops: vec![], locs, psize };
    put_manifest_and_head(g, &m, "d2rt seed")?;
    Ok(id)
}

/// Hex public key of the drive's device key (state/key holds the secret).
pub fn device_pubkey(state: &Path) -> Res<String> {
    let raw = std::fs::read_to_string(state.join("key"))?;
    let sk: [u8; 32] = unhex(raw.trim()).and_then(|v| v.try_into().ok()).ok_or("bad key file")?;
    Ok(hex(&SigningKey::from_bytes(&sk).verifying_key().to_bytes()))
}

fn cas_file(cache: &Path, h: &str) -> PathBuf {
    cache.join("cas").join(&h[..2]).join(&h[2..])
}

/// Verify a sealed layer (name = hash of content, device signature, parent = current head), upload its blobs,
/// the layer and a delta manifest, then move the head. Idempotent for the immutable objects.
pub fn publish_layer(g: &Gcs, cache: &Path, l: &LayerW, pubkey_hex: &str) -> Res<Value> {
    verify_layer(l, pubkey_hex)?;
    let (h, _) = read_head(g)?.ok_or("no head to publish over")?;
    if l.parents.first() != Some(&h.head) {
        return err(format!("layer parent {:?} is not the head {}: refresh and re-seal", l.parents, h.head));
    }
    let mut blobs = BTreeMap::new();
    for op in &l.ops {
        if let OpW::Put { ent, .. } = op {
            if ent.link.is_none() && !ent.hash.is_empty() && !blobs.contains_key(&ent.hash) {
                let d = std::fs::read(cas_file(cache, &ent.hash))?;
                if shake_bytes(&[&d]) != ent.hash {
                    return err(format!("blob {} fails its hash", ent.hash));
                }
                blobs.insert(ent.hash.clone(), d);
            }
        }
    }
    let (data, locs, ph) = pack_blobs(&blobs);
    let mut psize = BTreeMap::new();
    if !data.is_empty() {
        put_new(g, &format!("packs/{ph}"), &data)?;
        psize.insert(ph, data.len() as u64);
    }
    put_new(g, &format!("layers/{}", l.name), &serde_json::to_vec(l)?)?;
    let m = Manifest { v: 1, id: l.name.clone(), kind: "delta".into(), parent: Some(h.head.clone()), tree: Tree::new(), ops: l.ops.clone(), locs, psize };
    let r = put_manifest_and_head(g, &m, "d2rt layer")?;
    Ok(json!({"head": l.name, "parent": h.head, "ops": l.ops.len(), "blobs": blobs.len(), "pack_bytes": data.len(), "seq": r["seq"]}))
}

// ---- one side of the round trip ----

/// A Linux-style drive: `drive.root` is the merged view, `lower` the current read-only base generation.
pub struct Side {
    pub drive: Drive,
    pub dir: PathBuf,
    pub lower: PathBuf,
    pub generation: u32,
}

impl Side {
    /// First start: join the head into the merged view and make base generation 0 from it.
    pub fn join(g: &Gcs, dir: &Path, machine: &str) -> Res<Side> {
        let mut drive = Drive::open(&dir.join("merged"), &dir.join("state"), machine, false)?;
        drive.cold_join(g)?;
        let lower = dir.join("lower-0");
        copy_tree(&drive.root, &lower)?;
        Ok(Side { drive, dir: dir.to_path_buf(), lower, generation: 0 })
    }

    /// Seal from the upper directory. `probes_ok` as in [`UpperSource::new`].
    pub fn seal(&mut self, up: &dyn UpperFs, probes_ok: bool) -> Res<Option<String>> {
        capture_from(&mut self.drive, &UpperSource::new(up, probes_ok))
    }

    pub fn publish(&self, g: &Gcs, layer: &str) -> Res<Value> {
        let l: LayerW = serde_json::from_slice(&std::fs::read(self.drive.state.join("layers").join(format!("{layer}.json")))?)?;
        publish_layer(g, &self.drive.cache, &l, &device_pubkey(&self.drive.state)?)
    }

    pub fn refresh(&mut self, g: &Gcs) -> Res<Option<Value>> {
        self.drive.refresh(g, false)
    }

    /// Refresh with the pre-refresh seal fed from the upper dir (not a full tree scan).
    pub fn refresh_upper(&mut self, g: &Gcs, up: &dyn UpperFs, probes_ok: bool) -> Res<Option<Value>> {
        self.drive.refresh_with(g, false, &UpperSource::new(up, probes_ok))
    }

    /// Crash recovery with the rescan fed from the upper dir.
    pub fn recover_upper(&mut self, g: Option<&Gcs>, up: &dyn UpperFs, probes_ok: bool) -> Res<Value> {
        self.drive.recover_with(g, &UpperSource::new(up, probes_ok))
    }

    /// After a refresh: every sealed change is in the head, so the upper is merged away. Refuses when the upper
    /// still holds something unsealed. Builds the next base generation from the merged view and returns it; the
    /// caller clears the (now redundant) upper and remounts on it.
    pub fn rebase(&mut self, up: &dyn UpperFs, probes_ok: bool) -> Res<PathBuf> {
        if self.seal(up, probes_ok)?.is_some() || !self.drive.ix.pending.is_empty() {
            return err("upper holds changes the head does not carry: seal, publish and refresh first");
        }
        self.generation += 1;
        let next = self.dir.join(format!("lower-{}", self.generation));
        copy_tree(&self.drive.root, &next)?;
        self.lower = next.clone();
        Ok(next)
    }
}

// the D2 overlay round trips need real symlinks, exec bits and overlay labels: unix only
#[cfg(all(test, unix))]
#[path = "overlay_rt_tests.rs"]
mod tests;
