//! ADR-131 D1: a cold join that overlaps the download with placement.
//!
//! The mock's `gcsflow::join_verified` runs four serial phases (manifests, fetch, materialise, index), so the 5.9k clone
//! placements wait for the last pack. This engine keeps the same cache layout (`cas/`, `trees/<head>.json`, `state.json`), so
//! a later refresh through the mock's join sees a cache it understands, but:
//!   * only the head's tree is cached (the mock writes one JSON per manifest in the chain),
//!   * directories are made once up front instead of per file,
//!   * each worker places the files of a pack right after it lands, so placement runs while other packs download.
//! Same verification as the mock: every blob is hashed against its tree entry before it is written. Std threads only (no new dependency).
//! Not signature-verifying, like the mock join the drive uses today (`ver = None`); the verifier policy is the owner's decision.
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::Instant;
use weftos_seed_store::fsx::{self, cow_file};
use weftos_seed_store::common::*;
use weftos_seed_store::gcs::{Gcs, HeadDoc, Manifest, HEAD_KEY};
use weftos_seed_store::{gcsflow, metacache};
use weftos_seed_store::sc::Ver;

fn cas_path(cache: &Path, h: &str) -> PathBuf {
    cache.join("cas").join(&h[..2]).join(&h[2..])
}
/// Same contract as the mock's `cas_write` (temp file then rename, mode 0644), with the fan-out dirs made once up front and the
/// mode set at create, so a blob costs create + rename instead of mkdir-stat, create, chmod, rename.
fn cas_put(dest: &Path, data: &[u8]) -> Res<()> {
    use std::io::Write;
    let tmp = dest.with_extension(format!("tmp{}_{}", std::process::id(), data.len()));
    let mut f = fsx::create_with_mode(&tmp, 0o644)?;
    f.write_all(data)?;
    drop(f);
    std::fs::rename(&tmp, dest)?;
    Ok(())
}
fn ms(t: Instant) -> u64 {
    t.elapsed().as_millis() as u64
}

struct Job<'a> {
    pack: &'a str,
    /// (blob hash, offset, len)
    items: Vec<(&'a str, u64, u64)>,
    whole: bool,
}

/// `threads` download workers; each also places what it fetched.
pub fn cold_join_fast(g: &Gcs, cache: &Path, out: &Path, threads: usize, placers: usize, ver: Option<&Ver>, link_copy: bool) -> Res<Value> {
    let t0 = Instant::now();
    let t = Instant::now();
    let (hb, hgen) = g.get(HEAD_KEY, None)?.ok_or("no head/master")?;
    let h: HeadDoc = serde_json::from_slice(&hb).map_err(|_| "head refused: malformed head object")?;
    if let Some(v) = ver {
        v.check_head(&h)?; // signature, chain, rollback (head state); nothing is recorded until `commit` below
        if v.pq_required() && h.v != 2 {
            return err("head refused: not dual-signed after the cutover");
        }
    }
    let head_ms = ms(t);

    // manifest chain: delta ... delta, full. Walk down to the full one, then apply the deltas back up.
    let t = Instant::now();
    let mut chain: Vec<Manifest> = Vec::new();
    let mut id = h.head.clone();
    let (mut get_ms, mut parse_ms) = (0u64, 0u64);
    let mut manifests = Vec::new();
    loop {
        let tg = Instant::now();
        let pq = ver.map(|v| v.pq_required()).unwrap_or(false);
        let mut obj = metacache::fetch(g, cache, &id, ver.is_some(), pq, true)?;
        get_ms += ms(tg);
        let head_sha = if chain.is_empty() { Some(h.manifest_sha.as_str()) } else { None };
        if head_sha.is_some_and(|hs| hs != shake_bytes(&[&obj.mf])) && obj.cached {
            metacache::purge(cache, &id); // a stale cached copy is not the one the head names: ask the store
            obj = metacache::fetch(g, cache, &id, ver.is_some(), pq, false)?;
        }
        if head_sha.is_some_and(|hs| hs != shake_bytes(&[&obj.mf])) {
            return err("manifest is not the one the head names (manifest_sha differs)");
        }
        let (mut suite, mut sig_ms) = ("none", 0u64);
        let tp = Instant::now();
        // bytes from the cache that no longer verify or parse are dropped and fetched once more from the store
        let m = loop {
            match gcsflow::check_manifest(g, &id, &obj, ver, head_sha, &mut suite, &mut sig_ms) {
                Ok(m) => break m,
                Err(_) if obj.cached => {
                    metacache::purge(cache, &id);
                    obj = metacache::fetch(g, cache, &id, ver.is_some(), pq, false)?;
                }
                Err(e) => return Err(e),
            }
        };
        parse_ms += ms(tp);
        metacache::keep(cache, &id, &obj);
        if let Some(v) = ver {
            metacache::mark_verified(cache, &id, &obj.mf, v);
        }
        let (mf, raw_len) = (&obj.mf, 0usize);
        manifests.push(json!({"manifest": &id[..12], "kind": m.kind, "gz_bytes": mf.len(), "raw_bytes": raw_len, "meta_cached": obj.cached, "sig_verified": ver.is_some(), "sig_suite": suite}));
        let next = if m.kind == "full" { None } else { Some(m.parent.clone().ok_or("delta without parent")?) };
        chain.push(m);
        match next {
            Some(p) => id = p,
            None => break,
        }
    }
    let mut locs = BTreeMap::new();
    let mut psize = BTreeMap::new();
    let mut tree = Tree::new();
    for m in chain.into_iter().rev() {
        locs.extend(m.locs);
        psize.extend(m.psize);
        if m.kind == "full" {
            tree = m.tree;
        } else {
            apply_ops(&mut tree, &m.ops);
        }
    }
    let manifest_ms = ms(t);

    // what to place: every non-ignored entry; blobs not in the cache are fetched
    let t = Instant::now();
    #[cfg(windows)]
    fsx::winpath::validate(tree.keys().map(|p| p.as_str()).filter(|p| !git_ignored(p)), out)?; // before anything is written
    std::fs::create_dir_all(out)?;
    let sparse = sparse_prefixes();
    let entries: Vec<(&String, &Ent)> = tree.iter().filter(|(p, _)| !git_ignored(p) && in_sparse(&sparse, p)).collect();
    let mut dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for (p, _) in &entries {
        if let Some(d) = out.join(p.as_str()).parent() {
            dirs.insert(d.to_path_buf());
        }
    }
    for d in &dirs {
        std::fs::create_dir_all(d)?;
    }
    for i in 0..256u32 {
        std::fs::create_dir_all(cache.join("cas").join(format!("{i:02x}")))?;
    }
    let dirs_ms = ms(t);

    let mut by_hash: BTreeMap<&str, Vec<(&str, u32)>> = BTreeMap::new();
    let mut links: Vec<(&str, &str)> = Vec::new();
    for (p, e) in &entries {
        match &e.link {
            Some(l) => links.push((p.as_str(), l.as_str())),
            None => by_hash.entry(e.hash.as_str()).or_default().push((p.as_str(), e.mode)),
        }
    }
    let place_one = |path: &str, mode: u32, hash: &str| -> Res<()> {
        cow_file(&cas_path(cache, hash), &out.join(path), mode) // removes an existing dst itself
    };
    // Links go in first, except as copies (Windows opt-in): a copy needs its target's blob, so those wait for the placers (below).
    if !link_copy {
        for (p, l) in &links {
            let dst = out.join(p);
            if dst.symlink_metadata().is_ok() {
                std::fs::remove_file(&dst)?;
            }
            fsx::symlink(l, &dst)?;
        }
    }

    // blobs already cached are placed first (nothing to download); the rest go to pack jobs
    let mut by_pack: BTreeMap<&str, Vec<(&str, u64, u64)>> = BTreeMap::new();
    let mut cached: Vec<&str> = Vec::new();
    for hsh in by_hash.keys() {
        if cas_path(cache, hsh).exists() {
            cached.push(hsh);
        } else {
            let l = locs.get(*hsh).ok_or_else(|| format!("no location for blob {hsh}"))?;
            by_pack.entry(l.pack.as_str()).or_default().push((hsh, l.off, l.len));
        }
    }
    let mut jobs: Vec<Job> = by_pack
        .into_iter()
        .map(|(pack, items)| {
            let size = psize.get(pack).copied().unwrap_or(u64::MAX);
            let whole = items.len() >= 2 || items[0].2 == size;
            Job { pack, items, whole }
        })
        .collect();
    // biggest first, so the long GETs start early and the tail is short
    jobs.sort_by_key(|j| std::cmp::Reverse(j.items.iter().map(|i| i.2).sum::<u64>()));
    let need: usize = jobs.iter().map(|j| j.items.len()).sum();

    let next = AtomicUsize::new(0);
    let (pack_bytes, placed, fetch_busy_ms, place_busy_ms) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let (hash_us, cas_us, clone_us) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let err_slot: Mutex<Option<String>> = Mutex::new(None);
    let tp = Instant::now();
    let (tx, rx) = std::sync::mpsc::channel::<&str>();
    let rx = Mutex::new(rx);
    std::thread::scope(|s| {
        // clonefile contends on the volume: a few placers fed by the downloaders beat one clone per download thread
        for _ in 0..placers.max(1) {
            s.spawn(|| loop {
                let hsh = match rx.lock().unwrap().recv() {
                    Ok(h) => h,
                    Err(_) => return,
                };
                let tl = Instant::now();
                for (p, m) in &by_hash[hsh] {
                    if let Err(e) = place_one(p, *m, hsh) {
                        err_slot.lock().unwrap().get_or_insert(e.to_string());
                        return;
                    }
                    placed.fetch_add(1, Relaxed);
                }
                clone_us.fetch_add(tl.elapsed().as_micros() as u64, Relaxed);
            });
        }
        // cached blobs go straight to the placers
        for hsh in &cached {
            let _ = tx.send(hsh);
        }
        let workers: Vec<_> = (0..threads.max(1))
            .map(|_| {
                let tx = tx.clone();
                let (next, jobs, err_slot, by_hash) = (&next, &jobs, &err_slot, &by_hash);
                let (pack_bytes, fetch_busy_ms, hash_us, cas_us) = (&pack_bytes, &fetch_busy_ms, &hash_us, &cas_us);
                s.spawn(move || loop {
                    let i = next.fetch_add(1, Relaxed);
                    let Some(job) = jobs.get(i) else { return };
                    if err_slot.lock().unwrap().is_some() {
                        return;
                    }
                    let r: Res<()> = (|| {
                        let tf = Instant::now();
                        let (data, base) = if job.whole {
                            (g.get(&format!("packs/{}", job.pack), None)?.ok_or("pack missing")?.0, 0)
                        } else {
                            let (_, off, len) = job.items[0];
                            (g.get(&format!("packs/{}", job.pack), Some((off, off + len)))?.ok_or("pack missing")?.0, off)
                        };
                        fetch_busy_ms.fetch_add(ms(tf), Relaxed);
                        pack_bytes.fetch_add(data.len() as u64, Relaxed);
                        for (hsh, off, len) in &job.items {
                            let a = (*off - base) as usize;
                            let b = data.get(a..a + *len as usize).ok_or("pack shorter than its location")?;
                            let th = Instant::now();
                            if &shake_bytes(&[b]) != hsh {
                                return err(format!("blob {hsh} fails its hash (pack {})", job.pack));
                            }
                            hash_us.fetch_add(th.elapsed().as_micros() as u64, Relaxed);
                            let tc = Instant::now();
                            cas_put(&cas_path(cache, hsh), b)?;
                            cas_us.fetch_add(tc.elapsed().as_micros() as u64, Relaxed);
                            let _ = by_hash[hsh].len();
                            let _ = tx.send(hsh);
                        }
                        Ok(())
                    })();
                    if let Err(e) = r {
                        err_slot.lock().unwrap().get_or_insert(e.to_string());
                        return;
                    }
                })
            })
            .collect();
        drop(tx);
        for w in workers {
            let _ = w.join();
        }
    });
    if let Some(e) = err_slot.lock().unwrap().take() {
        return err(e);
    }
    if link_copy {
        // every blob is in the content store and placed: the links become copies of their targets (an unresolvable one is an error)
        for (p, l) in &links {
            fsx::place_link(&tree, cache, p, l, &out.join(p), true)?;
        }
    }
    let fetch_place_ms = ms(tp);

    // cache layout the mock's join/refresh understands
    let t = Instant::now();
    std::fs::create_dir_all(cache.join("trees"))?;
    std::fs::write(cache.join("trees").join(format!("{}.json", h.head)), serde_json::to_vec(&tree)?)?;
    std::fs::write(cache.join("state.json"), serde_json::to_vec(&json!({"layer": h.head, "out": out}))?)?;
    if let Some(v) = ver {
        v.commit()?; // only now: the head, every manifest and every blob it needed have verified
    }
    let mut pins = vec![h.head.clone()];
    pins.extend(std::fs::read(cache.join("state.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["layer"].as_str().map(String::from)));
    let (ev_n, ev_b) = metacache::enforce(cache, &pins);
    let cache_ms = ms(t);
    Ok(json!({
        "meta_cache": metacache::stats(cache), "meta_evicted": ev_n, "meta_evicted_bytes": ev_b,
        "engine": "fast", "sig_verified": ver.is_some(), "head": h.head, "head_generation": hgen, "seq": h.seq, "head_version": h.v, "tree_files": entries.len(), "ops": entries.len(),
        "blobs_fetched": need, "packs_whole": jobs.iter().filter(|j| j.whole).count(), "packs_ranged": jobs.iter().filter(|j| !j.whole).count(),
        "pack_objects_read": jobs.len(), "pack_bytes_read": pack_bytes.load(Relaxed), "placed": placed.load(Relaxed), "manifests": manifests,
        "head_ms": head_ms, "manifest_ms": manifest_ms, "manifest_get_ms": get_ms, "manifest_parse_ms": parse_ms, "dirs_ms": dirs_ms, "dirs": dirs.len(),
        "fetch_place_ms": fetch_place_ms, "fetch_busy_ms_sum": fetch_busy_ms.load(Relaxed), "place_busy_ms_sum": place_busy_ms.load(Relaxed), "hash_ms_sum": hash_us.load(Relaxed) / 1000, "cas_write_ms_sum": cas_us.load(Relaxed) / 1000, "clone_ms_sum": clone_us.load(Relaxed) / 1000,
        "cache_ms": cache_ms, "threads": threads, "placers": placers, "total_ms": ms(t0),
    }))
}

/// RUP-8 prototype: `SEEDDRIVE_SPARSE=apps/,README.md` limits a join-only cold join to those path prefixes (empty = all).
pub fn sparse_prefixes() -> Vec<String> {
    std::env::var("SEEDDRIVE_SPARSE").unwrap_or_default().split(',').map(str::trim).filter(|s| !s.is_empty()).map(String::from).collect()
}

pub fn in_sparse(sp: &[String], p: &str) -> bool {
    sp.is_empty() || sp.iter().any(|s| p == s.trim_end_matches('/') || (s.ends_with('/') && p.starts_with(s.as_str())) || p.starts_with(&format!("{s}/")))
}

#[cfg(test)]
mod sparse_tests {
    #[test]
    fn prefixes() {
        let sp = vec!["apps/".to_string(), "README.md".to_string(), "docs".to_string()];
        assert!(super::in_sparse(&sp, "apps/x/y.ts"));
        assert!(super::in_sparse(&sp, "README.md"));
        assert!(super::in_sparse(&sp, "docs/a.md"));
        assert!(!super::in_sparse(&sp, "appsx/y"));
        assert!(!super::in_sparse(&sp, "docsy"));
        assert!(!super::in_sparse(&sp, "README.md.bak"));
        assert!(super::in_sparse(&[], "anything"));
    }
}
