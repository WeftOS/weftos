//! ADR-131 "materialise plus watch" prototype over the ADR-126 object store.
//!
//! A drive is a directory bound to one `(bucket, prefix)`. Every file in it is a real file on the
//! local file system. Beside the tree, `<dest>/.drive/` holds the state:
//!
//! - `cas/<hh>/<blake3>`: the content-addressed cache every placed file is cloned from;
//! - `index.json`: per path `(size, mtime, hash, etag)` as of the last sync, plus open conflicts;
//! - `conflicts.jsonl`: append-only record of every conflict (never resolved silently);
//! - `events.jsonl`: append-only record of what each sync placed, removed, put or deleted.
//!
//! A drive carries every file in the tree. The one way to leave something behind is to list it in
//! [`IGNORE_FILE`] at the root; nothing is left out by its name or what it holds. Scoped views
//! ([`view`]) are the exception and keep fixed rules.
//!
//! Entry points: [`materialise`] (first fill, and refresh), [`Watcher`] / [`watch_once`]
//! (detect local changes after a quiet period), [`sync_up`], [`sync_down`], [`resolve`].
//!
//! A worktree bucket's `.wt/tree/` is a publish area only the daemon writes (the policy denies writer
//! puts under `.wt/*`). It holds a schema-1 tree only: schema 2 keeps content-named objects under
//! `.wt/obj/` that only the manifest maps to paths, so a drive cannot follow a schema-2 tree (use
//! `share_fetch::fetch_tree`). Follow a schema-1 tree read-only: set [`Options::read_only`] and use [`materialise_with`]
//! and [`sync_down_with`]; [`sync_up_with`] then refuses with [`DriveError::ReadOnly`] before it
//! scans or contacts the store.
//!
//! Library only: the daemon loop of ADR-131 is meant to call these same functions.

mod alias;
mod cas;
mod conflict;
mod doubt;
mod down;
mod evict;
mod files;
mod gc;
mod ignore;
mod links;
/// Root-image layer attribute profile (ADR-131 §4, image kind). Unix only.
#[cfg(unix)]
pub mod image;
mod index;
mod materialise;
mod mounts;
mod pool;
mod push;
mod remote;
mod scan;
mod scan_paths;
mod seen;
mod sparse;
mod sync_up;
mod tmp;
mod xfer;
/// The scoped view a sandboxed session is given (Tapestry R9). Unix only: it sets modes and reads
/// device numbers.
#[cfg(unix)]
pub mod view;
mod watch;

#[cfg(all(test, feature = "rustfs"))]
mod live_tests;
#[cfg(all(test, feature = "rustfs"))]
mod live_unlimited;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_unlimited;
#[cfg(test)]
mod tests_ignore;
#[cfg(all(test, unix))]
mod tests_links;
#[cfg(test)]
mod tests_crash;
#[cfg(all(test, unix))]
mod tests_crash_kill;
#[cfg(test)]
mod tests_wiring;
#[cfg(test)]
mod tests_sparse_safety;
#[cfg(test)]
mod tests_durable;
#[cfg(all(test, unix))]
mod tests_attrs;
#[cfg(all(test, unix))]
mod tests_exec;
#[cfg(all(test, unix))]
mod tests_image;
#[cfg(test)]
mod tests_gc;
#[cfg(test)]
mod tests_hardening;
#[cfg(test)]
mod tests_mac;
#[cfg(test)]
mod tests_bypath;
#[cfg(test)]
mod tests_rig;
#[cfg(all(test, unix))]
mod tests_safety;
#[cfg(test)]
mod tests_clash;
#[cfg(test)]
mod tests_resolve;
#[cfg(all(test, unix))]
mod tests_mounts;
#[cfg(all(test, feature = "rustfs"))]
mod live_hardening;

use std::path::Path;
use std::time::Duration;

use serde::Serialize;

use crate::backend::BackendError;
use crate::share::Limits;

pub use conflict::{ConflictKind, Keep, resolve};
pub use ignore::IGNORE_FILE;
pub(crate) use ignore::Rules;
pub use gc::{DEFAULT_GC_CAP, GcReport, PLACEHOLDER_RETENTION, collect_tombstones};
pub use index::{Entry, Index, OpenConflict, Placement};
pub use materialise::{DownReport, materialise, materialise_with, sync_down, sync_down_with};
pub use pool::{PoolReport, gc_pool};
pub use scan::{Change, ChangeKind, Scan, scan};
pub(crate) use scan::scan_guarded;
pub use evict::{EvictReport, evict, evict_lru_to_budget};
pub use sparse::{HydrateReport, SparseReport, hydrate, materialise_sparse, path_matches_selectors};
pub use scan_paths::Dirty;
pub use sync_up::{UpReport, sync_up, sync_up_paths, sync_up_with};
pub use tmp::DEFAULT_STALE_TMP_AGE;
pub use watch::{WatchConfig, Watcher, watch_once};
pub use xfer::DEFAULT_JOBS;
#[cfg(feature = "drive-notify")]
pub use watch::watch_once_events;

/// Drive state lives here, directly under the drive root. A remote key whose first segment is
/// this name is refused, so a bucket can never overwrite the drive's own state.
pub const DRIVE_DIR: &str = ".drive";
/// Delete markers (ADR-126 section 4 style: one small object per deleted key, removed when the key
/// is written again) live under `<prefix>.drive-tombstones/`. Never materialised.
pub const TOMBSTONE_DIR: &str = ".drive-tombstones";
/// Temp files written next to their target and renamed into place.
pub(crate) const TMP_PREFIX: &str = ".drive.tmp.";
/// ADR-131 section 3.3: seal after 2 s of quiet.
pub const DEFAULT_QUIET: Duration = Duration::from_secs(2);

/// Errors of the drive layer.
#[derive(Debug, thiserror::Error)]
pub enum DriveError {
    #[error(transparent)]
    Backend(#[from] BackendError),
    #[error("io: {0}")]
    Io(String),
    #[error("json: {0}")]
    Json(String),
    #[error("{0}")]
    Invalid(String),
    /// `sync_up` on a drive opened read-only (`Options::read_only`).
    #[error("drive {0} is read-only: sync_up refuses; materialise and sync_down still work")]
    ReadOnly(String),
}

impl From<std::io::Error> for DriveError {
    fn from(e: std::io::Error) -> Self {
        DriveError::Io(e.to_string())
    }
}
impl From<serde_json::Error> for DriveError {
    fn from(e: serde_json::Error) -> Self {
        DriveError::Json(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, DriveError>;

/// Why a path was left out. Always reported, never silent (except the drive's own files).
///
/// A drive leaves out only what its ignore file lists ([`IGNORE_FILE`]) and its own state. The
/// name-based reasons (`Secret`, `Dangerous`, `OsMetadata`) arise in scoped views only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipWhy {
    /// The existing secret-name denylist (`share::is_secret_path`).
    Secret,
    /// Not a usable relative path (traversal, empty segment, NUL, backslash, directory marker).
    BadPath,
    /// VCS, editor and agent control files (`share::is_control_path`).
    Dangerous,
    /// Listed in the drive's ignore file.
    Ignored,
    /// A name that cannot be carried to every system (`:`, `?`, a trailing dot, over 200 bytes).
    UnusableName,
    /// The drive's own state area or the daemon's control area of the bucket.
    Reserved,
    /// Over `Limits::max_file`.
    TooLarge,
    /// Over `Limits::max_files` or `Limits::max_total`.
    OverBudget,
    /// macOS Finder and volume metadata (`.DS_Store`, `._*`, `.Spotlight-V100`, ...): per machine, never content.
    OsMetadata,
    /// Two remote keys differ only by case; the first (in key order) wins.
    CaseCollision,
    /// A symlink this drive does not carry: a scoped view never does, nor does a platform without
    /// unix links. Elsewhere a link syncs as a link (see `links`) and is never followed.
    Symlink,
    /// Not a regular file or directory.
    NotAFile,
    /// The path changed while it was being read.
    Changed,
    /// Placing or reading it failed; see the detail.
    Io,
    /// A scoped view's deny pattern (`view::ViewSpec::deny`).
    Denied,
    /// A mount point, or a folder that was one and is now without its files: held, see `mounts`.
    MountPoint,
}

impl SkipWhy {
    /// A path left out on purpose: listed in the ignore file, the drive's own state, something that
    /// is not a file, or refused by a scoped view's rules. Anything else is a file that should
    /// have been synced and was not.
    pub fn excluded_by_design(self) -> bool {
        matches!(self, Self::Ignored | Self::Secret | Self::Dangerous | Self::Reserved | Self::OsMetadata | Self::NotAFile | Self::Denied)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    pub why: SkipWhy,
    pub detail: String,
}

impl Skipped {
    pub(crate) fn new(path: &str, why: SkipWhy) -> Self {
        Self { path: path.to_owned(), why, detail: String::new() }
    }
    pub(crate) fn io(path: &str, e: impl std::fmt::Display) -> Self {
        Self { path: path.to_owned(), why: SkipWhy::Io, detail: e.to_string() }
    }
}

/// Which files a sync carries.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Filter {
    /// Every file but those the tree's ignore file lists ([`IGNORE_FILE`]).
    #[default]
    IgnoreFile,
    /// The fixed rules of a scoped view: secrets, VCS and editor control files and OS metadata
    /// never cross it, and no file in the tree can change that.
    Guarded,
}

/// Knobs shared by the sync functions.
#[derive(Debug, Clone)]
pub struct Options {
    /// Ceilings on file size, file count and total bytes. A drive has none by default
    /// (`Limits::unlimited()`): the disk and the store are the limits. A caller that sets some gets
    /// every path over them reported in `skipped`, and the run counts as incomplete.
    pub limits: Limits,
    /// Which files are carried. Default [`Filter::IgnoreFile`].
    pub filter: Filter,
    /// Transfers in flight at once. Default [`DEFAULT_JOBS`].
    pub jobs: usize,
    /// Written into conflict records and tombstones. Default: the id stored in the index.
    pub device: Option<String>,
    /// Refuse `sync_up` ([`DriveError::ReadOnly`]). `materialise` and `sync_down` are unaffected.
    /// Use it for areas only the daemon writes, such as a worktree bucket's `.wt/tree/`, which the
    /// policy denies to writers: a mistaken push then fails here, not at the server.
    pub read_only: bool,
    /// At open (`materialise`, `sync_down`), `.drive.tmp.*` files at least this old by mtime are
    /// removed, unless this process is writing them. Default [`DEFAULT_STALE_TMP_AGE`]; a test may
    /// shrink it.
    pub stale_tmp_age: Duration,
    /// The clock the age checks read (`stale_tmp_age`). `None` is the system clock. A test sets it
    /// to move time without sleeping.
    pub now: Option<std::time::SystemTime>,
    /// Let `sync_up` collect old delete markers after a successful push. Default off.
    pub collect_tombstones: bool,
    /// A marker older than this is collected. [`PLACEHOLDER_RETENTION`] is a placeholder: the
    /// owner picks the number.
    pub tombstone_retention: Duration,
    /// Markers examined per pass at most (one read each), so a backlog never stalls a sync.
    pub tombstone_gc_cap: usize,
    /// Optional host-wide content-addressed blob pool shared across multiple ephemeral worktrees.
    /// `None` uses the drive-local `<dest>/.drive/cas/` directory. A shared pool is for one user:
    /// blobs take the creator's umask. Contents are verified on every hit. [`gc_pool`] collects it.
    pub shared_cas: Option<std::path::PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            limits: Limits::unlimited(),
            filter: Filter::default(),
            jobs: DEFAULT_JOBS,
            device: None,
            read_only: false,
            stale_tmp_age: DEFAULT_STALE_TMP_AGE,
            now: None,
            collect_tombstones: false,
            tombstone_retention: PLACEHOLDER_RETENTION,
            tombstone_gc_cap: DEFAULT_GC_CAP,
            shared_cas: None,
        }
    }
}

/// Normalise a prefix: empty, or ending in exactly one `/`.
pub(crate) fn norm_prefix(p: &str) -> String {
    let t = p.trim_matches('/');
    if t.is_empty() { String::new() } else { format!("{t}/") }
}

impl Options {
    /// The rules this run goes by for the tree at `dest`.
    pub(crate) fn rules(&self, dest: &std::path::Path) -> Result<Rules> {
        match self.filter {
            Filter::IgnoreFile => Rules::load(dest),
            Filter::Guarded => Ok(Rules::guarded()),
        }
    }
}

/// A path segment macOS writes on its own: Finder's `.DS_Store` and custom-icon file, the AppleDouble
/// `._<name>` companion a non-HFS volume or archive gets for extended attributes, and the volume
/// service directories. They differ per machine and per user, so a scoped view never carries them.
/// A drive does unless its ignore file says otherwise. APFS compares names without case, so the match ignores case.
pub(crate) fn is_os_metadata(seg: &str) -> bool {
    let s = seg.to_ascii_lowercase();
    s.starts_with("._")
        || matches!(
            s.as_str(),
            ".ds_store"
                | ".appledouble"
                | ".lsoverride"
                | ".apdisk"
                | ".volumeicon.icns"
                | ".spotlight-v100"
                | ".fseventsd"
                | ".trashes"
                | ".temporaryitems"
                | ".documentrevisions-v100"
                | "icon\r"
        )
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Append one JSON line to a file under `<dest>/.drive/`.
pub(crate) fn append_jsonl(dest: &Path, name: &str, v: &impl Serialize) -> Result<()> {
    use std::io::Write;
    let mut line = serde_json::to_vec(v)?;
    line.push(b'\n');
    std::fs::create_dir_all(dest.join(DRIVE_DIR))?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(dest.join(DRIVE_DIR).join(name))?;
    f.write_all(&line)?;
    Ok(())
}

pub(crate) fn log_event(dest: &Path, op: &str, path: &str) {
    // The event log is a convenience for people; a failure to write it never fails a sync.
    let _ = append_jsonl(dest, "events.jsonl", &serde_json::json!({"ts_ms": now_ms(), "op": op, "path": path}));
}
