//! `ComposedMemory`: open-time verification, the T3 precedence rules, the view
//! name, delegation to the tip, and the compaction guard.

use std::path::{Path, PathBuf};

use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{MetadataValue, RvfOptions, RvfStore};
use rvf_types::DerivationType;

use clawft_cow_memory::{
    BranchableMemory, ComposedMemory, CowMemoryError, EmbedderSpec, LayerRole, SealedLayerSpec,
    VectorItem, VectorTags, seal_layer,
};

const DIM: u16 = 4;
const EMB: &str = "test-emb";

/// A direction in 4-space; ids in these tests name the direction.
fn axis(i: usize) -> Vec<f32> {
    let mut v = vec![0.0; usize::from(DIM)];
    v[i % usize::from(DIM)] = 1.0;
    v
}

fn spec() -> EmbedderSpec {
    EmbedderSpec::new(EMB, DIM).expect("spec")
}

fn item(id: u64, v: Vec<f32>) -> VectorItem {
    VectorItem::new(v).with_id(id)
}

fn seal(
    dir: &Path,
    name: &str,
    items: &[VectorItem],
    tombs: &[u64],
    role: LayerRole,
) -> SealedLayerSpec {
    let path = dir.join(format!("{name}.rvf"));
    let digest = seal_layer(&path, &spec(), items, tombs).expect("seal");
    SealedLayerSpec {
        name: digest,
        path,
        role,
    }
}

fn open(tip: &Path, layers: &[SealedLayerSpec]) -> ComposedMemory {
    ComposedMemory::open(tip, layers, EMB, DIM).expect("open composed")
}

fn ids(hits: &[clawft_cow_memory::ComposedHit]) -> Vec<u64> {
    hits.iter().map(|h| h.id).collect()
}

#[test]
fn a_file_that_does_not_hash_to_its_name_is_refused_and_no_tip_is_made() {
    let dir = tempfile::tempdir().expect("tempdir");
    let layer = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    // Flip one byte in the middle of the file.
    let mut bytes = std::fs::read(&layer.path).expect("read");
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0x01;
    std::fs::write(&layer.path, &bytes).expect("write");

    let tip = dir.path().join("tip");
    match ComposedMemory::open(&tip, std::slice::from_ref(&layer), EMB, DIM) {
        Err(CowMemoryError::LayerDigestMismatch {
            index,
            expected,
            actual,
        }) => {
            assert_eq!(index, 0);
            assert_ne!(expected, actual);
            assert_eq!(expected.len(), 64);
        }
        Err(other) => panic!("expected LayerDigestMismatch, got {other:?}"),
        Ok(_) => panic!("a tampered layer must not open"),
    }
    assert!(!tip.exists(), "no tip is created when a layer is refused");
}

#[test]
fn a_wrong_name_is_refused_even_for_an_untouched_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut layer = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::RolePack,
    );
    layer.name[0] ^= 0xff;
    let tip = dir.path().join("tip");
    assert!(matches!(
        ComposedMemory::open(&tip, &[layer], EMB, DIM),
        Err(CowMemoryError::LayerDigestMismatch { index: 0, .. })
    ));
}

#[test]
fn layers_from_another_embedder_or_dimension_are_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let other = EmbedderSpec::new("other-emb", DIM).expect("spec");
    let path = dir.path().join("o.rvf");
    let name = seal_layer(&path, &other, &[item(1, axis(0))], &[]).expect("seal");
    let layer = SealedLayerSpec {
        name,
        path,
        role: LayerRole::Environment,
    };
    match ComposedMemory::open(
        dir.path().join("t1"),
        std::slice::from_ref(&layer),
        EMB,
        DIM,
    ) {
        Err(CowMemoryError::EmbedderMismatch { expected, actual }) => {
            assert_eq!(expected, "test-emb@4");
            assert_eq!(actual, "other-emb@4");
        }
        Err(other) => panic!("expected EmbedderMismatch, got {other:?}"),
        Ok(_) => panic!("a foreign embedder must not compose"),
    }

    // Same id, different dimension.
    let wide = EmbedderSpec::new(EMB, 8).expect("spec");
    let path8 = dir.path().join("w.rvf");
    let name8 = seal_layer(&path8, &wide, &[item(1, vec![1.0; 8])], &[]).expect("seal");
    let layer8 = SealedLayerSpec {
        name: name8,
        path: path8,
        role: LayerRole::Environment,
    };
    assert!(matches!(
        ComposedMemory::open(dir.path().join("t2"), &[layer8], EMB, DIM),
        Err(CowMemoryError::EmbedderMismatch { .. })
    ));
    assert!(!dir.path().join("t1").exists() && !dir.path().join("t2").exists());
}

#[test]
fn a_tip_from_another_embedder_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tip = dir.path().join("tip");
    drop(BranchableMemory::create_with_embedder(&tip, "someone-else", DIM).expect("tip"));
    assert!(matches!(
        ComposedMemory::open(&tip, &[], EMB, DIM),
        Err(CowMemoryError::EmbedderMismatch { .. })
    ));
}

#[test]
fn a_duplicate_layer_a_parented_layer_and_a_bad_seal_are_invalid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let layer = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    match ComposedMemory::open(
        dir.path().join("tip"),
        &[layer.clone(), layer.clone()],
        EMB,
        DIM,
    ) {
        Err(CowMemoryError::LayerInvalid { index: 1, .. }) => {}
        Err(other) => panic!("expected LayerInvalid at 1, got {other:?}"),
        Ok(_) => panic!("duplicate layer must be refused"),
    }

    // A file with a parent (a derived child) is not standalone. Give it a
    // valid stamp so the parent check, not the stamp check, is what refuses it.
    let copy = dir.path().join("child.rvf");
    {
        let parent = RvfStore::open(&layer.path).expect("open parent");
        let opts = RvfOptions {
            dimension: DIM,
            metric: DistanceMetric::L2,
            ..Default::default()
        };
        let mut child = parent
            .derive(&copy, DerivationType::Clone, Some(opts))
            .expect("derive");
        child
            .set_file_metadata(
                "weftos.embedder_id".to_string(),
                MetadataValue::String(EMB.to_string()),
            )
            .expect("stamp id");
        child
            .set_file_metadata(
                "weftos.dimension".to_string(),
                MetadataValue::U64(u64::from(DIM)),
            )
            .expect("stamp dim");
        child.close().expect("close child");
    }
    let name = clawft_cow_memory::layer_digest(&copy).expect("digest");
    let child = SealedLayerSpec {
        name,
        path: copy,
        role: LayerRole::Custom("child".into()),
    };
    assert!(matches!(
        ComposedMemory::open(dir.path().join("tip2"), &[child], EMB, DIM),
        Err(CowMemoryError::LayerInvalid { index: 0, .. })
    ));

    // Sealing refuses an id that is both held and tombstoned, and a repeat.
    let p = dir.path().join("bad.rvf");
    assert!(matches!(
        seal_layer(&p, &spec(), &[item(1, axis(0))], &[1]),
        Err(CowMemoryError::LayerInvalid { .. })
    ));
    let p2 = dir.path().join("bad2.rvf");
    assert!(matches!(
        seal_layer(&p2, &spec(), &[item(1, axis(0)), item(1, axis(1))], &[]),
        Err(CowMemoryError::LayerInvalid { .. })
    ));
}

#[test]
fn top_layer_shadows_lower_and_a_tombstone_hides_below() {
    let dir = tempfile::tempdir().expect("tempdir");
    // Bottom: ids 1..=4 on the four axes.
    let bottom = seal(
        dir.path(),
        "bottom",
        &[
            item(1, axis(0)),
            item(2, axis(1)),
            item(3, axis(2)),
            item(4, axis(3)),
        ],
        &[],
        LayerRole::ProjectBase,
    );
    // Middle: moves id 2 to axis 0 (shadow), tombstones 3.
    let middle = seal(
        dir.path(),
        "middle",
        &[item(2, axis(0))],
        &[3],
        LayerRole::WorktreeBranch,
    );
    let mut view = open(&dir.path().join("tip"), &[middle, bottom]);

    // Query axis 0: ids 1 and 2 are both at distance 0; 2 comes from the
    // middle (layer 1), 1 from the bottom (layer 2); tie broken by layer.
    let hits = view.query(&axis(0), 10).expect("query");
    assert_eq!(ids(&hits), vec![2, 1, 4], "3 is tombstoned, 2 is shadowed");
    assert_eq!(hits[0].layer, 1);
    assert_eq!(hits[1].layer, 2);
    assert_eq!(hits[0].distance, hits[1].distance);

    // The tip tombstones 4 and shadows 1 with a far vector.
    view.delete(&[4]).expect("delete");
    view.ingest(&[item(1, axis(3))]).expect("ingest");
    let hits = view.query(&axis(0), 10).expect("query");
    assert_eq!(ids(&hits), vec![2, 1], "4 hidden by the tip; 1 now far");
    assert_eq!(hits[1].layer, 0, "1 comes from the tip");

    // A tip ingest above a sealed tombstone brings the id back.
    view.ingest(&[item(3, axis(0))]).expect("ingest");
    let hits = view.query(&axis(0), 10).expect("query");
    assert_eq!(ids(&hits), vec![3, 2, 1]);
    assert_eq!(hits[0].layer, 0);
}

#[test]
fn equal_distance_across_layers_and_ids_orders_by_layer_then_id() {
    let dir = tempfile::tempdir().expect("tempdir");
    let lower = seal(
        dir.path(),
        "lower",
        &[item(9, axis(0)), item(7, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    let upper = seal(
        dir.path(),
        "upper",
        &[item(8, axis(0)), item(20, axis(0))],
        &[],
        LayerRole::WorktreeBranch,
    );
    let mut view = open(&dir.path().join("tip"), &[upper, lower]);
    view.ingest(&[item(50, axis(0)), item(40, axis(0))])
        .expect("ingest");
    let hits = view.query(&axis(0), 10).expect("query");
    let got: Vec<(usize, u64)> = hits.iter().map(|h| (h.layer, h.id)).collect();
    assert_eq!(got, vec![(0, 40), (0, 50), (1, 8), (1, 20), (2, 7), (2, 9)]);
}

#[test]
fn hits_carry_text_and_tags_from_the_layer_that_owns_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut tags = VectorTags::new();
    tags.insert("src".into(), "sealed".into());
    let layer = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))
            .with_text("sealed fact")
            .with_tags(tags.clone())],
        &[],
        LayerRole::RolePack,
    );
    let mut view = open(&dir.path().join("tip"), &[layer]);
    view.ingest(&[item(2, axis(1)).with_text("tip fact")])
        .expect("ingest");
    let hits = view.query(&axis(0), 2).expect("query");
    assert_eq!(hits[0].id, 1);
    assert_eq!(hits[0].text.as_deref(), Some("sealed fact"));
    assert_eq!(hits[0].tags, tags);
    assert_eq!(hits[1].id, 2);
    assert_eq!(hits[1].text.as_deref(), Some("tip fact"));
    assert!(hits[1].tags.is_empty());
}

#[test]
fn a_crowd_of_hidden_hits_does_not_starve_the_answer() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 200 vectors right next to the query, all tombstoned by the tip, and a
    // few far ones that are the only visible answers.
    let mut near: Vec<VectorItem> = (0..200u64)
        .map(|i| item(1000 + i, vec![1.0, 0.001 * (i + 1) as f32, 0.0, 0.0]))
        .collect();
    near.extend((0..5u64).map(|i| item(i + 1, vec![0.0, 1.0, 0.0, 0.1 * (i + 1) as f32])));
    let layer = seal(dir.path(), "crowd", &near, &[], LayerRole::ProjectBase);
    let mut view = open(&dir.path().join("tip"), &[layer]);
    let hidden: Vec<u64> = (0..200u64).map(|i| 1000 + i).collect();
    view.delete(&hidden).expect("delete");
    let hits = view.query(&axis(0), 5).expect("query");
    let mut got = ids(&hits);
    got.sort_unstable();
    assert_eq!(got, vec![1, 2, 3, 4, 5]);
}

#[test]
fn view_name_is_stable_ordered_and_follows_the_committed_tip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    let b = seal(
        dir.path(),
        "b",
        &[item(2, axis(1))],
        &[],
        LayerRole::RolePack,
    );

    let mut ab = open(&dir.path().join("t_ab"), &[a.clone(), b.clone()]);
    let ba = open(&dir.path().join("t_ba"), &[b.clone(), a.clone()]);
    let only_a = open(&dir.path().join("t_a"), std::slice::from_ref(&a));
    assert_eq!(ab.view_name().len(), 32);
    assert_eq!(ab.view_name_hex().len(), 64);
    assert_ne!(ab.view_name(), ba.view_name(), "order is part of the name");
    assert_ne!(ab.view_name(), only_a.view_name());

    // A second tip dir with the same layers and an empty tip: same name.
    let again = open(&dir.path().join("t_ab2"), &[a.clone(), b.clone()]);
    assert_eq!(ab.view_name(), again.view_name());

    // Roles are informational: they do not enter the name.
    let mut relabelled = a.clone();
    relabelled.role = LayerRole::Custom("whatever".into());
    let relabelled = open(&dir.path().join("t_r"), &[relabelled, b.clone()]);
    assert_eq!(ab.view_name(), relabelled.view_name());

    // Uncommitted tip edits do not move the name; a promote does.
    let before = ab.view_name();
    ab.ingest(&[item(3, axis(2)).with_text("t")])
        .expect("ingest");
    ab.checkpoint("c").expect("checkpoint");
    ab.delete(&[2]).expect("delete");
    assert_eq!(ab.view_name(), before, "edits are not committed");
    ab.promote_tip().expect("promote");
    let promoted = ab.view_name();
    assert_ne!(promoted, before, "promote commits the tip's content");

    // The same committed content in another directory gives the same name.
    let mut twin = open(&dir.path().join("t_twin"), &[a, b]);
    twin.ingest(&[item(3, axis(2)).with_text("t")])
        .expect("ingest");
    twin.delete(&[2]).expect("delete");
    twin.promote_tip().expect("promote");
    assert_eq!(twin.view_name(), promoted);
}

#[test]
fn the_tip_survives_a_reopen_and_keeps_its_name() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    let tip = dir.path().join("tip");
    let name = {
        let mut view = open(&tip, std::slice::from_ref(&a));
        view.ingest(&[item(2, axis(1)).with_text("two")])
            .expect("ingest");
        view.promote_tip().expect("promote");
        view.view_name()
    };
    let view = open(&tip, std::slice::from_ref(&a));
    assert_eq!(view.view_name(), name);
    let hits = view.query(&axis(1), 1).expect("query");
    assert_eq!((hits[0].id, hits[0].text.as_deref()), (2, Some("two")));
}

#[test]
fn tip_operations_delegate_checkpoint_rollback_pause_resume_diff() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    let mut view = open(&dir.path().join("tip"), &[a]);

    let ckpt = view.checkpoint("before").expect("checkpoint");
    view.ingest(&[item(2, axis(1))]).expect("ingest");
    view.delete(&[1]).expect("delete");
    let diff = view.diff_tip();
    assert_eq!((diff.added, diff.deleted), (vec![2], vec![1]));
    assert_eq!(ids(&view.query(&axis(1), 5).expect("query")), vec![2]);

    view.rollback(Some(ckpt)).expect("rollback");
    assert_eq!(
        ids(&view.query(&axis(1), 5).expect("query")),
        vec![1],
        "rollback restores the sealed id the tip had hidden"
    );

    view.pause("park").expect("pause");
    assert!(matches!(
        view.ingest(&[item(9, axis(2))]),
        Err(CowMemoryError::Paused)
    ));
    assert_eq!(ids(&view.query(&axis(0), 5).expect("query")), vec![1]);
    view.resume().expect("resume");
    view.ingest(&[item(9, axis(2))])
        .expect("ingest after resume");
    assert_eq!(view.tip().text(9), None);
}

#[test]
fn compaction_is_refused_and_touches_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let a = seal(
        dir.path(),
        "a",
        &[item(1, axis(0))],
        &[],
        LayerRole::ProjectBase,
    );
    let tip = dir.path().join("tip");
    let mut view = open(&tip, std::slice::from_ref(&a));
    view.ingest(&[item(2, axis(1))]).expect("ingest");
    let before = snapshot(dir.path());
    assert!(matches!(
        view.compact(),
        Err(CowMemoryError::CompactionBlockedUntilU1)
    ));
    assert_eq!(snapshot(dir.path()), before, "no file changed (composed)");
    drop(view);

    // Reopening writes a fresh working node, so snapshot after the reopen.
    let mut lineage = BranchableMemory::open_with_embedder(&tip, EMB, DIM).expect("open");
    let before = snapshot(dir.path());
    assert!(matches!(
        lineage.compact(),
        Err(CowMemoryError::CompactionBlockedUntilU1)
    ));
    assert_eq!(snapshot(dir.path()), before, "no file changed (lineage)");
}

/// Sorted (relative path, bytes) of every file under `root`.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        for entry in std::fs::read_dir(dir).expect("dir") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                walk(&path, root, out);
            } else {
                let rel = path.strip_prefix(root).expect("prefix").to_path_buf();
                out.push((rel, std::fs::read(&path).expect("read")));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

#[test]
fn query_checks_dimension_and_handles_k_zero() {
    let dir = tempfile::tempdir().expect("tempdir");
    let view = open(&dir.path().join("tip"), &[]);
    assert!(matches!(
        view.query(&[1.0, 0.0], 3),
        Err(CowMemoryError::DimensionMismatch { .. })
    ));
    assert!(view.query(&axis(0), 0).expect("query").is_empty());
    assert!(view.query(&axis(0), 3).expect("query").is_empty());
}

#[test]
fn widening_finds_visible_near_vectors_behind_a_wall_of_hidden_ones() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 60 vectors nearest the query, all hidden by the tip; 5 visible ones just
    // behind them; the tip's own vectors are farther than those 5.
    let mut items: Vec<VectorItem> = (0..60u64)
        .map(|i| item(1000 + i, vec![1.0, 0.001 * (i + 1) as f32, 0.0, 0.0]))
        .collect();
    items.extend((0..5u64).map(|j| item(2000 + j, vec![1.0, 0.08 + 0.01 * j as f32, 0.0, 0.0])));
    let layer = seal(dir.path(), "wall", &items, &[], LayerRole::ProjectBase);
    let mut view = open(&dir.path().join("tip"), &[layer]);
    let hidden: Vec<u64> = (0..60u64).map(|i| 1000 + i).collect();
    view.delete(&hidden).expect("delete");
    let tip_items: Vec<VectorItem> = (0..8u64)
        .map(|i| item(10 + i, vec![0.01 * (i + 1) as f32, 1.0, 0.0, 0.0]))
        .collect();
    view.ingest(&tip_items).expect("ingest");

    let hits = view.query(&axis(0), 8).expect("query");
    let got: Vec<(usize, u64)> = hits.iter().map(|h| (h.layer, h.id)).collect();
    // The five visible layer vectors are nearest; then the three nearest tip
    // vectors (a larger x component is nearer to the query).
    assert_eq!(
        got,
        vec![
            (1, 2000),
            (1, 2001),
            (1, 2002),
            (1, 2003),
            (1, 2004),
            (0, 17),
            (0, 16),
            (0, 15)
        ]
    );
}

#[test]
fn ties_at_the_cutoff_are_resolved_by_id_not_by_engine_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    // 40 identical vectors, inserted in descending id order, in one layer.
    let items: Vec<VectorItem> = (0..40u64).rev().map(|i| item(100 + i, axis(0))).collect();
    let layer = seal(dir.path(), "ties", &items, &[], LayerRole::ProjectBase);
    let mut view = open(&dir.path().join("tip"), &[layer]);
    // Make the first query width (4 * k = 12) smaller than the tie group.
    view.ingest(&[item(7, axis(1))]).expect("ingest");
    let hits = view.query(&axis(0), 3).expect("query");
    assert_eq!(ids(&hits), vec![100, 101, 102], "the lowest ids win a tie");
}
