//! `embedder_id` + `dimension` stamp-and-enforce (ADR-128 B1, T1.1): every
//! lineage that opts in is stamped in its manifest and in every node file, and
//! open / branch / fork refuse to cross a disagreement.

#[allow(dead_code)]
mod common;

use std::path::{Path, PathBuf};

use clawft_cow_memory::{BranchableMemory, CowMemoryError, VectorItem};
use rvf_runtime::{MetadataValue, RvfStore};

const DIM: u16 = 8;

fn unit(i: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; usize::from(DIM)];
    v[i % usize::from(DIM)] = 1.0;
    v
}

fn node_files(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .expect("read_dir")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "rvf"))
        .collect();
    v.sort();
    v
}

fn read_manifest(dir: &Path) -> serde_json::Value {
    serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).expect("manifest"))
        .expect("json")
}

fn write_manifest(dir: &Path, v: &serde_json::Value) {
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_vec_pretty(v).unwrap(),
    )
    .expect("write");
}

fn expect_mismatch(r: Result<BranchableMemory, CowMemoryError>) -> (String, String) {
    match r {
        Err(CowMemoryError::EmbedderMismatch { expected, actual }) => (expected, actual),
        Err(other) => panic!("expected EmbedderMismatch, got {other:?}"),
        Ok(_) => panic!("expected EmbedderMismatch, got Ok"),
    }
}

#[test]
fn stamped_lineage_reopens_and_reports_its_embedder() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem =
            BranchableMemory::create_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap();
        assert_eq!(
            mem.embedder().map(|e| e.to_string()).as_deref(),
            Some("toy-embed-v1@8")
        );
        mem.ingest(&[VectorItem::new(unit(0))]).unwrap();
        mem.checkpoint("c1").unwrap();
    }
    let again = BranchableMemory::open_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap();
    assert_eq!(again.embedder().unwrap().id(), "toy-embed-v1");
    assert_eq!(again.embedder().unwrap().dimension(), DIM);
    drop(again);
    // Plain `open` has no expectation and still works.
    BranchableMemory::open(dir.path()).unwrap();
}

#[test]
fn open_with_embedder_refuses_a_different_embedder_or_dimension() {
    let dir = tempfile::tempdir().unwrap();
    drop(BranchableMemory::create_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap());

    let (expected, actual) = expect_mismatch(BranchableMemory::open_with_embedder(
        dir.path(),
        "other-embed",
        DIM,
    ));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("other-embed@8", "toy-embed-v1@8")
    );

    let (expected, actual) = expect_mismatch(BranchableMemory::open_with_embedder(
        dir.path(),
        "toy-embed-v1",
        DIM * 2,
    ));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("toy-embed-v1@16", "toy-embed-v1@8")
    );
}

#[test]
fn every_node_file_carries_the_stamp_including_derived_children() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem =
            BranchableMemory::create_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap();
        // The second checkpoint's parent is itself a COW child, so its child
        // is built with `derive` (no read-through of file metadata on reopen).
        for i in 0..3 {
            mem.ingest(&[VectorItem::new(unit(i))]).unwrap();
            mem.checkpoint(format!("c{i}")).unwrap();
        }
        mem.rollback(None).unwrap();
        mem.ingest(&[VectorItem::new(unit(5))]).unwrap();
        mem.promote().unwrap();
        mem.checkpoint("after-promote").unwrap();
    }
    let files = node_files(dir.path());
    assert!(
        files.len() >= 3,
        "expected several node files, got {files:?}"
    );
    for f in files {
        let store = RvfStore::open_readonly(&f).unwrap_or_else(|e| panic!("open {f:?}: {e:?}"));
        assert_eq!(
            store.get_file_metadata("weftos.embedder_id"),
            Some(&MetadataValue::String("toy-embed-v1".into())),
            "no embedder stamp in {f:?}"
        );
        assert_eq!(
            store.get_file_metadata("weftos.dimension"),
            Some(&MetadataValue::U64(u64::from(DIM))),
            "no dimension stamp in {f:?}"
        );
    }
    BranchableMemory::open_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap();
}

#[test]
fn legacy_lineage_is_never_treated_as_stamped() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem = common::new_memory(dir.path());
        mem.ingest(&[VectorItem::new(vec![1.0; usize::from(common::dim())])])
            .unwrap();
        mem.checkpoint("c1").unwrap();
        assert!(mem.embedder().is_none());
    }
    // Unchanged behavior: plain open works.
    let reopened = BranchableMemory::open(dir.path()).unwrap();
    assert!(reopened.embedder().is_none());
    drop(reopened);
    let (expected, actual) = expect_mismatch(BranchableMemory::open_with_embedder(
        dir.path(),
        "toy-embed-v1",
        common::dim(),
    ));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("toy-embed-v1@16", "<none>")
    );
}

#[test]
fn schema_1_manifest_without_embedder_fields_still_opens() {
    let dir = tempfile::tempdir().unwrap();
    drop(common::new_memory(dir.path()));
    let mut m = read_manifest(dir.path());
    let obj = m.as_object_mut().unwrap();
    obj.insert("schema_version".into(), 1.into());
    obj.remove("embedder_id");
    obj.remove("unstamped_nodes");
    write_manifest(dir.path(), &m);
    let mem = BranchableMemory::open(dir.path()).expect("a pre-stamp manifest is a legacy lineage");
    assert!(mem.embedder().is_none());
}

#[test]
fn adopt_embedder_is_the_explicit_one_way_migration() {
    let dir = tempfile::tempdir().unwrap();
    let id;
    {
        let mut mem = common::new_memory(dir.path());
        let dim = usize::from(common::dim());
        id = mem.ingest(&[VectorItem::new(vec![1.0; dim])]).unwrap()[0];
        mem.checkpoint("c1").unwrap();
    }
    // Wrong dimension is refused and leaves the lineage untouched.
    assert!(matches!(
        BranchableMemory::adopt_embedder(dir.path(), "toy-embed-v1", common::dim() + 1),
        Err(CowMemoryError::EmbedderMismatch { .. })
    ));
    assert!(
        BranchableMemory::open(dir.path())
            .unwrap()
            .embedder()
            .is_none()
    );

    {
        let mut mem =
            BranchableMemory::adopt_embedder(dir.path(), "toy-embed-v1", common::dim()).unwrap();
        assert_eq!(mem.embedder().unwrap().id(), "toy-embed-v1");
        // Pre-stamp history is still readable and new nodes are stamped.
        let hits = mem
            .query(&vec![1.0; usize::from(common::dim())], 3)
            .unwrap();
        assert!(hits.iter().any(|h| h.id == id));
        mem.checkpoint("post-adopt").unwrap();
    }
    BranchableMemory::open_with_embedder(dir.path(), "toy-embed-v1", common::dim()).unwrap();

    // One way: never overwrite a stamp, with the same or another embedder.
    let (expected, actual) = expect_mismatch(BranchableMemory::adopt_embedder(
        dir.path(),
        "toy-embed-v1",
        common::dim(),
    ));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("<none>", "toy-embed-v1@16")
    );
    expect_mismatch(BranchableMemory::adopt_embedder(
        dir.path(),
        "other",
        common::dim(),
    ));

    // The adopted lineage lists exactly its pre-stamp files; a file that is
    // unstamped and NOT listed is refused.
    let mut m = read_manifest(dir.path());
    let listed = m["unstamped_nodes"].as_array().unwrap().clone();
    assert!(!listed.is_empty(), "adopt must record the pre-stamp files");
    m["unstamped_nodes"] = serde_json::json!([]);
    write_manifest(dir.path(), &m);
    let (expected, actual) = expect_mismatch(BranchableMemory::open(dir.path()));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("toy-embed-v1@16", "<unstamped>")
    );
}

#[test]
fn manifest_that_disagrees_with_the_node_files_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem =
            BranchableMemory::create_with_embedder(dir.path(), "toy-embed-v1", DIM).unwrap();
        mem.ingest(&[VectorItem::new(unit(1))]).unwrap();
        mem.checkpoint("c1").unwrap();
    }
    let original = read_manifest(dir.path());

    // Manifest names a different embedder than the files.
    let mut m = original.clone();
    m["embedder_id"] = "forged-embed".into();
    write_manifest(dir.path(), &m);
    let (expected, actual) = expect_mismatch(BranchableMemory::open(dir.path()));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("forged-embed@8", "toy-embed-v1@8")
    );

    // Manifest drops the embedder while the files still carry a stamp.
    let mut m = original.clone();
    m["embedder_id"] = serde_json::Value::Null;
    write_manifest(dir.path(), &m);
    let (expected, actual) = expect_mismatch(BranchableMemory::open(dir.path()));
    assert_eq!(
        (expected.as_str(), actual.as_str()),
        ("<none>", "toy-embed-v1@8")
    );

    // Manifest dimension disagrees with the node files.
    let mut m = original.clone();
    m["dimension"] = 16.into();
    write_manifest(dir.path(), &m);
    assert!(matches!(
        BranchableMemory::open(dir.path()),
        Err(CowMemoryError::EmbedderMismatch { .. } | CowMemoryError::DimensionMismatch { .. })
    ));

    write_manifest(dir.path(), &original);
    BranchableMemory::open_with_embedder(dir.path(), "toy-embed-v1", DIM)
        .expect("restored manifest opens");
}

#[test]
fn branch_and_fork_carry_the_embedder() {
    let src = tempfile::tempdir().unwrap();
    let mut mem = BranchableMemory::create_with_embedder(src.path(), "toy-embed-v1", DIM).unwrap();
    mem.ingest(&[VectorItem::new(unit(0))]).unwrap();
    let c1 = mem.checkpoint("c1").unwrap();
    mem.ingest(&[VectorItem::new(unit(1))]).unwrap();

    let b = tempfile::tempdir().unwrap();
    let branch = mem.branch(b.path()).unwrap();
    assert_eq!(branch.embedder(), mem.embedder());

    let f = tempfile::tempdir().unwrap();
    let fork = mem.fork(c1, f.path()).unwrap();
    assert_eq!(fork.embedder(), mem.embedder());
    // The new lineage's manifest records it too.
    assert_eq!(read_manifest(f.path())["embedder_id"], "toy-embed-v1");
}

#[test]
fn invalid_embedder_ids_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    assert!(matches!(
        BranchableMemory::create_with_embedder(dir.path(), "", DIM),
        Err(CowMemoryError::InvalidEmbedderId { .. })
    ));
    assert!(matches!(
        BranchableMemory::create_with_embedder(dir.path(), "e", 0),
        Err(CowMemoryError::InvalidDimension)
    ));
}
