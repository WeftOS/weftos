//! Streaming reads and writes of the directory backend: no object is ever held whole in memory.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use super::{FsBackend, TMP, io};
use crate::backend::{BackendError, ObjectAttrs, ObjectBackend, ObjectMeta, PutCond};

/// Bytes read at a time.
const BUF: usize = 1 << 20;

/// Copy `src` into `out`, returning the byte count and the BLAKE3 hex of what went through.
fn hash_copy(src: &mut dyn Read, out: &mut dyn Write) -> std::io::Result<(u64, String)> {
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; BUF];
    let mut total = 0u64;
    loop {
        match src.read(&mut buf) {
            Ok(0) => return Ok((total, hasher.finalize().to_hex().to_string())),
            Ok(n) => {
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])?;
                total += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// The size and etag of the file at `path`.
pub(super) fn measure(path: &Path) -> std::io::Result<(u64, String)> {
    hash_copy(&mut std::fs::File::open(path)?, &mut std::io::sink())
}

/// An object written to the bucket's temp directory and not yet at its key. Dropping it removes it.
pub(super) struct Staged {
    tmp: PathBuf,
    etag: String,
    len: u64,
    link: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        // Already renamed away on success; otherwise this is the cleanup.
        let _ = std::fs::remove_file(&self.tmp);
    }
}

impl FsBackend {
    /// Write `src` to a temp file in the bucket. With `len`, the source must hold exactly that.
    pub(super) fn stage(&self, bucket: &str, src: &mut dyn Read, len: Option<u64>, attrs: ObjectAttrs) -> Result<Staged, BackendError> {
        let tmpdir = self.bdir(bucket)?.join("tmp");
        std::fs::create_dir_all(&tmpdir).map_err(io)?;
        let tmp = tmpdir.join(format!("{}-{}", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        let mut staged = Staged { tmp, etag: String::new(), len: 0, link: attrs.symlink };
        let mut f = std::fs::File::create(&staged.tmp).map_err(io)?;
        let (n, etag) = hash_copy(src, &mut f).map_err(io)?;
        if len.is_some_and(|l| l != n) {
            return Err(BackendError::Io(format!("source ended after {n} of {} bytes", len.unwrap_or(0))));
        }
        f.sync_all().map_err(io)?;
        // Windows has no execute bit, so the attribute is not stored there and `attrs` reports
        // none (this backend keeps it only as the data file's mode).
        if attrs.executable && crate::fsmode::EXEC_BIT_SUPPORTED {
            crate::fsmode::make_executable(&staged.tmp).map_err(io)?;
        }
        (staged.etag, staged.len) = (etag, n);
        Ok(staged)
    }

    /// Where the link attribute of `key` is kept: an empty file beside the data tree, since a
    /// mode bit has no room for it.
    pub(super) fn link_mark(&self, bucket: &str, key: &str) -> Result<PathBuf, BackendError> {
        let mut p = self.bdir(bucket)?.join("links");
        p.extend(key.split('/'));
        Ok(p)
    }

    /// Set or clear the mark. The caller holds the write lock and has checked `key`.
    pub(super) fn set_link_mark(&self, bucket: &str, key: &str, link: bool) -> Result<(), BackendError> {
        let p = self.link_mark(bucket, key)?;
        if link {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir).map_err(io)?;
            }
            std::fs::File::create(&p).map_err(io)?;
            return Ok(());
        }
        if std::fs::remove_file(&p).is_ok() {
            // A folder left empty would block a later key of its name.
            let stop = self.bdir(bucket)?.join("links");
            let mut d = p.parent();
            while let Some(dir) = d.filter(|d| *d != stop) {
                if std::fs::remove_dir(dir).is_err() {
                    break;
                }
                d = dir.parent();
            }
        }
        Ok(())
    }

    /// Move a staged object to `key`. The caller holds the write lock.
    pub(super) fn commit(&self, bucket: &str, key: &str, staged: Staged, if_none_match: bool) -> Result<ObjectMeta, BackendError> {
        let Some(dst) = self.path_unless_case_twin(bucket, key)? else {
            return Err(BackendError::BadKey(format!("{key:?}: differs only by case from an existing key in {bucket}")));
        };
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        if if_none_match {
            // A hard link fails if the target exists: an atomic create-if-absent.
            std::fs::hard_link(&staged.tmp, &dst)
                .map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { BackendError::Exists(key.into()) } else { io(e) })?;
        } else {
            std::fs::rename(&staged.tmp, &dst).map_err(io)?;
        }
        self.set_link_mark(bucket, key, staged.link)?;
        Ok(ObjectMeta { key: key.to_owned(), size: staged.len, etag: staged.etag.clone() })
    }

    pub(super) fn put_streamed(
        &self,
        bucket: &str,
        key: &str,
        src: &mut dyn Read,
        len: u64,
        cond: PutCond<'_>,
        attrs: ObjectAttrs,
    ) -> Result<ObjectMeta, BackendError> {
        // Staged outside the lock, so a large object does not hold up other writers.
        let staged = self.stage(bucket, src, Some(len), attrs)?;
        let _g = self.wguard();
        if let PutCond::Match(etag) = cond {
            self.check_etag(bucket, key, etag)?;
        }
        self.commit(bucket, key, staged, cond == PutCond::Absent)
    }

    /// The object's file opened for reading; a case twin, a directory or nothing is `NoObject`.
    fn open_object(&self, bucket: &str, key: &str) -> Result<std::fs::File, BackendError> {
        let gone = || BackendError::NoObject(key.into());
        let Some(p) = self.path_unless_case_twin(bucket, key)? else { return Err(gone()) };
        match std::fs::File::open(&p) {
            Ok(f) if f.metadata().map_err(io)?.is_file() => Ok(f),
            Ok(_) => Err(gone()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.kind() == std::io::ErrorKind::NotADirectory => Err(gone()),
            Err(e) => Err(io(e)),
        }
    }

    pub(super) fn head_streamed(&self, bucket: &str, key: &str) -> Result<ObjectMeta, BackendError> {
        let (size, etag) = hash_copy(&mut self.open_object(bucket, key)?, &mut std::io::sink()).map_err(io)?;
        Ok(ObjectMeta { key: key.to_owned(), size, etag })
    }

    pub(super) fn read_to(&self, bucket: &str, key: &str, out: &mut dyn Write) -> Result<u64, BackendError> {
        std::io::copy(&mut self.open_object(bucket, key)?, out).map_err(io)
    }

    pub(super) fn copy_streamed(&self, sb: &str, sk: &str, db: &str, dk: &str) -> Result<ObjectMeta, BackendError> {
        let mut src = self.open_object(sb, sk)?;
        let attrs = self.attrs(sb, sk)?;
        let staged = self.stage(db, &mut src, None, attrs)?;
        let _g = self.wguard();
        self.commit(db, dk, staged, false)
    }
}
