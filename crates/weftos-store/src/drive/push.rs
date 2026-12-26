//! One change sent to the store. [`work`] does the store's side on a worker thread and says what
//! happened; [`apply`] records it in the index and the report on the calling thread.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

use super::conflict::{ConflictKind, RemoteBytes, record};
use super::files::{Temp, Upload, download, open_regular};
use super::index::{Entry, Index, Placement};
use super::links::{digest_of, hash_of, target_of};
use super::mounts::Mounts;
use super::remote::{attrs_of, clear_tombstone, read_tombstone, write_tombstone};
use super::scan::{Change, ChangeKind};
use super::{DRIVE_DIR, DriveError, Result, SkipWhy, Skipped, UpReport, doubt, log_event, now_ms};
use crate::lock_ext::LockExt;
use crate::backend::{BackendError, ObjectAttrs, ObjectBackend, PutCond};
use crate::share::Skip;

pub(crate) struct Job {
    pub change: Change,
    /// The index entry when the run was planned.
    pub entry: Option<Entry>,
}

/// Where a run is sending.
pub(crate) struct Store<'a, B: ?Sized> {
    pub backend: &'a B,
    pub dest: &'a Path,
    pub mounts: &'a Mounts,
    pub bucket: &'a str,
    pub prefix: &'a str,
    pub device: &'a str,
    pub max_file: u64,
    /// A scoped view: a file holding a private key does not go up.
    pub guarded: bool,
    /// Paths whose delete the store was asked for and did not refuse.
    pub asked: &'a Mutex<BTreeSet<String>>,
}

impl<B: ?Sized> Store<'_, B> {
    /// Write down, before asking it, that the store is to delete `rel`.
    fn asking(&self, rel: &str) -> Result<()> {
        let mut paths = self.asked.lock_or_die("drive deletes");
        doubt::asking(self.dest, rel)?;
        paths.insert(rel.to_owned());
        Ok(())
    }

    /// A delete ended in `e`. Refused outright, nothing was deleted; else it may have been.
    fn delete_failed(&self, rel: &str, e: BackendError) -> DriveError {
        if matches!(e, BackendError::Forbidden(_) | BackendError::BadKey(_) | BackendError::NoBucket(_)) {
            self.asked.lock_or_die("drive deletes").remove(rel);
        }
        e.into()
    }
}

/// The store's version of a path in conflict, fetched to a temp file.
pub(crate) struct Theirs {
    etag: String,
    file: Temp,
    attrs: ObjectAttrs,
}

pub(crate) enum Outcome {
    /// Written: what now sits at the key.
    Put { hash: String, size: u64, etag: String, conditional: Option<bool> },
    /// The store already held the same bytes: the drive takes its etag.
    Adopted { hash: String, size: u64, etag: String, hydrated: bool },
    Conflict { kind: ConflictKind, theirs: Option<Theirs>, ours: Option<String>, detail: String },
    Skipped(Skipped),
    Deleted { conditional: bool },
    /// Gone on both sides.
    Forget,
    Nothing,
}

pub(crate) fn work<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, job: &Job) -> Result<Outcome> {
    let key = format!("{}{}", s.prefix, job.change.path);
    // Hours may lie between the scan and this job.
    if s.mounts.holding_now(&job.change.path) {
        return Ok(Outcome::Nothing);
    }
    match (job.change.kind, &job.entry) {
        (ChangeKind::Create, _) => create(s, &job.change, &key),
        (ChangeKind::Modify, Some(entry)) => modify(s, &job.change, entry, &key),
        (ChangeKind::Delete, Some(entry)) => delete(s, &job.change, entry, &key),
        _ => Ok(Outcome::Nothing),
    }
}

/// The local file's hash and length, or why it does not go up.
fn examine<B: ?Sized>(s: &Store<'_, B>, ch: &Change) -> std::result::Result<(String, u64), Skipped> {
    let why = match digest_of(&s.dest.join(&ch.path), ch.link, s.max_file) {
        Ok(d) if s.guarded && d.private_key => SkipWhy::Secret,
        Ok(d) => return Ok((d.hash, d.len)),
        Err(e) => why_not(e),
    };
    Err(Skipped::new(&ch.path, why))
}

fn why_not(e: Option<Skip>) -> SkipWhy {
    match e {
        Some(Skip::TooLarge) => SkipWhy::TooLarge,
        Some(Skip::Symlink) => SkipWhy::Symlink,
        Some(_) => SkipWhy::Changed,
        None => SkipWhy::Io,
    }
}

/// What one upload did: the bytes sent and the new etag, a file that moved, or the store's answer.
enum Sent {
    Ok { hash: String, size: u64, etag: String },
    Unreadable(Skipped),
    Refused(BackendError),
}

fn send<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, ch: &Change, key: &str, cond: PutCond<'_>) -> Sent {
    let skip = |why| Sent::Unreadable(Skipped::new(&ch.path, why));
    let attrs = ObjectAttrs { executable: ch.exec, symlink: ch.link };
    // Asked right before each put: a mount can have appeared over the file since it was scanned.
    let held = || s.mounts.holding_now(&ch.path);
    if ch.link {
        let Ok(target) = target_of(&s.dest.join(&ch.path)) else { return skip(SkipWhy::Changed) };
        if held() {
            return skip(SkipWhy::MountPoint);
        }
        return match s.backend.put_bytes(s.bucket, key, &target, cond, attrs) {
            Ok(m) => Sent::Ok { hash: hash_of(&target), size: target.len() as u64, etag: m.etag },
            Err(e) => Sent::Refused(e),
        };
    }
    let (file, len) = match open_regular(&s.dest.join(&ch.path), s.max_file) {
        Ok(f) => f,
        Err(e) => return skip(why_not(e)),
    };
    let Ok(mut up) = Upload::new(file, len) else { return skip(SkipWhy::Io) };
    if s.guarded {
        up.refuse_keys();
    }
    if held() {
        return skip(SkipWhy::MountPoint);
    }
    match s.backend.put_file(s.bucket, key, &mut up, len, cond, attrs) {
        // The hash of what was sent. A file written since the scan has another mtime, so the
        // next scan looks at it again.
        Ok(m) => Sent::Ok { hash: up.hash(), size: up.len(), etag: m.etag },
        Err(_) if up.secret() => skip(SkipWhy::Secret),
        Err(_) if up.changed() => skip(SkipWhy::Changed),
        Err(e) => Sent::Refused(e),
    }
}

/// The store's object at `key`: its etag, bytes and attributes.
fn theirs<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, key: &str) -> Result<Theirs> {
    let meta = s.backend.head(s.bucket, key)?;
    let file = download(s.backend, s.bucket, &meta, &s.dest.join(DRIVE_DIR).join("tmp"))?;
    let mut attrs = attrs_of(s.backend, s.bucket, key)?;
    // A scoped view never makes a link: its copy of one is a file holding the target.
    attrs.symlink &= !s.guarded;
    Ok(Theirs { etag: meta.etag, file, attrs })
}

fn create<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, ch: &Change, key: &str) -> Result<Outcome> {
    let (local, size) = match examine(s, ch) {
        Ok(l) => l,
        Err(skip) => return Ok(Outcome::Skipped(skip)),
    };
    match send(s, ch, key, PutCond::Absent) {
        Sent::Ok { hash, size, etag } => {
            clear_tombstone(s.backend, s.bucket, s.prefix, &ch.path)?;
            Ok(Outcome::Put { hash, size, etag, conditional: None })
        }
        Sent::Unreadable(skip) => Ok(Outcome::Skipped(skip)),
        // Someone created it first. Same bytes: adopt. Different: conflict.
        Sent::Refused(BackendError::Exists(_)) => {
            let t = theirs(s, key)?;
            if t.file.hash == local && t.attrs.symlink == ch.link {
                Ok(Outcome::Adopted { hash: local, size, etag: t.etag, hydrated: false })
            } else {
                Ok(Outcome::Conflict { kind: ConflictKind::BothCreated, theirs: Some(t), ours: Some(local), detail: String::new() })
            }
        }
        Sent::Refused(e) => Err(e.into()),
    }
}

fn modify<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, ch: &Change, entry: &Entry, key: &str) -> Result<Outcome> {
    let (local, size) = match examine(s, ch) {
        Ok(l) => l,
        Err(skip) => return Ok(Outcome::Skipped(skip)),
    };
    let conflict = |kind, t: Theirs, ours: String| Outcome::Conflict { kind, theirs: Some(t), ours: Some(ours), detail: String::new() };
    // Written over a `Virtual` path whose bytes this drive has never held: the writer cannot have
    // seen the remote version, so it is a conflict unless they match.
    if entry.placement == Placement::Virtual && entry.hash.is_empty() {
        let t = theirs(s, key)?;
        return Ok(if t.file.hash == local && t.attrs.executable == ch.exec && t.attrs.symlink == ch.link {
            Outcome::Adopted { hash: local, size, etag: t.etag, hydrated: true }
        } else {
            conflict(ConflictKind::BothCreated, t, local)
        });
    }
    // Conditional first: the store checks the etag as part of the write.
    let unsupported = match send(s, ch, key, PutCond::Match(&entry.etag)) {
        Sent::Ok { hash, size, etag } => return Ok(Outcome::Put { hash, size, etag, conditional: Some(true) }),
        Sent::Unreadable(skip) => return Ok(Outcome::Skipped(skip)),
        Sent::Refused(BackendError::Unsupported(_)) => true,
        Sent::Refused(BackendError::Stale(_) | BackendError::NoObject(_)) => false,
        Sent::Refused(e) => return Err(e.into()),
    };
    match s.backend.head(s.bucket, key) {
        Err(BackendError::NoObject(_)) => {
            let who = read_tombstone(s.backend, s.bucket, s.prefix, &ch.path)
                .and_then(|t| t["device"].as_str().map(|d| format!("remote deleted by {d}")))
                .unwrap_or_default();
            Ok(Outcome::Conflict { kind: ConflictKind::RemoteDeletedLocalModified, theirs: None, ours: Some(local), detail: who })
        }
        Err(e) => Err(e.into()),
        Ok(m) if m.etag != entry.etag => {
            let t = theirs(s, key)?;
            Ok(if t.file.hash == local && t.attrs.symlink == ch.link {
                Outcome::Adopted { hash: local, size, etag: t.etag, hydrated: false }
            } else {
                conflict(ConflictKind::BothModified, t, local)
            })
        }
        // No conditional write on this backend: the older unconditional one. A refusal whose etag
        // matches after all is tried once more, still conditionally, so a write that lands during a
        // long upload is never overwritten.
        Ok(_) => match send(s, ch, key, if unsupported { PutCond::Any } else { PutCond::Match(&entry.etag) }) {
            Sent::Ok { hash, size, etag } => Ok(Outcome::Put { hash, size, etag, conditional: Some(!unsupported) }),
            Sent::Unreadable(skip) => Ok(Outcome::Skipped(skip)),
            Sent::Refused(e) => Err(e.into()),
        },
    }
}

/// Whether a file is at `rel` now, under that exact name. On a case-insensitive volume the path of
/// `docs/readme.md` also opens `Docs/Readme.md`, and a rename by case must still delete the old
/// key, so every part of the path is compared as spelled.
fn is_back(dest: &Path, rel: &str) -> bool {
    if !std::fs::symlink_metadata(dest.join(rel)).is_ok_and(|m| m.is_file() || m.is_symlink()) {
        return false;
    }
    let mut dir = dest.to_path_buf();
    rel.split('/').all(|seg| {
        let spelled = std::fs::read_dir(&dir).map_or(true, |mut entries| entries.any(|e| e.is_ok_and(|e| e.file_name() == seg)));
        dir.push(seg);
        spelled
    })
}

fn delete<B: ObjectBackend + ?Sized>(s: &Store<'_, B>, ch: &Change, entry: &Entry, key: &str) -> Result<Outcome> {
    // Asked first: a store that cannot be reached has then been asked to delete nothing.
    match s.backend.head(s.bucket, key) {
        Ok(_) | Err(BackendError::NoObject(_)) => {}
        Err(e) => return Err(e.into()),
    }
    // As above: the file may be back.
    if is_back(s.dest, &ch.path) {
        return Ok(Outcome::Skipped(Skipped::new(&ch.path, SkipWhy::Changed)));
    }
    let gone = |conditional| -> Result<Outcome> {
        write_tombstone(s.backend, s.bucket, s.prefix, &ch.path, s.device, &entry.etag)?;
        Ok(Outcome::Deleted { conditional })
    };
    // A mount that appeared over the folder makes a file of it look deleted.
    if s.mounts.holding_now(&ch.path) {
        return Ok(Outcome::Nothing);
    }
    s.asking(&ch.path)?;
    match s.backend.delete_if_match(s.bucket, key, &entry.etag) {
        Ok(()) => return gone(true),
        Err(BackendError::Unsupported(_) | BackendError::Stale(_) | BackendError::NoObject(_)) => {}
        Err(e) => return Err(s.delete_failed(&ch.path, e)),
    }
    match s.backend.head(s.bucket, key) {
        Err(BackendError::NoObject(_)) => Ok(Outcome::Forget),
        Err(e) => Err(e.into()),
        Ok(m) if m.etag != entry.etag => {
            let t = theirs(s, key)?;
            Ok(Outcome::Conflict { kind: ConflictKind::RemoteModifiedLocalDeleted, theirs: Some(t), ours: None, detail: String::new() })
        }
        Ok(_) if s.mounts.holding_now(&ch.path) => Ok(Outcome::Nothing),
        Ok(_) => {
            match s.backend.delete(s.bucket, key) {
                Ok(()) | Err(BackendError::NoObject(_)) => {}
                Err(e) => return Err(s.delete_failed(&ch.path, e)),
            }
            gone(false)
        }
    }
}

pub(crate) fn apply(dest: &Path, mounts: &Mounts, index: &mut Index, ch: &Change, out: Outcome, rep: &mut UpReport) -> Result<()> {
    // Recording a conflict writes the store's copy beside the path.
    if matches!(out, Outcome::Conflict { .. }) && mounts.holding_now(&ch.path) {
        return Ok(());
    }
    let entry = |index: &Index, hash: String, size: u64, etag: String, hydrated: bool| Entry {
        size,
        mtime_ns: ch.mtime_ns,
        hash,
        etag,
        exec: ch.exec,
        link: ch.link,
        stamp: String::new(),
        placement: if hydrated { Placement::Hydrated } else { index.placement_after_write(&ch.path) },
        last_accessed_ms: now_ms(),
    };
    match out {
        Outcome::Put { hash, size, etag, conditional } => {
            match conditional {
                Some(true) => rep.conditional += 1,
                Some(false) => rep.head_then_write += 1,
                None => {}
            }
            let next = entry(index, hash, size, etag, false);
            index.entries.insert(ch.path.clone(), next);
            rep.put.push(ch.path.clone());
            rep.bytes_put += size;
            log_event(dest, "put", &ch.path);
        }
        Outcome::Adopted { hash, size, etag, hydrated } => {
            let next = entry(index, hash, size, etag, hydrated);
            index.entries.insert(ch.path.clone(), next);
        }
        Outcome::Conflict { kind, theirs, ours, detail } => {
            let remote = theirs.as_ref().map(|t| RemoteBytes { etag: &t.etag, file: &t.file.path, hash: &t.file.hash, attrs: t.attrs });
            record(dest, index, &ch.path, kind, remote, ours.as_deref(), &detail)?;
            rep.conflicts.push(ch.path.clone());
        }
        Outcome::Skipped(skip) => rep.skipped.push(skip),
        Outcome::Deleted { conditional } => {
            if conditional {
                rep.conditional += 1;
            } else {
                rep.head_then_write += 1;
            }
            index.entries.remove(&ch.path);
            rep.deleted.push(ch.path.clone());
            log_event(dest, "delete", &ch.path);
        }
        Outcome::Forget => {
            index.entries.remove(&ch.path);
            log_event(dest, "forget", &ch.path);
        }
        Outcome::Nothing => {}
    }
    Ok(())
}
