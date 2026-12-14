//! Ring write-behind buffer: small blobs are appended to a local ring of preallocated segment
//! files and acknowledged once durable there; each full (or aged, or flushed) segment is one
//! PUT to the bucket, named by its content hash, then indexed with meshd (`POST /v1/packs`).
//!
//! Ring layout: `slots` files of `slot_bytes` each. A slot is one segment while it is in use.
//!   slot header (64 B): magic "WRING002", generation u64, rest zero
//!   record: magic u32, len u32, generation u64, hash [32], data, pad to 8
//! A record is valid only if its generation matches the slot header and its data hashes to its
//! hash, so stale bytes from an earlier use of the slot are never replayed. The segment object
//! is the slot prefix `[0..used)`, so a blob's pack location is just (offset of its data, len)
//! and existing readers (`blobs::fetch`) work unchanged.
//!
//! Crash behaviour: on open, every slot holding valid records is queued for upload again.
//! The segment name is the hash of its bytes, so a repeat PUT is the same object (and is sent
//! with `If-None-Match: *`) and the index record is keyed by that name, so it is idempotent.
use crate::client::Cfg;
use crate::common::*;
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub static RING_APPENDS: AtomicU64 = AtomicU64::new(0);
pub static RING_SEGMENTS: AtomicU64 = AtomicU64::new(0);
pub static RING_SEG_BYTES: AtomicU64 = AtomicU64::new(0);
pub static RING_FSYNCS: AtomicU64 = AtomicU64::new(0);
pub static RING_REPLAYED: AtomicU64 = AtomicU64::new(0);

const SLOT_MAGIC: &[u8; 8] = b"WRING002";
const REC_MAGIC: u32 = 0x5245_4331;
const HDR: u64 = 64;
const REC_HDR: u64 = 48;

/// Blobs of this size or more bypass the ring.
pub const RING_SMALL_MAX: u64 = 256 * 1024;

#[derive(Clone)]
pub struct RingCfg {
    pub slots: usize,
    pub slot_bytes: u64,
    pub flush_after: Duration,
    pub inflight: usize,
    /// macOS only: F_FULLFSYNC (flushes the drive cache) instead of fsync.
    pub fullfsync: bool,
}

impl Default for RingCfg {
    fn default() -> Self {
        RingCfg { slots: 8, slot_bytes: 8 * 1024 * 1024, flush_after: Duration::from_millis(250), inflight: 4, fullfsync: false }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Where {
    Ring { slot: usize, gen: u64, off: u64, len: u64 },
    Packed(Loc),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Free,
    Open,
    Sealed,
    Uploading,
}

struct Slot {
    file: Arc<File>,
    st: St,
    gen: u64,
    used: u64,
    opened: Instant,
    entries: Vec<(String, u64, u64)>, // hash, data offset, len
    dirty: bool,
}

struct State {
    slots: Vec<Slot>,
    cur: Option<usize>,
    next_gen: u64,
    seen: HashMap<String, Where>,
    queue: VecDeque<usize>,
    written: u64,
    durable: u64,
    err: Option<String>,
    closed: bool,
}

struct Inner {
    cfg: Cfg,
    rc: RingCfg,
    st: Mutex<State>,
    cv: Condvar,
}

pub struct Ring {
    inner: Arc<Inner>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

/// Crash-test hook: `RING_PAUSE_AT=<point>:<n>` makes the n-th pass through `point`
/// (append, upload, index) write `RING_PAUSE_MARK` and sleep, so a harness can kill the PID there.
fn hook(point: &str) {
    static COUNTS: Mutex<Option<HashMap<String, u64>>> = Mutex::new(None);
    let Ok(spec) = std::env::var("RING_PAUSE_AT") else { return };
    let Some((p, n)) = spec.split_once(':') else { return };
    if p != point {
        return;
    }
    let n: u64 = n.parse().unwrap_or(1);
    let hit = {
        let mut g = COUNTS.lock().unwrap();
        let c = g.get_or_insert_with(HashMap::new).entry(point.to_string()).or_insert(0);
        *c += 1;
        *c == n
    };
    if hit {
        if let Ok(m) = std::env::var("RING_PAUSE_MARK") {
            let _ = std::fs::write(m, point);
        }
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
}

fn sync(f: &File, full: bool) -> std::io::Result<()> {
    RING_FSYNCS.fetch_add(1, Relaxed);
    #[cfg(target_os = "macos")]
    if full {
        use std::os::fd::AsRawFd;
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_FULLFSYNC) } == -1 {
            return Err(std::io::Error::last_os_error());
        }
        return Ok(());
    }
    let _ = full;
    f.sync_data()
}

fn pad8(n: u64) -> u64 {
    (n + 7) & !7
}

fn rec_bytes(hash: &str, gen: u64, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::with_capacity((REC_HDR + pad8(data.len() as u64)) as usize);
    b.extend_from_slice(&REC_MAGIC.to_le_bytes());
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    b.extend_from_slice(&gen.to_le_bytes());
    b.extend_from_slice(&unhex(hash).expect("hash hex"));
    b.extend_from_slice(data);
    b.resize((REC_HDR + pad8(data.len() as u64)) as usize, 0);
    b
}

fn slot_header(gen: u64) -> [u8; HDR as usize] {
    let mut h = [0u8; HDR as usize];
    h[..8].copy_from_slice(SLOT_MAGIC);
    h[8..16].copy_from_slice(&gen.to_le_bytes());
    h
}

/// Valid records of a slot as (hash, data offset, len), plus the offset where they end.
fn scan_slot(f: &File, slot_bytes: u64) -> Res<(u64, Vec<(String, u64, u64)>, u64)> {
    let mut h = [0u8; HDR as usize];
    f.read_exact_at(&mut h, 0)?;
    if &h[..8] != SLOT_MAGIC {
        return Ok((0, vec![], HDR));
    }
    let gen = u64::from_le_bytes(h[8..16].try_into().unwrap());
    if gen == 0 {
        return Ok((0, vec![], HDR));
    }
    let mut out = Vec::new();
    let mut off = HDR;
    while off + REC_HDR <= slot_bytes {
        let mut rh = [0u8; REC_HDR as usize];
        f.read_exact_at(&mut rh, off)?;
        let magic = u32::from_le_bytes(rh[0..4].try_into().unwrap());
        let len = u32::from_le_bytes(rh[4..8].try_into().unwrap()) as u64;
        let rgen = u64::from_le_bytes(rh[8..16].try_into().unwrap());
        if magic != REC_MAGIC || rgen != gen || off + REC_HDR + pad8(len) > slot_bytes {
            break;
        }
        let mut data = vec![0u8; len as usize];
        f.read_exact_at(&mut data, off + REC_HDR)?;
        if shake_bytes(&[&data]) != hex(&rh[16..48]) {
            break; // torn tail
        }
        out.push((hex(&rh[16..48]), off + REC_HDR, len));
        off += REC_HDR + pad8(len);
    }
    Ok((gen, out, off))
}

impl Ring {
    pub fn open(cfg: &Cfg, dir: &Path, rc: RingCfg) -> Res<Ring> {
        std::fs::create_dir_all(dir)?;
        let mut slots = Vec::new();
        let mut seen = HashMap::new();
        let mut queue = VecDeque::new();
        let mut max_gen = 0;
        for i in 0..rc.slots {
            let p = dir.join(format!("slot-{i}.seg"));
            let fresh = !p.exists();
            let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&p)?;
            if fresh || f.metadata()?.len() < rc.slot_bytes {
                // write real zeros so later writes never extend the file
                let z = vec![0u8; 1 << 20];
                let mut off = 0;
                while off < rc.slot_bytes {
                    f.write_all_at(&z[..(z.len() as u64).min(rc.slot_bytes - off) as usize], off)?;
                    off += z.len() as u64;
                }
                sync(&f, rc.fullfsync)?;
            }
            let (gen, recs, end) = scan_slot(&f, rc.slot_bytes)?;
            let mut s = Slot { file: Arc::new(f), st: St::Free, gen: 0, used: HDR, opened: Instant::now(), entries: vec![], dirty: false };
            if !recs.is_empty() {
                s.st = St::Sealed;
                s.gen = gen;
                s.used = end;
                for (h, off, len) in &recs {
                    seen.insert(h.clone(), Where::Ring { slot: i, gen, off: *off, len: *len });
                }
                RING_REPLAYED.fetch_add(recs.len() as u64, Relaxed);
                s.entries = recs;
                max_gen = max_gen.max(gen);
                queue.push_back(i);
            } else if gen != 0 {
                max_gen = max_gen.max(gen);
            }
            slots.push(s);
        }
        let inner = Arc::new(Inner {
            cfg: cfg.clone(),
            rc: rc.clone(),
            st: Mutex::new(State { slots, cur: None, next_gen: max_gen + 1, seen, queue, written: 0, durable: 0, err: None, closed: false }),
            cv: Condvar::new(),
        });
        let mut threads = Vec::new();
        for _ in 0..rc.inflight {
            let i = inner.clone();
            threads.push(std::thread::spawn(move || uploader(i)));
        }
        let i = inner.clone();
        threads.push(std::thread::spawn(move || flusher(i)));
        let i = inner.clone();
        threads.push(std::thread::spawn(move || timer(i)));
        Ok(Ring { inner, threads })
    }

    /// Append a small blob. Returns once it is in the ring; with `durable` it also waits for the
    /// group fsync that covers it.
    pub fn put(&self, hash: &str, data: &[u8], durable: bool) -> Res<()> {
        if data.len() as u64 >= RING_SMALL_MAX {
            return err("blob too large for the ring");
        }
        let need = REC_HDR + pad8(data.len() as u64);
        let mut g = self.inner.st.lock().unwrap();
        if g.seen.contains_key(hash) {
            return Ok(());
        }
        let my;
        loop {
            if let Some(e) = &g.err {
                return err(e.clone());
            }
            if let Some(c) = g.cur {
                if g.slots[c].used + need > self.inner.rc.slot_bytes {
                    seal_cur(&mut g, &self.inner.cv);
                }
            }
            if g.cur.is_none() {
                match g.slots.iter().position(|s| s.st == St::Free) {
                    Some(i) => {
                        let gen = g.next_gen;
                        g.next_gen += 1;
                        let s = &mut g.slots[i];
                        s.file.write_all_at(&slot_header(gen), 0)?;
                        s.st = St::Open;
                        s.gen = gen;
                        s.used = HDR;
                        s.opened = Instant::now();
                        s.entries.clear();
                        s.dirty = true;
                        g.cur = Some(i);
                    }
                    None => {
                        // every slot is waiting for upload: backpressure
                        g = self.inner.cv.wait(g).unwrap();
                        continue;
                    }
                }
            }
            let c = g.cur.unwrap();
            if g.slots[c].used + need > self.inner.rc.slot_bytes {
                return err("record larger than a segment");
            }
            let (gen, off) = (g.slots[c].gen, g.slots[c].used);
            let rb = rec_bytes(hash, gen, data);
            g.slots[c].file.write_all_at(&rb, off)?;
            let s = &mut g.slots[c];
            s.used = off + need;
            s.dirty = true;
            s.entries.push((hash.to_string(), off + REC_HDR, data.len() as u64));
            g.seen.insert(hash.to_string(), Where::Ring { slot: c, gen, off: off + REC_HDR, len: data.len() as u64 });
            g.written += 1;
            my = g.written;
            break;
        }
        RING_APPENDS.fetch_add(1, Relaxed);
        self.inner.cv.notify_all();
        if durable {
            while g.durable < my && g.err.is_none() {
                g = self.inner.cv.wait(g).unwrap();
            }
        }
        drop(g);
        hook("append");
        Ok(())
    }

    /// Wait until everything appended so far is durable in the ring.
    pub fn commit(&self) {
        let mut g = self.inner.st.lock().unwrap();
        let t = g.written;
        self.inner.cv.notify_all();
        while g.durable < t && g.err.is_none() {
            g = self.inner.cv.wait(g).unwrap();
        }
    }

    /// Close the open segment now (it still has to upload).
    pub fn seal_open(&self) {
        let mut g = self.inner.st.lock().unwrap();
        seal_cur(&mut g, &self.inner.cv);
    }

    /// Wait until each blob's segment is uploaded and indexed. Seals the open segment first.
    pub fn wait_acked(&self, hashes: &[String]) -> Res<()> {
        let mut g = self.inner.st.lock().unwrap();
        seal_cur(&mut g, &self.inner.cv);
        loop {
            if let Some(e) = &g.err {
                return err(e.clone());
            }
            let mut pending = false;
            for h in hashes {
                match g.seen.get(h) {
                    Some(Where::Packed(_)) => {}
                    Some(Where::Ring { .. }) => {
                        pending = true;
                        break;
                    }
                    None => return err(format!("blob {h} was never put")),
                }
            }
            if !pending {
                return Ok(());
            }
            g = self.inner.cv.wait(g).unwrap();
        }
    }

    pub fn flush(&self) -> Res<()> {
        let mut g = self.inner.st.lock().unwrap();
        seal_cur(&mut g, &self.inner.cv);
        loop {
            if let Some(e) = &g.err {
                return err(e.clone());
            }
            if g.slots.iter().all(|s| s.st == St::Free) {
                return Ok(());
            }
            g = self.inner.cv.wait(g).unwrap();
        }
    }

    /// Read a blob: from the ring until its segment is acked, then by byte range from the bucket.
    pub fn get(&self, hash: &str) -> Res<Vec<u8>> {
        let w = self.inner.st.lock().unwrap().seen.get(hash).cloned();
        let data = match w {
            Some(Where::Ring { slot, gen, off, len }) => {
                let (f, cur_gen) = {
                    let g = self.inner.st.lock().unwrap();
                    (g.slots[slot].file.clone(), g.slots[slot].gen)
                };
                if cur_gen != gen {
                    return self.get(hash); // acked and recycled meanwhile
                }
                let mut d = vec![0u8; len as usize];
                f.read_exact_at(&mut d, off)?;
                d
            }
            Some(Where::Packed(l)) => self.inner.cfg.s3()?.get_pack(&l.pack, Some((l.off, l.off + l.len)))?,
            None => return err("unknown blob"),
        };
        if shake_bytes(&[&data]) != hash {
            return err("blob fails its hash");
        }
        Ok(data)
    }

    pub fn known(&self, hash: &str) -> bool {
        self.inner.st.lock().unwrap().seen.contains_key(hash)
    }

    /// (slots in use, bytes of ring file on disk)
    pub fn footprint(&self) -> (usize, u64) {
        let g = self.inner.st.lock().unwrap();
        (g.slots.iter().filter(|s| s.st != St::Free).count(), self.inner.rc.slots as u64 * self.inner.rc.slot_bytes)
    }

    pub fn close(mut self) {
        {
            let mut g = self.inner.st.lock().unwrap();
            g.closed = true;
        }
        self.inner.cv.notify_all();
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

fn seal_cur(g: &mut State, cv: &Condvar) {
    if let Some(c) = g.cur.take() {
        if g.slots[c].entries.is_empty() {
            g.slots[c].st = St::Free;
        } else {
            g.slots[c].st = St::Sealed;
            g.queue.push_back(c);
        }
        cv.notify_all();
    }
}

/// Group commit: one fsync covers every append since the last one.
fn flusher(i: Arc<Inner>) {
    let mut g = i.st.lock().unwrap();
    loop {
        while g.durable >= g.written && !g.closed {
            g = i.cv.wait(g).unwrap();
        }
        if g.closed && g.durable >= g.written {
            return;
        }
        let target = g.written;
        let files: Vec<Arc<File>> = g.slots.iter_mut().filter(|s| s.dirty).map(|s| { s.dirty = false; s.file.clone() }).collect();
        drop(g);
        let mut bad = None;
        for f in &files {
            if let Err(e) = sync(f, i.rc.fullfsync) {
                bad = Some(format!("fsync: {e}"));
            }
        }
        g = i.st.lock().unwrap();
        if let Some(b) = bad {
            g.err = Some(b);
        }
        g.durable = target;
        i.cv.notify_all();
    }
}

/// Close an open segment that has sat for `flush_after`.
fn timer(i: Arc<Inner>) {
    loop {
        std::thread::sleep(Duration::from_millis(20));
        let mut g = i.st.lock().unwrap();
        if g.closed {
            return;
        }
        if let Some(c) = g.cur {
            if g.slots[c].opened.elapsed() >= i.rc.flush_after && !g.slots[c].entries.is_empty() {
                seal_cur(&mut g, &i.cv);
            }
        }
    }
}

fn upload_one(i: &Inner, slot: usize) -> Res<()> {
    let (f, used, gen, entries) = {
        let g = i.st.lock().unwrap();
        let s = &g.slots[slot];
        (s.file.clone(), s.used, s.gen, s.entries.clone())
    };
    let mut seg = vec![0u8; used as usize];
    f.read_exact_at(&mut seg, 0)?;
    let name = shake_bytes(&[&seg]);
    let s3 = i.cfg.s3()?;
    hook("putting");
    s3.put_pack_once(&name, &seg)?;
    RING_SEGMENTS.fetch_add(1, Relaxed);
    RING_SEG_BYTES.fetch_add(used, Relaxed);
    hook("upload");
    let idx: Vec<(String, Loc)> = entries.iter().map(|(h, off, len)| (h.clone(), Loc { pack: name.clone(), off: *off, len: *len })).collect();
    let (c, v) = i.cfg.api("POST", "/v1/packs", Some(json!({"pack": name, "entries": idx}).to_string().as_bytes()))?;
    if c / 100 != 2 {
        return err(format!("index POST {c}: {v}"));
    }
    hook("index");
    // retire the slot: zero the header so nothing in it can replay, then free it
    f.write_all_at(&[0u8; HDR as usize], 0)?;
    sync(&f, i.rc.fullfsync)?;
    let mut g = i.st.lock().unwrap();
    for (h, off, len) in &entries {
        g.seen.insert(h.clone(), Where::Packed(Loc { pack: name.clone(), off: *off, len: *len }));
    }
    let s = &mut g.slots[slot];
    debug_assert_eq!(s.gen, gen);
    s.st = St::Free;
    s.entries.clear();
    s.used = HDR;
    i.cv.notify_all();
    Ok(())
}

fn uploader(i: Arc<Inner>) {
    loop {
        let slot = {
            let mut g = i.st.lock().unwrap();
            loop {
                if let Some(s) = g.queue.pop_front() {
                    g.slots[s].st = St::Uploading;
                    break s;
                }
                if g.closed {
                    return;
                }
                g = i.cv.wait(g).unwrap();
            }
        };
        let mut last = String::new();
        let mut ok = false;
        for attempt in 0..6 {
            match upload_one(&i, slot) {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    last = e.to_string();
                    std::thread::sleep(Duration::from_millis(200 << attempt));
                }
            }
        }
        if !ok {
            let mut g = i.st.lock().unwrap();
            g.err = Some(format!("segment upload failed: {last}"));
            g.slots[slot].st = St::Sealed; // stays in the ring for the next start
            i.cv.notify_all();
            return;
        }
    }
}

/// Ring settings from the environment: MESH_RING_SLOTS, MESH_RING_SLOT_MIB, MESH_RING_FLUSH_MS,
/// MESH_RING_INFLIGHT, MESH_RING_FULLFSYNC.
pub fn ring_dir(cfg: &Cfg) -> std::path::PathBuf {
    std::env::var("MESH_RING_DIR").map(Into::into).unwrap_or_else(|_| cfg.root.join("ring"))
}

pub fn ring_cfg_from_env() -> RingCfg {
    let mut c = RingCfg::default();
    let n = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<u64>().ok());
    if let Some(v) = n("MESH_RING_SLOTS") { c.slots = v as usize }
    if let Some(v) = n("MESH_RING_SLOT_KIB") { c.slot_bytes = v * 1024 }
    if let Some(v) = n("MESH_RING_FLUSH_MS") { c.flush_after = Duration::from_millis(v) }
    if let Some(v) = n("MESH_RING_INFLIGHT") { c.inflight = v as usize }
    c.fullfsync = std::env::var("MESH_RING_FULLFSYNC").is_ok_and(|v| v == "1");
    c
}

fn synth(i: u64, size: usize, tag: &str) -> Vec<u8> {
    let seed = format!("ring-{tag}-{i}");
    (0..size).map(|j| seed.as_bytes()[j % seed.len()] ^ (j as u8).wrapping_mul(31)).collect()
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 * p) as usize).min(v.len() - 1)]
}

/// Client write latency: `n` puts of `size` bytes from `threads` writers. mode: durable (ack after
/// the group fsync) or buffered (ack after the write, fsync in the background).
pub fn lat(cfg: &Cfg, dir: &Path, n: u64, size: usize, threads: usize, durable: bool, tag: &str) -> Res<serde_json::Value> {
    let ring = Arc::new(Ring::open(cfg, dir, ring_cfg_from_env())?);
    let t0 = Instant::now();
    let lats: Vec<Vec<f64>> = std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                let ring = ring.clone();
                s.spawn(move || {
                    let mut v = Vec::new();
                    let mut i = t as u64;
                    while i < n {
                        let d = synth(i, size, tag);
                        let h = shake_bytes(&[&d]);
                        let a = Instant::now();
                        ring.put(&h, &d, durable).unwrap();
                        v.push(a.elapsed().as_secs_f64() * 1000.0);
                        i += threads as u64;
                    }
                    v
                })
            })
            .collect();
        hs.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let append_s = t0.elapsed().as_secs_f64();
    ring.commit();
    ring.flush()?;
    let total_s = t0.elapsed().as_secs_f64();
    let mut all: Vec<f64> = lats.into_iter().flatten().collect();
    let (p50, p99, mx) = (pct(&mut all, 0.5), pct(&mut all, 0.99), pct(&mut all, 1.0));
    let ring = Arc::try_unwrap(ring).ok().expect("ring still shared");
    ring.close();
    Ok(serde_json::json!({"n": n, "size": size, "threads": threads, "durable": durable,
        "p50_ms": p50, "p99_ms": p99, "max_ms": mx, "append_s": append_s, "until_acked_s": total_s,
        "segments": RING_SEGMENTS.load(Relaxed), "seg_bytes": RING_SEG_BYTES.load(Relaxed), "fsyncs": RING_FSYNCS.load(Relaxed)}))
}

/// Writer half of the visibility test: write `n` blobs `gap_ms` apart, log "hash unix_ms" at the ack.
pub fn stamp(cfg: &Cfg, dir: &Path, n: u64, size: usize, gap_ms: u64, out: &Path, tag: &str) -> Res<serde_json::Value> {
    let ring = Ring::open(cfg, dir, ring_cfg_from_env())?;
    let mut f = std::fs::File::create(out)?;
    use std::io::Write;
    for i in 0..n {
        let d = synth(i, size, tag);
        let h = shake_bytes(&[&d]);
        ring.put(&h, &d, true)?;
        writeln!(f, "{h} {}", now_ms())?;
        f.flush()?;
        std::thread::sleep(Duration::from_millis(gap_ms));
    }
    ring.flush()?;
    ring.close();
    Ok(serde_json::json!({"wrote": n}))
}

/// Reader half: the blobs are deterministic (tag, index, size), so the reader needs no file from the
/// writer. For each one it polls meshd until the blob can be located, fetches it by byte range, verifies
/// it, and logs "hash unix_ms" at the moment it was readable. Subtract the writer's ack times offline.
pub fn await_visible(cfg: &Cfg, n: u64, size: usize, tag: &str, out: &Path, timeout_s: u64) -> Res<serde_json::Value> {
    let s3 = cfg.s3()?;
    let mut f = std::fs::File::create(out)?;
    use std::io::Write;
    for i in 0..n {
        let d = synth(i, size, tag);
        let h = shake_bytes(&[&d]);
        let t0 = Instant::now();
        loop {
            let (_, v) = cfg.api("POST", "/v1/locate", Some(json!({"hashes": [h]}).to_string().as_bytes()))?;
            if let Some(l) = v["packed"].get(&h) {
                let l: Loc = serde_json::from_value(l.clone())?;
                let got = s3.get_pack(&l.pack, Some((l.off, l.off + l.len)))?;
                if got != d {
                    return err("visible blob differs");
                }
                writeln!(f, "{h} {}", now_ms())?;
                f.flush()?;
                break;
            }
            if t0.elapsed().as_secs() > timeout_s {
                return err(format!("blob {i} not visible after {timeout_s}s"));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    Ok(serde_json::json!({"read": n}))
}

/// Check a layer end to end: every blob locatable (or loose) and byte-identical, and count hashes that
/// appear in more than one pack index.
pub fn verify_layer(cfg: &Cfg, layer: &str) -> Res<serde_json::Value> {
    // the mock's meshd keeps one base layer, so crash-test layers are read from the client's own copy
    let l: LayerW = serde_json::from_slice(&std::fs::read(cfg.root.join("layers").join(format!("{layer}.json")))?)?;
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
    let s3 = cfg.s3()?;
    let mut locs: std::collections::BTreeMap<String, Loc> = Default::default();
    for ch in hashes.chunks(5000) {
        let (_, v) = cfg.api("POST", "/v1/locate", Some(json!({"hashes": ch}).to_string().as_bytes()))?;
        locs.extend(serde_json::from_value::<std::collections::BTreeMap<String, Loc>>(v["packed"].clone())?);
    }
    use rayon::prelude::*;
    let bad: Vec<(&String, String)> = rayon::ThreadPoolBuilder::new().num_threads(16).build()?.install(|| {
        hashes
            .par_iter()
            .filter_map(|h| {
                let d = match locs.get(h) {
                    Some(l) => s3.get_pack(&l.pack, Some((l.off, l.off + l.len))),
                    None => s3.get_key(&crate::s3::key_of(h)).and_then(|o| o.ok_or_else(|| "loose blob missing".into())),
                };
                match d {
                    Ok(d) if &shake_bytes(&[&d]) == h => None,
                    Ok(_) => Some((h, "hash mismatch".to_string())),
                    Err(e) => Some((h, e.to_string())),
                }
            })
            .collect()
    });
    // duplicates across pack indexes (this layer's hashes only)
    let want: std::collections::HashSet<&String> = hashes.iter().collect();
    let mut seen: HashMap<String, u32> = HashMap::new();
    let keys = s3.list_keys("packidx/")?;
    for k in &keys {
        if let Some(b) = s3.get_key(k)? {
            for (h, _) in serde_json::from_slice::<Vec<(String, Loc)>>(&b)? {
                if want.contains(&h) {
                    *seen.entry(h).or_insert(0) += 1;
                }
            }
        }
    }
    let dups = seen.values().filter(|&&n| n > 1).count();
    Ok(serde_json::json!({"blobs": hashes.len(), "packed": locs.len(), "loose": hashes.len() - locs.len(),
        "bad": bad.len(), "bad_sample": bad.iter().take(3).map(|(h, e)| format!("{h}: {e}")).collect::<Vec<_>>(),
        "packidx_objects": keys.len(), "hashes_in_more_than_one_index": dups}))
}

/// Open the ring (replays any unuploaded tail), wait for it to drain, report what was replayed.
pub fn recover(cfg: &Cfg, dir: &Path) -> Res<serde_json::Value> {
    let ring = Ring::open(cfg, dir, ring_cfg_from_env())?;
    let replayed = RING_REPLAYED.load(Relaxed);
    ring.flush()?;
    ring.close();
    Ok(serde_json::json!({"replayed_records": replayed, "segments_uploaded": RING_SEGMENTS.load(Relaxed)}))
}
