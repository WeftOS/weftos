//! Round-trip tests for `overlay_rt`. Correctness only, nothing here depends on timing.
//!
//! The store is a bucket reached through the mesh mock's `Gcs` client. The client takes its endpoint from
//! `WEFT_GCS_BASE` (the patched mock); that variable is process-wide, so every test that touches a bucket
//! holds `LOCK` while it runs. `rt_inprocess_*` use a tiny in-process server (`MemGcs`, std only);
//! `rt_loopback_bucket` runs the same scenario against whatever `WEFT_GCS_BASE` pointed at when the test
//! binary started (the stdlib fake, or the RustFS facade) and skips with a message when unset or unreachable.
use super::*;
use std::os::unix::fs::PermissionsExt;
use crate::overlay::{EntryKind, RealUpper, UpperEntry};
use std::io::{BufRead, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, OnceLock};

// ---- environment: one endpoint at a time ----

static LOCK: Mutex<()> = Mutex::new(());
static EXT: OnceLock<Option<String>> = OnceLock::new();

fn ext_locked() -> Option<String> {
    EXT.get_or_init(|| std::env::var("WEFT_GCS_BASE").ok().filter(|s| !s.is_empty())).clone()
}

/// The endpoint the process was started with, if any (read before any test overwrites it).
/// The bucket the loopback tests use: WEFT_D2_BUCKET, default `d2rt-bucket` (gcsfake accepts any; the RustFS facade needs it created, e.g. `drive`).
fn bucket_name() -> String {
    std::env::var("WEFT_D2_BUCKET").unwrap_or_else(|_| "d2rt-bucket".into())
}

fn ext_base() -> Option<String> {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    ext_locked()
}

/// Run `f` with the mock client pointed at `base` (and a dummy bearer token, never a real one).
/// The round trips publish unsigned synthetic seeds, so they run with the lab escape (`SEEDDRIVE_VERIFY=off`), holding
/// the verifier tests' env lock so those tests never see it (they set and clear the same variables).
fn with_base<T>(base: &str, f: impl FnOnce() -> T) -> T {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _e = crate::verify_policy::tests::ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let _ = ext_locked();
    std::env::set_var("WEFT_GCS_BASE", base);
    std::env::set_var("GCS_TOKEN", std::env::var("WEFT_GCS_TOKEN").unwrap_or_else(|_| "d2rt-loopback".into()));
    let (mode, pin) = (std::env::var_os("SEEDDRIVE_VERIFY"), std::env::var_os("SEEDDRIVE_VERIFY_PIN"));
    std::env::set_var("SEEDDRIVE_VERIFY", "off");
    std::env::remove_var("SEEDDRIVE_VERIFY_PIN");
    let r = f();
    match mode { Some(v) => std::env::set_var("SEEDDRIVE_VERIFY", v), None => std::env::remove_var("SEEDDRIVE_VERIFY") }
    if let Some(v) = pin { std::env::set_var("SEEDDRIVE_VERIFY_PIN", v) }
    r
}

fn workdir(name: &str) -> PathBuf {
    let base = std::env::var("CARGO_TARGET_DIR").unwrap_or_else(|_| "target".into());
    let d = Path::new(&base).join(format!("d2rt-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn raw_status(base: &str, path: &str) -> Option<u16> {
    let hostport = base.strip_prefix("http://")?.trim_end_matches('/');
    let addr = std::net::ToSocketAddrs::to_socket_addrs(hostport).ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, std::time::Duration::from_secs(2)).ok()?;
    s.set_read_timeout(Some(std::time::Duration::from_secs(5))).ok()?;
    s.write_all(format!("GET {path} HTTP/1.1\r\nHost: {hostport}\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    out.split_whitespace().nth(1)?.parse().ok()
}

/// Does the Gcs client really talk to `base`? (An unpatched mock ignores WEFT_GCS_BASE.)
fn client_honours_base(g: &Gcs, base: &str) -> bool {
    g.put("probe", b"x", None).is_ok() && raw_status(base, &format!("/{}/{}probe", g.bucket, g.prefix)) == Some(200)
}

// ---- an in-process GCS subset: GET (Range) / HEAD / PUT (generation match) / DELETE ----

struct St {
    objs: BTreeMap<String, (Vec<u8>, i64)>,
    gen: i64,
}

struct MemGcs {
    base: String,
    st: Arc<Mutex<St>>,
}

impl MemGcs {
    fn start() -> MemGcs {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let st = Arc::new(Mutex::new(St { objs: BTreeMap::new(), gen: 1000 }));
        let s2 = st.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let s3 = s2.clone();
                std::thread::spawn(move || serve(c, s3));
            }
        });
        MemGcs { base, st }
    }
    fn objects(&self) -> usize {
        self.st.lock().unwrap().objs.len()
    }
}

fn reply(s: &mut TcpStream, code: u16, hdr: &[(&str, String)], len: usize, body: Option<&[u8]>) {
    let mut h = format!("HTTP/1.1 {code} X\r\nContent-Length: {len}\r\n");
    for (k, v) in hdr {
        h.push_str(&format!("{k}: {v}\r\n"));
    }
    h.push_str("\r\n");
    let _ = s.write_all(h.as_bytes());
    if let Some(b) = body {
        let _ = s.write_all(b);
    }
}

fn serve(mut s: TcpStream, st: Arc<Mutex<St>>) {
    let Ok(rs) = s.try_clone() else { return };
    let mut r = std::io::BufReader::new(rs);
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut it = line.split_whitespace();
        let (method, path) = (it.next().unwrap_or("").to_string(), it.next().unwrap_or("").split('?').next().unwrap_or("").trim_start_matches('/').to_string());
        let mut hd = BTreeMap::new();
        loop {
            let mut l = String::new();
            if r.read_line(&mut l).unwrap_or(0) == 0 || l.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = l.split_once(':') {
                hd.insert(k.trim().to_lowercase(), v.trim().to_string());
            }
        }
        let mut body = vec![0u8; hd.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0)];
        if r.read_exact(&mut body).is_err() {
            return;
        }
        let close = hd.get("connection").is_some_and(|v| v.eq_ignore_ascii_case("close"));
        let mut g = st.lock().unwrap();
        let cur = g.objs.get(&path).cloned();
        match method.as_str() {
            "PUT" => {
                let want: Option<i64> = hd.get("x-goog-if-generation-match").and_then(|v| v.parse().ok());
                if want.is_some_and(|w| w != cur.as_ref().map(|c| c.1).unwrap_or(0)) {
                    reply(&mut s, 412, &[], 0, None);
                } else {
                    g.gen += 1;
                    let n = g.gen;
                    g.objs.insert(path, (body, n));
                    reply(&mut s, 200, &[("x-goog-generation", n.to_string())], 0, None);
                }
            }
            "GET" | "HEAD" => match cur {
                None => reply(&mut s, 404, &[], 0, None),
                Some((d, n)) => {
                    let gh = [("x-goog-generation", n.to_string())];
                    let rg = hd.get("range").and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-')).and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)));
                    let head = method == "HEAD";
                    match rg {
                        Some((a, b)) if a < d.len() => {
                            let sl = &d[a..=b.min(d.len() - 1)];
                            reply(&mut s, 206, &gh, sl.len(), if head { None } else { Some(sl) });
                        }
                        _ => reply(&mut s, 200, &gh, d.len(), if head { None } else { Some(&d) }),
                    }
                }
            },
            "DELETE" => {
                g.objs.remove(&path);
                reply(&mut s, 204, &[], 0, None);
            }
            _ => reply(&mut s, 501, &[], 0, None),
        }
        if close {
            return;
        }
    }
}

// ---- a model of an overlay upper directory plus the merged view it produces ----

#[derive(Clone, Debug)]
enum N {
    File(u32),
    Link(String),
    Dir { opaque: bool },
    Wh,
}

/// What the kernel would keep in the upper for a series of operations on the merged view, recorded next to
/// the merged directory the operations are really applied to. `UpperFs` is implemented over the record, so the
/// scan sees whiteouts and opaque directories without needing mknod or xattrs.
struct Fake {
    merged: PathBuf,
    lower: BTreeSet<String>,
    nodes: BTreeMap<String, N>,
}

fn join2(a: &str, b: &str) -> String {
    if a.is_empty() { b.to_string() } else { format!("{a}/{b}") }
}

impl Fake {
    fn new(merged: &Path) -> Fake {
        Fake { merged: merged.to_path_buf(), lower: tree_digest(merged).unwrap().into_keys().collect(), nodes: BTreeMap::new() }
    }
    /// The rebase: the merged view is the new lower, the upper starts empty.
    fn reset(&mut self) {
        self.lower = tree_digest(&self.merged).unwrap().into_keys().collect();
        self.nodes.clear();
    }
    fn abs(&self, p: &str) -> PathBuf {
        self.merged.join(p)
    }
    fn lower_has(&self, p: &str) -> bool {
        let pre = format!("{p}/");
        self.lower.contains(p) || self.lower.range(pre.clone()..).next().is_some_and(|k| k.starts_with(&pre))
    }
    /// Copy-up the directories above `p`; a directory re-created over a whiteout becomes opaque.
    fn ensure_dirs(&mut self, p: &str) {
        let segs: Vec<&str> = p.split('/').collect();
        let mut cur = String::new();
        for s in &segs[..segs.len() - 1] {
            cur = join2(&cur, s);
            match self.nodes.get(&cur) {
                Some(N::Wh) => {
                    self.nodes.insert(cur.clone(), N::Dir { opaque: true });
                }
                None => {
                    self.nodes.insert(cur.clone(), N::Dir { opaque: false });
                }
                _ => {}
            }
        }
        std::fs::create_dir_all(self.abs(p).parent().unwrap()).unwrap();
    }
    fn clear_path(&self, p: &str) {
        let a = self.abs(p);
        match std::fs::symlink_metadata(&a) {
            Ok(m) if m.is_dir() => std::fs::remove_dir_all(&a).unwrap(),
            Ok(_) => std::fs::remove_file(&a).unwrap(),
            Err(_) => {}
        }
    }
    fn write(&mut self, p: &str, data: &[u8], mode: u32) {
        self.ensure_dirs(p);
        self.clear_path(p);
        std::fs::write(self.abs(p), data).unwrap();
        std::fs::set_permissions(self.abs(p), std::fs::Permissions::from_mode(mode)).unwrap();
        self.nodes.insert(p.to_string(), N::File(mode));
    }
    fn symlink(&mut self, p: &str, target: &str) {
        self.ensure_dirs(p);
        self.clear_path(p);
        std::os::unix::fs::symlink(target, self.abs(p)).unwrap();
        self.nodes.insert(p.to_string(), N::Link(target.to_string()));
    }
    fn rm(&mut self, p: &str) {
        let hit = self.lower_has(p);
        self.clear_path(p);
        let pre = format!("{p}/");
        self.nodes.retain(|k, _| k != p && !k.starts_with(&pre));
        if hit {
            self.ensure_dirs(p);
            self.nodes.insert(p.to_string(), N::Wh);
        }
    }
    fn mkdir(&mut self, p: &str) {
        self.ensure_dirs(&format!("{p}/_"));
        std::fs::create_dir_all(self.abs(p)).unwrap();
    }
    fn chmod(&mut self, p: &str, mode: u32) {
        self.ensure_dirs(p);
        std::fs::set_permissions(self.abs(p), std::fs::Permissions::from_mode(mode)).unwrap();
        self.nodes.insert(p.to_string(), N::File(mode));
    }
    /// Copy-up with no change (chmod to the same mode, touch): shows up in the upper, not in the layer.
    fn touch(&mut self, p: &str) {
        let (d, m) = (std::fs::read(self.abs(p)).unwrap(), std::fs::metadata(self.abs(p)).unwrap().permissions().mode() & 0o777);
        self.write(p, &d, m);
    }
    /// `mv` of a directory without redirect_dir: copy every file, delete the old directory.
    fn mv_dir_by_copy(&mut self, from: &str, to: &str) {
        let files = tree_digest(&self.abs(from)).unwrap();
        for (rel, n) in files {
            let (src, dst) = (format!("{from}/{rel}"), format!("{to}/{rel}"));
            match n {
                Node::Link(t) => self.symlink(&dst, &t),
                Node::File { .. } => {
                    let (d, m) = (std::fs::read(self.abs(&src)).unwrap(), std::fs::metadata(self.abs(&src)).unwrap().permissions().mode() & 0o777);
                    self.write(&dst, &d, m);
                }
            }
        }
        self.rm(from);
    }
}

impl UpperFs for Fake {
    fn list(&self, rel: &str) -> std::io::Result<Vec<UpperEntry>> {
        let pre = if rel.is_empty() { String::new() } else { format!("{rel}/") };
        Ok(self
            .nodes
            .iter()
            .filter(|(k, _)| k.len() > pre.len() && k.starts_with(&pre) && !k[pre.len()..].contains('/'))
            .map(|(k, n)| UpperEntry {
                name: k[pre.len()..].to_string(),
                kind: match n {
                    N::File(m) => EntryKind::File { mode: *m, size: 1 },
                    N::Link(t) => EntryKind::Symlink(t.clone()),
                    N::Dir { .. } => EntryKind::Dir,
                    N::Wh => EntryKind::Whiteout,
                },
            })
            .collect())
    }
    fn is_opaque(&self, rel: &str) -> bool {
        matches!(self.nodes.get(rel), Some(N::Dir { opaque: true }))
    }
    fn redirect(&self, _rel: &str) -> Option<String> {
        None
    }
}

// ---- the scenario ----

fn big(seed: u64) -> Vec<u8> {
    (0..300 * 1024u64).map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed) >> 13) as u8).collect()
}

fn seed_files() -> BTreeMap<String, SeedEnt> {
    let f = |d: &str, m: u32| SeedEnt::File(d.as_bytes().to_vec(), m);
    BTreeMap::from([
        ("README.md".to_string(), f("readme v1\n", 0o644)),
        ("src/a.rs".into(), f("fn a() {}\n", 0o644)),
        ("src/b.rs".into(), f("fn b() {}\n", 0o644)),
        ("src/deep/c.rs".into(), f("fn c() {}\n", 0o644)),
        ("keep/k1".into(), f("k1\n", 0o644)),
        ("keep/k2".into(), f("k2\n", 0o644)),
        ("old/x1".into(), f("x1\n", 0o644)),
        ("old/x2".into(), f("x2\n", 0o644)),
        ("bin/tool".into(), f("#!/bin/sh\n", 0o755)),
        ("same.txt".into(), f("same\n", 0o644)),
        ("data/big.bin".into(), SeedEnt::File(big(1), 0o644)),
        ("link".into(), SeedEnt::Link("README.md".into())),
    ])
}

fn sealed_ops(s: &Side, layer: &str) -> BTreeSet<(String, bool)> {
    let l: LayerW = serde_json::from_slice(&std::fs::read(s.drive.state.join("layers").join(format!("{layer}.json"))).unwrap()).unwrap();
    l.ops.iter().map(|o| (o.path().to_string(), matches!(o, OpW::Put { .. }))).collect()
}

fn ops(puts: &[&str], rms: &[&str]) -> BTreeSet<(String, bool)> {
    puts.iter().map(|p| (p.to_string(), true)).chain(rms.iter().map(|p| (p.to_string(), false))).collect()
}

/// A edits through its overlay, seals from the upper, publishes; B refreshes; the merged views are compared;
/// B edits, A refreshes and rebases; compared again; A edits once more on the new base generation.
fn roundtrip(mk: &dyn Fn() -> Gcs, dir: &Path) -> Value {
    let seed = publish_seed(&mk(), &seed_files()).unwrap();
    let (ga, gb) = (mk(), mk());
    let mut a = Side::join(&ga, &dir.join("a"), "side-a").unwrap();
    let mut b = Side::join(&gb, &dir.join("b"), "side-b").unwrap();
    assert_eq!(a.drive.ix.layer, seed);
    let lower0 = tree_digest(&a.lower).unwrap();
    assert_eq!(lower0, tree_digest(&a.drive.root).unwrap(), "base generation 0 is the joined head");
    assert_eq!(tree_digest(&b.drive.root).unwrap(), lower0);

    // leg 1: A -> B
    let mut fa = Fake::new(&a.drive.root);
    assert!(a.seal(&fa, true).unwrap().is_none(), "an empty upper seals nothing");
    fa.write("src/a.rs", b"fn a() { v2 }\n", 0o644);
    fa.write("src/new.rs", b"fn new() {}\n", 0o644);
    fa.write("newdir/sub/f.txt", b"nested new\n", 0o644);
    fa.rm("src/b.rs");
    fa.rm("old");
    fa.rm("keep");
    fa.mkdir("keep");
    fa.write("keep/n", b"replacement dir\n", 0o644);
    fa.chmod("same.txt", 0o755);
    fa.touch("bin/tool");
    fa.symlink("ln2", "src/a.rs");
    fa.symlink("link", "src/new.rs");
    fa.write("data/big.bin", &big(2), 0o644);
    fa.mv_dir_by_copy("src/deep", "src/deeper");
    let l1 = a.seal(&fa, true).unwrap().expect("layer 1");
    assert_eq!(
        sealed_ops(&a, &l1),
        ops(
            &["src/a.rs", "src/new.rs", "newdir/sub/f.txt", "keep/n", "same.txt", "ln2", "link", "data/big.bin", "src/deeper/c.rs"],
            &["src/b.rs", "old/x1", "old/x2", "keep/k1", "keep/k2", "src/deep/c.rs"]
        ),
        "copy-up with no change (bin/tool) and untouched files are not in the layer"
    );
    let p1 = a.publish(&ga, &l1).unwrap();
    // the publisher accepts its own layer as the head (clears pending), then rebases: new base generation, empty upper
    assert!(a.refresh(&ga).unwrap().is_some());
    assert_eq!(a.drive.ix.layer, l1);
    let lower1 = a.rebase(&fa, true).unwrap();
    fa.reset();
    assert_eq!(tree_digest(&lower1).unwrap(), tree_digest(&a.drive.root).unwrap());
    assert!(a.seal(&fa, true).unwrap().is_none());
    assert!(b.refresh(&gb).unwrap().is_some());
    assert_eq!(tree_digest(&a.drive.root).unwrap(), tree_digest(&b.drive.root).unwrap(), "leg 1: merged views are byte-identical");
    assert_eq!(b.drive.ix.layer, l1);
    assert_eq!(tree_digest(&tree_dir(&dir.join("a"), "lower-0")).unwrap(), lower0, "the lower never changes underneath the overlay");

    // leg 2: B -> A
    let mut fb = Fake::new(&b.drive.root);
    b.rebase(&fb, true).unwrap();
    fb.write("keep/n", b"edited on the receiving side\n", 0o644);
    fb.rm("newdir/sub/f.txt");
    fb.write("from_b.txt", b"hello from b\n", 0o644);
    fb.write("src/deeper/d.rs", b"fn d() {}\n", 0o644);
    fb.chmod("bin/tool", 0o644);
    let l2 = b.seal(&fb, true).unwrap().expect("layer 2");
    assert_eq!(sealed_ops(&b, &l2), ops(&["keep/n", "from_b.txt", "src/deeper/d.rs", "bin/tool"], &["newdir/sub/f.txt"]));
    let p2 = b.publish(&gb, &l2).unwrap();
    assert!(b.refresh(&gb).unwrap().is_some());
    b.rebase(&fb, true).unwrap();
    fb.reset();
    assert!(a.refresh(&ga).unwrap().is_some());
    assert_eq!(tree_digest(&a.drive.root).unwrap(), tree_digest(&b.drive.root).unwrap(), "leg 2: merged views are byte-identical");
    a.rebase(&fa, true).unwrap();
    fa.reset();

    // leg 3: A again, on its newest base generation
    fa.write("leg3.txt", b"third leg\n", 0o644);
    fa.rm("README.md");
    let l3 = a.seal(&fa, true).unwrap().expect("layer 3");
    assert_eq!(sealed_ops(&a, &l3), ops(&["leg3.txt"], &["README.md"]));
    let p3 = a.publish(&ga, &l3).unwrap();
    assert!(a.refresh(&ga).unwrap().is_some());
    a.rebase(&fa, true).unwrap();
    assert!(b.refresh(&gb).unwrap().is_some());
    assert_eq!(tree_digest(&a.drive.root).unwrap(), tree_digest(&b.drive.root).unwrap(), "leg 3: merged views are byte-identical");
    assert_eq!(tree_digest(&tree_dir(&dir.join("a"), "lower-0")).unwrap(), lower0, "generation 0 untouched to the end");
    json!({"seed": seed, "files": tree_digest(&b.drive.root).unwrap().len(), "published": [p1, p2, p3]})
}

fn tree_dir(d: &Path, n: &str) -> PathBuf {
    d.join(n)
}

fn mem_client() -> impl Fn() -> Gcs {
    || Gcs::new(&bucket_name(), "env").unwrap().with_prefix("d2rt/")
}

// ---- tests ----

#[test]
fn rt_inprocess_fake_upper_round_trip() {
    let srv = MemGcs::start();
    let dir = workdir("inproc");
    let out = with_base(&srv.base, || {
        let mk = mem_client();
        if !client_honours_base(&mk(), &srv.base) {
            eprintln!("SKIP rt_inprocess_fake_upper_round_trip: the mesh mock ignores WEFT_GCS_BASE (needs the patched mock)");
            return None;
        }
        Some(roundtrip(&mk, &dir))
    });
    if let Some(v) = out {
        eprintln!("{v}");
        assert!(srv.objects() > 6);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rt_loopback_bucket() {
    let Some(base) = ext_base() else {
        eprintln!("SKIP rt_loopback_bucket: WEFT_GCS_BASE is not set (e.g. http://127.0.0.1:9199 for gcsfake.py, or the RustFS facade)");
        return;
    };
    if raw_status(&base, "/d2rt-reachability-probe").is_none() {
        eprintln!("SKIP rt_loopback_bucket: {base} is not reachable");
        return;
    }
    let dir = workdir("loopback");
    let prefix = format!("d2rt/{}-{}/", std::process::id(), now_ms());
    let out = with_base(&base, || {
        let mk = || Gcs::new(&bucket_name(), "env").unwrap().with_prefix(&prefix);
        if !client_honours_base(&mk(), &base) {
            eprintln!("SKIP rt_loopback_bucket: the mesh mock ignores WEFT_GCS_BASE (needs the patched mock) or {base} refuses the probe");
            return None;
        }
        Some(roundtrip(&mk, &dir))
    });
    if let Some(v) = out {
        eprintln!("loopback {base}: {v}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rt_upper_scan_and_tree_scan_seal_the_same_ops() {
    // the same edits sealed by a full tree scan (the Mac path) and by the upper scan give the same op set
    let srv = MemGcs::start();
    let dir = workdir("equiv");
    let done = with_base(&srv.base, || {
        let mk = mem_client();
        if !client_honours_base(&mk(), &srv.base) {
            eprintln!("SKIP rt_upper_scan_and_tree_scan_seal_the_same_ops: the mesh mock ignores WEFT_GCS_BASE");
            return false;
        }
        publish_seed(&mk(), &seed_files()).unwrap();
        let g = mk();
        let (mut full, mut upper) = (Side::join(&g, &dir.join("full"), "full").unwrap(), Side::join(&g, &dir.join("upper"), "upper").unwrap());
        let (mut ff, mut fu) = (Fake::new(&full.drive.root), Fake::new(&upper.drive.root));
        for f in [&mut ff, &mut fu] {
            f.write("src/a.rs", b"edited\n", 0o644);
            f.rm("src/deep");
            f.rm("old/x1");
            f.rm("keep");
            f.mkdir("keep");
            f.write("keep/z", b"z\n", 0o644);
            f.symlink("link", "elsewhere");
            f.chmod("bin/tool", 0o644);
            f.touch("same.txt");
        }
        let lf = capture_from(&mut full.drive, &TreeSource).unwrap().unwrap();
        let lu = upper.seal(&fu, true).unwrap().unwrap();
        assert_eq!(sealed_ops(&full, &lf), sealed_ops(&upper, &lu));
        assert_eq!(tree_digest(&full.drive.root).unwrap(), tree_digest(&upper.drive.root).unwrap());
        true
    });
    if done {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rt_real_upper_directory_plain_files_and_probe_fallback() {
    // a real upper directory on disk (new and changed files; whiteouts need mknod and are covered by Fake)
    let srv = MemGcs::start();
    let dir = workdir("realupper");
    let done = with_base(&srv.base, || {
        let mk = mem_client();
        if !client_honours_base(&mk(), &srv.base) {
            eprintln!("SKIP rt_real_upper_directory_plain_files_and_probe_fallback: the mesh mock ignores WEFT_GCS_BASE");
            return false;
        }
        publish_seed(&mk(), &seed_files()).unwrap();
        let (ga, gb) = (mk(), mk());
        let mut a = Side::join(&ga, &dir.join("a"), "real-a").unwrap();
        let mut b = Side::join(&gb, &dir.join("b"), "real-b").unwrap();
        let upper = dir.join("upper");
        let merged = a.drive.root.clone();
        let put = |rel: &str, data: &[u8]| {
            for root in [&upper, &merged] {
                let p = root.join(rel);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, data).unwrap();
            }
        };
        put("x/new.txt", b"new in the upper\n");
        put("src/a.rs", b"changed through copy-up\n");
        let up = RealUpper::new(&upper);
        let l1 = a.seal(&up, true).unwrap().unwrap();
        assert_eq!(sealed_ops(&a, &l1), ops(&["x/new.txt", "src/a.rs"], &[]));
        a.publish(&ga, &l1).unwrap();
        assert!(b.refresh(&gb).unwrap().is_some());
        assert_eq!(tree_digest(&a.drive.root).unwrap(), tree_digest(&b.drive.root).unwrap());
        // this build cannot read overlay xattrs (no devtools/linux): the source says so and capture scans the tree
        assert!(!crate::overlay::XATTR_PROBES || cfg!(all(target_os = "linux", feature = "devtools")));
        let before = a.drive.ix.layer.clone();
        put("y/second.txt", b"found by the fallback\n");
        let l2 = a.seal(&up, crate::overlay::XATTR_PROBES).unwrap().unwrap();
        assert_ne!(l2, before);
        assert_eq!(sealed_ops(&a, &l2), ops(&["y/second.txt"], &[]));
        true
    });
    if done {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rt_publish_refuses_altered_and_stale_layers() {
    let srv = MemGcs::start();
    let dir = workdir("refuse");
    let done = with_base(&srv.base, || {
        let mk = mem_client();
        if !client_honours_base(&mk(), &srv.base) {
            eprintln!("SKIP rt_publish_refuses_altered_and_stale_layers: the mesh mock ignores WEFT_GCS_BASE");
            return false;
        }
        publish_seed(&mk(), &seed_files()).unwrap();
        let g = mk();
        let mut a = Side::join(&g, &dir.join("a"), "refuse-a").unwrap();
        let mut fa = Fake::new(&a.drive.root);
        fa.write("src/a.rs", b"one\n", 0o644);
        let l1 = a.seal(&fa, true).unwrap().unwrap();
        // an altered layer (ops changed after signing) is refused before anything is written
        let path = a.drive.state.join("layers").join(format!("{l1}.json"));
        let mut l: LayerW = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        l.ops.push(OpW::Rm { path: "README.md".into() });
        let n = srv.objects();
        assert!(publish_layer(&g, &a.drive.cache, &l, &device_pubkey(&a.drive.state).unwrap()).is_err());
        // so is a layer signed by another key
        let good: LayerW = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let other = hex(&SigningKey::from_bytes(&[9u8; 32]).verifying_key().to_bytes());
        assert!(publish_layer(&g, &a.drive.cache, &good, &other).is_err());
        assert_eq!(srv.objects(), n, "nothing was written");
        // the real one goes through once; publishing it again is refused (its parent is no longer the head)
        a.publish(&g, &l1).unwrap();
        assert!(a.publish(&g, &l1).is_err());
        true
    });
    if done {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ---- a real overlay upper, recorded on Linux by scripts/overlay_dump.py ----

/// The upper directory of a real overlay mount as `overlay_dump.py` read it (kinds, opaque, redirect).
struct Recorded(BTreeMap<String, Value>);

impl UpperFs for Recorded {
    fn list(&self, rel: &str) -> std::io::Result<Vec<UpperEntry>> {
        let pre = if rel.is_empty() { String::new() } else { format!("{rel}/") };
        Ok(self
            .0
            .iter()
            .filter(|(k, _)| k.len() > pre.len() && k.starts_with(&pre) && !k[pre.len()..].contains('/'))
            .map(|(k, v)| UpperEntry {
                name: k[pre.len()..].to_string(),
                kind: match v["t"].as_str().unwrap() {
                    "wh" => EntryKind::Whiteout,
                    "dir" => EntryKind::Dir,
                    "link" => EntryKind::Symlink(v["target"].as_str().unwrap().to_string()),
                    _ => EntryKind::File { mode: v["mode"].as_u64().unwrap() as u32, size: 1 },
                },
            })
            .collect())
    }
    fn is_opaque(&self, rel: &str) -> bool {
        self.0.get(rel).is_some_and(|v| v["opaque"] == true)
    }
    fn redirect(&self, rel: &str) -> Option<String> {
        self.0.get(rel).and_then(|v| v["redirect"].as_str().map(String::from))
    }
}

fn seed_from_dir(root: &Path) -> BTreeMap<String, SeedEnt> {
    tree_digest(root)
        .unwrap()
        .into_iter()
        .map(|(rel, n)| match n {
            Node::Link(t) => (rel, SeedEnt::Link(t)),
            Node::File { mode, .. } => (rel.clone(), SeedEnt::File(std::fs::read(root.join(&rel)).unwrap(), mode)),
        })
        .collect()
}

#[test]
fn rt_recorded_real_overlay() {
    // WEFT_OVERLAY_DUMP=<dir written by scripts/overlay_dump.py on a Linux host>; skipped when unset
    let Ok(dump) = std::env::var("WEFT_OVERLAY_DUMP") else {
        eprintln!("SKIP rt_recorded_real_overlay: WEFT_OVERLAY_DUMP is not set (run scripts/overlay_dump.py on Linux)");
        return;
    };
    let dump = PathBuf::from(dump);
    let (lower, merged) = (dump.join("lower"), dump.join("merged"));
    let up = Recorded(serde_json::from_slice(&std::fs::read(dump.join("upper.json")).unwrap()).unwrap());
    assert!(up.0.values().any(|v| v["t"] == "wh") && up.0.values().any(|v| v["opaque"] == true), "the dump should hold whiteouts and an opaque dir");
    // the independent expectation: what differs between the base and the merged view the kernel showed
    let (dl, dm) = (tree_digest(&lower).unwrap(), tree_digest(&merged).unwrap());
    let want: BTreeSet<(String, bool)> = dm.iter().filter(|(p, n)| dl.get(*p) != Some(*n)).map(|(p, _)| (p.clone(), true)).chain(dl.keys().filter(|p| !dm.contains_key(*p)).map(|p| (p.clone(), false))).collect();
    let srv = MemGcs::start();
    let dir = workdir("recorded");
    let done = with_base(&srv.base, || {
        let mk = mem_client();
        if !client_honours_base(&mk(), &srv.base) {
            eprintln!("SKIP rt_recorded_real_overlay: the mesh mock ignores WEFT_GCS_BASE");
            return false;
        }
        publish_seed(&mk(), &seed_from_dir(&lower)).unwrap();
        let (ga, gb) = (mk(), mk());
        let mut a = Side::join(&ga, &dir.join("a"), "rec-a").unwrap();
        let mut b = Side::join(&gb, &dir.join("b"), "rec-b").unwrap();
        // A's merged view becomes what the mount showed
        std::fs::remove_dir_all(&a.drive.root).unwrap();
        copy_tree(&merged, &a.drive.root).unwrap();
        let l1 = a.seal(&up, true).unwrap().expect("layer");
        assert_eq!(sealed_ops(&a, &l1), want, "ops from the real upper == base vs merged difference");
        a.publish(&ga, &l1).unwrap();
        assert!(b.refresh(&gb).unwrap().is_some());
        assert_eq!(tree_digest(&b.drive.root).unwrap(), dm, "B's tree equals the merged view of the real overlay");
        eprintln!("recorded real overlay: {} ops sealed, B identical to the mount's merged view", want.len());
        true
    });
    if done {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// recover and the pre-refresh seal take their candidates from the ChangeSource, not from a full tree scan. Bucket-free:
/// two files change on disk, but the upper dir only reports one of them, so only that one may be sealed. The other one
/// is what a full scan (the Mac path) would also have sealed.
#[test]
fn rt_recover_and_pre_refresh_seal_use_the_change_source() {
    let dir = workdir("srcrecover");
    let mkdrive = |tag: &str| {
        let root = dir.join(tag).join("root");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), b"one\n").unwrap();
        std::fs::write(root.join("src/b.rs"), b"two\n").unwrap();
        let mut d = Drive::open(&root, &dir.join(tag).join("state"), "t", false).unwrap();
        d.capture(&BTreeSet::new(), true).unwrap().unwrap(); // offline baseline, as `up --offline` does
        (d, root)
    };
    for tag in ["recover", "refresh"] {
        let (mut d, root) = mkdrive(tag);
        std::fs::write(root.join("src/a.rs"), b"changed, and in the upper\n").unwrap();
        std::fs::write(root.join("src/b.rs"), b"changed, but NOT reported by the upper\n").unwrap();
        let mut up = Fake::new(&root);
        up.write("src/a.rs", b"changed, and in the upper\n", 0o644);
        let src = UpperSource::new(&up, true);
        let layer = if tag == "recover" {
            d.recover_with(None, &src).unwrap();
            d.ix.layer.clone()
        } else {
            let old = Tree::default(); // an offline drive has no base head
            let (sealed, _fp) = d.seal_before_refresh_src(&old, &[], &[], false, &src).unwrap();
            sealed.expect("the upper reported a change")
        };
        let l: LayerW = serde_json::from_slice(&std::fs::read(d.state.join("layers").join(format!("{layer}.json"))).unwrap()).unwrap();
        let paths: Vec<String> = l.ops.iter().map(|o| o.path().to_string()).collect();
        assert_eq!(paths, vec!["src/a.rs".to_string()], "{tag}: only the path the source reported is sealed");
        // and with the tree source the same disk state seals both (the Mac behaviour is unchanged)
        let (mut d2, root2) = mkdrive(&format!("{tag}-tree"));
        std::fs::write(root2.join("src/a.rs"), b"changed, and in the upper\n").unwrap();
        std::fs::write(root2.join("src/b.rs"), b"changed, but NOT reported by the upper\n").unwrap();
        d2.recover(None).unwrap();
        let l2 = d2.ix.layer.clone();
        let l2: LayerW = serde_json::from_slice(&std::fs::read(d2.state.join("layers").join(format!("{l2}.json"))).unwrap()).unwrap();
        assert_eq!(l2.ops.len(), 2, "{tag}: the tree source seals both");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs `f` against the bucket named by WEFT_GCS_BASE (a loopback gcsfake or the RustFS facade) when the mesh mock honours it.
/// Without the login, a bucket or the patched mock the test prints SKIP and returns (it then shows as passed, as `rt_loopback_bucket` does).
fn with_loopback(name: &str, f: impl FnOnce(&dyn Fn() -> Gcs, &Path)) {
    let Some(base) = ext_base() else {
        eprintln!("SKIP {name}: WEFT_GCS_BASE is not set");
        return;
    };
    if raw_status(&base, "/d2rt-reachability-probe").is_none() {
        eprintln!("SKIP {name}: {base} is not reachable");
        return;
    }
    let dir = workdir(name);
    let prefix = format!("d2rt/{name}-{}-{}/", std::process::id(), now_ms());
    let ran = with_base(&base, || {
        let mk = || Gcs::new(&bucket_name(), "env").unwrap().with_prefix(&prefix);
        if !client_honours_base(&mk(), &base) {
            eprintln!("SKIP {name}: the mesh mock ignores WEFT_GCS_BASE (needs the patched mock)");
            return false;
        }
        f(&mk, &dir);
        true
    });
    if ran {
        eprintln!("RAN {name} against {base}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn rt_loopback_refresh_upper_seals_from_the_upper_then_joins_the_new_head() {
    with_loopback("refresh_upper", |mk, dir| {
        publish_seed(&mk(), &seed_files()).unwrap();
        let (ga, gb) = (mk(), mk());
        let mut a = Side::join(&ga, &dir.join("a"), "ru-a").unwrap();
        let mut b = Side::join(&gb, &dir.join("b"), "ru-b").unwrap();
        // A publishes a new head
        let mut fa = Fake::new(&a.drive.root);
        fa.write("from_a.txt", b"a was here\n", 0o644);
        let l1 = a.seal(&fa, true).unwrap().expect("layer 1");
        a.publish(&ga, &l1).unwrap();
        // B has two on-disk edits but its upper reports only one; the pre-refresh seal must follow the upper
        let mut fb = Fake::new(&b.drive.root);
        fb.write("from_b.txt", b"b was here\n", 0o644);
        std::fs::write(b.drive.root.join("unreported.txt"), b"on disk, not in the upper\n").unwrap();
        let r = b.refresh_upper(&gb, &fb, true).unwrap().expect("a newer head exists");
        let sealed = r["sealed_before"].as_str().expect("B's upper edit is sealed before the join").to_string();
        assert_eq!(sealed_ops(&b, &sealed), ops(&["from_b.txt"], &[]), "only the path the upper reported was sealed");
        assert!(b.drive.root.join("from_a.txt").exists(), "the new head was joined");
        assert_eq!(std::fs::read(b.drive.root.join("from_b.txt")).unwrap(), b"b was here\n", "B's edit survives the join");
        assert!(!b.drive.state.join("refresh.intent").exists());
    });
}

#[test]
fn rt_loopback_recover_upper_seals_what_the_upper_holds_after_a_crash() {
    with_loopback("recover_upper", |mk, dir| {
        publish_seed(&mk(), &seed_files()).unwrap();
        let gb = mk();
        let mut b = Side::join(&gb, &dir.join("b"), "rc-b").unwrap();
        let mut fb = Fake::new(&b.drive.root);
        fb.write("crash_edit.txt", b"made before the crash\n", 0o644);
        std::fs::write(b.drive.root.join("unreported.txt"), b"on disk, not in the upper\n").unwrap();
        // the daemon dies before sealing: drop the drive and reopen it on the same dirs, as `up` does after a kill
        let (root, state, dir_b, lower, generation) = (b.drive.root.clone(), b.drive.state.clone(), b.dir.clone(), b.lower.clone(), b.generation);
        drop(b);
        let drive = Drive::open(&root, &state, "rc-b", false).unwrap();
        let mut b = Side { drive, dir: dir_b, lower, generation };
        let before = b.drive.ix.layer.clone();
        let r = b.recover_upper(Some(&gb), &fb, true).unwrap();
        let sealed = r["rescan_sealed"].as_str().expect("recovery seals the upper's edit").to_string();
        assert_ne!(sealed, before);
        assert_eq!(sealed_ops(&b, &sealed), ops(&["crash_edit.txt"], &[]), "only the path the upper reported was sealed");
    });
}
