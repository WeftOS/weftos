//! The daemon's tail of RustFS's own JSON log (ADR-126 S1), so that requests RustFS refused reach
//! the activity log and, in a run, suspend the key: `s3_authorization_denied` (a known key refused
//! by policy) and `SignatureDoesNotMatch` / `InvalidAccessKeyId` (refused before the caller was
//! known). The audit and notification posts have their own receiver, `store_ingest`.
//!
//! - **Off unless `WEFTOS_STORE_RUSTFS_LOG` names the file** RustFS writes (its stdout/stderr
//!   redirected to a file, or its log directory's `rustfs.log`). Without it, or without the RustFS
//!   backend, nothing runs; the daemon is unaffected. While the tail can read the file it tells the
//!   service so (`set_log_tail_active`): RustFS 1.0.5 audits a denial as well as logging it, and the
//!   audit copy is dropped only then. Without the tail the audit copy is logged and counted.
//! - Starts at the end of the file (a restart does not replay old refusals into the rule), follows
//!   it across truncation and rotation, and reads only complete lines.
//! - `WEFTOS_STORE_DENIAL_RULE` sets the suspension rule: `off`, or `<max>/<seconds>` (default 20/60).

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use weftos_store::StoreService;
use weftos_store::service::DenialRule;

/// The longest line kept; a longer one is skipped whole (RustFS lines are well under this).
const MAX_LINE: usize = 64 * 1024;
/// The most read in one poll, so a huge backlog is worked off over several polls.
const MAX_POLL: u64 = 4 * 1024 * 1024;

/// The file's identity across a rotation: the inode on Unix. Windows has no stable file id in
/// `std`, so there a replaced file is noticed only when it is shorter than the position already
/// read (truncation), which is how RustFS's own log rotation reads on a Windows host.
#[cfg(unix)]
fn file_id(md: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(md.ino())
}

#[cfg(not(unix))]
fn file_id(_md: &std::fs::Metadata) -> Option<u64> {
    None
}

/// Open the log for reading, without ever parking in `open`.
///
/// `poll` looks at the path with `metadata` first, but the path can be swapped for a FIFO between
/// that look and this open. A plain `open` of a FIFO with no writer blocks until one shows up, and
/// the tail thread would never clear the service's flag again. A non-blocking open returns at
/// once; `poll` then sees from the handle's own metadata that it is not a file.
fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    options.open(path)
}

/// Reads the complete lines appended to a file since the last poll.
pub struct LogTail {
    path: PathBuf,
    pos: u64,
    ino: Option<u64>,
    started: bool,
    /// The file existed at the last poll (false after a NotFound, e.g. between a rotation's rename
    /// and RustFS writing the new file).
    present: bool,
    from_start: bool,
    /// The tail of a line that has not ended yet.
    partial: Vec<u8>,
    skipping: bool,
}

impl LogTail {
    /// Whether the tail is reading right now: the file has been opened and was there at the last
    /// poll. False before it first appears and while it is missing.
    pub fn opened(&self) -> bool {
        self.started && self.present
    }

    /// Follow `path` from its current end.
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_owned(), pos: 0, ino: None, started: false, present: false, from_start: false, partial: Vec::new(), skipping: false }
    }

    /// Follow `path` from its beginning (tests, and a file known to be new).
    pub fn from_start(path: &Path) -> Self {
        Self { from_start: true, ..Self::new(path) }
    }

    /// Hand every new complete line to `f`. A missing file is not an error (RustFS may not have
    /// written yet); a file that shrank or was replaced is read again from its start.
    pub fn poll(&mut self, mut f: impl FnMut(&str)) -> std::io::Result<usize> {
        // Look before opening: a blocking `open` of a FIFO would park this thread (and the caller's
        // flag update) until a writer shows up. The check after the open covers the race.
        match std::fs::metadata(&self.path) {
            Ok(md) if md.is_file() => {}
            Ok(_) => {
                self.present = false;
                return Ok(0);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.present = false;
                return Ok(0);
            }
            Err(e) => {
                self.present = false;
                return Err(e);
            }
        }
        let mut file = match open_log(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.present = false;
                return Ok(0);
            }
            Err(e) => {
                self.present = false;
                return Err(e);
            }
        };
        let md = file.metadata()?;
        // `File::open` succeeds on a directory on unix; a directory is not a log being read.
        self.present = md.is_file();
        if !self.present {
            return Ok(0);
        }
        if !self.started {
            self.started = true;
            self.pos = if self.from_start { 0 } else { md.len() };
            self.ino = file_id(&md);
        } else if self.ino != file_id(&md) || md.len() < self.pos {
            self.pos = 0;
            self.ino = file_id(&md);
            self.partial.clear();
            self.skipping = false;
        }
        if md.len() <= self.pos {
            return Ok(0);
        }
        file.seek(SeekFrom::Start(self.pos))?;
        let mut buf = Vec::new();
        file.take(MAX_POLL).read_to_end(&mut buf)?;
        self.pos += buf.len() as u64;
        let mut n = 0;
        for chunk in buf.split_inclusive(|b| *b == b'\n') {
            let ended = chunk.last() == Some(&b'\n');
            if self.skipping {
                if ended {
                    self.skipping = false;
                }
                continue;
            }
            self.partial.extend_from_slice(chunk);
            if self.partial.len() > MAX_LINE {
                self.partial.clear();
                self.skipping = !ended;
                continue;
            }
            if ended {
                let line = String::from_utf8_lossy(&self.partial).trim_end().to_owned();
                self.partial.clear();
                if !line.is_empty() {
                    f(&line);
                    n += 1;
                }
            }
        }
        Ok(n)
    }
}

/// Poll once and give each line to the service. Returns how many lines it took as records.
pub fn pump(tail: &mut LogTail, svc: &StoreService) -> std::io::Result<usize> {
    let mut taken = 0;
    tail.poll(|l| taken += usize::from(svc.ingest_log_line(l)))?;
    Ok(taken)
}

/// The suspension rule from `WEFTOS_STORE_DENIAL_RULE`: unset is the default, `off` is none,
/// `<max>/<seconds>` names it.
pub fn denial_rule_from(v: Option<&str>) -> Result<Option<DenialRule>, String> {
    let Some(v) = v.map(str::trim).filter(|v| !v.is_empty()) else { return Ok(Some(DenialRule::default())) };
    if v.eq_ignore_ascii_case("off") {
        return Ok(None);
    }
    let bad = || format!("WEFTOS_STORE_DENIAL_RULE={v:?}: want `off` or `<max>/<seconds>`, for example 20/60");
    let (m, s) = v.split_once('/').ok_or_else(bad)?;
    let (max, secs): (u32, u64) = (m.trim().parse().map_err(|_| bad())?, s.trim().parse().map_err(|_| bad())?);
    if max == 0 || secs == 0 {
        return Err(bad());
    }
    Ok(Some(DenialRule { max, window_ms: secs.saturating_mul(1000) }))
}

/// Apply `WEFTOS_STORE_DENIAL_RULE`, and start the tail if `WEFTOS_STORE_RUSTFS_LOG` is set. A bad
/// rule value is reported and the default stays.
pub fn start_from_env(svc: &Arc<StoreService>) {
    match denial_rule_from(std::env::var("WEFTOS_STORE_DENIAL_RULE").ok().as_deref()) {
        Ok(rule) => svc.set_denial_rule(rule),
        Err(e) => tracing::warn!(error = %e, "denial rule not changed"),
    }
    let Some(path) = std::env::var_os("WEFTOS_STORE_RUSTFS_LOG").filter(|v| !v.is_empty()) else { return };
    spawn_tail(svc, PathBuf::from(path), Duration::from_secs(1));
}

/// Clears the service's log-tail flag when the tail thread ends for any reason, a panic included,
/// so a dead tail never leaves the audit stream's denials dropped. With `panic = "abort"` (the
/// release profile) a panic ends the whole process instead, so this covers unwinding builds
/// (dev, test) and the thread's ordinary exit only.
struct TailGuard(std::sync::Weak<StoreService>);

impl Drop for TailGuard {
    fn drop(&mut self) {
        if let Some(svc) = self.0.upgrade() {
            svc.set_log_tail_active(false);
        }
    }
}

/// Poll `path` every `every` for as long as the service lives.
pub fn spawn_tail(svc: &Arc<StoreService>, path: PathBuf, every: Duration) {
    let weak = Arc::downgrade(svc);
    let started = std::thread::Builder::new().name("store-rustfs-log".into()).spawn(move || {
        let _guard = TailGuard(weak.clone());
        let mut tail = LogTail::new(&path);
        let mut failing = false;
        loop {
            std::thread::sleep(every);
            let Some(svc) = weak.upgrade() else { return };
            let polled = pump(&mut tail, &svc);
            // Denials are left to this tail only while it can read the file; otherwise the audit
            // stream's copy is the only report of them (see `StoreService::ingest_audit_line`).
            svc.set_log_tail_active(polled.is_ok() && tail.opened());
            match polled {
                Ok(_) => failing = false,
                Err(e) if !failing => {
                    failing = true;
                    tracing::warn!(error = %e, file = %path.display(), "RustFS log not readable");
                }
                Err(_) => {}
            }
        }
    });
    match started {
        Ok(_) => tracing::info!("store: following the RustFS log for refusals"),
        Err(e) => tracing::warn!(error = %e, "RustFS log tail not started"),
    }
}

#[cfg(test)]
#[path = "store_watch_tests.rs"]
mod tests;
