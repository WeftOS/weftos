//! meshctl: the client. It branches locally with copy-on-write, seals and signs a
//! delta layer, uploads new blobs straight to RustFS, and talks to meshd for metadata only.
//! There is no git on a client; the word never appears below.
use crate::common::*;
use crate::s3::{self, S3};
use ed25519_dalek::SigningKey;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub static API_CALLS: AtomicU64 = AtomicU64::new(0);
pub static BLOBS_FETCHED: AtomicU64 = AtomicU64::new(0);
pub static BLOBS_REUSED: AtomicU64 = AtomicU64::new(0);
pub static BLOBS_UPLOADED: AtomicU64 = AtomicU64::new(0);
pub static TREE_FULL: AtomicU64 = AtomicU64::new(0);
pub static TREE_INCREMENTAL: AtomicU64 = AtomicU64::new(0);
pub static PACKS_UPLOADED: AtomicU64 = AtomicU64::new(0);
pub static PACK_REQS: AtomicU64 = AtomicU64::new(0);
pub static FILES_HASHED: AtomicU64 = AtomicU64::new(0);

#[derive(Serialize, Deserialize, Clone)]
pub struct Cfg {
    pub root: PathBuf,
    pub server: String,
    pub machine: String,
    pub role: String,
    pub creds: PathBuf,
}

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct IdxEnt {
    pub ent: Ent,
    pub mtime_ns: i64,
}

#[derive(Serialize, Deserialize, Default)]
pub struct State {
    pub layer: String,
    pub idx: BTreeMap<String, IdxEnt>,
    /// Path prefixes that are never materialised here (sparse checkout; blobs are never fetched).
    #[serde(default)]
    pub skip: Vec<String>,
}

impl Cfg {
    pub fn load(root: &Path) -> Res<Cfg> {
        let b = std::fs::read(root.join("config.json")).map_err(|e| format!("{}/config.json: {e} (run init)", root.display()))?;
        Ok(serde_json::from_slice(&b)?)
    }
    pub fn cas(&self, h: &str) -> PathBuf {
        self.root.join("cas").join(&h[..2]).join(&h[2..])
    }
    fn key(&self) -> Res<SigningKey> {
        let b = std::fs::read(self.root.join("key"))?;
        let a: [u8; 32] = unhex(String::from_utf8_lossy(&b).trim()).and_then(|v| v.try_into().ok()).ok_or("bad key file")?;
        Ok(SigningKey::from_bytes(&a))
    }
    pub fn s3(&self) -> Res<S3> {
        S3::from_env_file(&self.creds)
    }

    pub fn api(&self, method: &str, path: &str, body: Option<&[u8]>) -> Res<(u16, Value)> {
        API_CALLS.fetch_add(1, Relaxed);
        let url = format!("{}{}", self.server, path);
        let rq = ureq::request(method, &url).set("X-Mesh-Machine", &self.machine).timeout(std::time::Duration::from_secs(900));
        let r = match body {
            Some(b) => rq.send_bytes(b),
            None => rq.call(),
        };
        match r {
            Ok(resp) => {
                let code = resp.status();
                Ok((code, resp.into_json().unwrap_or(Value::Null)))
            }
            Err(ureq::Error::Status(code, resp)) => Ok((code, resp.into_json().unwrap_or(Value::Null))),
            Err(e) => err(format!("{method} {url}: {e}")),
        }
    }

    fn api_ok(&self, method: &str, path: &str, body: Option<&[u8]>) -> Res<Value> {
        let (c, v) = self.api(method, path, body)?;
        if c / 100 != 2 {
            return err(format!("{method} {path}: {c} {v}"));
        }
        Ok(v)
    }

    /// The composed tree at a layer: the local metadata cache, else the parent's cached tree plus this
    /// layer's ops (one small fetch), else the whole tree from the server.
    pub fn tree(&self, layer: &str) -> Res<Tree> {
        let p = self.root.join("trees").join(format!("{layer}.json"));
        if let Ok(b) = std::fs::read(&p) {
            return Ok(serde_json::from_slice(&b)?);
        }
        let lj = self.api_ok("GET", &format!("/v1/layer/{layer}"), None)?;
        if let Some(parent) = lj["parents"][0].as_str() {
            if self.root.join("trees").join(format!("{parent}.json")).exists() {
                let mut t = self.tree(parent)?;
                let l: LayerW = serde_json::from_value(lj)?;
                apply_ops(&mut t, &l.ops);
                self.cache_tree(layer, &t)?;
                TREE_INCREMENTAL.fetch_add(1, Relaxed);
                return Ok(t);
            }
        }
        let v = self.api_ok("GET", &format!("/v1/tree/{layer}"), None)?;
        let t: Tree = serde_json::from_value(v["files"].clone())?;
        self.cache_tree(layer, &t)?;
        TREE_FULL.fetch_add(1, Relaxed);
        Ok(t)
    }

    fn cache_tree(&self, layer: &str, t: &Tree) -> Res<()> {
        std::fs::create_dir_all(self.root.join("trees"))?;
        std::fs::write(self.root.join("trees").join(format!("{layer}.json")), serde_json::to_vec(t)?)?;
        Ok(())
    }
}

pub fn init(root: &Path, server: &str, machine: &str, role: &str, creds: &Path) -> Res<()> {
    std::fs::create_dir_all(root)?;
    let keyp = root.join("key");
    let sk = if keyp.exists() {
        Cfg { root: root.into(), server: server.into(), machine: machine.into(), role: role.into(), creds: creds.into() }.key()?
    } else {
        let sk = SigningKey::generate(&mut rand_core::OsRng);
        std::fs::write(&keyp, hex(&sk.to_bytes()))?;
        std::fs::set_permissions(&keyp, std::fs::Permissions::from_mode(0o600))?;
        sk
    };
    let cfg = Cfg { root: root.into(), server: server.into(), machine: machine.into(), role: role.into(), creds: creds.into() };
    std::fs::write(root.join("config.json"), serde_json::to_vec_pretty(&cfg)?)?;
    let pk = hex(sk.verifying_key().as_bytes());
    cfg.api_ok("POST", "/v1/admin/register", Some(json!({"machine": machine, "pubkey": pk}).to_string().as_bytes()))?;
    Ok(())
}

fn state_path(wd: &Path) -> PathBuf {
    wd.join(".mesh").join("state.json")
}

pub fn load_state(wd: &Path) -> Res<State> {
    match std::fs::read(state_path(wd)) {
        Ok(b) => Ok(serde_json::from_slice(&b)?),
        Err(_) => Ok(State::default()),
    }
}

pub fn save_state(wd: &Path, s: &State) -> Res<()> {
    std::fs::create_dir_all(wd.join(".mesh"))?;
    // new inode every time: a hard-linked or cloned working directory must never share a state file
    let tmp = wd.join(".mesh").join(format!("state.json.{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(s)?)?;
    std::fs::rename(&tmp, state_path(wd))?;
    Ok(())
}

fn norm_mode(m: u32) -> u32 {
    if m & 0o111 != 0 { 0o755 } else { 0o644 }
}

fn mtime_ns(m: &std::fs::Metadata) -> i64 {
    m.mtime() * 1_000_000_000 + m.mtime_nsec()
}

/// Copy-on-write when the file system can; hard link (read-only) when it cannot; copy last.
pub fn cow_file(src: &Path, dst: &Path, mode: u32) -> Res<()> {
    if dst.symlink_metadata().is_ok() {
        std::fs::remove_file(dst)?;
    }
    if cfg!(target_os = "macos") {
        if reflink_copy::reflink(src, dst).is_err() {
            std::fs::copy(src, dst)?;
        }
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
    } else if mode & 0o111 == 0 && std::fs::hard_link(src, dst).is_ok() {
        // shares the read-only blob inode; a writer must go through an overlay or break the link
    } else {
        std::fs::copy(src, dst)?;
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

/// Put a local file into the blob cache without moving bytes (clone or link).
fn ingest(cfg: &Cfg, src: &Path, hash: &str) -> Res<()> {
    let dst = cfg.cas(hash);
    if dst.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(dst.parent().unwrap())?;
    let tmp = dst.with_extension(format!("t{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    if cfg!(target_os = "macos") {
        if reflink_copy::reflink(src, &tmp).is_err() {
            std::fs::copy(src, &tmp)?;
        }
    } else {
        std::fs::copy(src, &tmp)?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, &dst)?;
    Ok(())
}

fn pool(n: usize) -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new().num_threads(n).build().unwrap()
}

/// Walk a directory: (relative path, absolute path). Skips `.mesh` and `.git`.
fn walk(wd: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut stack = vec![wd.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name();
            if name == ".mesh" || name == ".git" || (d == wd && (name == "TASK.md" || name == "DONE" || name == "NOTES.md")) {
                continue;
            }
            if ft.is_dir() {
                stack.push(p);
            } else if ft.is_file() || ft.is_symlink() {
                let rel = p.strip_prefix(wd).unwrap().to_string_lossy().to_string();
                out.push((rel, p));
            }
        }
    }
    out
}

fn ent_of(p: &Path, md: &std::fs::Metadata, known: Option<&IdxEnt>) -> Res<IdxEnt> {
    let mt = mtime_ns(md);
    if md.file_type().is_symlink() {
        let t = std::fs::read_link(p)?.to_string_lossy().to_string();
        return Ok(IdxEnt { ent: Ent { mode: 0o777, size: t.len() as u64, hash: String::new(), link: Some(t) }, mtime_ns: mt });
    }
    let mode = norm_mode(md.permissions().mode());
    if let Some(k) = known {
        if k.mtime_ns == mt && k.ent.size == md.len() && k.ent.link.is_none() {
            return Ok(IdxEnt { ent: Ent { mode, ..k.ent.clone() }, mtime_ns: mt });
        }
    }
    FILES_HASHED.fetch_add(1, Relaxed);
    Ok(IdxEnt { ent: Ent { mode, size: md.len(), hash: hash_file(p)?, link: None }, mtime_ns: mt })
}

/// Scan a working directory against its index. Unchanged (size, mtime) files are not re-hashed.
pub fn scan(wd: &Path, old: &BTreeMap<String, IdxEnt>) -> Res<BTreeMap<String, IdxEnt>> {
    let files = walk(wd);
    let r: Res<Vec<(String, IdxEnt)>> = pool(16).install(|| {
        files
            .par_iter()
            .map(|(rel, p)| {
                let md = std::fs::symlink_metadata(p)?;
                Ok((rel.clone(), ent_of(p, &md, old.get(rel))?))
            })
            .collect()
    });
    Ok(r?.into_iter().collect())
}

fn meta_for(cfg: &Cfg, message: &str, wave: u32, time: Option<i64>) -> MetaW {
    // MESH_AUTHOR names the agent or person behind the change (for example `agent:T06`); the machine still signs
    let author = std::env::var("MESH_AUTHOR").unwrap_or_else(|_| cfg.machine.clone());
    MetaW {
        email: format!("{}@mesh.invalid", author.replace(' ', "_")),
        author,
        time: time.unwrap_or_else(|| (now_ms() / 1000) as i64),
        message: message.to_string(),
        machine: cfg.machine.clone(),
        role: cfg.role.clone(),
        wave,
    }
}

fn save_layer(cfg: &Cfg, l: &LayerW) -> Res<()> {
    std::fs::create_dir_all(cfg.root.join("layers"))?;
    std::fs::write(cfg.root.join("layers").join(format!("{}.json", l.name)), serde_json::to_vec(l)?)?;
    Ok(())
}

fn load_layer(cfg: &Cfg, name: &str) -> Res<LayerW> {
    Ok(serde_json::from_slice(&std::fs::read(cfg.root.join("layers").join(format!("{name}.json")))?)?)
}

/// Seal the changes in `wd` (against its index) into a signed layer. `root` seals a base layer (no parent).
pub fn seal(cfg: &Cfg, wd: &Path, message: &str, wave: u32, time: Option<i64>, root: bool) -> Res<String> {
    let mut st = load_state(wd)?;
    let cur = scan(wd, &st.idx)?;
    let mut ops = Vec::new();
    for p in st.idx.keys() {
        if !cur.contains_key(p) {
            ops.push(OpW::Rm { path: p.clone() });
        }
    }
    for (p, e) in &cur {
        if st.idx.get(p).map(|o| &o.ent) != Some(&e.ent) {
            ops.push(OpW::Put { path: p.clone(), ent: e.ent.clone() });
        }
    }
    if ops.is_empty() && !root {
        return err("nothing to seal");
    }
    let parents = if root { vec![] } else { vec![st.layer.clone()] };
    // blobs of changed files go into the cache (clone, no bytes) so publish can upload them
    for op in &ops {
        if let OpW::Put { path, ent } = op {
            if ent.link.is_none() {
                ingest(cfg, &wd.join(path), &ent.hash)?;
            }
        }
    }
    let l = sign_layer(&cfg.key()?, &cfg.machine, parents, meta_for(cfg, message, wave, time), ops);
    save_layer(cfg, &l)?;
    let mut tree = if root { Tree::new() } else { cfg.tree(&st.layer)? };
    apply_ops(&mut tree, &l.ops);
    cfg.cache_tree(&l.name, &tree)?;
    st.layer = l.name.clone();
    st.idx = cur;
    save_state(wd, &st)?;
    Ok(l.name)
}

/// Upload missing blobs straight to RustFS, then put the layer. Returns (code, body).
pub fn publish(cfg: &Cfg, name: &str, refname: Option<&str>, expect: Option<&str>) -> Res<(u16, Value)> {
    let tp = std::time::Instant::now();
    let l = load_layer(cfg, name)?;
    let hashes: Vec<String> = l
        .ops
        .iter()
        .filter_map(|o| match o {
            OpW::Put { ent, .. } if ent.link.is_none() => Some(ent.hash.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut missing: Vec<String> = Vec::new();
    for ch in hashes.chunks(20000) {
        let v = cfg.api_ok("POST", "/v1/have", Some(json!({"hashes": ch}).to_string().as_bytes()))?;
        missing.extend(v["missing"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()));
    }
    BLOBS_REUSED.fetch_add((hashes.len() - missing.len()) as u64, Relaxed);
    if !missing.is_empty() {
        let s3 = cfg.s3()?;
        let mut loose: Vec<String> = Vec::new();
        let mut small: Vec<(String, u64)> = Vec::new();
        let use_ring = std::env::var("MESH_RING").is_ok_and(|v| v != "0" && !v.is_empty());
        let mut ring_small: Vec<String> = Vec::new();
        for h in &missing {
            let len = std::fs::metadata(cfg.cas(h)).map(|m| m.len()).map_err(|e| format!("blob {h} not in cache: {e}"))?;
            if use_ring {
                // ring write path: under 256 KiB goes to the ring, the rest uploads loose
                if len < crate::ring::RING_SMALL_MAX { ring_small.push(h.clone()) } else { loose.push(h.clone()) }
            } else if len < PACK_SMALL {
                small.push((h.clone(), len))
            } else {
                loose.push(h.clone())
            }
        }
        small.sort();
        let mut packs: Vec<Vec<(String, u64)>> = vec![vec![]];
        let mut cur = 0;
        for (h, l) in small {
            if cur + l > PACK_TARGET && !packs.last().unwrap().is_empty() {
                packs.push(vec![]);
                cur = 0;
            }
            cur += l;
            packs.last_mut().unwrap().push((h, l));
        }
        packs.retain(|p| !p.is_empty());
        let loose_job = || -> Res<()> {
            let r: Res<Vec<()>> = pool(32).install(|| {
                loose
                    .par_iter()
                    .map(|h| {
                        s3.put_file(h, &cfg.cas(h))?;
                        BLOBS_UPLOADED.fetch_add(1, Relaxed);
                        Ok(())
                    })
                    .collect()
            });
            r?;
            eprintln!("publish: loose done at {} ms", tp.elapsed().as_millis());
            Ok(())
        };
        let ring_job = || -> Res<()> {
            if ring_small.is_empty() {
                return Ok(());
            }
            // append in parallel (group commit), upload streams behind; the layer waits for the acks
            let ring = crate::ring::Ring::open(cfg, &crate::ring::ring_dir(cfg), crate::ring::ring_cfg_from_env())?;
            let r: Res<Vec<()>> = pool(8).install(|| {
                ring_small
                    .par_iter()
                    .map(|h| {
                        let data = std::fs::read(cfg.cas(h))?;
                        ring.put(h, &data, false)?;
                        Ok(())
                    })
                    .collect()
            });
            r?;
            eprintln!("publish: appended at {} ms", tp.elapsed().as_millis());
            ring.commit();
            ring.wait_acked(&ring_small)?;
            eprintln!("publish: acked at {} ms", tp.elapsed().as_millis());
            BLOBS_UPLOADED.fetch_add(ring_small.len() as u64, Relaxed);
            ring.close();
            Ok(())
        };
        if use_ring {
            // loose objects and ring segments are independent: send them at the same time
            let (rl, rr) = std::thread::scope(|sc| {
                let h = sc.spawn(loose_job);
                let rr = ring_job();
                (h.join().unwrap(), rr)
            });
            rl?;
            rr?;
        } else {
            loose_job()?;
        }
        let r: Res<Vec<()>> = pool(8).install(|| {
            packs
                .par_iter()
                .map(|items| {
                    let mut data = Vec::new();
                    let mut entries = Vec::new();
                    for (h, l) in items {
                        entries.push((h.clone(), Loc { pack: String::new(), off: data.len() as u64, len: *l }));
                        data.extend(std::fs::read(cfg.cas(h))?);
                    }
                    let ph = shake_bytes(&[&data]);
                    for (_, l) in entries.iter_mut() {
                        l.pack = ph.clone();
                    }
                    s3.put_pack(&ph, &data)?;
                    cfg.api_ok("POST", "/v1/packs", Some(json!({"pack": ph, "entries": entries}).to_string().as_bytes()))?;
                    PACKS_UPLOADED.fetch_add(1, Relaxed);
                    BLOBS_UPLOADED.fetch_add(items.len() as u64, Relaxed);
                    Ok(())
                })
                .collect()
        });
        r?;
    }
    let mut path = "/v1/layer".to_string();
    if let Some(r) = refname {
        path += &format!("?ref={r}&expect={}", expect.unwrap_or("none"));
    }
    cfg.api("PUT", &path, Some(&serde_json::to_vec(&l)?))
}

/// Fetch blobs not yet in the local cache (loose objects, or packs when small files were packed).
fn fetch_blobs(cfg: &Cfg, hashes: &[String]) -> Res<()> {
    let need: Vec<String> = hashes.iter().filter(|h| !cfg.cas(h).exists()).cloned().collect();
    BLOBS_REUSED.fetch_add((hashes.len() - need.len()) as u64, Relaxed);
    if need.is_empty() {
        return Ok(());
    }
    let mut locs: BTreeMap<String, Loc> = BTreeMap::new();
    for ch in need.chunks(20000) {
        let v = cfg.api_ok("POST", "/v1/locate", Some(json!({"hashes": ch}).to_string().as_bytes()))?;
        let m: BTreeMap<String, Loc> = serde_json::from_value(v["packed"].clone())?;
        locs.extend(m);
    }
    let n = crate::blobs::fetch(&cfg.s3()?, &locs, &need, &|h| cfg.cas(h), 32)?;
    BLOBS_FETCHED.fetch_add(need.len() as u64, Relaxed);
    PACK_REQS.fetch_add(n as u64, Relaxed);
    Ok(())
}

fn put_path(cfg: &Cfg, wd: &Path, path: &str, ent: &Ent) -> Res<IdxEnt> {
    let dst = wd.join(path);
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p)?;
    }
    if let Some(t) = &ent.link {
        if dst.symlink_metadata().is_ok() {
            std::fs::remove_file(&dst)?;
        }
        std::os::unix::fs::symlink(t, &dst)?;
    } else {
        cow_file(&cfg.cas(&ent.hash), &dst, ent.mode)?;
    }
    let md = std::fs::symlink_metadata(&dst)?;
    Ok(IdxEnt { ent: ent.clone(), mtime_ns: mtime_ns(&md) })
}

/// Bring `wd` to `layer`: apply only the difference from where it is. Local edits survive unless
/// they collide with an incoming change (then nothing is touched and the paths are returned).
pub fn pull(cfg: &Cfg, wd: &Path, layer: &str) -> Res<Vec<String>> {
    let mut st = load_state(wd)?;
    if st.layer == layer {
        return Ok(vec![]);
    }
    let target = cfg.tree(layer)?;
    let cur: Tree = st.idx.iter().map(|(p, e)| (p.clone(), e.ent.clone())).collect();
    let skipped = |p: &str| st.skip.iter().any(|k| p.starts_with(k.as_str()));
    let ops: Vec<OpW> = diff_trees(&cur, &target).into_iter().filter(|o| !skipped(o.path())).collect();
    let mut conflicts = Vec::new();
    for op in &ops {
        let p = op.path();
        let Some(ix) = st.idx.get(p) else { continue };
        let Ok(md) = std::fs::symlink_metadata(wd.join(p)) else { continue };
        let modified = mtime_ns(&md) != ix.mtime_ns || md.len() != ix.ent.size && ix.ent.link.is_none();
        if modified {
            let now = ent_of(&wd.join(p), &md, None)?;
            let same_as_incoming = matches!(op, OpW::Put { ent, .. } if *ent == now.ent);
            if !same_as_incoming && now.ent != ix.ent {
                conflicts.push(p.to_string());
            }
        }
    }
    if !conflicts.is_empty() {
        return Ok(conflicts);
    }
    let hashes: Vec<String> = ops
        .iter()
        .filter_map(|o| match o {
            OpW::Put { ent, .. } if ent.link.is_none() => Some(ent.hash.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    fetch_blobs(cfg, &hashes)?;
    for op in &ops {
        if let OpW::Rm { path } = op {
            let _ = std::fs::remove_file(wd.join(path));
            st.idx.remove(path);
        }
    }
    let puts: Vec<(&String, &Ent)> = ops.iter().filter_map(|o| if let OpW::Put { path, ent } = o { Some((path, ent)) } else { None }).collect();
    let done: Res<Vec<(String, IdxEnt)>> = pool(16).install(|| puts.par_iter().map(|(p, e)| Ok(((*p).clone(), put_path(cfg, wd, p, e)?))).collect());
    for (p, e) in done? {
        st.idx.insert(p, e);
    }
    st.layer = layer.to_string();
    save_state(wd, &st)?;
    Ok(vec![])
}

/// Move a sealed branch onto a newer main: take main's changes since `base`, keep my own, and report
/// any path both sides changed differently (those need the integrator). My changes then re-seal on top of `onto`.
pub fn rebase(cfg: &Cfg, wd: &Path, base: &str, onto: &str) -> Res<Vec<String>> {
    let mut st = load_state(wd)?;
    let (tb, th, tm) = (cfg.tree(base)?, cfg.tree(&st.layer)?, cfg.tree(onto)?);
    let skipped = |p: &str| st.skip.iter().any(|k| p.starts_with(k.as_str()));
    let mine: BTreeMap<String, OpW> = diff_trees(&tb, &th).into_iter().filter(|o| !skipped(o.path())).map(|o| (o.path().to_string(), o)).collect();
    let main_ops: Vec<OpW> = diff_trees(&tb, &tm).into_iter().filter(|o| !skipped(o.path())).collect();
    let mut conflicts = Vec::new();
    for op in &main_ops {
        if let Some(m) = mine.get(op.path()) {
            let same = match (m, op) {
                (OpW::Put { ent: a, .. }, OpW::Put { ent: b, .. }) => a == b,
                (OpW::Rm { .. }, OpW::Rm { .. }) => true,
                _ => false,
            };
            if !same {
                conflicts.push(op.path().to_string());
            }
        }
    }
    if !conflicts.is_empty() {
        return Ok(conflicts);
    }
    let hashes: Vec<String> = main_ops
        .iter()
        .filter_map(|o| match o {
            OpW::Put { path, ent } if ent.link.is_none() && !mine.contains_key(path) => Some(ent.hash.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    fetch_blobs(cfg, &hashes)?;
    for op in &main_ops {
        if mine.contains_key(op.path()) {
            continue;
        }
        match op {
            OpW::Rm { path } => {
                let _ = std::fs::remove_file(wd.join(path));
                st.idx.remove(path);
            }
            OpW::Put { path, ent } => {
                st.idx.insert(path.clone(), put_path(cfg, wd, path, ent)?);
            }
        }
    }
    // the index now describes `onto`; my own paths are marked stale so the next seal re-emits them
    for (p, _) in &mine {
        match tm.get(p) {
            Some(e) => {
                st.idx.insert(p.clone(), IdxEnt { ent: e.clone(), mtime_ns: -1 });
            }
            None => {
                st.idx.remove(p);
            }
        }
    }
    st.layer = onto.to_string();
    save_state(wd, &st)?;
    Ok(vec![])
}

pub fn checkout(cfg: &Cfg, layer: &str, wd: &Path, skip: &[String]) -> Res<()> {
    std::fs::create_dir_all(wd)?;
    save_state(wd, &State { skip: skip.to_vec(), ..Default::default() })?;
    let c = pull(cfg, wd, layer)?;
    if !c.is_empty() {
        return err("checkout into a non-empty directory collided");
    }
    Ok(())
}

/// A local branch: a copy-on-write clone of a working directory (APFS clone; hard-link farm elsewhere).
pub fn branch(src: &Path, dst: &Path) -> Res<()> {
    if let Some(p) = dst.parent() {
        std::fs::create_dir_all(p)?;
    }
    let flag = if cfg!(target_os = "macos") { "-cR" } else { "-al" };
    let o = Command::new("cp").arg(flag).arg(src).arg(dst).output()?;
    if !o.status.success() {
        return err(format!("branch: {}", String::from_utf8_lossy(&o.stderr)));
    }
    Ok(())
}

/// Adopt an existing checkout: reuse every file whose hash the layer already has, fetch only the rest.
/// Reads `src` only; the new working directory is clones of the matching files.
pub fn adopt(cfg: &Cfg, src: &Path, layer: &str, wd: &Path, skip: &[String]) -> Res<Value> {
    let tree = cfg.tree(layer)?;
    let files: Vec<(&String, &Ent)> = tree.iter().filter(|(_, e)| e.link.is_none()).collect();
    let r: Res<Vec<(bool, u64)>> = pool(16).install(|| {
        files
            .par_iter()
            .map(|(p, e)| {
                let sp = src.join(p);
                let Ok(md) = std::fs::symlink_metadata(&sp) else { return Ok((false, 0)) };
                if !md.is_file() || md.len() != e.size {
                    return Ok((false, 0));
                }
                FILES_HASHED.fetch_add(1, Relaxed);
                if hash_file(&sp)? == e.hash {
                    ingest(cfg, &sp, &e.hash)?;
                    Ok((true, e.size))
                } else {
                    Ok((false, 0))
                }
            })
            .collect()
    });
    let r = r?;
    let reused = r.iter().filter(|x| x.0).count();
    let reused_bytes: u64 = r.iter().map(|x| x.1).sum();
    checkout(cfg, layer, wd, skip)?;
    Ok(json!({"files": files.len(), "reused": reused, "reused_bytes": reused_bytes, "fetched": files.len() - reused}))
}

/// A read-only working directory for `layer`: derived by hard-linking the nearest local ancestor, else a fresh checkout.
pub fn ensure_wd(cfg: &Cfg, layer: &str) -> Res<PathBuf> {
    let wd = cfg.root.join("wd").join(&layer[..16]);
    if wd.exists() {
        return Ok(wd);
    }
    // build beside it and rename into place: concurrent jobs never see (or derive from) a half-built tree
    let tmp = cfg.root.join("wd").join(format!(".{}.tmp{}", &layer[..16], std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let mut from = None;
    let mut cur = layer.to_string();
    for _ in 0..12 {
        let v = cfg.api_ok("GET", &format!("/v1/layer/{cur}"), None)?;
        let Some(p) = v["parents"][0].as_str() else { break };
        let pw = cfg.root.join("wd").join(&p[..16]);
        if pw.exists() {
            from = Some(pw);
            break;
        }
        cur = p.to_string();
    }
    match from {
        Some(pw) => {
            branch(&pw, &tmp)?;
            let c = pull(cfg, &tmp, layer)?;
            if !c.is_empty() {
                return err("ensure_wd collided");
            }
        }
        None => checkout(cfg, layer, &tmp, &[])?,
    }
    if std::fs::rename(&tmp, &wd).is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(wd)
}

/// A layer's own changes as a directory: its puts (hard-linked from the blob cache) and a whiteout per removal.
/// Stacked as overlay lower layers, a few of these replace a full working directory per layer.
fn layer_dir(cfg: &Cfg, l: &LayerW) -> Res<PathBuf> {
    let dir = cfg.root.join("ld").join(&l.name[..16]);
    if dir.exists() {
        return Ok(dir);
    }
    let hashes: Vec<String> = l
        .ops
        .iter()
        .filter_map(|o| match o {
            OpW::Put { ent, .. } if ent.link.is_none() => Some(ent.hash.clone()),
            _ => None,
        })
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    fetch_blobs(cfg, &hashes)?;
    let tmp = cfg.root.join("ld").join(format!(".{}.t{}", &l.name[..16], std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    for op in &l.ops {
        match op {
            OpW::Put { path, ent } => {
                let dst = tmp.join(path);
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                if let Some(t) = &ent.link {
                    std::os::unix::fs::symlink(t, &dst)?;
                } else {
                    let src = cfg.cas(&ent.hash);
                    // ext4 caps hard links per inode (65000); popular blobs fall back to a copy
                    if ent.mode & 0o111 != 0 || std::fs::hard_link(&src, &dst).is_err() {  // blobs are 0644, so a link has the file's own mode
                        std::fs::copy(&src, &dst)?;
                        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(ent.mode))?;
                    }
                }
            }
            OpW::Rm { path } => {
                let dst = tmp.join(path);
                if let Some(p) = dst.parent() {
                    std::fs::create_dir_all(p)?;
                }
                let c = std::ffi::CString::new(dst.to_string_lossy().as_bytes())?;
                // whiteout: character device 0/0 (any user may create one)
                if unsafe { libc::mknod(c.as_ptr(), libc::S_IFCHR, 0) } != 0 {
                    return err(format!("whiteout {}: {}", dst.display(), std::io::Error::last_os_error()));
                }
            }
        }
    }
    if std::fs::rename(&tmp, &dir).is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    Ok(dir)
}

fn layer_meta(cfg: &Cfg, name: &str) -> Res<LayerW> {
    if let Ok(l) = load_layer(cfg, name) {
        return Ok(l);
    }
    let v = cfg.api_ok("GET", &format!("/v1/layer/{name}"), None)?;
    let l: LayerW = serde_json::from_value(v)?;
    save_layer(cfg, &l)?;
    Ok(l)
}

/// Lower layers for a job over `layer`, top first, as short names under `<root>/ld`.
fn lower_stack(cfg: &Cfg, layer: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = layer.to_string();
    loop {
        let l = layer_meta(cfg, &cur)?;
        layer_dir(cfg, &l)?;
        out.push(l.name[..16].to_string());
        match l.parents.first() {
            Some(p) => cur = p.clone(),
            None => break,
        }
    }
    Ok(out)
}

/// Overlay work dirs are root-owned inside the user namespace; remove them from inside one.
fn rm_job_dir(jd: &Path) {
    if jd.exists() {
        let _ = Command::new("unshare").args(["-Ur", "rm", "-rf"]).arg(jd).output();
        let _ = std::fs::remove_dir_all(jd);
    }
}

/// Overlay job (Linux, no root): run a command over a read-only parent working directory with a
/// private upper layer, then seal the upper into a layer. `keep` limits the sealed paths.
pub fn job(cfg: &Cfg, parent: &str, name: &str, keep: &[String], cmd: &[String], wave: u32, publish_it: bool, refname: Option<&str>, expect: Option<&str>) -> Res<Value> {
    let ptree = cfg.tree(parent)?;
    let stack = lower_stack(cfg, parent)?;
    let lowers_n = stack.len();
    let ld = cfg.root.join("ld");
    let jd = cfg.root.join("jobs").join(name);
    rm_job_dir(&jd);
    for d in ["upper", "work"] {
        std::fs::create_dir_all(jd.join(d))?;
    }
    // one fixed mount path for every job: mounts are private to each job's namespace, and absolute paths
    // baked into build fingerprints stay valid from job to job
    let merged = cfg.root.join("mnt");
    std::fs::create_dir_all(&merged)?;
    let script = format!(
        "cd {} && mount -t overlay overlay -o lowerdir={},upperdir={},workdir={} {} && cd {} && exec \"$@\"",
        ld.display(), stack.join(":"), jd.join("upper").display(), jd.join("work").display(), merged.display(), merged.display()
    );
    let t = std::time::Instant::now();
    let status = Command::new("unshare")
        .args(["-Urm", "--", "sh", "-c", &script, "sh"])
        .args(cmd)
        .env("MESH_JOB_DIR", &merged)
        .status()?;
    let cmd_ms = t.elapsed().as_millis();
    // read the upper layer directly: whiteouts are removals, files are puts
    let upper = jd.join("upper");
    let mut ops = Vec::new();
    let mut puts: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![upper.clone()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d)?.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(&upper).unwrap().to_string_lossy().to_string();
            let md = std::fs::symlink_metadata(&p)?;
            let ft = md.file_type();
            let under = |pre: &str| ptree.keys().filter(|k| k.starts_with(pre)).cloned().collect::<Vec<_>>();
            if ft.is_char_device() && md.rdev() == 0 {
                let pre = format!("{rel}/");
                let mut gone = under(&pre);
                if ptree.contains_key(&rel) {
                    gone.push(rel.clone());
                }
                ops.extend(gone.into_iter().map(|path| OpW::Rm { path }));
            } else if ft.is_dir() {
                let opaque = xattr::get(&p, "user.overlay.opaque").ok().flatten().is_some_and(|v| v == b"y")
                    || xattr::get(&p, "trusted.overlay.opaque").ok().flatten().is_some_and(|v| v == b"y");
                if opaque {
                    ops.extend(under(&format!("{rel}/")).into_iter().map(|path| OpW::Rm { path }));
                }
                stack.push(p);
            } else {
                puts.push((rel, p));
            }
        }
    }
    let ents: Res<Vec<(String, Ent)>> = pool(16).install(|| {
        puts.par_iter()
            .map(|(rel, p)| {
                let md = std::fs::symlink_metadata(p)?;
                Ok((rel.clone(), ent_of(p, &md, None)?.ent))
            })
            .collect()
    });
    let mut kept_upper = 0;
    for (rel, ent) in ents? {
        if !keep.is_empty() && !keep.iter().any(|k| rel.starts_with(k.as_str())) {
            continue;
        }
        if ptree.get(&rel) == Some(&ent) {
            continue;
        }
        if ent.link.is_none() {
            ingest(cfg, &upper.join(&rel), &ent.hash)?;
        }
        kept_upper += 1;
        ops.push(OpW::Put { path: rel, ent });
    }
    if !keep.is_empty() {
        ops.retain(|o| matches!(o, OpW::Put { .. }) || keep.iter().any(|k| o.path().starts_with(k.as_str())));
    }
    let upper_bytes = disk_usage(&upper);
    let mut out = json!({"stack_depth": lowers_n, "exit": status.code(), "cmd_ms": cmd_ms as u64, "upper_puts": kept_upper, "ops": ops.len(), "upper_bytes": upper_bytes});
    if ops.is_empty() {
        rm_job_dir(&jd);
        return Ok(out);
    }
    let l = sign_layer(&cfg.key()?, &cfg.machine, vec![parent.to_string()], meta_for(cfg, &format!("job {name}"), wave, None), ops);
    save_layer(cfg, &l)?;
    let mut nt = ptree;
    apply_ops(&mut nt, &l.ops);
    cfg.cache_tree(&l.name, &nt)?;
    out["layer"] = json!(l.name);
    if publish_it {
        let (c, v) = publish(cfg, &l.name, refname, expect)?;
        out["publish"] = json!({"code": c, "resp": v});
    }
    rm_job_dir(&jd);
    Ok(out)
}

pub fn disk_usage(p: &Path) -> u64 {
    Command::new("du").arg("-sk").arg(p).output().ok().and_then(|o| String::from_utf8_lossy(&o.stdout).split_whitespace().next().and_then(|x| x.parse::<u64>().ok())).unwrap_or(0) * 1024
}

pub fn counters() -> Value {
    json!({
        "api_calls": API_CALLS.load(Relaxed),
        "s3_calls": s3::S3_CALLS.load(Relaxed),
        "up_bytes": s3::UP_BYTES.load(Relaxed),
        "down_bytes": s3::DOWN_BYTES.load(Relaxed),
        "blobs_fetched": BLOBS_FETCHED.load(Relaxed),
        "blobs_reused": BLOBS_REUSED.load(Relaxed),
        "blobs_uploaded": BLOBS_UPLOADED.load(Relaxed),
        "files_hashed": FILES_HASHED.load(Relaxed),
        "packs_uploaded": PACKS_UPLOADED.load(Relaxed),
        "tree_full": TREE_FULL.load(Relaxed),
        "tree_incremental": TREE_INCREMENTAL.load(Relaxed),
        "ring_appends": crate::ring::RING_APPENDS.load(Relaxed),
        "ring_segments": crate::ring::RING_SEGMENTS.load(Relaxed),
        "ring_fsyncs": crate::ring::RING_FSYNCS.load(Relaxed),
    })
}

/// Upload `n` distinct synthetic objects of `size` bytes with `threads` writers; returns (ms, objects/s).
pub fn bench_put(cfg: &Cfg, n: usize, size: usize, threads: usize, tag: u64) -> Res<Value> {
    let s3 = cfg.s3()?;
    let t = std::time::Instant::now();
    let r: Res<Vec<()>> = pool(threads).install(|| {
        (0..n)
            .into_par_iter()
            .map(|i| {
                let mut data = vec![0u8; size];
                let seed = format!("bench-{tag}-{i}");
                for (j, b) in data.iter_mut().enumerate() {
                    *b = seed.as_bytes()[j % seed.len()] ^ (j as u8);
                }
                let h = shake_bytes(&[&data]);
                s3.put_bytes(&h, &data)
            })
            .collect()
    });
    r?;
    let ms = t.elapsed().as_millis() as u64;
    Ok(json!({"n": n, "size": size, "threads": threads, "ms": ms, "objs_per_s": n as f64 * 1000.0 / ms.max(1) as f64}))
}
