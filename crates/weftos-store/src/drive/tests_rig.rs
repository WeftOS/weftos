//! A memory store that writes down what it is asked, and drives over it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::backend::{AdminBackend, ObjectBackend, ObjectMeta};
use crate::mem::MemBackend;

pub(super) const B: &str = "b-rig";

/// A memory store that writes down what it is asked.
pub(super) struct Counting {
    pub inner: MemBackend,
    calls: Mutex<Vec<(&'static str, String)>>,
    /// Makes a conditional delete happen and then lose its answer.
    pub(super) lose_delete_answer: AtomicBool,
}

impl Counting {
    fn new() -> Self {
        let inner = MemBackend::new();
        inner.create_bucket(B, &[]).unwrap();
        Self {
            inner,
            calls: Mutex::default(),
            lose_delete_answer: AtomicBool::new(false),
        }
    }

    pub(super) fn seed(&self, key: &str, data: &str) {
        self.inner.put(B, key, data.as_bytes(), false).unwrap();
    }

    /// The calls since the last time, as `(verb, key or prefix)`.
    pub(super) fn take(&self) -> Vec<(&'static str, String)> {
        std::mem::take(&mut self.calls.lock().unwrap())
    }

    fn note(&self, verb: &'static str, key: &str) {
        self.calls.lock().unwrap().push((verb, key.to_owned()));
    }
}

type R<T> = std::result::Result<T, BackendError>;

impl ObjectBackend for Counting {
    fn put(&self, b: &str, k: &str, d: &[u8], n: bool) -> R<ObjectMeta> {
        self.note("put", k);
        self.inner.put(b, k, d, n)
    }
    fn put_if_match(&self, b: &str, k: &str, d: &[u8], e: &str) -> R<ObjectMeta> {
        self.note("put", k);
        self.inner.put_if_match(b, k, d, e)
    }
    fn delete_if_match(&self, b: &str, k: &str, e: &str) -> R<()> {
        self.note("delete", k);
        self.inner.delete_if_match(b, k, e)?;
        if self.lose_delete_answer.load(Ordering::SeqCst) {
            return Err(BackendError::Unavailable("answer lost".into()));
        }
        Ok(())
    }
    fn get(&self, b: &str, k: &str) -> R<Vec<u8>> {
        self.note("get", k);
        self.inner.get(b, k)
    }
    fn head(&self, b: &str, k: &str) -> R<ObjectMeta> {
        self.note("head", k);
        self.inner.head(b, k)
    }
    fn delete(&self, b: &str, k: &str) -> R<()> {
        self.note("delete", k);
        self.inner.delete(b, k)
    }
    fn copy(&self, sb: &str, sk: &str, db: &str, dk: &str) -> R<ObjectMeta> {
        self.inner.copy(sb, sk, db, dk)
    }
    fn list(&self, b: &str, p: &str) -> R<Vec<ObjectMeta>> {
        self.note("list", p);
        self.inner.list(b, p)
    }
}

/// How often the data prefix itself was listed. Delete markers are not it.
pub(super) fn data_lists(calls: &[(&str, String)]) -> usize {
    calls
        .iter()
        .filter(|(v, k)| *v == "list" && k == "p/")
        .count()
}

pub(super) struct Rig {
    pub t: tempfile::TempDir,
    pub b: Counting,
}

impl Rig {
    /// A store holding `seed` under `p/`.
    pub(super) fn new(seed: &[(&str, &str)]) -> Self {
        let b = Counting::new();
        for (k, v) in seed {
            b.seed(&format!("p/{k}"), v);
        }
        Self {
            t: tempfile::tempdir().unwrap(),
            b,
        }
    }

    pub(super) fn drive(&self, name: &str) -> PathBuf {
        let d = self.t.path().join(name);
        materialise(&self.b, B, "p/", &d).unwrap();
        d
    }

    pub(super) fn push(&self, d: &Path) -> UpReport {
        sync_up(&self.b, d).unwrap()
    }

    pub(super) fn pull(&self, d: &Path) -> DownReport {
        sync_down(&self.b, d).unwrap()
    }
}

pub(super) fn wr(d: &Path, rel: &str, data: &str) {
    let p = d.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

pub(super) fn rd(d: &Path, rel: &str) -> String {
    std::fs::read_to_string(d.join(rel)).unwrap()
}
