//! Collection for a shared CAS pool (`Options::shared_cas`). A pool is only a cache: a blob that
//! is gone is fetched again. Without this it grows for as long as drives use it.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Serialize;

use super::Result;
use super::cas::{ETAG_DIR, valid_hash};
use super::tmp::remove_stale;

/// What one [`gc_pool`] pass did.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct PoolReport {
    pub blobs_removed: usize,
    pub bytes_removed: u64,
    pub blobs_kept: usize,
    pub bytes_kept: u64,
    /// Temp files a dead writer left.
    pub temps_removed: usize,
}

/// Remove blobs from the pool at `root`, oldest written first, until at most `budget_bytes` remain.
///
/// Nothing younger than `min_age` (by mtime, at `now`) is touched, so a blob another drive is
/// placing right now survives; temp files at least that old are removed. A pool that does not
/// exist yet is an empty one.
pub fn gc_pool(
    root: &Path,
    budget_bytes: u64,
    min_age: Duration,
    now: SystemTime,
) -> Result<PoolReport> {
    let mut rep = PoolReport {
        temps_removed: remove_stale(root, min_age, now, |_| true, |_| true),
        ..PoolReport::default()
    };
    let mut blobs: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    for (name, path, md) in files_under(root)? {
        if valid_hash(&name) {
            blobs.push((md.modified()?, md.len(), path));
        }
    }
    blobs.sort();
    let mut total: u64 = blobs.iter().map(|b| b.1).sum();
    for (written, size, path) in blobs {
        let old = now.duration_since(written).is_ok_and(|age| age >= min_age);
        if total > budget_bytes && old && std::fs::remove_file(&path).is_ok() {
            total -= size;
            rep.blobs_removed += 1;
            rep.bytes_removed += size;
        } else {
            rep.blobs_kept += 1;
            rep.bytes_kept += size;
        }
    }
    // Map entries whose blob is gone point at nothing.
    for (_, path, _) in files_under(&root.join(ETAG_DIR))? {
        let keep = std::fs::read_to_string(&path)
            .ok()
            .filter(|h| valid_hash(h))
            .is_some_and(|h| root.join(&h[..2]).join(&h).is_file());
        if !keep {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(rep)
}

/// The regular files one directory level below `dir` (the `<hh>/` fan-out). A missing `dir` has none.
fn files_under(dir: &Path) -> Result<Vec<(String, PathBuf, std::fs::Metadata)>> {
    let mut out = Vec::new();
    let fan = match std::fs::read_dir(dir) {
        Ok(fan) => fan,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e.into()),
    };
    for sub in fan.flatten() {
        if !sub.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for file in std::fs::read_dir(sub.path())?.flatten() {
            let Ok(md) = file.metadata() else { continue };
            if md.is_file() {
                out.push((
                    file.file_name().to_string_lossy().into_owned(),
                    file.path(),
                    md,
                ));
            }
        }
    }
    Ok(out)
}
