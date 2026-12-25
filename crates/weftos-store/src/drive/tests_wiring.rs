//! The shared pool's etag map and collection, honest eviction and the renamed-directory report.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};

use super::cas::Cas;
use super::*;
use crate::backend::{AdminBackend, ObjectBackend, ObjectMeta};
use crate::mem::MemBackend;

const B: &str = "b-wiring";

/// A memory store that counts GETs and can report RustFS-like etags that are not the content hash
/// (reads only; conditional writes are not translated back).
struct Fake {
    inner: MemBackend,
    gets: AtomicUsize,
    foreign_etags: bool,
}

impl Fake {
    fn new() -> Self {
        let inner = MemBackend::new();
        inner.create_bucket(B, &[]).unwrap();
        Self {
            inner,
            gets: AtomicUsize::new(0),
            foreign_etags: false,
        }
    }

    fn seed(&self, key: &str, data: &str) {
        self.inner.put(B, key, data.as_bytes(), false).unwrap();
    }

    fn gets(&self) -> usize {
        self.gets.swap(0, Ordering::SeqCst)
    }

    fn shown(&self, mut m: ObjectMeta) -> ObjectMeta {
        if self.foreign_etags {
            m.etag = format!("md5-{}", &m.etag[..16]);
        }
        m
    }
}

type R<T> = std::result::Result<T, BackendError>;

impl ObjectBackend for Fake {
    fn put(&self, b: &str, k: &str, d: &[u8], n: bool) -> R<ObjectMeta> {
        self.inner.put(b, k, d, n).map(|m| self.shown(m))
    }
    fn put_if_match(&self, b: &str, k: &str, d: &[u8], e: &str) -> R<ObjectMeta> {
        self.inner.put_if_match(b, k, d, e)
    }
    fn delete_if_match(&self, b: &str, k: &str, e: &str) -> R<()> {
        self.inner.delete_if_match(b, k, e)
    }
    fn get(&self, b: &str, k: &str) -> R<Vec<u8>> {
        self.gets.fetch_add(1, Ordering::SeqCst);
        self.inner.get(b, k)
    }
    fn head(&self, b: &str, k: &str) -> R<ObjectMeta> {
        self.inner.head(b, k).map(|m| self.shown(m))
    }
    fn delete(&self, b: &str, k: &str) -> R<()> {
        self.inner.delete(b, k)
    }
    fn copy(&self, sb: &str, sk: &str, db: &str, dk: &str) -> R<ObjectMeta> {
        self.inner.copy(sb, sk, db, dk)
    }
    fn list(&self, b: &str, p: &str) -> R<Vec<ObjectMeta>> {
        Ok(self
            .inner
            .list(b, p)?
            .into_iter()
            .map(|m| self.shown(m))
            .collect())
    }
}

fn opts() -> Options {
    Options::default()
}

#[test]
fn a_shared_pool_saves_the_get_when_the_etag_is_not_the_hash() {
    let t = tempfile::tempdir().unwrap();
    let mut b = Fake::new();
    b.foreign_etags = true;
    b.seed("p/a.txt", "alpha");
    b.seed("p/b.txt", "beta");
    let o = Options {
        shared_cas: Some(t.path().join("pool")),
        ..opts()
    };
    materialise_with(&b, B, "p/", &t.path().join("one"), &o).unwrap();
    assert_eq!(b.gets(), 2);
    let r = materialise_with(&b, B, "p/", &t.path().join("two"), &o).unwrap();
    assert_eq!((b.gets(), r.fetched), (0, 0));
    assert_eq!(
        std::fs::read_to_string(t.path().join("two/b.txt")).unwrap(),
        "beta"
    );

    // Same key, new content: the map entry for the old etag is not used.
    b.seed("p/a.txt", "ALPHA");
    sync_down_with(&b, &t.path().join("two"), &o).unwrap();
    assert_eq!(
        std::fs::read_to_string(t.path().join("two/a.txt")).unwrap(),
        "ALPHA"
    );
}

#[test]
fn pool_collection_removes_the_oldest_blobs_and_keeps_young_ones() {
    let t = tempfile::tempdir().unwrap();
    let pool = t.path().join("pool");
    let cas = Cas::with_root(pool.clone());
    let (old, new) = (cas::hash_of(b"old bytes"), cas::hash_of(b"new bytes!"));
    cas.put(&old, b"old bytes").unwrap();
    std::thread::sleep(Duration::from_millis(20));
    cas.put(&new, b"new bytes!").unwrap();
    cas.remember(B, "k", "e1", 9, &old).unwrap();

    let young = gc_pool(&pool, 0, Duration::from_secs(3600), SystemTime::now()).unwrap();
    assert_eq!((young.blobs_removed, young.blobs_kept), (0, 2));

    let later = SystemTime::now() + Duration::from_secs(7200);
    let r = gc_pool(&pool, 10, Duration::from_secs(3600), later).unwrap();
    assert_eq!(
        (r.blobs_removed, r.bytes_removed, r.bytes_kept),
        (1, 9, 10),
        "{r:?}"
    );
    assert!(!cas.has(&old) && cas.has(&new));
    assert_eq!(cas.recall(B, "k", "e1", 9), None);
    assert_eq!(
        gc_pool(&t.path().join("absent"), 0, Duration::ZERO, later).unwrap(),
        PoolReport::default()
    );
}

#[test]
fn eviction_frees_the_drive_cache_and_says_what_a_pool_still_holds() {
    let t = tempfile::tempdir().unwrap();
    let b = Fake::new();
    b.seed("p/a.bin", "12345678");
    b.seed("p/copy-of-a.bin", "12345678");
    b.seed("p/b.bin", "abcd");
    let own = t.path().join("own");
    materialise_with(&b, B, "p/", &own, &opts()).unwrap();
    let hash = cas::hash_of(b"12345678");

    let r = evict(&own, &["a.bin".to_owned()], &opts()).unwrap();
    assert_eq!(
        (r.bytes_reclaimed, r.bytes_still_cached),
        (0, 8),
        "the copy still needs the blob"
    );
    assert!(Cas::new(&own).has(&hash));
    let r = evict(&own, &["copy-of-a.bin".to_owned()], &opts()).unwrap();
    assert_eq!((r.bytes_reclaimed, r.bytes_still_cached), (8, 0));
    assert!(!Cas::new(&own).has(&hash));

    let o = Options {
        shared_cas: Some(t.path().join("pool")),
        ..opts()
    };
    let pooled = t.path().join("pooled");
    materialise_with(&b, B, "p/", &pooled, &o).unwrap();
    let r = evict(&pooled, &["b.bin".to_owned()], &o).unwrap();
    assert_eq!((r.bytes_reclaimed, r.bytes_still_cached), (0, 4));
}

#[test]
fn a_renamed_directory_reports_the_virtual_files_it_left_behind() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = Fake::new();
    b.seed("p/dir/here.txt", "here");
    b.seed("p/dir/deep/virtual.txt", "virtual");
    b.seed("p/other/virtual.txt", "v");
    materialise_sparse(&b, B, "p/", &a, &["dir/here.txt".to_owned()], &opts()).unwrap();
    std::fs::rename(a.join("dir"), a.join("moved")).unwrap();
    let up = sync_up_with(&b, &a, &opts()).unwrap();
    assert_eq!(up.virtual_left, ["dir/deep/virtual.txt"]);
    assert!(b.inner.head(B, "p/dir/deep/virtual.txt").is_ok());
}

#[test]
fn a_whole_double_star_segment_matches_no_directory_too() {
    let m = |p: &str, s: &str| path_matches_selectors(p, &[s.to_owned()]);
    assert!(m("a/b", "a/**/b"));
    assert!(m("a/x/y/b", "a/**/b"));
    assert!(m("src/main.rs", "src/**/*.rs"));
    assert!(!m("ab", "a/**/b"));
    assert!(!m("a/xb", "a/**/b"));
    assert!(m("crates/x/src/lib.rs", "crates/*/**"));
}

#[test]
fn a_file_the_selection_leaves_out_is_reported_not_counted_as_unchanged() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a");
    let b = Fake::new();
    b.seed("p/dir/here.txt", "here");
    materialise_sparse(&b, B, "p/", &a, &["dir/here.txt".to_owned()], &opts()).unwrap();
    b.seed("p/new.txt", "new");

    let down = sync_down_with(&b, &a, &opts()).unwrap();
    assert_eq!(down.not_placed, ["new.txt"]);
    assert_eq!(down.unchanged, 1);
    assert!(!a.join("new.txt").exists());

    b.seed("p/new.txt", "newer");
    let again = sync_down_with(&b, &a, &opts()).unwrap();
    assert_eq!(again.not_placed, ["new.txt"]);
    assert!(sync_down_with(&b, &a, &opts()).unwrap().not_placed.is_empty());
}
