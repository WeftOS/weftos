//! The local content-addressed cache: `<dest>/.drive/cas/<hh>/<blake3 hex>`.
//!
//! A blob enters once, keyed by the BLAKE3 of its bytes, and is never rewritten. A working-tree
//! file is a clone of it (APFS `clonefile` through `std::fs::copy` where the standard library
//! uses it, a plain copy elsewhere), so editing the file never touches the cache.

use std::path::{Path, PathBuf};

use super::files::download;
use super::tmp::Live;
use super::{DRIVE_DIR, DriveError, Result, TMP_PREFIX};
use crate::backend::{ObjectBackend, ObjectMeta};

pub(crate) struct Cas {
    root: PathBuf,
    /// A pool several drives use: it outlives them, and it keeps the etag map.
    shared: bool,
}

/// Where a blob sits while it is being fetched, until its hash (and so its name) is known.
const TMP_DIR: &str = "tmp";
/// Where a shared pool keeps its etag map.
pub(crate) const ETAG_DIR: &str = "etag";

/// A BLAKE3 hex digest and nothing else, so a hash read from `index.json` can never be a path.
pub(crate) fn valid_hash(h: &str) -> bool {
    h.len() == 64 && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(crate) fn hash_of(data: &[u8]) -> String {
    blake3::hash(data).to_hex().to_string()
}

impl Cas {
    pub(crate) fn new(dest: &Path) -> Self {
        Self { root: dest.join(DRIVE_DIR).join("cas"), shared: false }
    }

    pub(crate) fn with_root(root: PathBuf) -> Self {
        Self { root, shared: true }
    }

    /// Use the host-wide shared CAS pool when configured, otherwise the drive-local `.drive/cas`.
    pub(crate) fn for_drive(dest: &Path, shared_cas: Option<&Path>) -> Self {
        match shared_cas {
            Some(shared) => Self::with_root(shared.to_path_buf()),
            None => Self::new(dest),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn is_shared(&self) -> bool {
        self.shared
    }

    /// Remember that `(bucket, key, etag, size)` held the blob `hash`, so a second drive on this
    /// pool can place it without a GET where the store's etag is not the content hash (RustFS
    /// sends MD5). Scoped to one key, so an etag is trusted no further than sync already trusts
    /// it. A no-op for a drive-local cache, whose index holds the same pairs.
    pub(crate) fn remember(&self, bucket: &str, key: &str, etag: &str, size: u64, hash: &str) -> Result<()> {
        if !self.shared || etag.is_empty() || !valid_hash(hash) {
            return Ok(());
        }
        write_atomic(&self.etag_path(bucket, key, etag, size), hash.as_bytes())
    }

    /// The blob [`Self::remember`] recorded, if the pool still holds it intact.
    pub(crate) fn recall(&self, bucket: &str, key: &str, etag: &str, size: u64) -> Option<String> {
        if !self.shared || etag.is_empty() {
            return None;
        }
        let h = std::fs::read_to_string(self.etag_path(bucket, key, etag, size)).ok()?;
        self.has(&h).then_some(h)
    }

    /// Delete the blob `hash`. Callers check that nothing still needs it.
    pub(crate) fn remove(&self, hash: &str) -> bool {
        self.path(hash).is_ok_and(|p| std::fs::remove_file(p).is_ok())
    }

    fn etag_path(&self, bucket: &str, key: &str, etag: &str, size: u64) -> PathBuf {
        let id = hash_of(format!("{bucket}\0{key}\0{etag}\0{size}").as_bytes());
        // The suffix keeps these out of the blob count: a blob's name is a bare hash.
        self.root.join(ETAG_DIR).join(&id[..2]).join(format!("{id}.etag"))
    }

    /// Number of unique immutable blobs currently stored in this CAS pool.
    #[allow(dead_code)]
    pub(crate) fn blob_count(&self) -> usize {
        let Ok(buckets) = std::fs::read_dir(&self.root) else { return 0 };
        let mut count = 0usize;
        for b in buckets.flatten() {
            let Ok(entries) = std::fs::read_dir(b.path()) else { continue };
            for e in entries.flatten() {
                let name = e.file_name();
                if let Some(s) = name.to_str()
                    && valid_hash(s)
                    && e.file_type().is_ok_and(|ft| ft.is_file())
                {
                    count += 1;
                }
            }
        }
        count
    }

    /// Total bytes across unique blobs stored in this CAS pool.
    #[allow(dead_code)]
    pub(crate) fn total_bytes(&self) -> u64 {
        let Ok(buckets) = std::fs::read_dir(&self.root) else { return 0 };
        let mut total = 0u64;
        for b in buckets.flatten() {
            let Ok(entries) = std::fs::read_dir(b.path()) else { continue };
            for e in entries.flatten() {
                let name = e.file_name();
                if let Some(s) = name.to_str()
                    && valid_hash(s)
                    && let Ok(md) = e.metadata()
                    && md.is_file()
                {
                    total = total.saturating_add(md.len());
                }
            }
        }
        total
    }

    fn path(&self, hash: &str) -> Result<PathBuf> {
        if !valid_hash(hash) {
            return Err(DriveError::Invalid(format!("not a blake3 hash: {hash:?}")));
        }
        Ok(self.root.join(&hash[..2]).join(hash))
    }

    /// Whether the pool holds `hash` with exactly those bytes. A blob that does not match (a
    /// truncated write, or another user's process writing into a shared pool) is removed, so the
    /// caller fetches it again.
    pub(crate) fn has(&self, hash: &str) -> bool {
        let Ok(p) = self.path(hash) else { return false };
        let Ok(file) = std::fs::File::open(&p) else { return false };
        let mut hasher = blake3::Hasher::new();
        if hasher.update_reader(file).is_err() {
            return false;
        }
        let ok = hasher.finalize().to_hex().as_str() == hash;
        if !ok {
            let _ = std::fs::remove_file(&p);
        }
        ok
    }

    /// Fetch the object `meta` straight into the pool; returns its hash and byte count.
    pub(crate) fn fetch<B: ObjectBackend + ?Sized>(&self, b: &B, bucket: &str, meta: &ObjectMeta) -> Result<(String, u64)> {
        let temp = download(b, bucket, meta, &self.root.join(TMP_DIR))?;
        let (hash, len) = (temp.hash.clone(), temp.len);
        // The built-in backends use the BLAKE3 as the etag, so a mismatch is corruption in transit
        // or at rest. Other stores use their own etags, which cannot be checked here.
        if valid_hash(&meta.etag) && meta.etag != hash {
            return Err(DriveError::Invalid(format!("{}: etag {} does not match content {hash}", meta.key, meta.etag)));
        }
        if !self.has(&hash) {
            let p = self.path(&hash)?;
            let dir = p.parent().ok_or_else(|| DriveError::Io("cas path has no parent".into()))?;
            std::fs::create_dir_all(dir)?;
            // Content-addressed blobs are immutable: a racing writer of the same digest wins cleanly.
            temp.keep(&p)?;
        }
        Ok((hash, len))
    }

    /// Where the blob `hash` sits.
    pub(crate) fn blob(&self, hash: &str) -> Result<PathBuf> {
        self.path(hash)
    }

    /// Seed the pool with bytes in memory.
    #[cfg(test)]
    pub(crate) fn put(&self, hash: &str, data: &[u8]) -> Result<()> {
        write_atomic(&self.path(hash)?, data)
    }

    /// Create `target` as a copy-on-write clone (or copy) of the blob. `target` must not exist.
    pub(crate) fn clone_to(&self, hash: &str, target: &Path) -> Result<()> {
        std::fs::copy(self.path(hash)?, target)?;
        Ok(())
    }
}

/// Write `data` to `path` through a temp file in the same directory, creating parents.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().ok_or_else(|| DriveError::Io(format!("{} has no parent", path.display())))?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{TMP_PREFIX}{}", ulid::Ulid::new()));
    let _live = Live::new(&tmp);
    std::fs::write(&tmp, data)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })?;
    Ok(())
}

/// Remove the empty directories above `rel` up to (not including) `dest`.
pub(crate) fn prune_empty_parents(dest: &Path, rel: &str) {
    prune_empty_parents_unless(dest, rel, |_| false);
}

/// [`prune_empty_parents`] that stops below a folder `held` answers for, which it asks right
/// before each removal.
pub(crate) fn prune_empty_parents_unless(dest: &Path, rel: &str, held: impl Fn(&str) -> bool) {
    let mut cur = rel;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        if parent.is_empty() || held(parent) || std::fs::remove_dir(dest.join(parent)).is_err() {
            break;
        }
        cur = parent;
    }
}
