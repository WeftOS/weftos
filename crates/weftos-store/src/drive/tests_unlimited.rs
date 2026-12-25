//! A drive has no size or file-count limit: what used to be left behind now syncs.

use std::path::Path;

use super::tests_crash::Probe;
use super::*;
use crate::backend::{AdminBackend, ObjectBackend};
use crate::mem::MemBackend;
use crate::share::Limits;

const B: &str = "drive-unlimited";
const OLD_MAX_FILE: usize = 16 << 20;
const OLD_MAX_FILES: usize = 100_000;

/// A `len`-byte body that does not repeat, so a lost or swapped piece changes it.
fn body(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    blake3::Hasher::new().update(b"unlimited").finalize_xof().fill(&mut out);
    out
}

fn many() -> usize {
    std::env::var("WEFTOS_STORE_TEST_MANY").ok().and_then(|v| v.parse().ok()).unwrap_or(OLD_MAX_FILES + 500)
}

fn name(i: usize) -> String {
    format!("d{:04}/f{i}.txt", i / 500)
}

fn write(dest: &Path, rel: &str, data: &[u8]) {
    let p = dest.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

#[test]
fn the_default_options_set_no_limits() {
    let o = Options::default();
    assert_eq!((o.limits.max_file, o.limits.max_files, o.limits.max_total), (u64::MAX, usize::MAX, u64::MAX));
    assert_eq!(o.limits.max_file, Limits::unlimited().max_file);
    assert!(o.jobs > 1);
}

#[test]
fn a_file_over_the_old_per_file_cap_goes_up_and_comes_down_whole() {
    let store = tempfile::tempdir().unwrap();
    let be = crate::fs::FsBackend::open(store.path()).unwrap();
    be.create_bucket(B, &[]).unwrap();
    let work = tempfile::tempdir().unwrap();
    let (a, b) = (work.path().join("a"), work.path().join("b"));
    materialise(&be, B, "p", &a).unwrap();
    let big = body(OLD_MAX_FILE + 4097);
    write(&a, "big.bin", &big);

    let up = sync_up(&be, &a).unwrap();
    assert_eq!((up.put.as_slice(), up.skipped.len()), (["big.bin".to_owned()].as_slice(), 0), "{up:?}");
    let down = materialise(&be, B, "p", &b).unwrap();
    assert!(down.skipped.is_empty(), "{:?}", down.skipped);
    assert!(std::fs::read(b.join("big.bin")).unwrap() == big, "the file came down different");
}

#[test]
#[ignore = "over 100,000 files: run by name with --ignored"]
fn more_files_than_the_old_cap_all_come_down_and_go_up() {
    let n = many();
    let be = MemBackend::new();
    be.create_bucket(B, &[]).unwrap();
    for i in 0..n {
        be.put(B, &format!("p/{}", name(i)), format!("{i}\n").as_bytes(), false).unwrap();
    }
    let work = tempfile::tempdir().unwrap();
    let dest = work.path().join("t");
    let t = std::time::Instant::now();
    let down = materialise(&be, B, "p", &dest).unwrap();
    eprintln!("UNLIMITED: {n} files down in {} ms", t.elapsed().as_millis());
    assert_eq!((down.created.len(), down.skipped.len()), (n, 0));

    for i in 0..n {
        write(&dest, &name(i), format!("{i} edited\n").as_bytes());
    }
    let t = std::time::Instant::now();
    let up = sync_up(&be, &dest).unwrap();
    eprintln!("UNLIMITED: {n} files up in {} ms", t.elapsed().as_millis());
    assert_eq!((up.put.len(), up.skipped.len(), up.conflicts.len()), (n, 0, 0));
    assert_eq!(be.get(B, &format!("p/{}", name(n - 1))).unwrap(), format!("{} edited\n", n - 1).as_bytes());
}

#[test]
fn a_run_killed_with_transfers_in_flight_finishes_on_the_next_one() {
    let be = MemBackend::new();
    be.create_bucket(B, &[]).unwrap();
    for i in 0..100 {
        be.put(B, &format!("p/{}", name(i)), b"first", false).unwrap();
    }
    let work = tempfile::tempdir().unwrap();
    let dest = work.path().join("t");
    materialise(&be, B, "p", &dest).unwrap();
    // 100 edits and 100 new files; the writer dies with a few landed and several in flight.
    for i in 0..200 {
        write(&dest, &name(i), format!("second {i}").as_bytes());
    }
    let died = std::thread::scope(|sc| sc.spawn(|| sync_up(&Probe::new(&be, Some(40)), &dest)).join());
    assert!(died.is_err(), "the run was meant to die");

    let up = sync_up(&be, &dest).unwrap();
    assert!(up.conflicts.is_empty() && up.skipped.is_empty(), "{up:?}");
    for i in 0..200 {
        assert_eq!(be.get(B, &format!("p/{}", name(i))).unwrap(), format!("second {i}").as_bytes(), "{i}");
    }
    let again = sync_up(&be, &dest).unwrap();
    assert!(again.put.is_empty() && again.conflicts.is_empty(), "{again:?}");
}
