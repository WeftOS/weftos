//! Big files and many files against a REAL RustFS. Ignored by default; see `live_tests` for the env.
//!
//! `WEFTOS_STORE_TEST_BIG_BYTES` sets the big file's size (default 64 MiB) and
//! `WEFTOS_STORE_TEST_MANY` the number of small files (default 1500). The sizes that matter are run
//! by hand: over 5 GiB (past a single PUT) and over 100,000 files (past the old cap).

use std::io::{Read, Write};
use std::path::Path;
use std::time::Instant;

use super::*;
use crate::backend::{AdminBackend, ObjectBackend};
use crate::rustfs::{RustfsBackend, RustfsConfig};

fn env_num(name: &str, default: u64) -> u64 {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

fn backend(scratch: &Path) -> (RustfsBackend, String) {
    let envf = std::env::var("WEFTOS_STORE_TEST_RUSTFS_ENV").expect("WEFTOS_STORE_TEST_RUSTFS_ENV");
    let be = RustfsBackend::new(RustfsConfig::from_env_file(Path::new(&envf), scratch.join("secrets")).unwrap()).unwrap();
    let bucket = format!("t-big-{}", &ulid::Ulid::new().to_string().to_lowercase()[10..]);
    be.create_bucket(&bucket, &[]).unwrap();
    (be, bucket)
}

/// `len` bytes that never repeat, written a piece at a time.
fn generate(path: &Path, len: u64) {
    let mut xof = blake3::Hasher::new().update(b"live-unlimited").finalize_xof();
    let mut f = std::fs::File::create(path).unwrap();
    let mut piece = vec![0u8; 1 << 20];
    let mut left = len;
    while left > 0 {
        let n = piece.len().min(usize::try_from(left).unwrap_or(usize::MAX));
        xof.fill(&mut piece[..n]);
        f.write_all(&piece[..n]).unwrap();
        left -= n as u64;
    }
}

fn hash_file(path: &Path) -> blake3::Hash {
    let mut f = std::fs::File::open(path).unwrap();
    let mut h = blake3::Hasher::new();
    let mut piece = vec![0u8; 1 << 20];
    loop {
        match f.read(&mut piece).unwrap() {
            0 => return h.finalize(),
            n => {
                h.update(&piece[..n]);
            }
        }
    }
}

/// The process's peak resident memory in MiB, where the system reports it (Linux).
fn peak_mib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kib: u64 = status.lines().find(|l| l.starts_with("VmHWM:"))?.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib / 1024)
}

fn secs(t: Instant) -> f64 {
    t.elapsed().as_secs_f64()
}

#[test]
#[ignore = "needs a throwaway RustFS: WEFTOS_STORE_TEST_RUSTFS_ENV"]
fn live_big_file_round_trip() {
    let len = env_num("WEFTOS_STORE_TEST_BIG_BYTES", 64 << 20);
    let scratch = tempfile::tempdir().unwrap();
    let (be, bucket) = backend(scratch.path());
    let (a, b) = (scratch.path().join("a"), scratch.path().join("b"));
    materialise(&be, &bucket, "proj", &a).unwrap();
    generate(&a.join("big.bin"), len);
    let want = hash_file(&a.join("big.bin"));

    let t = Instant::now();
    let up = sync_up(&be, &a).unwrap();
    let up_s = secs(t);
    assert_eq!((up.put.len(), up.skipped.len()), (1, 0), "{up:?}");
    assert_eq!(be.head(&bucket, "proj/big.bin").unwrap().size, len);

    let t = Instant::now();
    let down = materialise(&be, &bucket, "proj", &b).unwrap();
    let down_s = secs(t);
    assert_eq!((down.created.len(), down.skipped.len()), (1, 0), "{down:?}");
    assert_eq!(hash_file(&b.join("big.bin")), want, "the file came down different");

    // A modify goes through the conditional multipart write.
    std::fs::OpenOptions::new().append(true).open(a.join("big.bin")).unwrap().write_all(b"tail").unwrap();
    let up = sync_up(&be, &a).unwrap();
    assert_eq!((up.put.len(), up.conflicts.len(), up.skipped.len()), (1, 0, 0), "{up:?}");
    assert_eq!(be.head(&bucket, "proj/big.bin").unwrap().size, len + 4);
    let down = sync_down(&be, &b).unwrap();
    assert_eq!((down.updated.len(), down.skipped.len()), (1, 0), "{down:?}");
    assert_eq!(hash_file(&b.join("big.bin")), hash_file(&a.join("big.bin")));

    let peak = peak_mib();
    eprintln!("BIG LIVE: {len} bytes up {up_s:.1} s, down {down_s:.1} s, peak memory {peak:?} MiB");
    // A transfer holds pieces, not the file.
    if len >= 2 << 30 {
        assert!(peak.is_none_or(|p| p < 1024), "peak memory {peak:?} MiB for a {len}-byte file");
    }
}

#[test]
#[ignore = "needs a throwaway RustFS: WEFTOS_STORE_TEST_RUSTFS_ENV"]
fn live_many_files_round_trip() {
    let n = usize::try_from(env_num("WEFTOS_STORE_TEST_MANY", 1500)).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (be, bucket) = backend(scratch.path());
    let (a, b) = (scratch.path().join("a"), scratch.path().join("b"));
    materialise(&be, &bucket, "proj", &a).unwrap();
    let rel = |i: usize| format!("d{:05}/f{i}.txt", i / 500);
    for i in 0..n {
        if i % 500 == 0 {
            std::fs::create_dir_all(a.join(format!("d{:05}", i / 500))).unwrap();
        }
        std::fs::write(a.join(rel(i)), format!("file {i}\n")).unwrap();
    }
    // Names that the store's XML listing has to escape, or that a drive once held back.
    let odd = ["a&b <c>.txt", "it's \u{e9}t\u{e9}.txt", "12:00 \"q\"?.log", ".env", ".git/config", "#1 100%+ok=;.md"];
    for name in odd {
        let p = a.join("odd").join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, name).unwrap();
    }
    let total = n + odd.len();

    let t = Instant::now();
    let up = sync_up(&be, &a).unwrap();
    let up_s = secs(t);
    assert_eq!((up.put.len(), up.skipped.len(), up.conflicts.len()), (total, 0, 0), "{:?}", up.skipped);

    let t = Instant::now();
    let down = materialise(&be, &bucket, "proj", &b).unwrap();
    let down_s = secs(t);
    assert_eq!((down.created.len(), down.skipped.len()), (total, 0), "{:?}", down.skipped);
    for name in odd {
        assert_eq!(std::fs::read_to_string(b.join("odd").join(name)).unwrap(), name);
    }
    assert_eq!(std::fs::read_to_string(b.join(rel(n - 1))).unwrap(), format!("file {}\n", n - 1));

    let t = Instant::now();
    let again = sync_down(&be, &b).unwrap();
    let noop_s = secs(t);
    assert_eq!((again.fetched, again.unchanged), (0, total));
    let t = Instant::now();
    let again = sync_up(&be, &b).unwrap();
    assert_eq!((again.put.len(), again.skipped.len()), (0, 0));
    eprintln!(
        "MANY LIVE: {n} files up {up_s:.1} s, down {down_s:.1} s, no-change down {noop_s:.1} s, no-change up {:.1} s, peak memory {:?} MiB",
        secs(t),
        peak_mib()
    );
}
