//! `<dest>/.drive/index.json`: what the tree looked like at the last sync.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};

use super::cas::valid_hash;
use super::links::digest_of;
use super::conflict::ConflictKind;
use super::tmp::Live;
use super::{DRIVE_DIR, DriveError, Result, TMP_PREFIX};
use crate::share::Skip;

const SCHEMA: u32 = 1;
/// Written instead of [`SCHEMA`] while a drive holds `Virtual` entries or sparse selectors. A
/// binary that predates sparse drives would read an absent `Virtual` file as a local delete and
/// remove it from the store; the schema check makes it refuse the drive instead.
const SCHEMA_SPARSE: u32 = 2;

/// Where `Index::save` can be made to die in a test.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SaveStage {
    AfterTemp,
    AfterRename,
}
#[cfg(test)]
thread_local! {
    pub(crate) static DIE_AT: std::cell::Cell<Option<SaveStage>> = const { std::cell::Cell::new(None) };
}
#[cfg(test)]
fn checkpoint(s: SaveStage) {
    if DIE_AT.with(|d| d.get()) == Some(s) {
        panic!("simulated death in Index::save {s:?}");
    }
}
#[cfg(not(test))]
#[derive(Clone, Copy)]
enum SaveStage {
    AfterTemp,
    AfterRename,
}
#[cfg(not(test))]
fn checkpoint(_: SaveStage) {}

/// Materialisation state of a tracked path in a sparse/ephemeral worktree (ADR-131 tri-state).
///
/// Missing files on disk are treated as deletions **only** when `placement != Virtual`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    /// Indexed from remote metadata only; bytes live in the store/shared CAS, not in the tree.
    Virtual,
    /// Placed on disk; safe to evict back to `Virtual` when clean.
    #[default]
    Hydrated,
    /// Placed on disk and pinned against automatic/selector eviction.
    Pinned,
}

impl Placement {
    pub(crate) fn is_hydrated(&self) -> bool {
        *self == Self::Hydrated
    }
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// A device id no other drive has.
pub(crate) fn new_device_id() -> String {
    format!("drive-{}", &ulid::Ulid::new().to_string().to_lowercase()[16..])
}

/// One synced path. `etag` is the store's etag of the version this file was synced against;
/// `hash` is the BLAKE3 of the local bytes (the CAS key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub size: u64,
    pub mtime_ns: u64,
    pub hash: String,
    pub etag: String,
    /// The file is executable (any execute bit), mirroring the object's
    /// [`ObjectAttrs::executable`](crate::backend::ObjectAttrs). Absent in an index written
    /// before the attribute existed, which reads as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub exec: bool,
    /// The path is a symbolic link and `hash` is that of its target. Absent in an index written
    /// before links were carried, which reads as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub link: bool,
    /// The store's modification stamp for the version this entry was last checked against
    /// ([`ObjectBackend::list_stamped`](crate::backend::ObjectBackend::list_stamped)); empty when
    /// unknown (an entry from before stamps, a file this device just uploaded, a backend with none).
    /// A refresh asks for an object's attributes only when the listing's stamp differs from this.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stamp: String,
    /// Tri-state sparse placement. Absent in legacy schema-1 indexes -> `Hydrated`.
    #[serde(default, skip_serializing_if = "Placement::is_hydrated")]
    pub placement: Placement,
    /// Last hydration/touch timestamp (ms since Unix epoch) used by LRU eviction.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub last_accessed_ms: u64,
}

/// Whether a file's mode has any execute bit.
pub(crate) fn is_exec(md: &std::fs::Metadata) -> bool {
    crate::fsmode::has_exec_bit(md)
}

/// A path whose local and remote versions disagree and nobody has chosen yet. While it is open the
/// path is neither uploaded nor overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenConflict {
    pub kind: ConflictKind,
    /// Relative path of the remote copy written beside the local file, if the remote had bytes.
    pub remote_copy: Option<String>,
    /// The remote etag at conflict time; `None` means the remote object was deleted.
    pub remote_etag: Option<String>,
    pub at_ms: u64,
    /// The remote version was executable (its object attribute). The remote copy is written with
    /// the execute bit, and `Keep::Remote` keeps it. Absent in a record from before, which reads
    /// as `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_exec: bool,
    /// The length of the remote version. Absent in a record from before: the copy's length then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_size: Option<u64>,
    /// The remote version was a symbolic link, and so is the remote copy.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_link: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    pub schema: u32,
    pub bucket: String,
    /// Normalised: empty, or ending in `/`.
    pub prefix: String,
    pub device: String,
    /// Optional sparse hydration selectors recorded when materialised sparsely.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sparse_selectors: Vec<String>,
    pub entries: BTreeMap<String, Entry>,
    pub conflicts: BTreeMap<String, OpenConflict>,
    /// Folders a run has found something mounted on, until they are ordinary folders again.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub mounts: BTreeSet<String>,
}

impl Index {
    pub(crate) fn new(bucket: &str, prefix: &str, device: Option<&str>) -> Self {
        Self {
            schema: SCHEMA,
            bucket: bucket.to_owned(),
            prefix: prefix.to_owned(),
            device: device.map_or_else(new_device_id, str::to_owned),
            sparse_selectors: Vec::new(),
            entries: BTreeMap::new(),
            conflicts: BTreeMap::new(),
            mounts: BTreeSet::new(),
        }
    }

    fn file(dest: &Path) -> std::path::PathBuf {
        dest.join(DRIVE_DIR).join("index.json")
    }

    /// `Ok(None)` when `dest` has no index (not a drive yet).
    pub fn load(dest: &Path) -> Result<Option<Self>> {
        let b = match std::fs::read(Self::file(dest)) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let ix: Self = serde_json::from_slice(&b).map_err(|e| DriveError::Json(format!("{}: {e}", Self::file(dest).display())))?;
        if ix.schema != SCHEMA && ix.schema != SCHEMA_SPARSE {
            return Err(DriveError::Invalid(format!("index schema {} is not {SCHEMA} or {SCHEMA_SPARSE}", ix.schema)));
        }
        if let Some(bad) = ix.entries.values().find(|e| !e.hash.is_empty() && !valid_hash(&e.hash)) {
            return Err(DriveError::Invalid(format!("index holds a bad hash {:?}", bad.hash)));
        }
        Ok(Some(ix))
    }

    pub fn save(&self, dest: &Path) -> Result<()> {
        let f = Self::file(dest);
        let dir = f.parent().ok_or_else(|| DriveError::Io("index path has no parent".into()))?;
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!("{TMP_PREFIX}index"));
        let _live = Live::new(&tmp);
        // Durable order: temp bytes on disk, rename, then the directory entry on disk.
        let mut t = std::fs::File::create(&tmp)?;
        let sparse = !self.sparse_selectors.is_empty() || self.entries.values().any(|e| e.placement == Placement::Virtual);
        let schema = if sparse { SCHEMA_SPARSE } else { SCHEMA };
        let bytes = if schema == self.schema {
            serde_json::to_vec_pretty(self)?
        } else {
            serde_json::to_vec_pretty(&Self { schema, ..self.clone() })?
        };
        t.write_all(&bytes)?;
        t.sync_all()?;
        drop(t);
        checkpoint(SaveStage::AfterTemp);
        std::fs::rename(&tmp, &f)?;
        checkpoint(SaveStage::AfterRename);
        // A directory cannot be opened as a plain file on Windows (access denied); NTFS journals the
        // rename, so the directory-entry sync is unix-only.
        #[cfg(unix)]
        std::fs::File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// The placement for an entry whose file was just written: a pin survives the write.
    pub(crate) fn placement_after_write(&self, rel: &str) -> Placement {
        match self.entries.get(rel) {
            Some(e) if e.placement == Placement::Pinned => Placement::Pinned,
            _ => Placement::Hydrated,
        }
    }

    pub(crate) fn key(&self, rel: &str) -> String {
        format!("{}{rel}", self.prefix)
    }

    /// Record a file's new size/mtime without changing its content identity (a touch).
    pub(crate) fn touch(&mut self, rel: &str, size: u64, mtime_ns: u64) {
        if let Some(e) = self.entries.get_mut(rel) {
            e.size = size;
            e.mtime_ns = mtime_ns;
        }
    }
}

/// Exclusive lock on the drive at `dest`, held until the returned file is dropped. Every
/// operation that loads, changes and saves the index takes it, so an eviction cannot interleave
/// with a sync and be mistaken for a local delete. It is not re-entrant: never nest.
pub(crate) fn lock_drive(dest: &Path) -> Result<std::fs::File> {
    // Never creates `.drive/`: a directory without one is not a drive and is left untouched.
    let path = dest.join(DRIVE_DIR).join("lock");
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => DriveError::Invalid(format!("{} is not a drive", dest.display())),
        _ => e.into(),
    })?;
    f.lock()?;
    Ok(f)
}

pub(crate) fn mtime_ns(md: &std::fs::Metadata) -> u64 {
    md.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as u64)
}

/// What is on disk at a path, relative to what the index says.
#[derive(Debug)]
pub(crate) enum Local {
    Missing,
    /// A directory, or anything that is not a regular file (or a symlink, when the caller carries
    /// links), or one over the size ceiling.
    NotFile,
    /// Same content as the index (the stat may have moved without the bytes).
    Unchanged,
    Modified { hash: String },
    /// A file with no index entry.
    Untracked { hash: String },
}

/// With `links` a symlink is content like any file (its target); without, it is in the way.
pub(crate) fn local_state(dest: &Path, rel: &str, entry: Option<&Entry>, max: u64, links: bool) -> Result<Local> {
    let path = dest.join(rel);
    let md = match std::fs::symlink_metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Local::Missing),
        // `a/b` where `a` is a file: nothing lives at `a/b`.
        Err(e) if e.raw_os_error() == Some(20) => return Ok(Local::Missing),
        Err(e) => return Err(e.into()),
    };
    let link = links && md.is_symlink();
    if !md.is_file() && !link {
        return Ok(Local::NotFile);
    }
    let (size, mt) = (md.len(), mtime_ns(&md));
    if let Some(e) = entry
        && e.size == size
        && e.mtime_ns == mt
        && e.link == link
    {
        return Ok(Local::Unchanged);
    }
    let hash = match digest_of(&path, link, max) {
        Ok(d) => d.hash,
        Err(Some(Skip::Missing)) => return Ok(Local::Missing),
        Err(Some(_)) => return Ok(Local::NotFile),
        Err(None) => return Err(DriveError::Io(format!("cannot read {}", path.display()))),
    };
    Ok(match entry {
        Some(e) if e.hash == hash && e.link == link => Local::Unchanged,
        Some(_) => Local::Modified { hash },
        None => Local::Untracked { hash },
    })
}
