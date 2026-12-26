//! Detect local creates, modifies and deletes, and report them once the tree has been quiet.
//!
//! The baseline is a scan against the index (no new dependency): of the whole tree, or, when the
//! caller is told what changed ([`Watcher::expect_events`]), of the named paths and the ones still
//! pending. A change is reported only after
//! the scan result has stopped changing for `quiet` (ADR-131 section 3.3: seal after 2 s of quiet),
//! and reported once: until the index is updated by a sync, the same batch is not reported again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use super::index::Index;
use super::mounts::Mounts;
use super::scan::{Change, ChangeKind, scan};
use super::scan_paths::{Dirty, scan_dirty};
use super::{DEFAULT_QUIET, DRIVE_DIR, DriveError, Result, Rules};
use crate::share::Limits;

#[derive(Debug, Clone)]
pub struct WatchConfig {
    /// How long the tree must be unchanged before a batch is reported.
    pub quiet: Duration,
    /// Scan interval for [`watch_once`].
    pub poll: Duration,
    pub limits: Limits,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self { quiet: DEFAULT_QUIET, poll: Duration::from_millis(200), limits: Limits::unlimited() }
    }
}

type Sig = BTreeMap<String, (ChangeKind, u64, u64)>;

pub struct Watcher {
    dest: PathBuf,
    cfg: WatchConfig,
    index: Index,
    index_stamp: Option<(u64, SystemTime)>,
    last_sig: Sig,
    last_activity: Option<Instant>,
    reported: Option<Sig>,
    /// What the next poll looks at; `None` walks the tree on every poll.
    dirty: Option<Dirty>,
}

fn stamp(dest: &Path) -> Option<(u64, SystemTime)> {
    let md = std::fs::metadata(dest.join(DRIVE_DIR).join("index.json")).ok()?;
    Some((md.len(), md.modified().ok()?))
}

impl Watcher {
    pub fn new(dest: &Path, cfg: WatchConfig) -> Result<Self> {
        let index = Index::load(dest)?.ok_or_else(|| DriveError::Invalid(format!("{} is not a drive", dest.display())))?;
        Ok(Self {
            dest: dest.to_owned(),
            cfg,
            index,
            index_stamp: stamp(dest),
            last_sig: Sig::new(),
            last_activity: None,
            reported: None,
            dirty: None,
        })
    }

    /// From now on the caller says what changed ([`Self::note`]): the next poll scans the tree and
    /// later ones only what was named or is still pending.
    pub fn expect_events(&mut self) {
        self.dirty = Some(Dirty::Tree);
    }

    /// Paths an event source says may have changed. Without [`Self::expect_events`] every poll
    /// walks the tree and this does nothing.
    pub fn note(&mut self, changed: Dirty) {
        if let Some(dirty) = &mut self.dirty {
            dirty.merge(changed);
        }
    }

    /// One scan at time `now`. Returns the pending changes once they have been quiet for
    /// `quiet`, and `None` before that or when nothing changed. `now` is a parameter so tests
    /// control time.
    pub fn poll(&mut self, now: Instant) -> Result<Option<Vec<Change>>> {
        let st = stamp(&self.dest);
        if st != self.index_stamp {
            // A sync rewrote the index: start from what it says.
            let next = Index::load(&self.dest)?.ok_or_else(|| DriveError::Invalid("index vanished".into()))?;
            // A closed conflict may leave a local change behind with no event of its own.
            let closed: BTreeSet<String> = self.index.conflicts.keys().filter(|k| !next.conflicts.contains_key(*k)).cloned().collect();
            self.index = next;
            self.index_stamp = st;
            self.note(Dirty::Paths(closed));
        }
        let s = match &self.dirty {
            None => scan(&self.dest, &self.index, &self.cfg.limits)?,
            Some(dirty) => scan_dirty(&self.dest, &self.index, &self.cfg.limits, &Rules::load(&self.dest)?, &dirty.clone().widened(), &Mounts::look(&self.dest, &self.index))?,
        };
        if let Some(dirty) = &mut self.dirty {
            // Kept until a sync settles them: what changed, and what should sync and cannot yet.
            let failed = s.skipped.iter().filter(|k| !k.why.excluded_by_design()).map(|k| k.path.as_str());
            *dirty = Dirty::paths(s.changes.iter().map(|c| c.path.as_str()).chain(failed));
        }
        for (p, size, mt) in &s.touched {
            self.index.touch(p, *size, *mt);
        }
        let sig: Sig = s.changes.iter().map(|c| (c.path.clone(), (c.kind, c.size, c.mtime_ns))).collect();
        if sig != self.last_sig {
            self.last_sig = sig.clone();
            self.last_activity = Some(now);
            self.reported = None;
        }
        let Some(since) = self.last_activity.filter(|_| !sig.is_empty()) else { return Ok(None) };
        if now.saturating_duration_since(since) >= self.cfg.quiet && self.reported.as_ref() != Some(&sig) {
            self.reported = Some(sig);
            return Ok(Some(s.changes));
        }
        Ok(None)
    }
}

impl Watcher {
    /// How long a caller may sleep before the next poll: the poll interval, or less when a batch is
    /// pending and its quiet period ends sooner.
    pub fn next_wake(&self, now: Instant) -> Duration {
        let pending = !self.last_sig.is_empty() && self.reported.as_ref() != Some(&self.last_sig);
        match self.last_activity.filter(|_| pending) {
            Some(since) => {
                let left = self.cfg.quiet.saturating_sub(now.saturating_duration_since(since));
                left.max(Duration::from_millis(10)).min(self.cfg.poll)
            }
            None => self.cfg.poll,
        }
    }
}

/// Block, scanning every `cfg.poll`, until a quiet batch of changes exists or `timeout` passes.
pub fn watch_once(dest: &Path, cfg: &WatchConfig, timeout: Duration) -> Result<Option<Vec<Change>>> {
    let mut w = Watcher::new(dest, cfg.clone())?;
    let start = Instant::now();
    loop {
        let now = Instant::now();
        if let Some(c) = w.poll(now)? {
            return Ok(Some(c));
        }
        if now.saturating_duration_since(start) >= timeout {
            return Ok(None);
        }
        std::thread::sleep(w.next_wake(Instant::now()));
    }
}

/// Like [`watch_once`], but told what changed by file-system events (FSEvents, inotify): after one
/// scan of the tree, only the named paths are looked at, and a change is noticed at once, with the
/// quiet period starting at the event. A lost or merged event that the source reports rescans the
/// folder it names, or the tree. `cfg.poll` still wakes the loop for pending paths.
#[cfg(feature = "drive-notify")]
pub fn watch_once_events(dest: &Path, cfg: &WatchConfig, timeout: Duration) -> Result<Option<Vec<Change>>> {
    use notify::{RecursiveMode, Watcher as _};
    // Off macOS the watcher walks the tree to add its watches, and would go into a mount there.
    if !cfg!(target_os = "macos") && Mounts::of(dest).contains_point("") {
        return watch_once(dest, cfg, timeout);
    }
    // Events name resolved paths.
    let root = std::fs::canonicalize(dest)?;
    let (tx, rx) = std::sync::mpsc::channel();
    let seen_from = root.clone();
    let mut nw = notify::recommended_watcher(move |ev: notify::Result<notify::Event>| {
        let _ = tx.send(named(&seen_from, ev));
    })
    .map_err(|e| DriveError::Io(format!("file watcher: {e}")))?;
    nw.watch(&root, RecursiveMode::Recursive).map_err(|e| DriveError::Io(format!("file watcher: {e}")))?;
    let mut w = Watcher::new(dest, cfg.clone())?;
    w.expect_events();
    let start = Instant::now();
    loop {
        let now = Instant::now();
        if let Some(c) = w.poll(now)? {
            return Ok(Some(c));
        }
        if now.saturating_duration_since(start) >= timeout {
            return Ok(None);
        }
        // Event or timer, whichever first; then take in the burst.
        if let Ok(changed) = rx.recv_timeout(w.next_wake(now).min(timeout.saturating_sub(now.saturating_duration_since(start)))) {
            w.note(changed);
        }
        while let Ok(changed) = rx.try_recv() {
            w.note(changed);
        }
    }
}

/// The part of the tree an event is about. Anything not understood is the whole tree.
#[cfg(feature = "drive-notify")]
pub(crate) fn named(root: &Path, event: notify::Result<notify::Event>) -> Dirty {
    use notify::EventKind;
    use notify::event::ModifyKind;
    let Ok(event) = event else { return Dirty::Tree };
    let lost = event.need_rescan();
    if !lost && event.kind.is_access() {
        return Dirty::default();
    }
    if event.paths.is_empty() {
        return Dirty::Tree;
    }
    let attributes_only = !lost && matches!(event.kind, EventKind::Modify(ModifyKind::Metadata(_)));
    let mut out = BTreeSet::new();
    for path in &event.paths {
        let Some(rel) = path.strip_prefix(root).ok().and_then(Path::to_str) else { return Dirty::Tree };
        let rel = rel.replace(std::path::MAIN_SEPARATOR, "/");
        // A folder's own attributes change no file under it. Nothing under a mount is looked at.
        if attributes_only && !Mounts::of(root).holding_dir(&rel) && std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        if rel.is_empty() {
            return Dirty::Tree;
        }
        if rel != DRIVE_DIR && !rel.strip_prefix(DRIVE_DIR).is_some_and(|r| r.starts_with('/')) {
            out.insert(rel);
        }
    }
    Dirty::Paths(out)
}
