//! Tests for the chain write-ahead log (card a93f7abe).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::chain::ChainManager;
use crate::chain_wal::{ChainWal, WalWaitError, scan};

const WAIT: Duration = Duration::from_secs(10);

struct Paths {
    _d: tempfile::TempDir,
    wal: PathBuf,
    rvf: PathBuf,
}

fn paths() -> Paths {
    let d = tempfile::tempdir().unwrap();
    let wal = d.path().join("chain.wal");
    let rvf = d.path().join("chain.rvf");
    Paths { _d: d, wal, rvf }
}

fn fresh(p: &Paths) -> ChainManager {
    let cm = ChainManager::new(0, 1000);
    cm.attach_wal(&p.wal, &p.rvf, None).unwrap();
    cm
}

fn append_n(cm: &ChainManager, n: usize) -> u64 {
    let mut last = 0;
    for i in 0..n {
        last = cm.append("t", "k", Some(serde_json::json!({ "i": i }))).sequence;
    }
    last
}

#[test]
fn acknowledged_appends_survive_a_crash_with_no_checkpoint() {
    let p = paths();
    let (head, hash) = {
        let cm = fresh(&p);
        let last = append_n(&cm, 25);
        cm.wait_durable(last, WAIT).unwrap();
        assert_eq!(cm.durable_sequence(), Some(last));
        (last, cm.head_hash())
        // dropped without save_to_rvf: a crash as far as the files go
    };
    // The next boot builds a brand new in-memory chain with its own genesis.
    let cm = ChainManager::new(0, 1000);
    cm.attach_wal(&p.wal, &p.rvf, None).unwrap();
    assert_eq!(cm.head_sequence(), head);
    assert_eq!(cm.head_hash(), hash);
    assert!(cm.verify_integrity().valid);
    // And it keeps going from there.
    assert_eq!(cm.append("t", "k", None).sequence, head + 1);
}

#[test]
fn torn_tail_is_truncated_and_the_rest_replayed() {
    let p = paths();
    let head = {
        let cm = fresh(&p);
        let last = append_n(&cm, 10);
        cm.wait_durable(last, WAIT).unwrap();
        last
    };
    let full = std::fs::metadata(&p.wal).unwrap().len();
    // Cut the last record in half.
    let f = std::fs::OpenOptions::new().write(true).open(&p.wal).unwrap();
    f.set_len(full - 20).unwrap();
    drop(f);
    let cm = ChainManager::new(0, 1000);
    cm.attach_wal(&p.wal, &p.rvf, None).unwrap();
    assert_eq!(cm.head_sequence(), head - 1);
    assert!(cm.verify_integrity().valid);
    // The file was cut back to the last whole record, so appends line up.
    let next = cm.append("t", "k", None);
    assert_eq!(next.sequence, head);
    cm.wait_durable(next.sequence, WAIT).unwrap();
    let data = std::fs::read(&p.wal).unwrap();
    let s = scan(&data).unwrap();
    assert_eq!(s.good_end as usize, data.len());
    assert_eq!(s.events.len() as u64, head + 1);
}

#[test]
fn zero_filled_tail_is_a_torn_tail() {
    let p = paths();
    {
        let cm = fresh(&p);
        let last = append_n(&cm, 3);
        cm.wait_durable(last, WAIT).unwrap();
    }
    let mut data = std::fs::read(&p.wal).unwrap();
    let good = data.len();
    data.extend_from_slice(&[0u8; 100]);
    let s = scan(&data).unwrap();
    assert_eq!(s.good_end as usize, good);
}

#[test]
fn a_flipped_byte_with_data_after_it_refuses_to_boot() {
    let p = paths();
    {
        let cm = fresh(&p);
        let last = append_n(&cm, 6);
        cm.wait_durable(last, WAIT).unwrap();
    }
    let mut data = std::fs::read(&p.wal).unwrap();
    data[16 + 40] ^= 0xff; // inside the first record's body
    std::fs::write(&p.wal, &data).unwrap();
    let cm = ChainManager::new(0, 1000);
    let err = cm.attach_wal(&p.wal, &p.rvf, None).unwrap_err();
    assert!(err.contains("corrupt record"), "{err}");
}

#[test]
fn bad_magic_is_refused() {
    let p = paths();
    std::fs::write(&p.wal, b"this is not a chain log at all").unwrap();
    let cm = ChainManager::new(0, 1000);
    assert!(cm.attach_wal(&p.wal, &p.rvf, None).unwrap_err().contains("bad magic"));
}

#[test]
fn a_forged_event_with_a_valid_checksum_fails_the_hash_link() {
    let p = paths();
    {
        let cm = fresh(&p);
        let last = append_n(&cm, 4);
        cm.wait_durable(last, WAIT).unwrap();
    }
    // Rewrite one record's body (kind) and fix its checksum: only the
    // hash-link check can catch it.
    let data = std::fs::read(&p.wal).unwrap();
    let s = scan(&data).unwrap();
    let mut evs = s.events;
    evs[2].kind = "forged".into();
    let forged_path = p.wal.with_extension("forged");
    let (w, _) = ChainWal::open(&forged_path, &p.rvf).unwrap();
    for e in &evs {
        w.append(e);
    }
    w.wait_durable(evs.last().unwrap().sequence, WAIT).unwrap();
    drop(w);
    let cm = ChainManager::new(0, 1000);
    let err = cm.attach_wal(&forged_path, &p.rvf, None).unwrap_err();
    assert!(err.contains("hash-link"), "{err}");
}

#[test]
fn checkpoint_resets_the_log_and_recovery_stacks_the_log_on_the_checkpoint() {
    let p = paths();
    let head = {
        let cm = fresh(&p);
        append_n(&cm, 5);
        cm.save_to_rvf(&p.rvf).unwrap();
        // The log holds only its header now.
        assert_eq!(std::fs::metadata(&p.wal).unwrap().len(), 16);
        let last = append_n(&cm, 7);
        cm.wait_durable(last, WAIT).unwrap();
        last
    };
    let cm = ChainManager::load_from_rvf(&p.rvf, 1000).unwrap();
    let covered = cm.head_sequence();
    assert_eq!(covered, 5);
    cm.attach_wal(&p.wal, &p.rvf, Some(covered)).unwrap();
    assert_eq!(cm.head_sequence(), head);
    assert!(cm.verify_integrity().valid);
}

#[test]
fn a_crash_between_the_checkpoint_rename_and_the_log_reset_is_harmless() {
    let p = paths();
    let head = {
        let cm = fresh(&p);
        let last = append_n(&cm, 9);
        cm.wait_durable(last, WAIT).unwrap();
        // Keep the log as it was before the checkpoint resets it.
        let before = std::fs::read(&p.wal).unwrap();
        cm.save_to_rvf(&p.rvf).unwrap();
        std::fs::write(&p.wal, before).unwrap();
        last
    };
    let cm = ChainManager::load_from_rvf(&p.rvf, 1000).unwrap();
    let covered = cm.head_sequence();
    cm.attach_wal(&p.wal, &p.rvf, Some(covered)).unwrap();
    assert_eq!(cm.head_sequence(), head);
    assert!(cm.verify_integrity().valid);
}

#[test]
fn a_log_that_does_not_reach_back_to_the_checkpoint_is_refused() {
    let p = paths();
    {
        let cm = fresh(&p);
        append_n(&cm, 3);
        cm.save_to_rvf(&p.rvf).unwrap();
    }
    // Build a log that starts at sequence 10.
    let other = ChainManager::new(0, 1000);
    for _ in 0..12 {
        other.append("t", "k", None);
    }
    let evs: Vec<_> = other.tail(0).into_iter().filter(|e| e.sequence >= 10).collect();
    let (w, _) = ChainWal::open(&p.wal, &p.rvf).unwrap();
    for e in &evs {
        w.append(e);
    }
    w.wait_durable(evs.last().unwrap().sequence, WAIT).unwrap();
    drop(w);
    let cm = ChainManager::load_from_rvf(&p.rvf, 1000).unwrap();
    let c = cm.head_sequence();
    let err = cm.attach_wal(&p.wal, &p.rvf, Some(c)).unwrap_err();
    assert!(err.contains("missing"), "{err}");
}

#[test]
fn every_concurrent_ack_is_durable() {
    let p = paths();
    let cm = Arc::new(fresh(&p));
    let threads: Vec<_> = (0..64)
        .map(|_| {
            let cm = Arc::clone(&cm);
            std::thread::spawn(move || {
                for _ in 0..10 {
                    let seq = cm.append("t", "k", None).sequence;
                    cm.wait_durable(seq, WAIT).unwrap();
                    assert!(cm.durable_sequence().unwrap() >= seq, "acked before durable");
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    assert!(cm.verify_integrity().valid);
}

/// Group commit, with the timing taken out: how many appends share a sync
/// depends on how long a sync takes, so this one stalls the flusher.
#[test]
fn appends_queued_behind_a_sync_share_the_next_one() {
    let p = paths();
    let cm = fresh(&p);
    let base_syncs = cm.inner_sync_count();
    let gate = cm.inner_sync_gate().expect("a log is attached");
    let stalled = gate.lock().unwrap();
    let mut last = 0;
    for _ in 0..640 {
        last = cm.append("t", "k", None).sequence;
    }
    drop(stalled);
    cm.wait_durable(last, WAIT).unwrap();
    // At most the batch in flight when the gate closed, then everything else.
    let syncs = cm.inner_sync_count() - base_syncs;
    assert!((1..=2).contains(&syncs), "syncs {syncs} for 640 appends");
}

#[test]
fn a_failed_sync_poisons_the_log_and_no_later_ack_succeeds() {
    let p = paths();
    let cm = fresh(&p);
    cm.inner_fail_next_sync();
    let seq = cm.append("t", "k", None).sequence;
    let err = cm.wait_durable(seq, WAIT).unwrap_err();
    assert!(matches!(err, WalWaitError::Poisoned(_)), "{err:?}");
    let seq2 = cm.append("t", "k", None).sequence;
    assert!(matches!(cm.wait_durable(seq2, WAIT), Err(WalWaitError::Poisoned(_))));
}

#[test]
fn without_a_log_wait_durable_makes_no_claim() {
    let cm = ChainManager::new(0, 1000);
    let seq = cm.append("t", "k", None).sequence;
    cm.wait_durable(seq, Duration::from_millis(1)).unwrap();
    assert_eq!(cm.durable_sequence(), None);
}

/// Prints append latency without the log, queued, and with the confirmation.
/// Run with `--ignored --nocapture`.
#[test]
#[ignore]
fn latency_report() {
    const N: usize = 2000;
    let bare = ChainManager::new(0, 1_000_000);
    let t = Instant::now();
    for _ in 0..N {
        bare.append("t", "k", Some(serde_json::json!({"x": "0123456789abcdef"})));
    }
    let bare_us = t.elapsed().as_micros() as f64 / N as f64;

    let p = paths();
    let q = fresh(&p);
    let t = Instant::now();
    for _ in 0..N {
        q.append("t", "k", Some(serde_json::json!({"x": "0123456789abcdef"})));
    }
    let queued_us = t.elapsed().as_micros() as f64 / N as f64;

    let p2 = paths();
    let d = fresh(&p2);
    let mut lat = Vec::new();
    for _ in 0..N {
        let t = Instant::now();
        let s = d.append("t", "k", Some(serde_json::json!({"x": "0123456789abcdef"}))).sequence;
        d.wait_durable(s, WAIT).unwrap();
        lat.push(t.elapsed().as_micros() as u64);
    }
    lat.sort();
    let pct = |q: f64| lat[((lat.len() - 1) as f64 * q) as usize];

    let p3 = paths();
    let c = Arc::new(fresh(&p3));
    let t = Instant::now();
    let th: Vec<_> = (0..16)
        .map(|_| {
            let c = Arc::clone(&c);
            std::thread::spawn(move || {
                for _ in 0..N / 16 {
                    let s = c.append("t", "k", Some(serde_json::json!({"x": "0123456789abcdef"}))).sequence;
                    c.wait_durable(s, WAIT).unwrap();
                }
            })
        })
        .collect();
    for x in th {
        x.join().unwrap();
    }
    let secs = t.elapsed().as_secs_f64();
    println!("LATENCY in-memory (old)      : {bare_us:.1} us/append");
    println!("LATENCY log, queued          : {queued_us:.1} us/append");
    println!(
        "LATENCY log, ack after fsync : p50 {} us, p95 {} us, p99 {} us, seq {:.0}/s",
        pct(0.5), pct(0.95), pct(0.99), N as f64 / lat.iter().sum::<u64>() as f64 * 1e6
    );
    println!(
        "LATENCY 16 writers, ack after fsync: {:.0} appends/s, {} syncs for {} appends",
        N as f64 / secs, c.inner_sync_count(), N
    );
}

#[test]
fn restart_from_a_checkpoint_with_an_empty_log_attaches_and_is_durable() {
    let p = paths();
    {
        let cm = ChainManager::new(0, 1000);
        append_n(&cm, 4);
        cm.save_to_rvf(&p.rvf).unwrap();
    }
    let cm = ChainManager::load_from_rvf(&p.rvf, 1000).unwrap();
    let c = cm.head_sequence();
    cm.attach_wal(&p.wal, &p.rvf, Some(c)).unwrap();
    assert_eq!(cm.durable_sequence(), Some(c));
    let s = cm.append("t", "k", None).sequence;
    cm.wait_durable(s, WAIT).unwrap();
}

/// The checkpoint is encoded under the chain lock but written after it is
/// released, so events can be appended in between. They are (or will be)
/// acknowledged, so the log reset that follows the checkpoint must keep them.
fn events_appended_while_a_checkpoint_is_written(wait_inside_the_hook: bool) {
    let p = paths();
    let cm = Arc::new(fresh(&p));
    append_n(&cm, 5);
    let late = Arc::new(Mutex::new(0u64));
    {
        let (inner, late) = (Arc::clone(&cm), Arc::clone(&late));
        let hook: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let last = append_n(&inner, 3);
            if wait_inside_the_hook {
                inner.wait_durable(last, WAIT).unwrap();
            }
            *late.lock().unwrap() = last;
        });
        cm.set_before_write_hook(Some(hook));
    }
    cm.save_to_rvf(&p.rvf).unwrap();
    cm.set_before_write_hook(None);
    let late = *late.lock().unwrap();
    assert_eq!(late, 8);
    // Everything acknowledged after the checkpoint, the late events included.
    let last = append_n(&cm, 2);
    cm.wait_durable(last, WAIT).unwrap();
    assert_eq!(cm.durable_sequence(), Some(last));
    drop(cm); // a crash as far as the files go

    let cm = ChainManager::load_from_rvf(&p.rvf, 1000).unwrap();
    let covered = cm.head_sequence();
    assert_eq!(covered, 5, "the checkpoint holds only what was encoded");
    cm.attach_wal(&p.wal, &p.rvf, Some(covered)).unwrap();
    assert_eq!(cm.head_sequence(), last, "events appended during the checkpoint write are not lost");
    assert!(cm.verify_integrity().valid);
}

#[test]
fn events_acknowledged_during_a_checkpoint_write_survive_the_log_reset() {
    events_appended_while_a_checkpoint_is_written(true);
}

#[test]
fn events_still_queued_during_a_checkpoint_write_survive_the_log_reset() {
    events_appended_while_a_checkpoint_is_written(false);
}
