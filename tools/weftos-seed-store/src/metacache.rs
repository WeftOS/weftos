//! Bounded local metadata cache for the seed-store reader (ADR-131 leftover, "meta cache").
//!
//! What is cached, under `<cache>/meta/` next to the existing `cas/` and `trees/`:
//!   * `m-<id>`  the gzip manifest bytes exactly as fetched (`manifest/<id>`),
//!   * `s-<id>`  its signature object (`.sig2` if the store has one, else `.sig`),
//!   * `v-<id>`  a verification marker: which pin set (and cutover state) accepted this manifest, and the
//!     hash of the manifest bytes. A cached composed tree (`trees/<id>.json`) is trusted without a network
//!     read only when the marker matches the reader's current pins.
//! Everything cached is content-named and immutable in the store, so there is no invalidation protocol: a new
//! head names new ids, old ids age out. The head object and the pinned-key listing are never cached (they are
//! the mutable, security-relevant objects: rollback protection and the pin policy read them fresh every time).
//! Cached bytes are never a verdict: every use re-runs signature verification with the reader's current `Ver`,
//! and bytes that fail it are purged and fetched again once.
//!
//! Size bound: `SEEDDRIVE_META_CACHE_MB` (default 256; `0` turns the manifest cache off and keeps the previous
//! behaviour, trees unbounded). `enforce` evicts the least recently used files of `meta/` and `trees/` until the
//! total is within budget; the tree of the head just joined and of the layer the cache currently materialises
//! are pinned and never evicted.
use crate::common::{shake_bytes, Res};
use crate::gcs::Gcs;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::SystemTime;

pub static HITS: AtomicU64 = AtomicU64::new(0);
pub static MISSES: AtomicU64 = AtomicU64::new(0);
pub static PURGED: AtomicU64 = AtomicU64::new(0);
pub static EVICTED: AtomicU64 = AtomicU64::new(0);
pub static EVICTED_BYTES: AtomicU64 = AtomicU64::new(0);

pub const DEFAULT_MB: u64 = 256;

/// The byte budget (0 = manifest cache off).
pub fn budget() -> u64 {
    std::env::var("SEEDDRIVE_META_CACHE_MB").ok().and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(DEFAULT_MB).saturating_mul(1 << 20)
}

fn dir(cache: &Path) -> PathBuf {
    cache.join("meta")
}

fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

/// Only plain hex ids name cache files (never a path component from the store).
fn ok_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn write_atomic(p: &Path, data: &[u8]) -> Res<()> {
    static N: AtomicU64 = AtomicU64::new(0);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = p.with_extension(format!("tmp{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, p).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.into()
    })
}

fn touch(p: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
        let _ = f.set_modified(SystemTime::now());
    }
}

/// A manifest as fetched or read from the cache.
pub struct Obj {
    pub mf: Vec<u8>,
    pub sig: Option<Vec<u8>>,
    /// The manifest bytes came from the cache (a verify failure then purges and refetches once).
    pub cached: bool,
    sig_cached: bool,
}

fn read_cached(cache: &Path, kind: &str, id: &str) -> Option<Vec<u8>> {
    let p = dir(cache).join(format!("{kind}-{id}"));
    let b = std::fs::read(&p).ok()?;
    touch(&p);
    Some(b)
}

/// The manifest (and, when `want_sig`, its signature) for `id`: from the cache, else from the store. `pq` is the
/// reader's cutover state: after it only a `.sig2` counts. Error texts match the uncached path.
pub fn fetch(g: &Gcs, cache: &Path, id: &str, want_sig: bool, pq: bool, use_cache: bool) -> Res<Obj> {
    let on = use_cache && budget() > 0 && ok_id(id);
    let (mf, cached) = match on.then(|| read_cached(cache, "m", id)).flatten() {
        Some(b) => (b, true),
        None => (g.get(&format!("manifest/{id}"), None)?.ok_or_else(|| format!("manifest {id} not found"))?.0, false),
    };
    let (mut sig, mut sig_cached) = (None, false);
    if want_sig {
        // a cached signature of the wrong kind for a reader that has cut over is not used: only `.sig2` counts then
        let c = on.then(|| read_cached(cache, "s", id)).flatten().filter(|s| !pq || serde_json::from_slice::<Value>(s).map(|d| d["v"] == 2).unwrap_or(false));
        sig = Some(match c {
            Some(s) => {
                sig_cached = true;
                s
            }
            None => match g.get(&format!("manifest/{id}.sig2"), None)? {
                Some((sg, _)) => sg,
                None if pq => return crate::common::err(format!("manifest {}: has no ed25519+ml-dsa-65/v2 signature (.sig2) and this reader has cut over", short(id))),
                None => g.get(&format!("manifest/{id}.sig"), None)?.ok_or_else(|| format!("manifest {id} has no signature"))?.0,
            },
        });
    }
    if cached && (!want_sig || sig_cached) {
        HITS.fetch_add(1, Relaxed);
    } else {
        MISSES.fetch_add(1, Relaxed);
    }
    Ok(Obj { mf, sig, cached, sig_cached })
}

/// Remember what `fetch` got from the store, after it verified and parsed (never before).
pub fn keep(cache: &Path, id: &str, o: &Obj) {
    if budget() == 0 || !ok_id(id) {
        return;
    }
    if !o.cached {
        let _ = write_atomic(&dir(cache).join(format!("m-{id}")), &o.mf);
    }
    if let (Some(s), false) = (&o.sig, o.sig_cached) {
        let _ = write_atomic(&dir(cache).join(format!("s-{id}")), s);
    }
}

/// Drop cached bytes for `id` (they failed verification or parsing).
pub fn purge(cache: &Path, id: &str) {
    if !ok_id(id) {
        return;
    }
    PURGED.fetch_add(1, Relaxed);
    for k in ["m", "s", "v"] {
        let _ = std::fs::remove_file(dir(cache).join(format!("{k}-{id}")));
    }
}

/// What a verification marker binds to: the pin set (Ed25519 and ML-DSA keys), the chain, and the cutover state.
pub fn pin_fp(v: &crate::sc::Ver) -> String {
    let mut parts: Vec<Vec<u8>> = Vec::new();
    for (k, pk) in &v.keys {
        parts.push(format!("ed:{k}:").into_bytes());
        parts.push(pk.to_vec());
    }
    for k in v.ml.keys() {
        parts.push(format!("ml:{k}").into_bytes());
    }
    parts.push(format!("chain:{}:pq:{}:lineage:{}", v.chain, v.pq_required(), v.lineage).into_bytes());
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    shake_bytes(&refs)
}

/// Record that `id` (manifest bytes `mf`) verified under `ver`'s pins.
pub fn mark_verified(cache: &Path, id: &str, mf: &[u8], ver: &crate::sc::Ver) {
    if ok_id(id) {
        let _ = write_atomic(&dir(cache).join(format!("v-{id}")), format!("{}\n{}\n", pin_fp(ver), shake_bytes(&[mf])).as_bytes());
    }
}

/// May the cached composed tree of `id` be used without reading the store? Without a verifier (the lab escape) as
/// before; with one only if a marker says these pins verified this manifest, and, when the head names its manifest's
/// hash (`head_sha`), that it is the manifest the head signed.
pub fn tree_trusted(cache: &Path, id: &str, ver: Option<&crate::sc::Ver>, head_sha: Option<&str>) -> bool {
    let Some(v) = ver else { return true };
    if !ok_id(id) {
        return false;
    }
    let Ok(m) = std::fs::read_to_string(dir(cache).join(format!("v-{id}"))) else { return false };
    let mut l = m.lines();
    let (fp, sha) = (l.next().unwrap_or(""), l.next().unwrap_or(""));
    fp == pin_fp(v) && head_sha.map(|h| h == sha).unwrap_or(true)
}

fn walk(dir: &Path, out: &mut Vec<(PathBuf, u64, SystemTime)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if let Ok(md) = e.metadata() {
            if md.is_file() {
                out.push((e.path(), md.len(), md.modified().unwrap_or(SystemTime::UNIX_EPOCH)));
            }
        }
    }
}

/// Total bytes held (meta + trees).
pub fn footprint(cache: &Path) -> (usize, u64) {
    let mut v = Vec::new();
    walk(&dir(cache), &mut v);
    walk(&cache.join("trees"), &mut v);
    (v.len(), v.iter().map(|x| x.1).sum())
}

/// Evict least-recently-used metadata until within budget. `pins` are layer ids whose files (tree, manifest,
/// signature, marker) stay. Returns (files evicted, bytes freed).
pub fn enforce(cache: &Path, pins: &[String]) -> (u64, u64) {
    let cap = budget();
    if cap == 0 {
        return (0, 0);
    }
    let mut pinned: Vec<String> = pins.to_vec();
    if let Some(cur) = std::fs::read(cache.join("state.json")).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).and_then(|v| v["layer"].as_str().map(String::from)) {
        pinned.push(cur);
    }
    let mut files = Vec::new();
    walk(&dir(cache), &mut files);
    walk(&cache.join("trees"), &mut files);
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= cap {
        return (0, 0);
    }
    let is_pinned = |p: &Path| {
        let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        pinned.iter().any(|id| n == format!("{id}.json") || ["m-", "s-", "v-"].iter().any(|k| n == format!("{k}{id}")))
    };
    files.sort_by_key(|f| f.2); // oldest first
    let (mut n, mut freed) = (0, 0);
    for (p, len, _) in files {
        if total <= cap {
            break;
        }
        if is_pinned(&p) {
            continue;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
            freed += len;
            n += 1;
        }
    }
    EVICTED.fetch_add(n, Relaxed);
    EVICTED_BYTES.fetch_add(freed, Relaxed);
    (n, freed)
}

pub fn stats(cache: &Path) -> Value {
    let (files, bytes) = footprint(cache);
    json!({"hits": HITS.load(Relaxed), "misses": MISSES.load(Relaxed), "purged": PURGED.load(Relaxed), "evicted": EVICTED.load(Relaxed), "evicted_bytes": EVICTED_BYTES.load(Relaxed), "files": files, "bytes": bytes, "budget": budget()})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sc::Ver;
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    // the budget is read from the environment: tests that set it run one at a time
    static ENV: Mutex<()> = Mutex::new(());

    fn scratch(n: &str) -> PathBuf {
        let p = std::env::var_os("SEEDDRIVE_TEST_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("seedstore-metacache-tests")).join(format!("{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("meta")).unwrap();
        std::fs::create_dir_all(p.join("trees")).unwrap();
        p
    }

    fn put(p: &Path, rel: &str, len: usize, age_s: u64) {
        let f = p.join(rel);
        std::fs::write(&f, vec![7u8; len]).unwrap();
        let fh = std::fs::OpenOptions::new().write(true).open(&f).unwrap();
        fh.set_modified(SystemTime::now() - std::time::Duration::from_secs(age_s)).unwrap();
    }

    fn ver(k: u8) -> Ver {
        Ver::new(BTreeMap::from([("k".to_string(), [k; 32])]))
    }

    const ID_A: &str = "aaaaaaaaaaaaaaaaaaaa";
    const ID_B: &str = "bbbbbbbbbbbbbbbbbbbb";
    const ID_C: &str = "cccccccccccccccccccc";

    #[test]
    fn evicts_least_recently_used_until_within_budget() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SEEDDRIVE_META_CACHE_MB", "1");
        let c = scratch("lru");
        put(&c, &format!("meta/m-{ID_A}"), 400 << 10, 300); // oldest
        put(&c, &format!("trees/{ID_B}.json"), 400 << 10, 200);
        put(&c, &format!("meta/m-{ID_C}"), 400 << 10, 100); // newest
        let (n, freed) = enforce(&c, &[]);
        assert_eq!(n, 1, "one file frees enough");
        assert_eq!(freed, 400 << 10);
        assert!(!c.join(format!("meta/m-{ID_A}")).exists(), "the oldest went first");
        assert!(c.join(format!("trees/{ID_B}.json")).exists() && c.join(format!("meta/m-{ID_C}")).exists());
        let (_, bytes) = footprint(&c);
        assert!(bytes <= budget());
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
    }

    #[test]
    fn pinned_layers_are_never_evicted_even_when_over_budget() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SEEDDRIVE_META_CACHE_MB", "1");
        let c = scratch("pins");
        put(&c, &format!("trees/{ID_A}.json"), 700 << 10, 900); // pinned by argument, oldest
        put(&c, &format!("meta/m-{ID_A}"), 10 << 10, 900);
        put(&c, &format!("trees/{ID_B}.json"), 700 << 10, 800); // pinned by state.json
        std::fs::write(c.join("state.json"), format!("{{\"layer\":\"{ID_B}\"}}")).unwrap();
        put(&c, &format!("meta/m-{ID_C}"), 700 << 10, 10);
        enforce(&c, &[ID_A.to_string()]);
        assert!(c.join(format!("trees/{ID_A}.json")).exists() && c.join(format!("meta/m-{ID_A}")).exists(), "argument pin kept");
        assert!(c.join(format!("trees/{ID_B}.json")).exists(), "the layer the cache materialises is kept");
        assert!(!c.join(format!("meta/m-{ID_C}")).exists(), "the only unpinned file is evicted");
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
    }

    #[test]
    fn zero_budget_turns_the_cache_off() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("SEEDDRIVE_META_CACHE_MB", "0");
        let c = scratch("off");
        put(&c, &format!("trees/{ID_A}.json"), 4096, 10);
        assert_eq!(enforce(&c, &[]), (0, 0), "no eviction when off: the previous (unbounded) behaviour");
        let o = Obj { mf: vec![1, 2, 3], sig: Some(vec![4]), cached: false, sig_cached: false };
        keep(&c, ID_A, &o);
        assert!(!c.join(format!("meta/m-{ID_A}")).exists(), "nothing is written when off");
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
    }

    #[test]
    fn keep_then_purge_round_trip() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
        let c = scratch("keep");
        let o = Obj { mf: b"manifest-bytes".to_vec(), sig: Some(b"{\"v\":2}".to_vec()), cached: false, sig_cached: false };
        keep(&c, ID_A, &o);
        assert_eq!(std::fs::read(c.join(format!("meta/m-{ID_A}"))).unwrap(), b"manifest-bytes");
        assert_eq!(read_cached(&c, "s", ID_A).unwrap(), b"{\"v\":2}");
        purge(&c, ID_A);
        assert!(read_cached(&c, "m", ID_A).is_none() && read_cached(&c, "s", ID_A).is_none());
    }

    #[test]
    fn ids_that_are_not_hex_never_name_a_file() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
        let c = scratch("ids");
        let o = Obj { mf: vec![1], sig: None, cached: false, sig_cached: false };
        for bad in ["../../etc/x", "a/b", "", "zz", "..", "a b"] {
            keep(&c, bad, &o);
            mark_verified(&c, bad, b"x", &ver(1));
            assert!(!tree_trusted(&c, bad, Some(&ver(1)), None));
        }
        assert_eq!(std::fs::read_dir(c.join("meta")).unwrap().count(), 0);
    }

    #[test]
    fn a_tree_is_trusted_under_a_verifier_only_with_a_matching_marker() {
        let _g = ENV.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("SEEDDRIVE_META_CACHE_MB");
        let c = scratch("marker");
        let mf = b"the manifest";
        assert!(tree_trusted(&c, ID_A, None, None), "no verifier (lab escape): as before");
        assert!(!tree_trusted(&c, ID_A, Some(&ver(1)), None), "verifier, no marker: not trusted");
        mark_verified(&c, ID_A, mf, &ver(1));
        assert!(tree_trusted(&c, ID_A, Some(&ver(1)), None));
        assert!(tree_trusted(&c, ID_A, Some(&ver(1)), Some(&shake_bytes(&[mf]))), "head names this manifest");
        assert!(!tree_trusted(&c, ID_A, Some(&ver(1)), Some(&shake_bytes(&[b"another"]))), "head names a different manifest");
        assert!(!tree_trusted(&c, ID_A, Some(&ver(2)), None), "a different pin set must re-verify");
        let mut cut = ver(1);
        cut.require_pq = true;
        assert!(!tree_trusted(&c, ID_A, Some(&cut), None), "after the PQ cutover an old marker no longer counts");
    }
}
