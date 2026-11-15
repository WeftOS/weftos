//! ADR-130 gate 3 flows: publish a mesh head to the GCS seed bucket, join from it, verify, measure.
use crate::common::*;
use crate::gcs::*;
use crate::s3::S3;
use rayon::prelude::*;
use serde_json::{json, Value};
use sha1::{Digest as _, Sha1};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Instant;

pub(crate) fn pool(n: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new().num_threads(n).build().unwrap()
}

pub(crate) fn ms(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}

pub(crate) fn pkey(h: &str) -> String {
    format!("packs/{h}")
}

/// meshd, read only: layers, trees and blob locations.
pub struct Srv {
    pub url: String,
    pub machine: String,
}

impl Srv {
    fn get(&self, path: &str) -> Res<Value> {
        let r = ureq::get(&format!("{}{path}", self.url)).set("X-Mesh-Machine", &self.machine).timeout(std::time::Duration::from_secs(900)).call().map_err(|e| format!("GET {path}: {e}"))?;
        Ok(r.into_json()?)
    }
    fn post(&self, path: &str, body: &Value) -> Res<Value> {
        let r = ureq::post(&format!("{}{path}", self.url)).set("X-Mesh-Machine", &self.machine).timeout(std::time::Duration::from_secs(900)).send_bytes(body.to_string().as_bytes()).map_err(|e| format!("POST {path}: {e}"))?;
        Ok(r.into_json()?)
    }
}

/// Create-if-absent (a 412 means someone already wrote the same content-named object: success).
pub(crate) fn put_new(g: &Gcs, key: &str, data: &[u8]) -> Res<bool> {
    Ok(matches!(g.put(key, data, Some(0))?, Put::Ok(_)))
}

pub fn read_head(g: &Gcs) -> Res<Option<(HeadDoc, i64)>> {
    Ok(match g.get(HEAD_KEY, None)? {
        Some((d, gen)) => Some((serde_json::from_slice(&d)?, gen)),
        None => None,
    })
}

/// Write head/master by generation compare-and-swap. `expect`: None = the current generation, as just read.
pub(crate) fn cas_head(g: &Gcs, id: &str, mf_gz: &[u8], expect: Option<i64>, note: &str) -> Res<Value> {
    let cur = read_head(g)?;
    let (seq, cur_gen) = cur.as_ref().map(|(h, gen)| (h.seq + 1, *gen)).unwrap_or((1, 0));
    let want = expect.unwrap_or(cur_gen);
    let mut doc = HeadDoc { v: 1, head: id.to_string(), manifest: format!("manifest/{id}"), manifest_sha: shake_bytes(&[mf_gz]), manifest_bytes: mf_gz.len() as u64, seq, published_ms: now_ms() as u64, note: note.to_string(), prev_manifest_id: cur.as_ref().map(|(h, _)| h.head.clone()), ..Default::default() };
    if let Some(k) = crate::head::signer() {
        crate::head::sign_head(&mut doc, k);
    }
    let t = Instant::now();
    Ok(match g.put(HEAD_KEY, &serde_json::to_vec(&doc)?, Some(want))? {
        Put::Ok(gen) => json!({"result": "swapped", "head": id, "if_generation_match": want, "new_generation": gen, "seq": seq, "ms": ms(t)}),
        Put::Precondition => json!({"result": "412 precondition failed", "head": id, "if_generation_match": want, "current_generation": cur_gen, "ms": ms(t)}),
    })
}

pub fn latest_main(srv: &Srv) -> Res<String> {
    let v = srv.get("/v1/layers")?;
    let mut best: Option<(i64, String)> = None;
    for l in v["layers"].as_array().ok_or("layers")? {
        if l["role"] == "main" && l["machine"] == "integrator" {
            let t = l["time"].as_i64().unwrap_or(0);
            if best.as_ref().map(|b| t > b.0).unwrap_or(true) {
                best = Some((t, l["name"].as_str().unwrap().to_string()));
            }
        }
    }
    Ok(best.ok_or("no integrator main layer")?.1)
}

enum Task {
    Pack(String),                          // existing RustFS pack, copied as is
    Big(String, u64),                      // loose blob >= PACK_SMALL, its own object
    Repack(Vec<(String, u64)>),            // loose small blobs, packed into a new 8 MiB pack
}

/// Publish `head` (a layer name known to meshd) and its lineage, packs and manifest; then move head/master.
pub fn publish(srv: &Srv, s3: &S3, g: &Gcs, head: &str, threads: usize, expect: Option<i64>, note: &str) -> Res<Value> {
    let t0 = Instant::now();
    let mut phases = serde_json::Map::new();
    // lineage: first-parent chain
    let t = Instant::now();
    let mut chain: Vec<(String, Vec<u8>)> = Vec::new();
    let mut cur = Some(head.to_string());
    while let Some(n) = cur {
        let v = srv.get(&format!("/v1/layer/{n}"))?;
        cur = v["parents"][0].as_str().map(String::from);
        chain.push((n, serde_json::to_vec(&v)?));
    }
    let tree: Tree = serde_json::from_value(srv.get(&format!("/v1/tree/{head}"))?["files"].clone())?;
    phases.insert("meshd_read_ms".into(), json!(ms(t)));
    // where does each blob live
    let t = Instant::now();
    let mut want: BTreeMap<String, u64> = BTreeMap::new();
    for e in tree.values() {
        if e.link.is_none() && !e.hash.is_empty() {
            want.insert(e.hash.clone(), e.size);
        }
    }
    let hashes: Vec<&String> = want.keys().collect();
    let mut packed: BTreeMap<String, Loc> = BTreeMap::new();
    for ch in hashes.chunks(20000) {
        let v = srv.post("/v1/locate", &json!({"hashes": ch}))?;
        packed.extend(serde_json::from_value::<BTreeMap<String, Loc>>(v["packed"].clone())?);
    }
    let mut tasks: Vec<Task> = packed.values().map(|l| l.pack.clone()).collect::<BTreeSet<_>>().into_iter().map(Task::Pack).collect();
    let mut small: Vec<(String, u64)> = Vec::new();
    for (h, sz) in &want {
        if packed.contains_key(h) {
            continue;
        }
        if *sz < PACK_SMALL { small.push((h.clone(), *sz)) } else { tasks.push(Task::Big(h.clone(), *sz)) }
    }
    let mut group: Vec<(String, u64)> = Vec::new();
    let mut gsz = 0;
    for (h, l) in small {
        if gsz + l > PACK_TARGET && !group.is_empty() {
            tasks.push(Task::Repack(std::mem::take(&mut group)));
            gsz = 0;
        }
        gsz += l;
        group.push((h, l));
    }
    if !group.is_empty() {
        tasks.push(Task::Repack(group));
    }
    let n_exist = tasks.iter().filter(|x| matches!(x, Task::Pack(_))).count();
    let n_big = tasks.iter().filter(|x| matches!(x, Task::Big(..))).count();
    let n_repack = tasks.iter().filter(|x| matches!(x, Task::Repack(_))).count();
    phases.insert("locate_ms".into(), json!(ms(t)));
    // copy RustFS -> GCS
    let t = Instant::now();
    let copied = AtomicU64::new(0);
    let skipped = AtomicU64::new(0);
    let src_bytes = AtomicU64::new(0);
    let r: Res<Vec<(BTreeMap<String, Loc>, BTreeMap<String, u64>)>> = pool(threads).install(|| {
        tasks
            .par_iter()
            .map(|task| {
                let mut locs = BTreeMap::new();
                let mut ps = BTreeMap::new();
                match task {
                    Task::Pack(p) => {
                        if let Some((sz, _)) = g.head(&pkey(p))? {
                            ps.insert(p.clone(), sz);
                            skipped.fetch_add(1, Relaxed);
                        } else {
                            let data = s3.get_pack(p, None)?;
                            src_bytes.fetch_add(data.len() as u64, Relaxed);
                            if &shake_bytes(&[&data]) != p {
                                return err(format!("pack {p} fails its hash"));
                            }
                            put_new(g, &pkey(p), &data)?;
                            ps.insert(p.clone(), data.len() as u64);
                            copied.fetch_add(1, Relaxed);
                        }
                    }
                    Task::Big(h, sz) => {
                        locs.insert(h.clone(), Loc { pack: h.clone(), off: 0, len: *sz });
                        ps.insert(h.clone(), *sz);
                        if g.head(&pkey(h))?.is_some() {
                            skipped.fetch_add(1, Relaxed);
                        } else {
                            let data = s3.get_blob(h)?;
                            src_bytes.fetch_add(data.len() as u64, Relaxed);
                            if &shake_bytes(&[&data]) != h {
                                return err(format!("blob {h} fails its hash"));
                            }
                            put_new(g, &pkey(h), &data)?;
                            copied.fetch_add(1, Relaxed);
                        }
                    }
                    Task::Repack(items) => {
                        let mut data = Vec::new();
                        let mut ents = Vec::new();
                        for (h, _) in items {
                            let b = s3.get_blob(h)?;
                            src_bytes.fetch_add(b.len() as u64, Relaxed);
                            if &shake_bytes(&[&b]) != h {
                                return err(format!("blob {h} fails its hash"));
                            }
                            ents.push((h.clone(), data.len() as u64, b.len() as u64));
                            data.extend(b);
                        }
                        let ph = shake_bytes(&[&data]);
                        for (h, off, len) in ents {
                            locs.insert(h, Loc { pack: ph.clone(), off, len });
                        }
                        ps.insert(ph.clone(), data.len() as u64);
                        if put_new(g, &pkey(&ph), &data)? { copied.fetch_add(1, Relaxed); } else { skipped.fetch_add(1, Relaxed); }
                    }
                }
                Ok((locs, ps))
            })
            .collect()
    });
    let mut locs = packed.clone();
    let mut psize = BTreeMap::new();
    for (l, p) in r? {
        locs.extend(l);
        psize.extend(p);
    }
    phases.insert("blobs_copy_ms".into(), json!(ms(t)));
    // layers
    let t = Instant::now();
    let lw = pool(threads.min(16)).install(|| -> Res<usize> {
        let n: Vec<bool> = chain.par_iter().map(|(n, d)| put_new(g, &format!("layers/{n}"), d)).collect::<Res<Vec<_>>>()?;
        Ok(n.into_iter().filter(|x| *x).count())
    })?;
    phases.insert("layers_ms".into(), json!(ms(t)));
    // manifest, then head
    let t = Instant::now();
    let tree_files = tree.len();
    let m = Manifest { v: 1, id: head.to_string(), kind: "full".into(), parent: None, tree, ops: Vec::new(), locs, psize };
    let raw = serde_json::to_vec(&m)?;
    let mf = gz(&raw);
    let mf_new = put_new(g, &format!("manifest/{head}"), &mf)?;
    phases.insert("manifest_ms".into(), json!(ms(t)));
    let cas = cas_head(g, head, &mf, expect, note)?;
    let wall = ms(t0);
    let up = UP.load(Relaxed);
    Ok(json!({
        "head": head, "tree_files": tree_files, "unique_blobs": want.len(), "lineage_layers": chain.len(), "lineage_new": lw,
        "packs_existing": n_exist, "blobs_big": n_big, "packs_repacked": n_repack,
        "objects_copied": copied.load(Relaxed), "objects_already_present": skipped.load(Relaxed),
        "manifest_raw_bytes": raw.len(), "manifest_gz_bytes": mf.len(), "manifest_new": mf_new,
        "source_bytes": src_bytes.load(Relaxed), "gcs_bytes_up": up, "gcs_puts": PUTS.load(Relaxed), "gcs_calls": CALLS.load(Relaxed),
        "wall_ms": wall, "up_mb_per_s": (up as f64 / 1e6) / (wall as f64 / 1000.0),
        "phases": phases, "head_cas": cas,
    }))
}

/// Move head/master to an already published manifest, with a generation precondition (default: the current one).
pub fn head_set(g: &Gcs, id: &str, expect: Option<i64>, note: &str) -> Res<Value> {
    let (mf, _) = g.get(&format!("manifest/{id}"), None)?.ok_or("manifest not found")?;
    cas_head(g, id, &mf, expect, note)
}

/// A tiny synthetic layer over the current head (two small files), published as a delta manifest;
/// head/master then moves to it. Signed with a throwaway key; it exists only in the bucket.
pub fn publish_synth(g: &Gcs, tag: &str, expect: Option<i64>) -> Res<Value> {
    use ed25519_dalek::SigningKey;
    let t0 = Instant::now();
    let (h, _) = read_head(g)?.ok_or("no head")?;
    let parent = h.head.clone();
    let mut data = Vec::new();
    let mut ops = Vec::new();
    let mut locs = BTreeMap::new();
    for (i, size) in [4096usize, 1024].iter().enumerate() {
        let body: Vec<u8> = (0..*size).map(|k| (k as u64).wrapping_mul(31).wrapping_add(now_ms() as u64 + i as u64) as u8).collect();
        let hash = shake_bytes(&[&body]);
        locs.insert(hash.clone(), (data.len() as u64, body.len() as u64));
        ops.push(OpW::Put { path: format!("spike/gate3-{tag}-{i}.bin"), ent: Ent { mode: 0o644, size: *size as u64, hash, link: None } });
        data.extend(body);
    }
    let ph = shake_bytes(&[&data]);
    let key = SigningKey::from_bytes(&[7u8; 32]);
    let meta = MetaW { author: "gate3".into(), email: "gate3@weftos.invalid".into(), time: (now_ms() / 1000) as i64, message: format!("gate 3 synthetic layer {tag}"), machine: "gate3-synthetic".into(), role: "synthetic".into(), wave: 0 };
    let l = sign_layer(&key, "gate3-synthetic", vec![parent.clone()], meta, ops);
    put_new(g, &pkey(&ph), &data)?;
    put_new(g, &format!("layers/{}", l.name), &serde_json::to_vec(&l)?)?;
    let m = Manifest {
        v: 1, id: l.name.clone(), kind: "delta".into(), parent: Some(parent.clone()), tree: Tree::new(), ops: l.ops.clone(),
        locs: locs.into_iter().map(|(h, (off, len))| (h, Loc { pack: ph.clone(), off, len })).collect(),
        psize: [(ph.clone(), data.len() as u64)].into(),
    };
    let mf = gz(&serde_json::to_vec(&m)?);
    put_new(g, &format!("manifest/{}", l.name), &mf)?;
    let cas = cas_head(g, &l.name, &mf, expect, &format!("synthetic gate 3 layer over {}", &parent[..12]))?;
    Ok(json!({"layer": l.name, "parent": parent, "pack": ph, "pack_bytes": data.len(), "manifest_gz_bytes": mf.len(), "head_cas": cas, "wall_ms": ms(t0), "gcs_bytes_up": UP.load(Relaxed)}))
}

// ---- join ----

pub(crate) fn cas_path(cache: &Path, h: &str) -> PathBuf {
    cache.join("cas").join(&h[..2]).join(&h[2..])
}

/// Signature, head binding, parse and lineage of one manifest.
pub fn check_manifest(g: &Gcs, id: &str, o: &crate::metacache::Obj, ver: Option<&crate::sc::Ver>, head_sha: Option<&str>, suite: &mut &'static str, sig_ms: &mut u64) -> Res<Manifest> {
    let mf = &o.mf;
    if let Some(v) = ver {
        // after the cutover only a v2 dual signature (`.sig2`) counts; before it, `.sig2` is preferred, `.sig` accepted
        let ts = Instant::now();
        let pq = v.pq_required();
        let sg = o.sig.as_deref().ok_or_else(|| format!("manifest {id} has no signature"))?;
        v.verify_manifest_v(id, mf, sg, pq).map_err(|e| format!("manifest {}: {e}", &id[..12]))?;
        *suite = if serde_json::from_slice::<Value>(sg).map(|d| d["v"] == 2).unwrap_or(false) { "ed25519+ml-dsa-65/v2" } else { "ed25519" };
        *sig_ms = ms(ts);
        // the head names its manifest's hash too (signed); a validly signed manifest that is not that one is refused
        if head_sha.is_some_and(|h| h != shake_bytes(&[mf])) {
            return err(format!("manifest {}: not the manifest the head signed (manifest_sha differs)", &id[..12]));
        }
    }
    let m: Manifest = serde_json::from_slice(&gunzip(mf).map_err(|_| format!("manifest {}: not gzip", &id[..12]))?).map_err(|_| format!("manifest {}: malformed", &id[..12]))?;
    if let Some(v) = ver.filter(|v| v.lineage) {
        v.check_lineage(g, id, &m)?;
    }
    Ok(m)
}

/// The composed tree at `id` (cached composed trees first), plus the blob locations learned on the way.
fn load_tree(g: &Gcs, cache: &Path, id: &str, locs: &mut BTreeMap<String, Loc>, psize: &mut BTreeMap<String, u64>, fetched: &mut Vec<Value>, ver: Option<&crate::sc::Ver>, head_sha: Option<&str>) -> Res<Tree> {
    let tp = cache.join("trees").join(format!("{id}.json"));
    if let Ok(b) = std::fs::read(&tp) {
        // a cached tree skips the store, but under a verifier only if these pins verified this manifest (metacache marker)
        if crate::metacache::tree_trusted(cache, id, ver, head_sha) {
            if let Ok(t) = serde_json::from_slice(&b) {
                return Ok(t);
            }
        }
    }
    let t = Instant::now();
    let mut sig_ms = 0;
    let mut suite = "none";
    let mut obj = crate::metacache::fetch(g, cache, id, ver.is_some(), ver.map(|v| v.pq_required()).unwrap_or(false), true)?;
    // bytes from the cache that no longer verify or parse are dropped and fetched once more from the store
    let (mf, m) = loop {
        match check_manifest(g, id, &obj, ver, head_sha, &mut suite, &mut sig_ms) {
            Ok(m) => break (std::mem::take(&mut obj.mf), m),
            Err(e) if obj.cached => {
                crate::metacache::purge(cache, id);
                obj = crate::metacache::fetch(g, cache, id, ver.is_some(), ver.map(|v| v.pq_required()).unwrap_or(false), false)?;
                let _ = e;
            }
            Err(e) => return Err(e),
        }
    };
    obj.mf = mf.clone();
    crate::metacache::keep(cache, id, &obj);
    if let Some(v) = ver {
        crate::metacache::mark_verified(cache, id, &mf, v);
    }
    fetched.push(json!({"manifest": &id[..12], "kind": m.kind, "gz_bytes": mf.len(), "ms": ms(t), "sig_verified": ver.is_some(), "sig_suite": suite, "lineage_checked": ver.map(|v| v.lineage).unwrap_or(false), "sig_ms": sig_ms}));
    locs.extend(m.locs);
    psize.extend(m.psize);
    let tree = if m.kind == "full" {
        m.tree
    } else {
        let mut t = load_tree(g, cache, m.parent.as_deref().ok_or("delta without parent")?, locs, psize, fetched, ver, None)?;
        apply_ops(&mut t, &m.ops);
        t
    };
    std::fs::create_dir_all(cache.join("trees"))?;
    std::fs::write(&tp, serde_json::to_vec(&tree)?)?;
    Ok(tree)
}

pub(crate) fn skipped(skip: &[String], p: &str) -> bool {
    skip.iter().any(|k| if k == "@ignored" { git_ignored(p) } else { p.starts_with(k.as_str()) })
}

fn place(cache: &Path, out: &Path, path: &str, e: &Ent, tree: &Tree) -> Res<()> {
    let dst = out.join(path);
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p)?;
    }
    if dst.symlink_metadata().is_ok() {
        std::fs::remove_file(&dst)?;
    }
    if let Some(t) = &e.link {
        crate::fsx::place_link(tree, cache, path, t, &dst, crate::fsx::win_symlink_copy())?;
    } else {
        crate::fsx::cow_file(&cas_path(cache, &e.hash), &dst, e.mode)?;
    }
    Ok(())
}

/// Bring `out` to head/master from the seed bucket: head, manifest chain, missing blobs, then the tree.
pub fn join(g: &Gcs, cache: &Path, out: &Path, skip: &[String], threads: usize) -> Res<Value> {
    join_verified(g, cache, out, skip, threads, None)
}

/// As `join`, but every manifest fetched must carry a valid detached Ed25519 signature (`manifest/<id>.sig`).
pub fn join_verified(g: &Gcs, cache: &Path, out: &Path, skip: &[String], threads: usize, ver: Option<&crate::sc::Ver>) -> Res<Value> {
    let t0 = Instant::now();
    let t = Instant::now();
    let (hb, hgen) = g.get(HEAD_KEY, None)?.ok_or("no head/master")?;
    let h: HeadDoc = serde_json::from_slice(&hb).map_err(|_| "head refused: malformed head object")?;
    if let Some(v) = ver {
        v.check_head(&h)?;
        if v.pq_required() && h.v != 2 {
            return err("head refused: not dual-signed after the cutover");
        }
    }
    let head_ms = ms(t);
    let t = Instant::now();
    let (mut locs, mut psize, mut fetched) = (BTreeMap::new(), BTreeMap::new(), Vec::new());
    let target = load_tree(g, cache, &h.head, &mut locs, &mut psize, &mut fetched, ver, Some(&h.manifest_sha))?;
    let manifest_ms = ms(t);
    std::fs::create_dir_all(out)?;
    let sp = cache.join("state.json");
    let cur_id: Option<String> = std::fs::read(&sp).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["layer"].as_str().map(String::from));
    let cur: Tree = match &cur_id {
        Some(i) => serde_json::from_slice(&std::fs::read(cache.join("trees").join(format!("{i}.json")))?)?,
        None => Tree::new(),
    };
    #[cfg(windows)]
    crate::fsx::winpath::validate(target.keys().map(|p| p.as_str()).filter(|p| !skipped(skip, p)), out)?;
    let ops: Vec<OpW> = diff_trees(&cur, &target).into_iter().filter(|o| !skipped(skip, o.path())).collect();
    // blobs to fetch
    let t = Instant::now();
    let need: BTreeSet<&String> = ops.iter().filter_map(|o| if let OpW::Put { ent, .. } = o { if ent.link.is_none() { Some(&ent.hash) } else { None } } else { None }).filter(|h| !cas_path(cache, h).exists()).collect();
    let mut by_pack: BTreeMap<&str, Vec<(&String, &Loc)>> = BTreeMap::new();
    for h in &need {
        let l = locs.get(*h).ok_or_else(|| format!("no location for blob {h}"))?;
        by_pack.entry(l.pack.as_str()).or_default().push((h, l));
    }
    let (whole_n, range_n, pack_bytes) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let r: Res<Vec<()>> = pool(threads).install(|| {
        by_pack
            .par_iter()
            .map(|(pack, items)| {
                let size = psize.get(*pack).copied().unwrap_or(u64::MAX);
                let whole = items.len() >= 2 || items[0].1.len == size;
                let (data, base) = if whole {
                    whole_n.fetch_add(1, Relaxed);
                    (g.get(&pkey(pack), None)?.ok_or("pack missing")?.0, 0)
                } else {
                    range_n.fetch_add(1, Relaxed);
                    let l = items[0].1;
                    (g.get(&pkey(pack), Some((l.off, l.off + l.len)))?.ok_or("pack missing")?.0, l.off)
                };
                pack_bytes.fetch_add(data.len() as u64, Relaxed);
                for (h, l) in items {
                    let a = (l.off - base) as usize;
                    let b = data.get(a..a + l.len as usize).ok_or("pack shorter than its location")?;
                    if &shake_bytes(&[b]) != *h {
                        return err(format!("blob {h} fails its hash (pack {pack})"));
                    }
                    crate::s3::cas_write(&cas_path(cache, h), b)?;
                }
                Ok(())
            })
            .collect()
    });
    r?;
    let fetch_ms = ms(t);
    // materialise
    let t = Instant::now();
    pool(16).install(|| -> Res<()> {
        ops.par_iter().filter(|o| matches!(o, OpW::Rm { .. })).for_each(|o| {
            let _ = std::fs::remove_file(out.join(o.path()));
        });
        let r: Res<Vec<()>> = ops.par_iter().filter_map(|o| if let OpW::Put { path, ent } = o { Some((path, ent)) } else { None }).map(|(p, e)| place(cache, out, p, e, &target)).collect();
        r.map(|_| ())
    })?;
    std::fs::write(&sp, serde_json::to_vec(&json!({"layer": h.head, "out": out}))?)?;
    if let Some(v) = ver {
        v.commit()?; // only now: the head, every manifest and every blob it needed have verified
    }
    let mat_ms = ms(t);
    let files = target.iter().filter(|(p, _)| !skipped(skip, p)).count();
    let mut pins = vec![h.head.clone()];
    pins.extend(cur_id.clone());
    let (ev_n, ev_b) = crate::metacache::enforce(cache, &pins);
    Ok(json!({
        "head": h.head, "head_generation": hgen, "seq": h.seq, "head_version": h.v, "head_signer": h.signer_key_id, "head_mldsa_signer": h.mldsa_key_id, "was": cur_id, "tree_files": files, "ops": ops.len(),
        "blobs_fetched": need.len(), "packs_whole": whole_n.load(Relaxed), "packs_ranged": range_n.load(Relaxed), "pack_objects_read": by_pack.len(),
        "pack_bytes_read": pack_bytes.load(Relaxed), "manifests": fetched, "meta_cache": crate::metacache::stats(cache), "meta_evicted": ev_n, "meta_evicted_bytes": ev_b,
        "gcs_gets": GETS.load(Relaxed), "gcs_bytes_down": DOWN.load(Relaxed), "retries": RETRIES.load(Relaxed),
        "head_ms": head_ms, "manifest_ms": manifest_ms, "fetch_ms": fetch_ms, "materialise_ms": mat_ms, "total_ms": ms(t0),
    }))
}

// ---- verification: the git tree hash of the materialised directory ----

fn git_tree(entries: &BTreeMap<String, (String, [u8; 20])>) -> [u8; 20] {
    enum N {
        F(String, [u8; 20]),
        D(BTreeMap<String, N>),
    }
    fn ins(d: &mut BTreeMap<String, N>, parts: &[&str], mode: &str, oid: [u8; 20]) {
        if parts.len() == 1 {
            d.insert(parts[0].to_string(), N::F(mode.to_string(), oid));
        } else if let N::D(sub) = d.entry(parts[0].to_string()).or_insert_with(|| N::D(BTreeMap::new())) {
            ins(sub, &parts[1..], mode, oid);
        }
    }
    fn oid_of(d: &BTreeMap<String, N>) -> [u8; 20] {
        let mut items: Vec<(String, &str, [u8; 20])> = Vec::new();
        let subs: Vec<(String, [u8; 20])> = d.iter().filter_map(|(k, n)| if let N::D(s) = n { Some((k.clone(), oid_of(s))) } else { None }).collect();
        for (k, n) in d {
            match n {
                N::F(m, o) => items.push((k.clone(), m.as_str(), *o)),
                N::D(_) => items.push((k.clone(), "40000", subs.iter().find(|s| &s.0 == k).unwrap().1)),
            }
        }
        // git sorts tree entries by name with a trailing '/' on directories
        items.sort_by(|a, b| {
            let ka = if a.1 == "40000" { format!("{}/", a.0) } else { a.0.clone() };
            let kb = if b.1 == "40000" { format!("{}/", b.0) } else { b.0.clone() };
            ka.cmp(&kb)
        });
        let mut body = Vec::new();
        for (name, mode, oid) in items {
            body.extend(format!("{mode} {name}\0").as_bytes());
            body.extend(oid);
        }
        let mut h = Sha1::new();
        h.update(format!("tree {}\0", body.len()).as_bytes());
        h.update(&body);
        h.finalize().into()
    }
    let mut root = BTreeMap::new();
    for (p, (m, o)) in entries {
        let parts: Vec<&str> = p.split('/').collect();
        ins(&mut root, &parts, m, *o);
    }
    oid_of(&root)
}

/// The git tree hash of the files on disk that git would track (build and dependency trees excluded),
/// listed by the joined layer's tree but read from `out`.
pub fn treehash(cache: &Path, out: &Path, skip: &[String]) -> Res<Value> {
    let st: Value = serde_json::from_slice(&std::fs::read(cache.join("state.json"))?)?;
    let id = st["layer"].as_str().ok_or("no state")?;
    let tree: Tree = serde_json::from_slice(&std::fs::read(cache.join("trees").join(format!("{id}.json")))?)?;
    let paths: Vec<&String> = tree.keys().filter(|p| !git_ignored(p) && !skipped(skip, p)).collect();
    let r: Res<Vec<(String, (String, [u8; 20]))>> = pool(8).install(|| {
        paths
            .par_iter()
            .map(|p| {
                let fp = out.join(p.as_str());
                let md = std::fs::symlink_metadata(&fp)?;
                let (mode, body) = if md.file_type().is_symlink() {
                    ("120000", std::fs::read_link(&fp)?.to_string_lossy().as_bytes().to_vec())
                } else {
                    (if crate::fsx::mode_of(&md) & 0o111 != 0 { "100755" } else { "100644" }, std::fs::read(&fp)?)
                };
                let mut h = Sha1::new();
                h.update(format!("blob {}\0", body.len()).as_bytes());
                h.update(&body);
                Ok(((*p).clone(), (mode.to_string(), h.finalize().into())))
            })
            .collect()
    });
    let m: BTreeMap<String, (String, [u8; 20])> = r?.into_iter().collect();
    Ok(json!({"layer": id, "files_hashed": m.len(), "git_tree": hex(&git_tree(&m))}))
}

// ---- measurements ----

fn pct(v: &mut Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn summ(mut v: Vec<f64>) -> Value {
    let n = v.len();
    let (mn, mx) = (v.iter().cloned().fold(f64::MAX, f64::min), v.iter().cloned().fold(0.0, f64::max));
    json!({"n": n, "min_ms": mn, "median_ms": pct(&mut v.clone(), 0.5), "p95_ms": pct(&mut v, 0.95), "max_ms": mx})
}

/// Round trips to the bucket: TCP connect, head/master GET (kept-alive and fresh connection), 4 KB range read on a pack.
pub fn rtt(g: &Gcs, bucket: &str, auth: &str, n: usize) -> Res<Value> {
    use std::net::ToSocketAddrs;
    let addr = format!("{HOST}:443").to_socket_addrs()?.next().ok_or("dns")?;
    let tcp: Vec<f64> = (0..n).map(|_| { let t = Instant::now(); let _ = std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(5)); t.elapsed().as_secs_f64() * 1e3 }).collect();
    let (h, _) = read_head(g)?.ok_or("no head")?;
    let (mf, _) = g.get(&h.manifest, None)?.ok_or("no manifest")?;
    let m: Manifest = serde_json::from_slice(&gunzip(&mf)?)?;
    let (pack, size) = m.psize.iter().filter(|(_, s)| **s >= (4 << 20)).max_by_key(|(_, s)| **s).map(|(p, s)| (p.clone(), *s)).ok_or("no big pack")?;
    let t1 = |f: &mut dyn FnMut() -> Res<()>| -> Res<Vec<f64>> { (0..n).map(|_| { let t = Instant::now(); f()?; Ok(t.elapsed().as_secs_f64() * 1e3) }).collect() };
    let warm_head = t1(&mut || g.get(HEAD_KEY, None).map(|_| ()))?;
    let mut i = 0u64;
    let range = t1(&mut || { i += 1; let off = (i * 977_731) % (size - 4096); g.get(&pkey(&pack), Some((off, off + 4096))).map(|_| ()) })?;
    let fresh_head = t1(&mut || Gcs::new(bucket, auth)?.get(HEAD_KEY, None).map(|_| ()))?;
    let fresh_range = t1(&mut || Gcs::new(bucket, auth)?.get(&pkey(&pack), Some((0, 4096))).map(|_| ()))?;
    Ok(json!({"tcp_connect": summ(tcp), "head_get_kept_alive": summ(warm_head), "head_get_fresh_connection": summ(fresh_head), "range_4kb_kept_alive": summ(range), "range_4kb_fresh_connection": summ(fresh_range), "pack": &pack[..12], "pack_bytes": size}))
}

/// Pre-signed GET URLs for the head, its manifest and every pack the manifest names (and `extra` keys). Written to `out` (0600).
pub fn sign_all(g: &Gcs, email: &str, ttl: u64, extra: &[String], out: &Path) -> Res<Value> {
    let (h, _) = read_head(g)?.ok_or("no head")?;
    let mut keys: Vec<String> = vec![HEAD_KEY.into(), crate::pq::ED_PUB_KEY.into(), crate::pq::ML_PUB_KEY.into()];
    // the whole manifest chain: each manifest, both signature documents, its lineage layer and its packs
    let mut cur = Some(h.head.clone());
    while let Some(id) = cur {
        let (mf, _) = g.get(&format!("manifest/{id}"), None)?.ok_or("no manifest")?;
        let m: Manifest = serde_json::from_slice(&gunzip(&mf)?)?;
        for suffix in ["", ".sig", ".sig2"] {
            keys.push(format!("manifest/{id}{suffix}"));
        }
        keys.push(format!("layers/{id}"));
        keys.extend(m.psize.keys().map(|p| pkey(p)));
        cur = m.parent;
    }
    keys.extend(extra.iter().cloned());
    keys.sort();
    keys.dedup();
    let t = Instant::now();
    let urls: Res<Vec<(String, String)>> = pool(8).install(|| keys.par_iter().map(|k| Ok((g.full(k), sign_get(g, email, k, ttl)?))).collect());
    let map: BTreeMap<String, String> = urls?.into_iter().collect();
    {
        let mut f = crate::fsx::create_trunc_secret(out)?;
        std::io::Write::write_all(&mut f, &serde_json::to_vec(&map)?)?;
    }
    Ok(json!({"urls": map.len(), "ttl_s": ttl, "ms": ms(t), "file": out}))
}
