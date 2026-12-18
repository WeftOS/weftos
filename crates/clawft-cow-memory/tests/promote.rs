//! Promote round-trip (integration plan §10): a turn's checkpoint chain
//! (plus working) collapses into `base`; the checkpoint chain and old
//! `working` are discarded; a fresh `working` is derived from the updated
//! `base`.

mod common;

use std::time::Instant;

use clawft_cow_memory::VectorItem;

#[test]
fn promote_moves_working_and_checkpoints_into_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let dim = common::dim() as usize;
    let mut rng = rand::thread_rng();

    let v1 = common::random_vector(&mut rng, dim);
    let id1 = mem.ingest(&[VectorItem::new(v1.clone())]).unwrap()[0];
    mem.checkpoint("c1").expect("checkpoint");

    let v2 = common::random_vector(&mut rng, dim);
    let id2 = mem.ingest(&[VectorItem::new(v2.clone())]).unwrap()[0];

    let t0 = Instant::now();
    let report = mem.promote().expect("promote");
    println!(
        "promote latency = {:?}, ingested={}, deleted={} (upstream reference: ~897µs)",
        t0.elapsed(),
        report.ingested,
        report.deleted
    );
    assert_eq!(
        report.ingested, 2,
        "one from the checkpoint, one from working"
    );
    assert_eq!(report.deleted, 0);

    assert_eq!(
        mem.status().own_checkpoint_depth,
        0,
        "checkpoint chain collapses into base"
    );

    let diff = mem.diff();
    assert!(
        diff.added.is_empty() && diff.deleted.is_empty(),
        "fresh working has nothing pending"
    );

    assert!(mem.query(&v1, 5).unwrap().iter().any(|r| r.id == id1));
    assert!(mem.query(&v2, 5).unwrap().iter().any(|r| r.id == id2));

    assert_eq!(
        mem.status().base.total_vectors,
        2,
        "both vectors now live directly in base"
    );
}

#[test]
fn promote_replays_tombstones_into_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let dim = common::dim() as usize;
    let mut rng = rand::thread_rng();

    let v1 = common::random_vector(&mut rng, dim);
    let id1 = mem.ingest(&[VectorItem::new(v1.clone())]).unwrap()[0];
    mem.promote().expect("first promote lands v1 in base");
    assert_eq!(mem.status().base.total_vectors, 1);

    // A later turn deletes it -- visible immediately via tombstone masking,
    // even before the delete itself is promoted.
    mem.delete(&[id1]).expect("delete");
    assert!(
        !mem.query(&v1, 5).unwrap().iter().any(|r| r.id == id1),
        "tombstone masks base before promote"
    );

    let report = mem.promote().expect("promote the delete");
    assert_eq!(report.deleted, 1);
    assert!(
        !mem.query(&v1, 5).unwrap().iter().any(|r| r.id == id1),
        "id must stay hidden after the delete is promoted into base itself"
    );
}

/// WEFT-616 Phase 3: `PromoteReport::parent_hash` is REAL — RVF's default
/// `witness_ingest = true` appends a witness entry on promote's replay and
/// advances `last_witness_hash`. Regression-guards the lineage records the
/// DaemonTurnLedger writes via `record_lineage` (a stale doc once claimed
/// this was always zeroed; this test keeps the truth pinned).
#[test]
fn promote_report_parent_hash_probe() {
    let dir = tempfile::TempDir::new().unwrap();
    let mut mem = clawft_cow_memory::BranchableMemory::create(dir.path(), 4).unwrap();
    mem.ingest(&[clawft_cow_memory::VectorItem::new(vec![1.0, 0.0, 0.0, 0.0])])
        .unwrap();
    let report = mem.promote().unwrap();
    assert!(report.ingested >= 1);
    assert_ne!(
        report.parent_hash, [0u8; 32],
        "promote-with-ingest must advance base's witness hash \
         (RVF default witness_ingest=true)"
    );
}

/// Found by the compose reference-model property test: an id deleted and
/// promoted, then ingested again and promoted again, vanished, because the
/// first promote left it in `base`'s tombstone set and the second promote's
/// replay re-ingested it without clearing that mark.
#[test]
fn an_id_deleted_then_re_ingested_across_two_promotes_stays_visible() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let dim = common::dim() as usize;
    let mut rng = rand::thread_rng();
    let first = common::random_vector(&mut rng, dim);
    let second = common::random_vector(&mut rng, dim);

    let id = mem.ingest(&[VectorItem::new(first.clone())]).unwrap()[0];
    mem.promote().unwrap();
    mem.delete(&[id]).unwrap();
    mem.promote().unwrap();
    assert!(!mem.query(&first, 5).unwrap().iter().any(|h| h.id == id));

    mem.ingest(&[VectorItem::new(second.clone()).with_id(id)])
        .unwrap();
    mem.promote().unwrap();
    let hits = mem.query(&second, 5).unwrap();
    assert_eq!(
        hits.first().map(|h| h.id),
        Some(id),
        "visible after the second promote"
    );

    // Durable: the same after a reopen.
    drop(mem);
    let reopened = clawft_cow_memory::BranchableMemory::open(dir.path()).expect("reopen");
    let hits = reopened.query(&second, 5).unwrap();
    assert_eq!(hits.first().map(|h| h.id), Some(id), "visible after reopen");
}

/// Found by the compose reference-model property test: after a reopen the
/// restored checkpoints had an empty edit log, so `promote` discarded their
/// files without replaying them and the checkpointed vectors were lost.
#[test]
fn promote_after_a_reopen_keeps_vectors_checkpointed_before_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dim = common::dim() as usize;
    let mut rng = rand::thread_rng();
    let kept = common::random_vector(&mut rng, dim);
    let removed = common::random_vector(&mut rng, dim);
    let (kept_id, removed_id);
    {
        let mut mem = common::new_memory(dir.path());
        let ids = mem
            .ingest(&[
                VectorItem::new(kept.clone()).with_text("kept"),
                VectorItem::new(removed.clone()),
            ])
            .unwrap();
        (kept_id, removed_id) = (ids[0], ids[1]);
        mem.delete(&[removed_id]).unwrap();
        mem.checkpoint("before restart").unwrap();
    }
    let mut mem = clawft_cow_memory::BranchableMemory::open(dir.path()).expect("reopen");
    let report = mem.promote().expect("promote");
    assert_eq!(
        report.ingested, 1,
        "only the live checkpointed vector replays"
    );
    assert_eq!(
        mem.query(&kept, 5).unwrap().first().map(|h| h.id),
        Some(kept_id)
    );
    assert_eq!(mem.text(kept_id), Some("kept"));
    assert!(
        !mem.query(&removed, 5)
            .unwrap()
            .iter()
            .any(|h| h.id == removed_id)
    );

    drop(mem);
    let again = clawft_cow_memory::BranchableMemory::open(dir.path()).expect("reopen");
    assert_eq!(
        again.query(&kept, 5).unwrap().first().map(|h| h.id),
        Some(kept_id)
    );
}
