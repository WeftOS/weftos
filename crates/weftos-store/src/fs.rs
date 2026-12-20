//! A backend that keeps buckets in a local directory. It is what the daemon uses when no
//! RustFS is configured: the same two traits, and the daemon is still the only door
//! (nothing listens), so the governed path is the enforcement.
//!
//! ```text
//! <root>/buckets/<bucket>/meta.json   tags
//! <root>/buckets/<bucket>/data/...    objects (one file per key)
//! <root>/buckets/<bucket>/tmp/        staging for atomic puts
//! <root>/keys.json                    access keys, enabled flag, policy
//! ```
//!
//! Limitations: a key that is a prefix of another (`a` and `a/b`) cannot coexist, because a
//! path is either a file or a directory. Keys that differ only by case (`A.txt`, `a.txt`) cannot
//! coexist either: they are one file on a case-insensitive volume, so a put of the second is
//! refused on every host and a get or delete of the second finds nothing.

use crate::lock_ext::LockExt;
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::StoreError;
use crate::backend::{AccessKey, AdminBackend, BackendError, ObjectAttrs, ObjectBackend, ObjectMeta, check_bucket, check_key, etag_of};

static TMP: AtomicU64 = AtomicU64::new(0);
/// Set after the first "durability not confirmed" warning.
static UNCONFIRMED_WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// How a durable replace ended. The file has been replaced in both cases.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Durability {
    /// Written, fsynced, renamed, and the directory entry fsynced (where the host does that).
    Confirmed,
    /// Replaced, but the parent-directory fsync failed (some filesystems refuse it): the new
    /// content is in place, though a power loss could still bring the old name back.
    Unconfirmed,
}

/// Turn `weftos_fsutil`'s result into ours. A failed directory fsync comes after a successful
/// rename, so it is [`Durability::Unconfirmed`], not an error; every other step's failure is one,
/// with its `io::ErrorKind` kept.
pub(crate) fn settle_durability(r: Result<(), weftos_fsutil::DurableWriteError>) -> std::io::Result<Durability> {
    match r {
        Ok(()) => Ok(Durability::Confirmed),
        Err(e) if e.operation() == weftos_fsutil::Operation::SyncDir => Ok(Durability::Unconfirmed),
        Err(e) => Err(e.into()),
    }
}

/// Replace `path` with `bytes` through a unique temp file beside it (fsync, rename, then a
/// parent-directory fsync), never writing through the old file. A directory fsync failure is
/// logged and the call still succeeds. The parent directory must exist.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    replace_with(path, bytes, weftos_fsutil::write_atomic).map(|_| ())
}

/// [`replace_file`] with the writer injected, so a test can force a directory-fsync failure.
/// Applies [`settle_durability`] and logs an unconfirmed replace.
fn replace_with(
    path: &Path,
    bytes: &[u8],
    write: impl FnOnce(&Path, &[u8]) -> Result<(), weftos_fsutil::DurableWriteError>,
) -> std::io::Result<Durability> {
    let d = settle_durability(write(path, bytes))?;
    note_durability(path, d);
    Ok(d)
}

/// Log an unconfirmed replace, once per process: a filesystem that always refuses a directory
/// fsync would otherwise log on every state mutation.
fn note_durability(path: &Path, d: Durability) {
    if d == Durability::Unconfirmed && !UNCONFIRMED_WARNED.swap(true, Ordering::Relaxed) {
        tracing::warn!(path = %path.display(), "replaced, but the directory fsync failed: durability not confirmed");
    }
}

/// [`replace_file`] for a private file (keys.json): on Unix the temp file is made `create_new` (O_EXCL) with mode
/// 0600, so the mode applies only to a file made here and a pre-planted file or link at the temp
/// name is not written through. The rename then replaces whatever is at `path` (a link is
/// replaced, not followed), so an existing wider file is tightened by this write. Same
/// fsync-rename-fsync-dir sequence and the same Unconfirmed mapping as [`replace_file`]; fsutil
/// has no mode option, so this does not go through `weftos_fsutil::write_atomic`. On other
/// platforms there is no mode, and it is [`replace_file`] (the file takes the directory's ACL).
/// The parent directory must exist.
#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let name = path.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("{}: path has no file name", path.display())))?;
    write_private_with(path, bytes, || {
        let mut n = std::ffi::OsString::from(".");
        n.push(name);
        n.push(format!(".{}-{}.tmp", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        path.with_file_name(n)
    })
}

/// Test seam: [`write_private`] with the temp-name generator injected, so a test can plant a file
/// or link at the first name. Private; a name that already exists is skipped, never written through.
#[cfg(unix)]
fn write_private_with(path: &Path, bytes: &[u8], mut next_tmp: impl FnMut() -> PathBuf) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    const MAX_TEMP_ATTEMPTS: usize = 8;
    let mut attempt = 0;
    let (tmp, mut f) = loop {
        attempt += 1;
        let tmp = next_tmp();
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp) {
            Ok(f) => break (tmp, f),
            // A leftover or planted name is not ours: leave it and try another.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && attempt < MAX_TEMP_ATTEMPTS => {}
            Err(e) => return Err(e),
        }
    };
    let staged = f.write_all(bytes).and_then(|()| f.sync_all()).and_then(|()| {
        drop(f);
        std::fs::rename(&tmp, path)
    });
    if let Err(e) = staged {
        let _ = std::fs::remove_file(&tmp); // the file this call created
        return Err(e);
    }
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    note_durability(path, settle_durability(weftos_fsutil::fsync_dir(dir))?);
    Ok(())
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    replace_file(path, bytes)
}

/// Write `bytes` to `path` (creating its parent directories) through a temp file in the same
/// directory, then rename; see [`replace_file`].
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let err = |e: std::io::Error| StoreError::State(format!("{}: {e}", path.display()));
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    replace_file(path, bytes).map_err(err)
}

/// [`write_atomic`] for a private file: creates parent directories, then [`write_private`] (mode 0600 on
/// Unix, an existing wider file is tightened by the rename). Used for state that names principals, key
/// ids or grants.
pub(crate) fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), StoreError> {
    let err = |e: std::io::Error| StoreError::State(format!("{}: {e}", path.display()));
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(err)?;
    }
    write_private(path, bytes).map_err(err)
}

#[derive(Serialize, Deserialize, Default, Clone)]
struct KeyRec {
    principal: String,
    enabled: bool,
    policy: Option<Value>,
}

#[derive(Serialize, Deserialize, Default)]
struct Keys {
    keys: BTreeMap<String, KeyRec>,
}

/// Buckets as directories.
pub struct FsBackend {
    root: PathBuf,
    keys: Mutex<Keys>,
    /// Serialises writes in this process so a conditional put's compare and rename cannot interleave
    /// with another write. Another process on the same directory is not covered.
    wlock: Mutex<()>,
}

fn io(e: impl std::fmt::Display) -> BackendError {
    BackendError::Io(e.to_string())
}

impl FsBackend {
    /// Open (creating) the store under `root`. A broken `keys.json` is an error.
    pub fn open(root: &Path) -> Result<Self, StoreError> {
        std::fs::create_dir_all(root.join("buckets")).map_err(|e| StoreError::State(format!("{}: {e}", root.display())))?;
        let kp = root.join("keys.json");
        let keys = match std::fs::read(&kp) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| StoreError::State(format!("{}: {e}", kp.display())))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Keys::default(),
            Err(e) => return Err(StoreError::State(format!("{}: {e}", kp.display()))),
        };
        Ok(Self { root: root.to_owned(), keys: Mutex::new(keys), wlock: Mutex::new(()) })
    }

    fn bdir(&self, bucket: &str) -> Result<PathBuf, BackendError> {
        check_bucket(bucket)?;
        let d = self.root.join("buckets").join(bucket);
        if d.is_dir() { Ok(d) } else { Err(BackendError::NoBucket(bucket.into())) }
    }

    fn obj_path(&self, bucket: &str, key: &str) -> Result<PathBuf, BackendError> {
        check_key(key)?;
        let mut p = self.bdir(bucket)?.join("data");
        p.extend(key.split('/'));
        Ok(p)
    }

    /// The object's path, or `None` when an existing key differs from it only by case.
    fn path_unless_case_twin(&self, bucket: &str, key: &str) -> Result<Option<PathBuf>, BackendError> {
        let p = self.obj_path(bucket, key)?;
        let base = self.bdir(bucket)?.join("data");
        Ok(case_twin(&base, key)?.is_none().then_some(p))
    }

    fn save_keys(&self, k: &Keys) -> Result<(), BackendError> {
        // keys.json holds access-key records (key ids, principal, policy): written 0600 on Unix (see `write_private`).
        let p = self.root.join("keys.json");
        std::fs::create_dir_all(&self.root).map_err(|e| io(format!("{}: {e}", self.root.display())))?;
        write_private(&p, &serde_json::to_vec_pretty(k).map_err(io)?).map_err(|e| io(format!("{}: {e}", p.display())))
    }

    fn with_keys<T>(&self, f: impl FnOnce(&mut Keys) -> Result<T, BackendError>) -> Result<T, BackendError> {
        let mut g = self.keys.lock_or_die("fs keys");
        let r = f(&mut g)?;
        self.save_keys(&g)?;
        Ok(r)
    }

    /// Whether the key exists and is enabled (for tests and `weaver store ls`).
    pub fn key_enabled(&self, key_id: &str) -> Option<bool> {
        self.keys.lock_or_die("fs keys").keys.get(key_id).map(|k| k.enabled)
    }

    /// The policy attached to a key.
    pub fn policy_of(&self, key_id: &str) -> Option<Value> {
        self.keys.lock_or_die("fs keys").keys.get(key_id).and_then(|k| k.policy.clone())
    }
}

/// An existing path under `base` that spells some segment of `key` differently only by case
/// (review F20). On a case-insensitive volume, such as the default macOS one, that existing path is
/// the same file as `key`; on a case-sensitive one it is a different file. Either way the two keys
/// are refused so that a store reads the same on every host. Names that differ only by Unicode
/// normalisation are not detected.
fn case_twin(base: &Path, key: &str) -> Result<Option<String>, BackendError> {
    let mut dir = base.to_path_buf();
    for seg in key.split('/') {
        let (mut exact, mut twin) = (false, None);
        match std::fs::read_dir(&dir) {
            Ok(rd) => {
                for ent in rd {
                    let name = ent.map_err(io)?.file_name().to_string_lossy().into_owned();
                    if name == seg {
                        exact = true;
                    } else if name.to_lowercase() == seg.to_lowercase() {
                        twin = Some(name);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound || e.kind() == std::io::ErrorKind::NotADirectory => return Ok(None),
            Err(e) => return Err(io(e)),
        }
        match (exact, twin) {
            (true, _) => dir.push(seg),
            (false, Some(t)) => return Ok(Some(t)),
            (false, None) => return Ok(None),
        }
    }
    Ok(None)
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<ObjectMeta>) -> Result<(), BackendError> {
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io(e)),
    };
    for ent in rd {
        let ent = ent.map_err(io)?;
        let name = ent.file_name().to_string_lossy().into_owned();
        let key = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        let ft = ent.file_type().map_err(io)?;
        if ft.is_dir() {
            walk(&ent.path(), &key, out)?;
        } else if ft.is_file() {
            let data = std::fs::read(ent.path()).map_err(io)?;
            out.push(ObjectMeta { key, size: data.len() as u64, etag: etag_of(&data) });
        }
    }
    Ok(())
}

impl FsBackend {
    fn wguard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.wlock.lock_or_die("fs write")
    }

    /// The executable attribute is the data file's own execute bits (0755 when set; otherwise the
    /// default mode, as before attributes existed). A put makes a new file, so it replaces the old attribute.
    fn put_unlocked(&self, bucket: &str, key: &str, data: &[u8], if_none_match: bool, attrs: ObjectAttrs) -> Result<ObjectMeta, BackendError> {
        let Some(dst) = self.path_unless_case_twin(bucket, key)? else {
            return Err(BackendError::BadKey(format!("{key:?}: differs only by case from an existing key in {bucket}")));
        };
        let tmpdir = self.bdir(bucket)?.join("tmp");
        std::fs::create_dir_all(&tmpdir).map_err(io)?;
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p).map_err(io)?;
        }
        let tmp = tmpdir.join(format!("{}-{}", std::process::id(), TMP.fetch_add(1, Ordering::Relaxed)));
        let mut f = std::fs::File::create(&tmp).map_err(io)?;
        f.write_all(data).and_then(|()| f.sync_all()).map_err(io)?;
        // Windows has no execute bit, so the attribute is not stored there and `attrs` reports
        // none (this backend keeps it only as the data file's mode).
        if attrs.executable && crate::fsmode::EXEC_BIT_SUPPORTED {
            crate::fsmode::make_executable(&tmp).map_err(io)?;
        }
        let res = if if_none_match {
            // A hard link fails if the target exists: an atomic create-if-absent.
            let r = std::fs::hard_link(&tmp, &dst);
            let _ = std::fs::remove_file(&tmp);
            r.map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { BackendError::Exists(key.into()) } else { io(e) })
        } else {
            std::fs::rename(&tmp, &dst).map_err(io)
        };
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        res?;
        Ok(ObjectMeta { key: key.to_owned(), size: data.len() as u64, etag: etag_of(data) })
    }

    fn delete_unlocked(&self, bucket: &str, key: &str) -> Result<(), BackendError> {
        let Some(p) = self.path_unless_case_twin(bucket, key)? else { return Err(BackendError::NoObject(key.into())) };
        std::fs::remove_file(&p).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { BackendError::NoObject(key.into()) } else { io(e) })?;
        // Prune now-empty parent directories up to the bucket's data dir.
        let stop = self.bdir(bucket)?.join("data");
        let mut d = p.parent().map(Path::to_path_buf);
        while let Some(dir) = d {
            if dir == stop || std::fs::remove_dir(&dir).is_err() {
                break;
            }
            d = dir.parent().map(Path::to_path_buf);
        }
        Ok(())
    }

    fn check_etag(&self, bucket: &str, key: &str, etag: &str) -> Result<(), BackendError> {
        if self.head(bucket, key)?.etag == etag.trim_matches('"') { Ok(()) } else { Err(BackendError::Stale(key.into())) }
    }
}

impl ObjectBackend for FsBackend {
    fn put(&self, bucket: &str, key: &str, data: &[u8], if_none_match: bool) -> Result<ObjectMeta, BackendError> {
        self.put_attrs(bucket, key, data, if_none_match, ObjectAttrs::default())
    }

    fn put_attrs(&self, bucket: &str, key: &str, data: &[u8], if_none_match: bool, attrs: ObjectAttrs) -> Result<ObjectMeta, BackendError> {
        let _g = self.wguard();
        self.put_unlocked(bucket, key, data, if_none_match, attrs)
    }

    fn put_if_match(&self, bucket: &str, key: &str, data: &[u8], etag: &str) -> Result<ObjectMeta, BackendError> {
        self.put_if_match_attrs(bucket, key, data, etag, ObjectAttrs::default())
    }

    fn put_if_match_attrs(&self, bucket: &str, key: &str, data: &[u8], etag: &str, attrs: ObjectAttrs) -> Result<ObjectMeta, BackendError> {
        let _g = self.wguard();
        self.check_etag(bucket, key, etag)?;
        self.put_unlocked(bucket, key, data, false, attrs)
    }

    fn attrs(&self, bucket: &str, key: &str) -> Result<ObjectAttrs, BackendError> {
        let Some(p) = self.path_unless_case_twin(bucket, key)? else { return Err(BackendError::NoObject(key.into())) };
        match std::fs::metadata(&p) {
            Ok(m) if m.is_file() => Ok(ObjectAttrs { executable: crate::fsmode::has_exec_bit(&m) }),
            Ok(_) => Err(BackendError::NoObject(key.into())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(BackendError::NoObject(key.into())),
            Err(e) => Err(io(e)),
        }
    }

    fn delete_if_match(&self, bucket: &str, key: &str, etag: &str) -> Result<(), BackendError> {
        let _g = self.wguard();
        self.check_etag(bucket, key, etag)?;
        self.delete_unlocked(bucket, key)
    }

    fn get(&self, bucket: &str, key: &str) -> Result<Vec<u8>, BackendError> {
        let Some(p) = self.path_unless_case_twin(bucket, key)? else { return Err(BackendError::NoObject(key.into())) };
        std::fs::read(&p).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound || p.is_dir() { BackendError::NoObject(key.into()) } else { io(e) })
    }

    fn head(&self, bucket: &str, key: &str) -> Result<ObjectMeta, BackendError> {
        self.get(bucket, key).map(|d| ObjectMeta { key: key.to_owned(), size: d.len() as u64, etag: etag_of(&d) })
    }

    fn delete(&self, bucket: &str, key: &str) -> Result<(), BackendError> {
        let _g = self.wguard();
        self.delete_unlocked(bucket, key)
    }

    fn copy(&self, sb: &str, sk: &str, db: &str, dk: &str) -> Result<ObjectMeta, BackendError> {
        let data = self.get(sb, sk)?;
        let attrs = self.attrs(sb, sk)?;
        self.put_attrs(db, dk, &data, false, attrs)
    }

    fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<ObjectMeta>, BackendError> {
        let data = self.bdir(bucket)?.join("data");
        let mut out = Vec::new();
        walk(&data, "", &mut out)?;
        out.retain(|m| m.key.starts_with(prefix));
        out.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(out)
    }

    /// The stamp is the data file's mtime (ns) and its execute attribute: a put makes a new file,
    /// so it moves on a mode-only put too.
    fn list_stamped(&self, bucket: &str, prefix: &str) -> Result<Vec<(ObjectMeta, String)>, BackendError> {
        let data = self.bdir(bucket)?.join("data");
        let mut out = Vec::new();
        for m in self.list(bucket, prefix)? {
            let mut p = data.clone();
            p.extend(m.key.split('/'));
            let stamp = match std::fs::metadata(&p) {
                Ok(md) => {
                    let ns = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
                    format!("{ns}:{}", crate::fsmode::has_exec_bit(&md))
                }
                Err(_) => String::new(),
            };
            out.push((m, stamp));
        }
        Ok(out)
    }
}

impl AdminBackend for FsBackend {
    fn create_bucket(&self, bucket: &str, tags: &[(String, String)]) -> Result<(), BackendError> {
        check_bucket(bucket)?;
        let d = self.root.join("buckets").join(bucket);
        match std::fs::create_dir(&d) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(BackendError::BucketExists(bucket.into())),
            Err(e) => return Err(io(e)),
        }
        std::fs::create_dir_all(d.join("data")).map_err(io)?;
        write_atomic(&d.join("meta.json"), &serde_json::to_vec_pretty(tags).map_err(io)?).map_err(io)
    }

    fn delete_bucket(&self, bucket: &str) -> Result<(), BackendError> {
        let d = self.bdir(bucket)?;
        let mut objs = Vec::new();
        walk(&d.join("data"), "", &mut objs)?;
        if !objs.is_empty() {
            return Err(BackendError::Io(format!("bucket {bucket} is not empty")));
        }
        std::fs::remove_dir_all(&d).map_err(io)
    }

    fn bucket_exists(&self, bucket: &str) -> Result<bool, BackendError> {
        check_bucket(bucket)?;
        Ok(self.root.join("buckets").join(bucket).is_dir())
    }

    fn buckets(&self) -> Result<Vec<crate::backend::BucketTags>, BackendError> {
        let mut out = Vec::new();
        for ent in std::fs::read_dir(self.root.join("buckets")).map_err(io)? {
            let ent = ent.map_err(io)?;
            let tags = std::fs::read(ent.path().join("meta.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
            out.push((ent.file_name().to_string_lossy().into_owned(), tags));
        }
        out.sort();
        Ok(out)
    }

    fn create_access_key(&self, principal: &str) -> Result<AccessKey, BackendError> {
        let id = format!("AK{}", &blake3::hash(principal.as_bytes()).to_hex()[..18]).to_uppercase();
        self.with_keys(|k| {
            k.keys.entry(id.clone()).or_insert_with(|| KeyRec { principal: principal.to_owned(), enabled: true, policy: None });
            Ok(())
        })?;
        Ok(AccessKey { id })
    }

    fn set_key_enabled(&self, key_id: &str, enabled: bool) -> Result<(), BackendError> {
        self.with_keys(|k| {
            k.keys.get_mut(key_id).ok_or_else(|| BackendError::Forbidden(format!("unknown access key {key_id}")))?.enabled = enabled;
            Ok(())
        })
    }

    fn put_policy(&self, key_id: &str, policy: &Value) -> Result<(), BackendError> {
        self.with_keys(|k| {
            k.keys.get_mut(key_id).ok_or_else(|| BackendError::Forbidden(format!("unknown access key {key_id}")))?.policy = Some(policy.clone());
            Ok(())
        })
    }

    fn delete_access_key(&self, key_id: &str) -> Result<(), BackendError> {
        self.with_keys(|k| {
            k.keys.remove(key_id);
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn be() -> (tempfile::TempDir, FsBackend) {
        let d = tempfile::tempdir().unwrap();
        let b = FsBackend::open(d.path()).unwrap();
        (d, b)
    }

    #[test]
    fn put_get_list_copy_delete_and_conditional_put() {
        let (_d, b) = be();
        b.create_bucket("node-one", &[("kind".into(), "node".into())]).unwrap();
        b.create_bucket("p-two", &[]).unwrap();
        assert!(matches!(b.create_bucket("node-one", &[]), Err(BackendError::BucketExists(_))));
        b.put("node-one", "a/b.txt", b"hello", false).unwrap();
        assert_eq!(b.get("node-one", "a/b.txt").unwrap(), b"hello");
        assert!(matches!(b.put("node-one", "a/b.txt", b"x", true), Err(BackendError::Exists(_))), "If-None-Match: * is 412 on an existing key");
        assert_eq!(b.get("node-one", "a/b.txt").unwrap(), b"hello", "the refused put changed nothing");
        b.put("node-one", "c.txt", b"x", true).unwrap();
        let l = b.list("node-one", "a/").unwrap();
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].size, 5);
        b.copy("node-one", "a/b.txt", "p-two", "copied").unwrap();
        assert_eq!(b.get("p-two", "copied").unwrap(), b"hello");
        b.delete("node-one", "a/b.txt").unwrap();
        assert!(matches!(b.get("node-one", "a/b.txt"), Err(BackendError::NoObject(_))));
        assert!(b.list("node-one", "").unwrap().iter().all(|m| m.key == "c.txt"));
        assert!(b.delete_bucket("p-two").is_err(), "not empty");
        b.delete("p-two", "copied").unwrap();
        b.delete_bucket("p-two").unwrap();
        assert_eq!(b.buckets().unwrap().len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn the_executable_attribute_is_the_data_files_execute_bits() {
        use std::os::unix::fs::PermissionsExt;
        let (d, b) = be();
        b.create_bucket("n-one", &[]).unwrap();
        let x = ObjectAttrs { executable: true };
        b.put("n-one", "plain", b"p", false).unwrap();
        assert_eq!(b.attrs("n-one", "plain").unwrap(), ObjectAttrs::default(), "a plain put has no attribute");
        let v1 = b.put_attrs("n-one", "bin/run", b"#!/bin/sh\n", true, x).unwrap();
        assert!(b.attrs("n-one", "bin/run").unwrap().executable);
        assert_eq!(b.get("n-one", "bin/run").unwrap(), b"#!/bin/sh\n");
        let on_disk = std::fs::metadata(d.path().join("buckets/n-one/data/bin/run")).unwrap().permissions().mode() & 0o777;
        assert_eq!(on_disk, 0o755);
        // A copy keeps it; a replace without it clears it; a conditional replace sets it.
        b.copy("n-one", "bin/run", "n-one", "bin/run2").unwrap();
        assert!(b.attrs("n-one", "bin/run2").unwrap().executable);
        let v2 = b.put_if_match_attrs("n-one", "bin/run", b"#!/bin/sh\necho\n", &v1.etag, ObjectAttrs::default()).unwrap();
        assert!(!b.attrs("n-one", "bin/run").unwrap().executable);
        b.put_if_match_attrs("n-one", "bin/run", b"#!/bin/sh\n", &v2.etag, x).unwrap();
        assert!(b.attrs("n-one", "bin/run").unwrap().executable);
        assert!(matches!(b.attrs("n-one", "nope"), Err(BackendError::NoObject(_))));
        // Listing and etags are unaffected by the mode.
        assert_eq!(b.list("n-one", "bin/").unwrap().len(), 2);
    }

    #[cfg(unix)] // Windows has no execute bit (fsmode reports none)
    #[test]
    fn a_streamed_put_keeps_the_execute_attribute_and_the_stamp_moves_on_a_mode_only_put() {
        use crate::backend::{MIN_PART, PutOpts};
        let (_d, b) = be();
        b.create_bucket("n-one", &[]).unwrap();
        let x = PutOpts { attrs: ObjectAttrs { executable: true }, ..Default::default() };
        b.put_stream("n-one", "small", &mut std::io::Cursor::new(b"s".to_vec()), MIN_PART, &x).unwrap();
        assert!(b.attrs("n-one", "small").unwrap().executable, "single-part stream");
        b.put_stream("n-one", "big", &mut std::io::Cursor::new(vec![7u8; MIN_PART + 1]), MIN_PART, &x).unwrap();
        assert!(b.attrs("n-one", "big").unwrap().executable, "whole-body fallback");
        // The same bytes put again with the attribute cleared: same etag, a different stamp.
        let stamp = |k: &str| b.list_stamped("n-one", "").unwrap().into_iter().find(|(o, _)| o.key == k).unwrap().1;
        let s0 = stamp("small");
        let m = b.head("n-one", "small").unwrap();
        b.put_if_match_attrs("n-one", "small", b"s", &m.etag, ObjectAttrs::default()).unwrap();
        assert_eq!(b.head("n-one", "small").unwrap().etag, m.etag);
        assert_ne!(stamp("small"), s0, "a mode-only put moves the stamp");
    }

    #[test]
    fn put_if_match_swaps_only_the_object_that_was_read() {
        let (_d, b) = be();
        b.create_bucket("n-one", &[]).unwrap();
        assert!(matches!(b.put_if_match("n-one", "k", b"x", "e"), Err(BackendError::NoObject(_))), "a missing key is not a match");
        let v1 = b.put("n-one", "k", b"one", false).unwrap();
        let v2 = b.put_if_match("n-one", "k", b"two", &v1.etag).unwrap();
        assert_ne!(v1.etag, v2.etag);
        assert!(matches!(b.put_if_match("n-one", "k", b"three", &v1.etag), Err(BackendError::Stale(_))), "the old etag lost the race");
        assert_eq!(b.get("n-one", "k").unwrap(), b"two", "the refused swap changed nothing");
        b.put_if_match("n-one", "k", b"three", &format!("\"{}\"", v2.etag)).unwrap();
        assert_eq!(b.get("n-one", "k").unwrap(), b"three", "a quoted etag works too");
    }

    #[test]
    fn traversal_and_odd_keys_never_leave_the_bucket() {
        let (d, b) = be();
        b.create_bucket("node-one", &[]).unwrap();
        for k in ["../escape", "a/../../escape", "/abs", "a//b", "a/./b", "", "a\\b", "a\0b", "a/"] {
            assert!(matches!(b.put("node-one", k, b"x", false), Err(BackendError::BadKey(_))), "{k:?}");
        }
        for bad in ["../x", "N-ONE", "a/b", "ab", ".hidden"] {
            assert!(b.create_bucket(bad, &[]).is_err(), "{bad}");
        }
        assert!(!d.path().join("escape").exists());
    }

    #[test]
    fn keys_and_policies_survive_a_reopen() {
        let (d, b) = be();
        let k = b.create_access_key("cog:c1").unwrap();
        assert_eq!(b.create_access_key("cog:c1").unwrap(), k, "idempotent per principal");
        b.put_policy(&k.id, &serde_json::json!({"Statement": []})).unwrap();
        b.set_key_enabled(&k.id, false).unwrap();
        let b2 = FsBackend::open(d.path()).unwrap();
        assert_eq!(b2.key_enabled(&k.id), Some(false));
        assert!(b2.policy_of(&k.id).is_some());
        assert!(b2.set_key_enabled("nope", true).is_err());
    }

    #[test]
    fn a_broken_keys_file_is_an_error_not_an_empty_table() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("keys.json"), b"{nope").unwrap();
        assert!(FsBackend::open(d.path()).is_err());
    }

    #[test]
    fn deleting_the_last_object_prunes_empty_directories() {
        let (d, b) = be();
        b.create_bucket("node-one", &[]).unwrap();
        b.put("node-one", "x/y/z", b"1", false).unwrap();
        b.delete("node-one", "x/y/z").unwrap();
        assert!(!d.path().join("buckets/node-one/data/x").exists());
        assert!(d.path().join("buckets/node-one/data").exists());
    }

    #[test]
    fn keys_that_differ_only_by_case_are_refused_not_merged() {
        // The default macOS volume is case-insensitive, where `A.txt` and `a.txt` would be one
        // file. The same rule applies everywhere so a store reads the same on any host.
        let (_d, b) = be();
        b.create_bucket("node-one", &[]).unwrap();
        b.put("node-one", "Docs/A.txt", b"first", false).unwrap();
        for (k, cond) in [("Docs/a.txt", false), ("Docs/a.txt", true), ("docs/A.txt", false), ("DOCS/A.TXT", true)] {
            let e = b.put("node-one", k, b"second", cond).unwrap_err();
            assert!(matches!(e, BackendError::BadKey(_)), "{k} {cond}: {e:?}");
        }
        assert_eq!(b.get("node-one", "Docs/A.txt").unwrap(), b"first", "the first object is untouched");
        for k in ["Docs/a.txt", "docs/A.txt"] {
            assert!(matches!(b.get("node-one", k), Err(BackendError::NoObject(_))), "{k} must not read the other case's object");
            assert!(matches!(b.head("node-one", k), Err(BackendError::NoObject(_))), "{k}");
            assert!(matches!(b.delete("node-one", k), Err(BackendError::NoObject(_))), "{k} must not delete the other case's object");
        }
        assert_eq!(b.get("node-one", "Docs/A.txt").unwrap(), b"first");
        // overwriting the exact key, and different names, still work
        b.put("node-one", "Docs/A.txt", b"again", false).unwrap();
        b.put("node-one", "Docs/b.txt", b"b", false).unwrap();
        assert_eq!(b.get("node-one", "Docs/A.txt").unwrap(), b"again");
        assert_eq!(b.list("node-one", "").unwrap().len(), 2);
        // once the key is gone its case is free again
        b.delete("node-one", "Docs/A.txt").unwrap();
        b.put("node-one", "Docs/a.txt", b"lower", false).unwrap();
        assert_eq!(b.get("node-one", "Docs/a.txt").unwrap(), b"lower");
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn write_atomic_replaces_creates_parents_and_leaves_no_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a/b/keys.json");
        write_atomic(&p, b"one").unwrap();
        write_atomic(&p, b"two-longer").unwrap();
        write_atomic(&p, b"3").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"3", "a shorter replace leaves no tail of the old content");
        assert_eq!(names(p.parent().unwrap()), ["keys.json"], "no temp file is left beside the target");
    }

    #[test]
    fn a_failed_replace_names_the_path_and_leaves_no_temp_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("keys.json");
        std::fs::create_dir(&p).unwrap(); // a directory is in the way: the rename cannot replace it
        let Err(StoreError::State(msg)) = write_atomic(&p, b"x") else { panic!("expected StoreError::State") };
        assert!(msg.contains("keys.json"), "the error names the path: {msg}");
        assert_eq!(names(d.path()), ["keys.json"], "the failed write cleaned up its temp file");
        assert!(p.is_dir(), "the target is untouched");
    }

    #[cfg(unix)]
    #[test]
    fn a_replaced_file_gets_the_same_default_mode_a_fresh_create_gets() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let reference = d.path().join("reference");
        std::fs::File::create(&reference).unwrap();
        let want = std::fs::metadata(&reference).unwrap().permissions().mode() & 0o777;
        let p = d.path().join("keys.json");
        write_atomic(&p, b"x").unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, want, "created with the default mode, as before");
        // Replacing a file that was tightened does not leave it wider than a fresh create would.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        write_atomic(&p, b"y").unwrap();
        assert!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777 <= want);
    }

    #[cfg(unix)]
    #[test]
    fn write_atomic_private_creates_parents_at_0600_and_tightens_a_wide_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a").join("b").join("state.json");
        write_atomic_private(&p, b"one").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&p), 0o600, "a fresh private file is owner-only, whatever the umask");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_atomic_private(&p, b"two").unwrap();
        assert_eq!(mode(&p), 0o600, "an existing wide file is tightened by the next write");
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_directory_fsync_is_replaced_but_unconfirmed_not_an_error() {
        let d = tempfile::tempdir().unwrap();
        // A real SyncDir failure: fsutil refuses to open a directory that is not there.
        let err = weftos_fsutil::fsync_dir(&d.path().join("gone")).unwrap_err();
        assert_eq!(err.operation(), weftos_fsutil::Operation::SyncDir);
        assert_eq!(settle_durability(Err(err)).unwrap(), Durability::Unconfirmed);
        assert_eq!(settle_durability(Ok(())).unwrap(), Durability::Confirmed);
    }

    #[test]
    fn every_other_fsutil_failure_stays_an_error_with_its_kind() {
        let d = tempfile::tempdir().unwrap();
        // Rename: a directory is in the way.
        let p = d.path().join("blocked");
        std::fs::create_dir(&p).unwrap();
        let err = weftos_fsutil::write_atomic(&p, b"x").unwrap_err();
        assert_eq!(err.operation(), weftos_fsutil::Operation::Rename);
        let kind = std::io::Error::from(weftos_fsutil::write_atomic(&p, b"x").unwrap_err()).kind();
        let mapped = settle_durability(Err(err)).unwrap_err();
        assert_eq!(mapped.kind(), kind, "the io kind survives the mapping");
        assert!(mapped.to_string().contains("blocked"), "the message names the path: {mapped}");
        // ResolvePath: no file name.
        let err = weftos_fsutil::write_atomic(Path::new("/"), b"x").unwrap_err();
        assert_eq!(err.operation(), weftos_fsutil::Operation::ResolvePath);
        assert_eq!(settle_durability(Err(err)).unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn a_failed_replace_through_replace_file_is_an_io_error_naming_the_step() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("blocked");
        std::fs::create_dir(&p).unwrap();
        let e = replace_file(&p, b"x").unwrap_err();
        assert!(e.to_string().to_lowercase().contains("rename"), "names the failed step: {e}");
        replace_file(&d.path().join("ok"), b"y").unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn replace_file_applies_the_mapping_a_sync_dir_failure_is_ok_unconfirmed() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("f");
        let sync_fail = |_: &Path, _: &[u8]| Err(weftos_fsutil::fsync_dir(&d.path().join("gone")).unwrap_err());
        assert_eq!(replace_with(&p, b"x", sync_fail).unwrap(), Durability::Unconfirmed);
        assert_eq!(replace_with(&p, b"x", |_: &Path, _: &[u8]| Ok(())).unwrap(), Durability::Confirmed);
    }

    #[test]
    fn replace_file_applies_the_mapping_a_rename_failure_is_an_error_with_its_kind() {
        let d = tempfile::tempdir().unwrap();
        let blocked = d.path().join("blocked");
        std::fs::create_dir(&blocked).unwrap();
        let kind = std::io::Error::from(weftos_fsutil::write_atomic(&blocked, b"x").unwrap_err()).kind();
        let e = replace_with(&blocked, b"x", weftos_fsutil::write_atomic).unwrap_err();
        assert_eq!(e.kind(), kind);
    }

    #[cfg(unix)]
    #[test]
    fn replace_file_succeeds_when_the_real_directory_fsync_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("w");
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("f");
        std::fs::write(&p, b"old").unwrap();
        // Write+search but no read: the rename works, fsync_dir's File::open(dir) gets EACCES.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).unwrap();
        let root = std::fs::File::open(&dir).is_ok(); // root ignores the mode: nothing to prove
        let r = replace_file(&p, b"new");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if root {
            return;
        }
        r.expect("a refused directory fsync is not an error");
        assert_eq!(std::fs::read(&p).unwrap(), b"new", "the new content is in place");
    }

    #[cfg(unix)]
    fn mode_of(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    /// Assert `p` is mode 0600 and that the assertion can tell: when the process umask already
    /// makes a default file 0600 (umask 077), dropping `.mode(0o600)` would still pass, so fail
    /// loudly rather than pass vacuously. Run these tests under a umask such as 022.
    #[cfg(unix)]
    fn assert_private(p: &Path) {
        let probe = p.with_file_name(".umask-probe");
        std::fs::write(&probe, b"").unwrap();
        let default_mode = mode_of(&probe);
        std::fs::remove_file(&probe).unwrap();
        assert_ne!(default_mode, 0o600, "umask makes a default file 0600: this test cannot tell 0600 from the default; run it under umask 022");
        assert_eq!(mode_of(p), 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_new_keys_file_is_private_and_leaves_no_temp() {
        let (d, b) = be();
        b.create_access_key("cog:c1").unwrap();
        assert_private(&d.path().join("keys.json"));
        let leftovers: Vec<_> = names(d.path()).into_iter().filter(|n| n.ends_with(".tmp")).collect();
        assert!(leftovers.is_empty(), "no temp file is left: {leftovers:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_existing_wide_keys_file_is_tightened_by_the_next_save_and_keeps_its_keys() {
        use std::os::unix::fs::PermissionsExt;
        let (d, b) = be();
        let k = b.create_access_key("cog:c1").unwrap();
        let p = d.path().join("keys.json");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        // Opening alone does not rewrite the file.
        let b2 = FsBackend::open(d.path()).unwrap();
        assert_eq!(mode_of(&p), 0o644);
        b2.set_key_enabled(&k.id, false).unwrap();
        assert_private(&p);
        assert_eq!(FsBackend::open(d.path()).unwrap().key_enabled(&k.id), Some(false));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_planted_at_keys_json_is_replaced_not_written_through() {
        let (d, b) = be();
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"untouched").unwrap();
        let p = d.path().join("keys.json");
        std::fs::remove_file(&p).ok();
        std::os::unix::fs::symlink(&victim, &p).unwrap();
        b.create_access_key("cog:c1").unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched", "the link target was not written");
        assert!(!std::fs::symlink_metadata(&p).unwrap().file_type().is_symlink());
        assert_private(&p);
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_temp_name_is_skipped_not_written_through() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("keys.json");
        let victim = d.path().join("victim");
        std::fs::write(&victim, b"untouched").unwrap();
        let first = d.path().join(".keys.json.first.tmp");
        std::os::unix::fs::symlink(&victim, &first).unwrap();
        let second = d.path().join(".keys.json.second.tmp");
        let mut names_used = Vec::new();
        let mut queue = vec![first.clone(), second.clone()].into_iter();
        write_private_with(&p, b"new", || {
            let n = queue.next().expect("no more than two names are needed");
            names_used.push(n.clone());
            n
        })
        .unwrap();
        assert_eq!(names_used, [first.clone(), second], "the planted name was skipped for a fresh one");
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched", "the link target was not written");
        assert!(std::fs::symlink_metadata(&first).unwrap().file_type().is_symlink(), "the planted link is left alone");
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert_private(&p);
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_private_write_keeps_the_error_and_removes_its_temp() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("keys.json");
        // A directory where the file must go: the rename fails and the temp is removed.
        std::fs::create_dir(&p).unwrap();
        assert!(write_private(&p, b"x").is_err());
        assert_eq!(names(d.path()), ["keys.json"], "the failed write removed its temp");
    }

    #[cfg(unix)]
    #[test]
    fn a_private_write_succeeds_when_the_real_directory_fsync_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("w");
        std::fs::create_dir(&dir).unwrap();
        let p = dir.join("keys.json");
        // Write+search but no read: create and rename work, the directory fsync's open gets EACCES.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).unwrap();
        let root = std::fs::File::open(&dir).is_ok(); // root ignores the mode: nothing to prove
        let r = write_private(&p, b"new");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        if root {
            return;
        }
        r.expect("a refused directory fsync is replaced-but-unconfirmed, not an error");
        assert_eq!(std::fs::read(&p).unwrap(), b"new");
        assert_private(&p);
    }

    /// head and list here read every byte (the etag is a BLAKE3 of the content), so the backend
    /// must not claim cheap metadata: the dashboard's browse refuses on that answer (WO-067).
    #[test]
    fn the_file_backend_does_not_claim_cheap_metadata() {
        let (_d, b) = be();
        assert!(!b.cheap_metadata());
        assert!(crate::MemBackend::new().cheap_metadata());
    }
}
