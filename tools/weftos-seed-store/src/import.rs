//! ADR-131 D5: import a git worktree into a seed chain as a signed head.
//!
//! What is published: every path git lists as tracked or untracked-but-not-ignored (`git ls-files --cached --others
//! --exclude-standard`), with the working-tree content (so uncommitted edits are included); tracked files deleted in the
//! working tree are left out. No ignore heuristics of our own: build and cache output is skipped because git ignores it.
//! A small deny list keeps obvious secrets (`.env*`, private keys) out and reports them. Gitlinks (submodules) are skipped.
//! Modes follow git: 0o755 if any execute bit is set, else 0o644; symlinks are carried as links.
//!
//! Format: the drive's existing one. Blobs are SHAKE-256 named; blobs under `PACK_SMALL` are packed together in path
//! order into packs of about `PACK_TARGET` (so a directory tends to share packs), bigger ones are their own pack.
//! `manifest/<id>` is the gzipped JSON `Manifest` (`full` on the first import, `delta` over the previous head after that),
//! `layers/<id>` the signed layer, `manifest/<id>.sig` (Ed25519) and `.sig2` (Ed25519 + ML-DSA-65), and `head/master`
//! moved by generation compare-and-swap, signed by the process signer.
//!
//! Incremental: a local state file remembers the last head, its tree and where every blob lives. The next import
//! uploads only blobs it has never uploaded and writes a delta manifest. If the bucket head is not the remembered one,
//! the import falls back to a full manifest (correct, just not incremental).
use crate::common::*;
use crate::gcs::*;
use crate::gcsflow::{cas_head, pkey, put_new, read_head};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

#[derive(Serialize, Deserialize, Default)]
pub struct ImportState {
    pub head: Option<String>,
    pub tree: Tree,
    pub locs: BTreeMap<String, Loc>,
    pub psize: BTreeMap<String, u64>,
}

pub struct Opts<'a> {
    pub worktree: &'a Path,
    pub state: &'a Path,
    pub message: &'a str,
    pub threads: usize,
    pub dry_run: bool,
}

fn denied(path: &str) -> bool {
    let b = path.rsplit('/').next().unwrap_or(path);
    b == ".env" || (b.starts_with(".env.") && !b.ends_with(".example") && !b.ends_with(".sample"))
        || b.ends_with(".pem") || b.ends_with(".p12") || b.ends_with(".pfx")
        || b.starts_with("id_rsa") || b.starts_with("id_ed25519") || b.starts_with("id_ecdsa")
        || b == "credentials.json" || b.ends_with(".tfstate") || b.ends_with(".tfvars")
}

/// The paths to publish, as git sees them (NUL-separated, so any file name works).
pub fn git_paths(wt: &Path) -> Res<Vec<String>> {
    let o = std::process::Command::new("git").arg("-C").arg(wt).args(["ls-files", "-z", "--cached", "--others", "--exclude-standard"]).output()?;
    if !o.status.success() {
        return err(format!("git ls-files: {}", String::from_utf8_lossy(&o.stderr)));
    }
    let mut v: Vec<String> = o.stdout.split(|b| *b == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
    v.sort();
    v.dedup();
    Ok(v)
}

pub fn tree_digest(t: &Tree) -> String {
    let mut s = Vec::new();
    for (p, e) in t {
        s.extend_from_slice(format!("{p}\0{:o}\0{}\0{}\n", e.mode, e.hash, e.link.as_deref().unwrap_or("")).as_bytes());
    }
    shake_bytes(&[&s])
}

pub fn import(g: &Gcs, o: &Opts) -> Res<Value> {
    let t0 = Instant::now();
    let st: ImportState = std::fs::read(o.state).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let paths = git_paths(o.worktree)?;
    // 1. walk and hash (parallel)
    let tw = Instant::now();
    let (mut skipped_secret, mut skipped_other) = (Vec::new(), 0usize);
    let mut todo = Vec::new();
    for p in paths {
        if denied(&p) {
            skipped_secret.push(p);
            continue;
        }
        todo.push(p);
    }
    let scanned: Vec<Option<(String, Ent)>> = crate::gcsflow::pool(o.threads).install(|| {
        todo.par_iter().map(|p| {
            let fp = o.worktree.join(p);
            let md = std::fs::symlink_metadata(&fp).ok()?;
            if md.file_type().is_symlink() {
                let l = std::fs::read_link(&fp).ok()?.to_string_lossy().into_owned();
                return Some((p.clone(), Ent { mode: 0o120000, size: l.len() as u64, hash: String::new(), link: Some(l) }));
            }
            if !md.is_file() {
                return None; // deleted in the work tree, a gitlink (submodule) or something special
            }
            let mode = if md.permissions().mode() & 0o111 != 0 { 0o755 } else { 0o644 };
            let hash = hash_file(&fp).ok()?;
            Some((p.clone(), Ent { mode, size: md.len(), hash, link: None }))
        }).collect()
    });
    let mut tree = Tree::new();
    for s in scanned {
        match s {
            Some((p, e)) => {
                tree.insert(p, e);
            }
            None => skipped_other += 1,
        }
    }
    let walk_ms = tw.elapsed().as_millis() as u64;
    // 2. the bucket head decides full or delta
    let cur = read_head(g)?;
    let parent = cur.as_ref().map(|(h, _)| h.head.clone());
    let incremental = st.head.is_some() && st.head == parent;
    let mut locs_all = if incremental { st.locs.clone() } else { BTreeMap::new() };
    let mut psize_all = if incremental { st.psize.clone() } else { BTreeMap::new() };
    // 3. new blobs: by path order, small ones into packs, big ones alone
    let mut seen = BTreeSet::new();
    let mut new_blobs: Vec<(&str, &Ent)> = Vec::new();
    for (p, e) in &tree {
        if e.link.is_none() && !locs_all.contains_key(&e.hash) && seen.insert(e.hash.clone()) {
            new_blobs.push((p.as_str(), e));
        }
    }
    let mut packs: Vec<(Vec<(String, String)>, bool)> = Vec::new(); // ((path, hash) members, is_big)
    let mut cur_pack: Vec<(String, String)> = Vec::new();
    let mut cur_sz = 0u64;
    for (p, e) in &new_blobs {
        if e.size >= PACK_SMALL {
            packs.push((vec![(p.to_string(), e.hash.clone())], true));
            continue;
        }
        cur_pack.push((p.to_string(), e.hash.clone()));
        cur_sz += e.size;
        if cur_sz >= PACK_TARGET {
            packs.push((std::mem::take(&mut cur_pack), false));
            cur_sz = 0;
        }
    }
    if !cur_pack.is_empty() {
        packs.push((cur_pack, false));
    }
    let tu = Instant::now();
    let (up_bytes, up_objs, already) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let built: Vec<Res<(String, u64, Vec<(String, Loc)>)>> = crate::gcsflow::pool(o.threads).install(|| {
        packs.par_iter().map(|(members, big)| {
            let mut body = Vec::new();
            let mut offs = Vec::new();
            for (p, h) in members {
                let b = std::fs::read(o.worktree.join(p))?;
                if shake_bytes(&[&b]) != *h {
                    return err(format!("{p} changed while importing; rerun"));
                }
                offs.push((h.clone(), body.len() as u64, b.len() as u64));
                body.extend_from_slice(&b);
            }
            let ph = if *big { members[0].1.clone() } else { shake_bytes(&[&body]) };
            if !o.dry_run {
                if put_new(g, &pkey(&ph), &body)? {
                    up_bytes.fetch_add(body.len() as u64, Relaxed);
                    up_objs.fetch_add(1, Relaxed);
                } else {
                    already.fetch_add(1, Relaxed);
                }
            }
            Ok((ph.clone(), body.len() as u64, offs.into_iter().map(|(h, off, len)| (h, Loc { pack: ph.clone(), off, len })).collect()))
        }).collect()
    });
    let (mut small_packs, mut big_packs, mut small_files) = (0usize, 0usize, 0usize);
    for (r, (members, big)) in built.into_iter().zip(&packs) {
        let (ph, sz, ls) = r?;
        if *big { big_packs += 1 } else { small_packs += 1; small_files += members.len() }
        psize_all.insert(ph, sz);
        locs_all.extend(ls);
    }
    let upload_ms = tu.elapsed().as_millis() as u64;
    // 4. layer + manifest
    let ops = if incremental { diff_trees(&st.tree, &tree) } else { tree.iter().map(|(p, e)| OpW::Put { path: p.clone(), ent: e.clone() }).collect() };
    if incremental && ops.is_empty() {
        return Ok(json!({"result": "unchanged", "head": parent, "files": tree.len(), "walk_ms": walk_ms, "wall_ms": t0.elapsed().as_millis() as u64}));
    }
    let signer = crate::head::signer().ok_or("no signer: pass --head-key (and --mldsa-key for v2)")?;
    let meta = MetaW { author: "rupro-importer".into(), email: "importer@weftos.invalid".into(), time: (now_ms() / 1000) as i64, message: o.message.to_string(), machine: "rupro-importer".into(), role: "import".into(), wave: 0 };
    let l = sign_layer(&signer.ed, "rupro-importer", parent.iter().cloned().collect(), meta, ops);
    let used: BTreeSet<&String> = if incremental {
        l.ops.iter().filter_map(|op| if let OpW::Put { ent, .. } = op { (ent.link.is_none()).then_some(&ent.hash) } else { None }).collect()
    } else {
        tree.values().filter(|e| e.link.is_none()).map(|e| &e.hash).collect()
    };
    let locs: BTreeMap<String, Loc> = used.iter().map(|h| ((*h).clone(), locs_all[*h].clone())).collect();
    let psize: BTreeMap<String, u64> = locs.values().map(|lc| (lc.pack.clone(), psize_all[&lc.pack])).collect();
    let m = if incremental {
        Manifest { v: 1, id: l.name.clone(), kind: "delta".into(), parent: parent.clone(), tree: Tree::new(), ops: l.ops.clone(), locs, psize }
    } else {
        Manifest { v: 1, id: l.name.clone(), kind: "full".into(), parent: parent.clone(), tree: tree.clone(), ops: vec![], locs, psize }
    };
    let mf = gz(&serde_json::to_vec(&m)?);
    let mut res = json!({
        "mode": if incremental { "delta" } else { "full" }, "layer": l.name, "parent": parent, "files": tree.len(),
        "ops": l.ops.len(), "tree_digest": tree_digest(&tree), "bytes_total": tree.values().map(|e| e.size).sum::<u64>(),
        "new_blobs": new_blobs.len(), "packs_new": packs.len(), "small_packs": small_packs, "small_files_packed": small_files, "big_packs": big_packs,
        "uploaded_objects": up_objs.load(Relaxed), "uploaded_pack_bytes": up_bytes.load(Relaxed), "packs_already_present": already.load(Relaxed),
        "manifest_gz_bytes": mf.len(), "skipped_secret": skipped_secret, "skipped_other": skipped_other,
        "walk_ms": walk_ms, "upload_ms": upload_ms,
    });
    if o.dry_run {
        res["dry_run"] = json!(true);
        return Ok(res);
    }
    let ts = Instant::now();
    // the reader pins fingerprints and fetches the public keys from keys/ (create-only: an existing key is left alone)
    put_new(g, crate::pq::ED_PUB_KEY, hex(&signer.ed.verifying_key().to_bytes()).as_bytes())?;
    if let Some(k) = &signer.ml {
        put_new(g, crate::pq::ML_PUB_KEY, hex(k.verifying_key().as_bytes()).as_bytes())?;
    }
    put_new(g, &format!("layers/{}", l.name), &serde_json::to_vec(&l)?)?;
    put_new(g, &format!("manifest/{}", l.name), &mf)?;
    put_new(g, &format!("manifest/{}.sig", l.name), &crate::sc::sign_manifest(&signer.ed, &l.name, &mf))?;
    if signer.ml.is_some() {
        put_new(g, &format!("manifest/{}.sig2", l.name), &crate::sc::sign_manifest_v2(signer, &l.name, &mf)?)?;
    }
    let cas = cas_head(g, &l.name, &mf, cur.as_ref().map(|(_, gen)| *gen).or(Some(0)), &format!("import {}", o.message))?;
    res["meta_ms"] = json!(ts.elapsed().as_millis() as u64);
    if cas["result"] != "swapped" {
        res["head_cas"] = cas;
        return err(format!("head moved during the import: {res}"));
    }
    res["head_cas"] = cas;
    let ns = ImportState { head: Some(l.name.clone()), tree, locs: locs_all, psize: psize_all };
    if let Some(d) = o.state.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = o.state.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(&ns)?)?;
    std::fs::rename(&tmp, o.state)?;
    res["wall_ms"] = json!(t0.elapsed().as_millis() as u64);
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn deny_list() {
        for p in [".env", "a/.env.local", "k/server.pem", "id_rsa", "x/id_ed25519.pub", "infra/terraform.tfstate", "prod.tfvars"] {
            assert!(denied(p), "{p}");
        }
        for p in [".env.example", "src/env.rs", "README.md", "a/.envrc.sample", "keys.md"] {
            assert!(!denied(p), "{p}");
        }
    }
    #[test]
    fn digest_changes_with_mode() {
        let mut t = Tree::new();
        t.insert("a".into(), Ent { mode: 0o644, size: 1, hash: "h".into(), link: None });
        let d1 = tree_digest(&t);
        t.get_mut("a").unwrap().mode = 0o755;
        assert_ne!(d1, tree_digest(&t));
    }
}
