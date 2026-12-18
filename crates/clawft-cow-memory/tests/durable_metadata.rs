//! Per-vector `text` and `tags` survive a reopen (ADR-128 T1.2): they are
//! stored as `rvf-runtime` per-record metadata in the vector's own file, with
//! no sidecar, and a pre-metadata `.rvf` file still opens cleanly.

use std::path::Path;

use clawft_cow_memory::{BranchableMemory, CowMemoryError, VectorItem, VectorTags};
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{MetadataEntry, MetadataValue, RvfOptions, RvfStore, VectorMetadata};

const DIM: u16 = 8;

fn unit(i: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; usize::from(DIM)];
    v[i % usize::from(DIM)] = 1.0;
    v
}

fn tags(pairs: &[(&str, &str)]) -> VectorTags {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn item(i: usize, id: u64, text: &str, t: VectorTags) -> VectorItem {
    VectorItem::new(unit(i))
        .with_id(id)
        .with_text(text)
        .with_tags(t)
}

fn new_mem(dir: &Path) -> BranchableMemory {
    BranchableMemory::create_with_embedder(dir, "toy-embed-v1", DIM).expect("create")
}

fn legacy_opts() -> RvfOptions {
    RvfOptions {
        dimension: DIM,
        metric: DistanceMetric::L2,
        ..Default::default()
    }
}

#[test]
fn text_and_tags_survive_reopen_from_checkpoints_and_base() {
    let dir = tempfile::tempdir().unwrap();
    let t1 = tags(&[("role", "user"), ("turn", "1")]);
    let t2 = tags(&[("role", "assistant")]);
    {
        let mut mem = new_mem(dir.path());
        mem.ingest(&[item(0, 1_000_001, "the first fact", t1.clone())])
            .unwrap();
        mem.checkpoint("c1").unwrap();
        mem.ingest(&[item(1, 1_000_002, "the second fact", t2.clone())])
            .unwrap();
        mem.checkpoint("c2").unwrap();
        // An item with no text and no tags reads back as none.
        mem.ingest(&[VectorItem::new(unit(2)).with_id(1_000_003)])
            .unwrap();
        mem.checkpoint("c3").unwrap();
        assert_eq!(mem.text(1_000_001), Some("the first fact"));
    }
    let mem = BranchableMemory::open(dir.path()).unwrap();
    assert_eq!(mem.text(1_000_001), Some("the first fact"));
    assert_eq!(mem.tags(1_000_001), Some(&t1));
    assert_eq!(mem.text(1_000_002), Some("the second fact"));
    assert_eq!(mem.tags(1_000_002), Some(&t2));
    assert_eq!(mem.text(1_000_003), None);
    assert_eq!(mem.tags(1_000_003), None);
    assert_eq!(mem.text(9_999_999), None, "an unknown id has no text");
}

#[test]
fn promote_carries_text_and_tags_into_base_and_they_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let t = tags(&[("source", "promote-test")]);
    {
        let mut mem = new_mem(dir.path());
        mem.ingest(&[item(3, 1_000_010, "learned in a turn", t.clone())])
            .unwrap();
        mem.checkpoint("turn").unwrap();
        mem.ingest(&[item(4, 1_000_011, "learned later", VectorTags::new())])
            .unwrap();
        let report = mem.promote().unwrap();
        assert_eq!(report.ingested, 2);
        assert_eq!(mem.text(1_000_010), Some("learned in a turn"));
    }
    let mem = BranchableMemory::open(dir.path()).unwrap();
    assert_eq!(mem.text(1_000_010), Some("learned in a turn"));
    assert_eq!(mem.tags(1_000_010), Some(&t));
    assert_eq!(mem.text(1_000_011), Some("learned later"));
    assert!(
        mem.query(&unit(3), 2)
            .unwrap()
            .iter()
            .any(|h| h.id == 1_000_010),
        "the promoted vector itself is still queryable after reopen"
    );
}

#[test]
fn reingest_without_text_does_not_resurrect_the_older_text() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem = new_mem(dir.path());
        mem.ingest(&[item(0, 1_000_020, "old text", tags(&[("v", "1")]))])
            .unwrap();
        mem.checkpoint("c1").unwrap();
        // Same id, new vector, no text and no tags: the newest node wins, and
        // its file also holds a copy of the parent's record for this id.
        mem.ingest(&[VectorItem::new(unit(1)).with_id(1_000_020)])
            .unwrap();
        mem.checkpoint("c2").unwrap();
        assert_eq!(mem.text(1_000_020), None);
    }
    let mem = BranchableMemory::open(dir.path()).unwrap();
    assert_eq!(
        mem.text(1_000_020),
        None,
        "stale parent text must not show through"
    );
    assert_eq!(mem.tags(1_000_020), None);
}

#[test]
fn deleted_ids_lose_their_text_across_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem = new_mem(dir.path());
        mem.ingest(&[item(0, 1_000_030, "to be deleted", tags(&[("k", "v")]))])
            .unwrap();
        mem.checkpoint("c1").unwrap();
        mem.delete(&[1_000_030]).unwrap();
        mem.checkpoint("c2").unwrap();
        assert_eq!(mem.text(1_000_030), None);
    }
    let mem = BranchableMemory::open(dir.path()).unwrap();
    assert_eq!(mem.text(1_000_030), None);
    assert_eq!(mem.tags(1_000_030), None);
}

#[test]
fn fork_sees_the_source_text_and_tags() {
    let src = tempfile::tempdir().unwrap();
    let mut mem = new_mem(src.path());
    let t = tags(&[("from", "source")]);
    mem.ingest(&[item(0, 1_000_040, "inherited fact", t.clone())])
        .unwrap();
    mem.checkpoint("c1").unwrap();
    let dst = tempfile::tempdir().unwrap();
    let fork = mem.branch(dst.path()).unwrap();
    assert_eq!(fork.text(1_000_040), Some("inherited fact"));
    assert_eq!(fork.tags(1_000_040), Some(&t));
}

#[test]
fn no_sidecar_files_are_written() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut mem = new_mem(dir.path());
        mem.ingest(&[item(0, 1_000_050, "text", tags(&[("a", "b")]))])
            .unwrap();
        mem.checkpoint("c1").unwrap();
        mem.promote().unwrap();
    }
    let mut extra: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| !n.ends_with(".rvf") && n != "manifest.json")
        .collect();
    extra.sort();
    assert!(extra.is_empty(), "unexpected non-rvf files: {extra:?}");
}

#[test]
fn a_pre_metadata_rvf_file_opens_cleanly_with_no_text() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("node-777.base.rvf");
    {
        let mut store = RvfStore::create(&base_path, legacy_opts()).unwrap();
        // The way every file was written before metadata was durable: no
        // per-record metadata at all.
        store
            .ingest_batch(&[unit(0).as_slice(), unit(1).as_slice()], &[11, 12], None)
            .unwrap();
        store.close().unwrap();
    }
    let mem = BranchableMemory::open(dir.path()).expect("legacy file opens");
    assert_eq!(mem.text(11), None);
    assert_eq!(mem.tags(11), None);
    let hits = mem.query(&unit(0), 2).unwrap();
    assert_eq!(hits.first().map(|h| h.id), Some(11));
}

#[test]
fn a_malformed_metadata_record_is_an_error_not_a_silent_drop() {
    let dir = tempfile::tempdir().unwrap();
    let base_path = dir.path().join("node-778.base.rvf");
    {
        let mut store = RvfStore::create(&base_path, legacy_opts()).unwrap();
        let bad = VectorMetadata {
            vector_id: 21,
            fields: vec![MetadataEntry {
                field_id: 2,
                value: MetadataValue::String("this is not a json object".into()),
            }],
            delete_record: false,
        };
        store
            .ingest_batch_with_metadata(&[unit(0).as_slice()], &[21], &[bad])
            .unwrap();
        store.close().unwrap();
    }
    match BranchableMemory::open(dir.path()) {
        Err(CowMemoryError::MetadataCorrupt { id, .. }) => assert_eq!(id, 21),
        Err(other) => panic!("expected MetadataCorrupt, got {other:?}"),
        Ok(_) => panic!("a malformed tags record must fail the open"),
    }
}
