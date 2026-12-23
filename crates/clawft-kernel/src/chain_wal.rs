//! Write-ahead log for the local chain: durable acknowledgement of appends.
//!
//! Before this module the chain lived in memory and reached disk only when a
//! signed checkpoint file was written (shutdown, or `chain.checkpoint`). An
//! append acknowledged to a caller was lost if the process died before then
//! (owner card a93f7abe).
//!
//! # Design
//!
//! * Every event is encoded and queued, in sequence order, under the chain
//!   lock, before it becomes visible in the in-memory chain. The queue is an
//!   in-memory buffer: the append path does no I/O.
//! * One flusher thread writes the queued batch to `<chain>.wal` (an
//!   append-only file) and `fdatasync`s it, which advances the **durable**
//!   watermark, then wakes every waiter. Appends that arrive while a batch is
//!   being written are covered by the next one, so the cost is one write and
//!   one sync per batch (group commit), never one per append, with no
//!   artificial delay.
//! * Callers that need the confirmation (the `chain.append` RPC) call
//!   [`ChainWal::wait_durable`]. Callers that do not (the kernel's own
//!   events) stay queued and non-blocking; the same watermark covers them.
//! * A failed write or sync poisons the log: the error is kept and every
//!   later wait fails. A failed `fsync` is never retried into a success.
//! * Each record carries its length, its sequence and a checksum. At boot the
//!   log is read back, a torn tail is truncated, and the events are replayed
//!   through the same hash-link checks `append_signed` applies.
//! * A checkpoint file that lands on disk (written, synced, renamed,
//!   directory synced) makes the log's records through its head redundant;
//!   they are dropped then, and records after the head (events appended
//!   while the checkpoint was being written) are kept. A crash between the
//!   rename and the reset leaves stale records at or below the checkpoint
//!   head, which recovery skips after checking they match the chain.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::chain::ChainEvent;

const MAGIC: &[u8; 8] = b"WEFTWAL1";
/// Magic, then eight reserved zero bytes.
const HEADER_LEN: u64 = 16;
/// Length (u32) + sequence (u64) + checksum (8 bytes).
const REC_HEAD: usize = 4 + 8 + 8;
/// A record larger than this is treated as corruption, not allocated.
const MAX_BODY: u32 = 64 * 1024 * 1024;

/// Why a durability wait did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WalWaitError {
    /// The log failed a write or a sync; nothing after that is confirmed.
    Poisoned(String),
    /// The sync has not completed within the allowed time.
    Timeout,
}

impl std::fmt::Display for WalWaitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Poisoned(e) => write!(f, "chain log failed: {e}"),
            Self::Timeout => write!(f, "chain log sync did not finish in time"),
        }
    }
}

struct State {
    file: File,
    /// Encoded records queued for the flusher, not yet written.
    buf: Vec<u8>,
    /// Every sequence below this is queued or written.
    queued_next: u64,
    /// Every sequence below this is known synced (durable).
    durable_next: u64,
    error: Option<String>,
    closed: bool,
    /// The flusher has taken a batch and is writing it outside the lock.
    writing: bool,
}

struct Shared {
    state: Mutex<State>,
    wake_flusher: Condvar,
    durable_cv: Condvar,
    syncs: AtomicU64,
    #[cfg(test)]
    fail_next_sync: std::sync::atomic::AtomicBool,
    /// The flusher takes this before each sync; a test holds it to stall one.
    #[cfg(test)]
    sync_gate: Arc<Mutex<()>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// The write-ahead log of one chain.
pub struct ChainWal {
    shared: Arc<Shared>,
    path: PathBuf,
    paired: PathBuf,
    flusher: Mutex<Option<std::thread::JoinHandle<()>>>,
}

fn checksum(len: u32, seq: u64, body: &[u8]) -> [u8; 8] {
    let mut h = Sha256::new();
    h.update(len.to_le_bytes());
    h.update(seq.to_le_bytes());
    h.update(body);
    let d = h.finalize();
    let mut out = [0u8; 8];
    out.copy_from_slice(&d[..8]);
    out
}

fn encode(event: &ChainEvent) -> Result<Vec<u8>, String> {
    let body = serde_json::to_vec(event).map_err(|e| format!("encode event: {e}"))?;
    let len = u32::try_from(body.len()).map_err(|_| "event too large".to_string())?;
    let mut rec = Vec::with_capacity(REC_HEAD + body.len());
    rec.extend_from_slice(&len.to_le_bytes());
    rec.extend_from_slice(&event.sequence.to_le_bytes());
    rec.extend_from_slice(&checksum(len, event.sequence, &body));
    rec.extend_from_slice(&body);
    Ok(rec)
}

/// What a read of the log found.
pub(crate) struct Scan {
    pub events: Vec<ChainEvent>,
    /// Offset of the end of the last good record (0 when there is no header).
    pub good_end: u64,
}

/// Read every good record. A torn tail is reported through `good_end`; a bad
/// record with good data after it is corruption and an error: acknowledged
/// events are never silently dropped.
pub(crate) fn scan(data: &[u8]) -> Result<Scan, String> {
    if (data.len() as u64) < HEADER_LEN {
        return Ok(Scan { events: Vec::new(), good_end: 0 });
    }
    if &data[..8] != MAGIC {
        return Err("not a chain log (bad magic)".into());
    }
    let mut off = HEADER_LEN as usize;
    let mut events: Vec<ChainEvent> = Vec::new();
    while off < data.len() {
        let rest = &data[off..];
        if rest.len() < REC_HEAD {
            return Ok(Scan { events, good_end: off as u64 });
        }
        let len = u32::from_le_bytes(rest[0..4].try_into().unwrap());
        let seq = u64::from_le_bytes(rest[4..12].try_into().unwrap());
        let sum: [u8; 8] = rest[12..20].try_into().unwrap();
        let total = REC_HEAD as u64 + len as u64;
        let incomplete = len > MAX_BODY || total > rest.len() as u64;
        let bad = incomplete || checksum(len, seq, &rest[REC_HEAD..total as usize]) != sum;
        if bad {
            // A write cut short by a crash reaches the end of the file; so
            // does zero-fill from a size change that outran the data. Bad
            // bytes with more data after them are real corruption.
            let reaches_end = incomplete || total == rest.len() as u64;
            if reaches_end || rest.iter().all(|b| *b == 0) {
                return Ok(Scan { events, good_end: off as u64 });
            }
            return Err(format!(
                "corrupt record at offset {off} (sequence {seq}) with data after it"
            ));
        }
        let ev: ChainEvent = serde_json::from_slice(&rest[REC_HEAD..total as usize])
            .map_err(|e| format!("record at offset {off}: {e}"))?;
        if ev.sequence != seq {
            return Err(format!(
                "record at offset {off}: header sequence {seq} != event sequence {}",
                ev.sequence
            ));
        }
        if let Some(prev) = events.last()
            && prev.sequence + 1 != ev.sequence
        {
            return Err(format!(
                "sequence jumps from {} to {} at offset {off}",
                prev.sequence, ev.sequence
            ));
        }
        events.push(ev);
        off += total as usize;
    }
    Ok(Scan { events, good_end: off as u64 })
}

fn sync_dir(path: &Path) {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        let dir = if dir.as_os_str().is_empty() { Path::new(".") } else { dir };
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

impl ChainWal {
    /// Open (or create) the log at `path`, read back what it holds, drop a
    /// torn tail, and start the flusher. Returns the log and the recovered
    /// events, in sequence order.
    ///
    /// `paired` is the checkpoint file this log is paired with; writing that
    /// file resets the log.
    pub fn open(path: &Path, paired: &Path) -> Result<(Self, Vec<ChainEvent>), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        let mut data = Vec::new();
        if path.exists() {
            File::open(path)
                .and_then(|mut f| f.read_to_end(&mut data))
                .map_err(|e| format!("read {}: {e}", path.display()))?;
        }
        let found = scan(&data).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        let io = |e: std::io::Error| format!("{}: {e}", path.display());
        if found.good_end == 0 {
            // New, or shorter than a header: start it over.
            file.set_len(0).map_err(io)?;
            let mut head = [0u8; HEADER_LEN as usize];
            head[..8].copy_from_slice(MAGIC);
            file.write_all(&head).map_err(io)?;
        } else if found.good_end < data.len() as u64 {
            tracing::warn!(
                path = %path.display(),
                dropped_bytes = data.len() as u64 - found.good_end,
                "chain log: torn tail truncated"
            );
            file.set_len(found.good_end).map_err(io)?;
        }
        file.sync_all().map_err(io)?;
        sync_dir(path);

        let next = found.events.last().map(|e| e.sequence + 1).unwrap_or(0);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                file,
                buf: Vec::new(),
                queued_next: next,
                durable_next: next,
                error: None,
                closed: false,
                writing: false,
            }),
            wake_flusher: Condvar::new(),
            durable_cv: Condvar::new(),
            syncs: AtomicU64::new(0),
            #[cfg(test)]
            fail_next_sync: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            sync_gate: Arc::default(),
        });
        let worker = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name("chain-wal-flusher".into())
            .spawn(move || flusher(worker))
            .map_err(|e| format!("start chain log flusher: {e}"))?;
        Ok((
            Self {
                shared,
                path: path.to_path_buf(),
                paired: paired.to_path_buf(),
                flusher: Mutex::new(Some(handle)),
            },
            found.events,
        ))
    }

    /// Queue `event` in sequence order. No I/O. Called under the chain lock.
    pub fn append(&self, event: &ChainEvent) {
        let mut s = self.shared.lock();
        if s.error.is_some() {
            return;
        }
        let rec = match encode(event) {
            Ok(r) => r,
            Err(e) => {
                s.error = Some(e);
                self.shared.durable_cv.notify_all();
                return;
            }
        };
        s.buf.extend_from_slice(&rec);
        s.queued_next = event.sequence + 1;
        self.shared.wake_flusher.notify_one();
    }

    /// Highest sequence confirmed on disk, if any.
    pub fn durable_sequence(&self) -> Option<u64> {
        self.shared.lock().durable_next.checked_sub(1)
    }

    /// Number of syncs issued since open (one per batch).
    pub fn sync_count(&self) -> u64 {
        self.shared.syncs.load(Ordering::Relaxed)
    }

    /// The first failure the log recorded, if any.
    pub fn error(&self) -> Option<String> {
        self.shared.lock().error.clone()
    }

    /// Block until `sequence` is durable, the log fails, or `timeout` passes.
    pub fn wait_durable(&self, sequence: u64, timeout: Duration) -> Result<(), WalWaitError> {
        let deadline = Instant::now() + timeout;
        let mut s = self.shared.lock();
        loop {
            if let Some(e) = &s.error {
                return Err(WalWaitError::Poisoned(e.clone()));
            }
            if s.durable_next > sequence {
                return Ok(());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(WalWaitError::Timeout);
            }
            s = self
                .shared
                .durable_cv
                .wait_timeout(s, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    /// Events through `head` are held by a checkpoint file: they count as durable.
    pub fn mark_covered(&self, head: u64) {
        let mut s = self.shared.lock();
        s.queued_next = s.queued_next.max(head + 1);
        s.durable_next = s.durable_next.max(head + 1);
    }

    /// True when `path` is the checkpoint file this log is paired with.
    pub fn is_paired_with(&self, path: &Path) -> bool {
        self.paired == path
    }

    /// A checkpoint covering everything through `head` is durably on disk:
    /// drop the records it holds and keep the ones after it.
    ///
    /// The checkpoint is encoded under the chain lock but written after it is
    /// released, so events past `head` may already be queued or on disk here.
    /// They are acknowledged (or about to be) and must survive, so the log is
    /// emptied only when nothing follows `head`; otherwise it is rewritten
    /// with just the later records, by temp file, `fsync` and rename, so a
    /// crash leaves the old log or the new one, both complete.
    pub fn reset_after_checkpoint(&self, head: u64) {
        let mut s = self.shared.lock();
        // The flusher writes outside the lock; let a batch in flight land.
        while s.writing && s.error.is_none() {
            s = self.shared.durable_cv.wait(s).unwrap_or_else(|p| p.into_inner());
        }
        if s.error.is_some() {
            return;
        }
        let rewritten = if s.queued_next <= head + 1 {
            s.file.set_len(HEADER_LEN).map(|()| None)
        } else {
            self.rewrite_after(head).map(Some)
        };
        match rewritten {
            Ok(Some(file)) => s.file = file,
            Ok(None) => {}
            Err(e) => {
                // Stale records are harmless (recovery skips them); only warn.
                tracing::warn!(path = %self.path.display(), error = %e, "chain log reset failed");
                return;
            }
        }
        // What is still queued at or below `head` is in the checkpoint.
        drop_through(&mut s.buf, head);
        s.queued_next = s.queued_next.max(head + 1);
        s.durable_next = s.durable_next.max(head + 1);
        self.shared.durable_cv.notify_all();
    }

    /// Replace the log with its header and the records after `head`; returns
    /// the new append handle. The caller holds the state lock with no write
    /// in flight, so every record in the file is complete and synced.
    fn rewrite_after(&self, head: u64) -> std::io::Result<File> {
        let data = std::fs::read(&self.path)?;
        let found = scan(&data).map_err(std::io::Error::other)?;
        let mut out = vec![0u8; HEADER_LEN as usize];
        out[..8].copy_from_slice(MAGIC);
        for ev in found.events.iter().filter(|e| e.sequence > head) {
            out.extend_from_slice(&encode(ev).map_err(std::io::Error::other)?);
        }
        let mut tmp_name = self.path.file_name().unwrap_or_default().to_os_string();
        tmp_name.push(".compact");
        let tmp = self.path.with_file_name(tmp_name);
        {
            let mut f = File::create(&tmp)?;
            f.write_all(&out)?;
            f.sync_all()?;
        }
        std::fs::rename(&tmp, &self.path)?;
        sync_dir(&self.path);
        OpenOptions::new().append(true).read(true).open(&self.path)
    }
}

/// Drop the leading records of `buf` whose sequence is at or below `head`.
/// `buf` holds whole records written by [`encode`], in sequence order.
fn drop_through(buf: &mut Vec<u8>, head: u64) {
    let mut off = 0;
    while off + REC_HEAD <= buf.len() {
        let len = u32::from_le_bytes(buf[off..off + 4].try_into().expect("4 bytes")) as usize;
        let seq = u64::from_le_bytes(buf[off + 4..off + 12].try_into().expect("8 bytes"));
        if seq > head {
            break;
        }
        off += REC_HEAD + len;
    }
    buf.drain(..off.min(buf.len()));
}

fn flusher(shared: Arc<Shared>) {
    loop {
        let (target, batch, mut out) = {
            let mut s = shared.lock();
            while !s.closed && s.error.is_none() && s.buf.is_empty() {
                s = shared.wake_flusher.wait(s).unwrap_or_else(|p| p.into_inner());
            }
            if s.error.is_some() || s.buf.is_empty() {
                return;
            }
            // A checkpoint can swap the log file, so take the handle per batch.
            let out = match s.file.try_clone() {
                Ok(f) => f,
                Err(e) => {
                    tracing::error!(error = %e, "chain log handle failed; the log is poisoned");
                    s.error = Some(e.to_string());
                    shared.durable_cv.notify_all();
                    return;
                }
            };
            s.writing = true;
            (s.queued_next, std::mem::take(&mut s.buf), out)
        };
        // The write and the sync run without the lock: appends keep queueing
        // and ride the next batch.
        let mut result = out.write_all(&batch);
        if result.is_ok() {
            #[cfg(test)]
            if shared.fail_next_sync.swap(false, Ordering::SeqCst) {
                result = Err(std::io::Error::other("injected sync failure"));
            }
            if result.is_ok() {
                #[cfg(test)]
                let _open = shared.sync_gate.lock().unwrap_or_else(|p| p.into_inner());
                result = out.sync_data();
            }
        }
        let mut s = shared.lock();
        s.writing = false;
        match result {
            Ok(()) => {
                shared.syncs.fetch_add(1, Ordering::Relaxed);
                s.durable_next = s.durable_next.max(target);
            }
            Err(e) => {
                tracing::error!(error = %e, "chain log write or sync failed; the log is poisoned");
                s.error = Some(e.to_string());
            }
        }
        shared.durable_cv.notify_all();
    }
}

impl Drop for ChainWal {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.wake_flusher.notify_all();
        let h = self.flusher.lock().ok().and_then(|mut g| g.take());
        if let Some(h) = h {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
impl ChainWal {
    pub(crate) fn fail_next_sync(&self) {
        self.shared.fail_next_sync.store(true, Ordering::SeqCst);
    }

    pub(crate) fn sync_gate(&self) -> Arc<Mutex<()>> {
        Arc::clone(&self.shared.sync_gate)
    }
}
