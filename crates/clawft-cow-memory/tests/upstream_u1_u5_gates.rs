//! Regression gates for the upstream `ruvnet/ruvector` items U1-U5 that this
//! crate works around (ADR-128; plan `rvf-adoption-improvements`, T1.4).
//!
//! Two kinds of test live here:
//!
//! - **guards**: behaviour this crate promises today (`compact` refused,
//!   depth-2+ lineages read correctly, sparse ids work). They must keep passing
//!   after an upstream upgrade.
//! - **tripwires** (`tripwire_*`): they pin a defect in the *locked* upstream
//!   `rvf-runtime` that a workaround here exists for (U5 only; U2 turned out
//!   to be fixed already, see `u2_guard_native_branch_accepts_sparse_ids_and_reads_them_through`). They are written to FAIL
//!   once upstream fixes the defect, with a message naming the workaround to
//!   retire. A red tripwire after a version bump is the signal, not a bug.
//!
//! U3 (multi-parent merged read) and U4 (custom segment types) have nothing to
//! pin yet: `ComposedMemory` composes by hand, and no payload here uses a
//! custom segment.

#[allow(dead_code)]
mod common;

use clawft_cow_memory::{
    BranchableMemory, ComposedMemory, CowMemoryError, EmbedderSpec, LayerRole, SealedLayerSpec,
    VectorItem, seal_layer,
};
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{QueryOptions, RvfOptions, RvfStore};

fn axis(i: usize) -> Vec<f32> {
    let mut v = vec![0.0; usize::from(common::dim())];
    v[i] = 1.0;
    v
}

fn l2_opts() -> RvfOptions {
    RvfOptions {
        dimension: common::dim(),
        metric: DistanceMetric::L2,
        ..Default::default()
    }
}

fn hit_ids(mem: &BranchableMemory, q: &[f32]) -> Vec<u64> {
    mem.query(q, 10)
        .expect("query")
        .iter()
        .map(|r| r.id)
        .collect()
}

// ---- U5: native branch() read-through is exactly one level deep ----------

#[test]
fn u5_guard_depth_one_native_branch_reads_through() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let id = mem.ingest(&[VectorItem::new(axis(0))]).expect("ingest")[0];
    mem.promote().expect("promote");
    // working is now a native COW child of base, with no chain walk needed.
    assert!(mem.status().working.total_vectors == 0);
    assert_eq!(hit_ids(&mem, &axis(0)), vec![id]);
}

#[test]
fn u5_guard_depth_two_and_deeper_read_correctly_through_the_chain_walk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let ids = mem
        .ingest(&[
            VectorItem::new(axis(0)),
            VectorItem::new(axis(1)),
            VectorItem::new(axis(2)),
        ])
        .expect("ingest");
    mem.promote().expect("promote");

    // base <- c1 (native child of base) <- c2 <- c3 <- working: depth 4.
    mem.checkpoint("c1").expect("c1");
    mem.delete(&[ids[1]]).expect("delete in c2's turn");
    mem.checkpoint("c2").expect("c2");
    let added = mem.ingest(&[VectorItem::new(axis(3))]).expect("ingest")[0];
    mem.checkpoint("c3").expect("c3");
    assert_eq!(mem.status().own_checkpoint_depth, 3);

    // Base vectors are still reached through every level; the middle
    // tombstone hides its target from everything below it.
    assert_eq!(hit_ids(&mem, &axis(0))[0], ids[0]);
    let all = hit_ids(&mem, &axis(2));
    assert!(all.contains(&ids[0]) && all.contains(&ids[2]) && all.contains(&added));
    assert!(!all.contains(&ids[1]), "tombstone in c2 hides the base id");

    // Re-ingesting the id above the tombstone brings it back (membership
    // guard: the base copy must not be what is served).
    mem.ingest(&[VectorItem::new(axis(3)).with_id(ids[1])])
        .expect("re-ingest");
    let hits = mem.query(&axis(3), 10).expect("query");
    assert!(hits.iter().any(|h| h.id == ids[1]));

    // And the same holds after a reopen.
    drop(mem);
    let reopened = BranchableMemory::open(dir.path()).expect("reopen");
    let all = hit_ids(&reopened, &axis(2));
    assert!(all.contains(&ids[0]) && all.contains(&ids[2]));
    assert!(!all.contains(&ids[1]));
}

#[test]
fn tripwire_u5_native_depth_two_branch_still_loses_grandparent_vectors() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root_path = dir.path().join("root.rvf");
    let mid_path = dir.path().join("mid.rvf");
    let leaf_path = dir.path().join("leaf.rvf");

    let mut root = RvfStore::create(&root_path, l2_opts()).expect("root");
    root.ingest_batch(&[axis(0).as_slice()], &[1], None)
        .expect("ingest root");
    root.freeze().expect("freeze root");
    let mut mid = root.branch(&mid_path).expect("branch mid");
    mid.ingest_batch(&[axis(1).as_slice()], &[2], None)
        .expect("ingest mid");
    mid.freeze().expect("freeze mid");
    let leaf = mid.branch(&leaf_path).expect("branch leaf");

    let at = |store: &RvfStore, q: &[f32]| -> Vec<u64> {
        store
            .query(q, 10, &QueryOptions::default())
            .expect("query")
            .iter()
            .map(|r| r.id)
            .collect()
    };
    // The one-level read-through works: the leaf sees its parent's own vector.
    assert!(at(&leaf, &axis(1)).contains(&2));
    // The defect (U5): the grandparent's vector is not visible from the leaf.
    assert!(
        !at(&leaf, &axis(0)).contains(&1),
        "U5 is fixed upstream: a depth-2 branch() now reads its grandparent. \
         Retire the alternating branch/derive in MemoryNode::child_of and the \
         chain walk in chain_walk.rs (see the workaround retirement matrix)."
    );
}

// ---- U2: dense membership bitmap vs sparse / digest ids -------------------

const SPARSE: u64 = 1 << 40;

#[test]
fn u2_guard_sparse_ids_stay_correct_through_a_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    let a = mem
        .ingest(&[VectorItem::new(axis(0)).with_id(SPARSE)])
        .expect("ingest")[0];
    let b = mem
        .ingest(&[VectorItem::new(axis(1)).with_id(SPARSE + 1)])
        .expect("ingest")[0];
    mem.promote().expect("promote with sparse ids never fails");
    mem.checkpoint("c").expect("checkpoint");
    mem.delete(&[a]).expect("delete");
    assert_eq!(hit_ids(&mem, &axis(0)), vec![b]);
    mem.ingest(&[VectorItem::new(axis(0)).with_id(a)])
        .expect("re-ingest");
    assert_eq!(hit_ids(&mem, &axis(0))[0], a);
}

#[test]
fn u2_guard_digest_ids_compose_in_sealed_layers_and_the_tip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let spec = EmbedderSpec::new("gate-emb", common::dim()).expect("spec");
    let path = dir.path().join("sparse.rvf");
    let name = seal_layer(
        &path,
        &spec,
        &[
            VectorItem::new(axis(0)).with_id(SPARSE),
            VectorItem::new(axis(1)).with_id(u64::MAX - 7),
        ],
        &[],
    )
    .expect("seal");
    let layer = SealedLayerSpec {
        name,
        path,
        role: LayerRole::ProjectBase,
    };
    let mut view =
        ComposedMemory::open(dir.path().join("tip"), &[layer], "gate-emb", common::dim())
            .expect("open");
    view.ingest(&[VectorItem::new(axis(2)).with_id(SPARSE)])
        .expect("shadow a sparse id");
    view.delete(&[u64::MAX - 7]).expect("hide the other");
    view.promote_tip().expect("promote with sparse ids");
    let hits = view.query(&axis(0), 5).expect("query");
    let got: Vec<(u64, usize)> = hits.iter().map(|h| (h.id, h.layer)).collect();
    assert_eq!(got, vec![(SPARSE, 0)], "tip shadows, tombstone hides");
}

/// U2 (`#1288`, sparse membership filter) is already in the locked
/// `rvf-runtime` (0.5.4-0.5.6), so native `branch()` takes sparse ids and reads
/// them through. This guard keeps that true; it is also the evidence that the
/// derive fallback in `MemoryNode::child_of` (written for the older dense
/// bitmap) is now a retirement candidate rather than a live path.
#[test]
fn u2_guard_native_branch_accepts_sparse_ids_and_reads_them_through() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut parent = RvfStore::create(&dir.path().join("p.rvf"), l2_opts()).expect("parent");
    parent
        .ingest_batch(&[axis(0).as_slice()], &[SPARSE], None)
        .expect("ingest");
    parent.freeze().expect("freeze");
    let child = parent.branch(&dir.path().join("c.rvf")).expect(
        "branch accepts a sparse id (U2); if this is MembershipInvalid the runtime regressed",
    );
    let hits = child
        .query(&axis(0), 3, &QueryOptions::default())
        .expect("query");
    assert_eq!(hits.iter().map(|h| h.id).collect::<Vec<_>>(), vec![SPARSE]);
}

// ---- U1: compaction over COW layers ---------------------------------------

#[test]
fn u1_guard_compact_is_refused_everywhere_and_changes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mem = common::new_memory(dir.path());
    mem.ingest(&[VectorItem::new(axis(0))]).expect("ingest");
    mem.promote().expect("promote");
    mem.checkpoint("c").expect("checkpoint");
    let before = status_fingerprint(&mem);
    assert!(matches!(
        mem.compact(),
        Err(CowMemoryError::CompactionBlockedUntilU1)
    ));
    assert_eq!(status_fingerprint(&mem), before);
    assert_eq!(hit_ids(&mem, &axis(0)).len(), 1);
}

fn status_fingerprint(mem: &BranchableMemory) -> (u64, u64, u64, usize) {
    let s = mem.status();
    (
        s.base.total_vectors,
        s.working.total_vectors,
        s.base.file_size,
        s.own_checkpoint_depth,
    )
}
