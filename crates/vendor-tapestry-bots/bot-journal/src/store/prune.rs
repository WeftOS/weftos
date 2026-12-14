//! The archive prune of TS-28 (CT-67; the approved M1 prune design draft, with the owner
//! decisions of its section 8).
//!
//! A prune moves one segment of the journal (every live record up to the newest committed
//! checkpoint, plus the prune's own intent and commit records) and the blobs that only those
//! records reference into a per-bot archive encrypted with the owner-scoped key. Nothing is
//! deleted outright: the journal bytes and the blobs are copied verbatim, verified, and only
//! then removed from the live store. The chain stays verifiable across the archive and the live
//! journal: the archived records are read back at open and the live journal continues from the
//! archived segment's last digest, its first change a segment-link record.
//!
//! Steps and crash points (each step is idempotent; recovery runs at open, before any read
//! of an entry's blob):
//! 1. `prune-intent` record; crash point `prune.after_intent`.
//! 2. Encrypted, verified blob copies in `archive/tmp-<prune>`; `prune.after_copy`.
//! 3. The temporary directory renamed to `archive/seg-<n>`; `prune.after_rename`.
//! 4. `prune-commit` record; `prune.after_commit`. Before this record recovery abandons the
//!    prune (copies discarded, a `prune-abandon` record); after it recovery finishes it.
//! 5. The live journal's bytes through the commit encrypted into the segment and verified
//!    (`prune.after_archive_journal`), the manifest line appended (`prune.after_manifest`),
//!    the live file restarted without the archived records (`prune.after_split`), the
//!    `segment-link` record (`prune.after_link`), then the moved blobs removed from the live
//!    store after their archived copies are checked.

use std::fs;
use std::io::Write;
use std::path::Path;

use super::Provenance;
use crate::Error;

/// An owner session as the store sees it: only an authenticated owner session may order a
/// prune (the same rule as the fallback opt-in, PG-33).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum OwnerSession {
    /// An authenticated owner session.
    Authenticated {
        /// The session id.
        id: String,
    },
    /// Anything else.
    Unauthenticated,
}

/// What a prune did.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PruneOutcome {
    /// The archive segment written.
    pub segment: u64,
    /// The archived records' sequences, first and last.
    pub seqs: (u64, u64),
    /// Blobs moved from the live store into the archive.
    pub moved: Vec<String>,
    /// Blobs the segment references that stay in the live store (the anchor checkpoint's
    /// state, a pending write, a CN-20 hold).
    pub kept: Vec<String>,
}

/// The store status (owner decision 3: the archive counts toward no v1 limit; its size is
/// reported here).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreStatus {
    /// Bytes of the live blob store (the TS-9 measure admission uses).
    pub live_bytes: u64,
    /// The TS-9 hard limit.
    pub hard_limit: u64,
    /// Bytes of the archive (encrypted journal segments, blobs and manifest).
    pub archive_bytes: u64,
    /// Archived segments.
    pub segments: u64,
}

mod archive;
mod read;
mod run;

pub(super) use archive::Archive;

/// A prune intent as read from the journal.
#[derive(Debug, Clone)]
struct Intent {
    prune: String,
    segment: u64,
    anchor_seq: u64,
    blobs: Vec<String>,
}

fn system(prune: &str) -> Provenance {
    Provenance {
        origin: "system".into(),
        job_kind: "prune".into(),
        job_id: prune.to_owned(),
    }
}

/// Writes `bytes` to `path` through a synced temporary file and a rename.
fn write_synced(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let tmp = path.with_extension("tmp");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    crate::durable::rename_synced(&tmp, path)?;
    Ok(())
}
