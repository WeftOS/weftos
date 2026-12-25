//! Persistence, verification and branching safety of the live world.

use std::path::Path;

use ed25519_dalek::SigningKey;
use rvf_crypto::shake256_256;
use rvf_runtime::{MetadataValue, RvfOptions, RvfStore};
use serde_json::{json, Value};
use tempfile::TempDir;
use weftos_workflow_rvf::{
    live_chunk_key, verify_live_rvf_file, CreateEventInput, LiveHead, LiveRvfWorld, LiveWorldError,
    SearchEngine, LIVE_META_HEAD,
};

fn event(run_id: &str, event_type: &str, event_data: Option<Value>) -> CreateEventInput {
    CreateEventInput {
        run_id: Some(run_id.to_string()),
        event_type: event_type.to_string(),
        correlation_id: None,
        event_data,
        spec_version: Some(3),
        in_band: None,
        expected_seq_in_band: None,
        consumed_through: None,
        resume_id: None,
        resolve_data: None,
        occurred_at: None,
    }
}

fn created(run_id: &str, input: &str) -> CreateEventInput {
    event(
        run_id,
        "run_created",
        Some(json!({ "workflowName": "safety", "input": input, "score": 0.1 + 0.2 })),
    )
}

/// A world with one started run and a closed stream.
fn populated(path: &Path, key: Option<SigningKey>) {
    let mut world = LiveRvfWorld::open_or_create(path, key).unwrap();
    world.create_event(created("wrun_a", "original")).unwrap();
    world
        .create_event(event("wrun_a", "run_started", None))
        .unwrap();
    world
        .stream_write("wrun_a", "out", "aGVsbG8=".into())
        .unwrap();
    world.stream_close("wrun_a", "out").unwrap();
    world.close().unwrap();
}

fn stored(store: &RvfStore, key: &str) -> Vec<u8> {
    match store.get_file_metadata(key) {
        Some(MetadataValue::Bytes(bytes)) => bytes.clone(),
        other => panic!("{key}: {other:?}"),
    }
}

/// Edits the committed state the way someone with write access to the file
/// could, optionally repairing the digest in the head.
fn tamper(path: &Path, repair_digest: bool, edit: impl FnOnce(&mut Value)) {
    let mut store = RvfStore::open(path).unwrap();
    let mut head: LiveHead = serde_json::from_slice(&stored(&store, LIVE_META_HEAD)).unwrap();
    let chunk = live_chunk_key(head.slot, "state", 0);
    let mut state: Value = serde_json::from_slice(&stored(&store, &chunk)).unwrap();
    edit(&mut state);
    let bytes = serde_json::to_vec(&state).unwrap();
    head.state_len = bytes.len() as u64;
    if repair_digest {
        head.state_digest_hex = hex::encode(shake256_256(&bytes));
    }
    store
        .set_file_metadata(chunk, MetadataValue::Bytes(bytes))
        .unwrap();
    store
        .set_file_metadata(
            LIVE_META_HEAD.to_string(),
            MetadataValue::Bytes(serde_json::to_vec(&head).unwrap()),
        )
        .unwrap();
    store.close().unwrap();
}

fn verify_error(path: &Path) -> String {
    verify_live_rvf_file(path, None).unwrap_err().to_string()
}

#[test]
fn state_over_the_single_value_limit_survives_reopen() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("large.rvf");
    // Held twice (run input and event data), so the state is about 18 MiB.
    let input = "x".repeat(9 * 1024 * 1024);

    let mut world = LiveRvfWorld::open_or_create(&path, None).unwrap();
    world.create_event(created("wrun_big", &input)).unwrap();
    world
        .create_event(event("wrun_big", "run_started", None))
        .unwrap();
    world.close().unwrap();

    let reopened = LiveRvfWorld::open(&path, None).unwrap();
    let run = reopened.get_run("wrun_big", None).unwrap();
    assert_eq!(run.status, "running");
    assert_eq!(run.input.unwrap().as_str().unwrap().len(), input.len());
    assert!(reopened.verify_live().unwrap().verified);
}

#[test]
fn a_write_over_the_limit_is_refused_and_changes_nothing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("limit.rvf");
    let mut world = LiveRvfWorld::open_or_create(&path, None).unwrap();
    world.create_event(created("wrun_a", "small")).unwrap();
    let before = world.stats();

    world.set_snapshot_limit(64 * 1024);
    let err = world
        .create_event(created("wrun_b", &"y".repeat(128 * 1024)))
        .unwrap_err();
    assert!(matches!(err, LiveWorldError::BadRequest(_)), "{err:?}");
    assert!(world.get_run("wrun_b", None).is_err());
    let after = world.stats();
    assert_eq!(after.run_count, before.run_count);
    assert_eq!(after.vector_count, before.vector_count);
    assert_eq!(after.witness_root_hex, before.witness_root_hex);
    world.close().unwrap();

    let reopened = LiveRvfWorld::open(&path, None).unwrap();
    assert_eq!(reopened.stats().run_count, 1);
    assert!(reopened.verify_live().unwrap().verified);
}

#[test]
fn missing_metadata_is_an_error_not_an_empty_world() {
    let dir = TempDir::new().unwrap();

    let bare = dir.path().join("bare.rvf");
    let options = RvfOptions {
        dimension: 384,
        ..Default::default()
    };
    RvfStore::create(&bare, options).unwrap().close().unwrap();
    let err = LiveRvfWorld::open_or_create(&bare, None).err().unwrap();
    assert!(err.to_string().contains("missing live world head"), "{err}");

    let gutted = dir.path().join("gutted.rvf");
    populated(&gutted, None);
    let mut store = RvfStore::open(&gutted).unwrap();
    let head: LiveHead = serde_json::from_slice(&stored(&store, LIVE_META_HEAD)).unwrap();
    store
        .set_file_metadata(live_chunk_key(head.slot, "chain", 0), MetadataValue::Null)
        .unwrap();
    store.close().unwrap();
    let err = LiveRvfWorld::open_or_create(&gutted, None).err().unwrap();
    assert!(
        err.to_string().contains("missing live world metadata"),
        "{err}"
    );
}

#[test]
fn edited_and_removed_records_fail_verification() {
    let dir = TempDir::new().unwrap();

    let path = dir.path().join("digest.rvf");
    populated(&path, None);
    assert!(verify_live_rvf_file(&path, None).unwrap().verified);
    tamper(&path, false, |s| {
        s["runs"]["wrun_a"]["status"] = json!("completed");
    });
    assert!(verify_error(&path).contains("digest"));
    assert!(LiveRvfWorld::open(&path, None).is_err());

    let path = dir.path().join("event.rvf");
    populated(&path, None);
    tamper(&path, true, |s| {
        s["events_by_run"]["wrun_a"][0]["eventData"]["input"] = json!("forged");
    });
    assert!(verify_error(&path).contains("no matching witness entry"));

    let path = dir.path().join("chunk.rvf");
    populated(&path, None);
    tamper(&path, true, |s| {
        s["streams"]["wrun_a::out"]["chunks"][0]["dataB64"] = json!("Zm9yZ2Vk");
    });
    assert!(verify_error(&path).contains("chunk 0"));

    let path = dir.path().join("reopened_stream.rvf");
    populated(&path, None);
    tamper(&path, true, |s| {
        s["streams"]["wrun_a::out"]["closed"] = json!(false);
    });
    assert!(verify_error(&path).contains("no matching record"));

    let path = dir.path().join("removed.rvf");
    populated(&path, None);
    tamper(&path, true, |s| {
        s["events_by_run"]["wrun_a"].as_array_mut().unwrap().pop();
    });
    assert!(verify_error(&path).contains("no matching record"));
}

#[test]
fn signed_world_rejects_edits_other_keys_and_keyless_writes() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("signed.rvf");
    let key = SigningKey::from_bytes(&[3u8; 32]);
    let other = SigningKey::from_bytes(&[4u8; 32]);
    populated(&path, Some(key.clone()));

    let report = verify_live_rvf_file(&path, Some(&key.verifying_key())).unwrap();
    assert!(report.signed);
    assert!(verify_live_rvf_file(&path, Some(&other.verifying_key())).is_err());
    assert!(LiveRvfWorld::open(&path, Some(other)).is_err());

    let mut reader = LiveRvfWorld::open(&path, None).unwrap();
    assert!(reader
        .stream_write("wrun_a", "more", "eA==".into())
        .is_err());
    assert!(reader.branch_cow(&dir.path().join("child.rvf")).is_err());
    assert!(!dir.path().join("child.rvf").exists());
    reader.close().unwrap();

    // Repairing the digest does not repair the signature.
    tamper(&path, true, |s| {
        s["runs"]["wrun_a"]["status"] = json!("completed");
    });
    assert!(verify_error(&path).contains("signature"));
}

#[test]
fn branch_never_overwrites_or_leaves_the_live_directory() {
    let dir = TempDir::new().unwrap();
    let outside = TempDir::new().unwrap();
    let path = dir.path().join("live.rvf");
    populated(&path, None);
    let mut world = LiveRvfWorld::open(&path, None).unwrap();

    let existing = dir.path().join("keep.rvf");
    std::fs::write(&existing, b"precious").unwrap();
    let victim = outside.path().join("victim.rvf");
    std::fs::write(&victim, b"precious").unwrap();

    for target in [existing.clone(), path.clone(), victim.clone()] {
        assert!(world.branch_cow(&target).is_err(), "{target:?}");
    }
    assert!(world.branch_cow(&outside.path().join("new.rvf")).is_err());
    assert!(world.branch_cow(&dir.path().join("notes.txt")).is_err());
    assert!(world.branch_cow(&dir.path().join("sub/new.rvf")).is_err());
    assert_eq!(std::fs::read(&existing).unwrap(), b"precious");
    assert_eq!(std::fs::read(&victim).unwrap(), b"precious");
    assert!(!outside.path().join("new.rvf").exists());
    assert!(!dir.path().join("sub").exists());

    #[cfg(unix)]
    {
        let link = dir.path().join("link.rvf");
        std::os::unix::fs::symlink(outside.path().join("absent.rvf"), &link).unwrap();
        assert!(world.branch_cow(&link).is_err());
        assert!(!outside.path().join("absent.rvf").exists());
    }

    let child = dir.path().join("child.rvf");
    world.branch_cow(&child).unwrap();
    assert!(world.verify_live().unwrap().verified);
    let child_report = verify_live_rvf_file(&child, None).unwrap();
    assert!(child_report.verified);
}

#[test]
fn huge_top_k_is_clamped() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("topk.rvf");
    let mut world = LiveRvfWorld::open_or_create(&path, None).unwrap();
    world.create_event(created("wrun_a", "needle")).unwrap();
    for engine in [
        SearchEngine::Hnsw,
        SearchEngine::RabitQ,
        SearchEngine::DiskAnn,
    ] {
        let hits = world
            .search("needle", engine, usize::MAX, None, None)
            .unwrap();
        assert_eq!(hits.len(), 1, "{engine:?}");
    }
}

#[test]
fn a_file_cut_off_inside_a_write_opens_to_the_previous_or_the_new_world() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("torn.rvf");
    populated(&path, None);
    let before = std::fs::metadata(&path).unwrap().len() as usize;
    let old_events;
    {
        let mut world = LiveRvfWorld::open(&path, None).unwrap();
        old_events = world.stats().event_count;
        world
            .create_event(event("wrun_a", "run_completed", None))
            .unwrap();
        world.close().unwrap();
    }
    let full = std::fs::read(&path).unwrap();

    let cut_path = dir.path().join("cut.rvf");
    let (mut old, mut new) = (0, 0);
    // Every 61st byte, then each of the last 200.
    let cuts = (before..full.len().saturating_sub(200))
        .step_by(61)
        .chain(full.len().saturating_sub(200)..=full.len());
    for cut in cuts {
        std::fs::write(&cut_path, &full[..cut]).unwrap();
        let mut world = LiveRvfWorld::open(&cut_path, None)
            .unwrap_or_else(|e| panic!("cut at {cut} of {}: {e}", full.len()));
        let events = world.stats().event_count;
        assert!(
            events == old_events || events == old_events + 1,
            "cut at {cut}: {events} events"
        );
        if events == old_events {
            old += 1;
        } else {
            new += 1;
        }
        // The torn tail must not stop the next write.
        world.create_event(created("wrun_b", "after")).unwrap();
        world.close().unwrap();
        let reopened = LiveRvfWorld::open(&cut_path, None).unwrap();
        assert!(reopened.verify_live().unwrap().verified, "cut at {cut}");
        assert!(reopened.get_run("wrun_b", None).is_ok(), "cut at {cut}");
    }
    assert!(old > 0 && new > 0, "old {old}, new {new}");
}

/// Every write stores a whole copy of the world; compaction drops the old ones.
#[test]
fn superseded_snapshots_are_compacted_away_without_losing_anything() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("w.rvf");
    let key = SigningKey::from_bytes(&[7u8; 32]);
    let mut world = LiveRvfWorld::open_or_create(&path, Some(key.clone())).unwrap();
    let floor = 256 * 1024;
    world.set_compaction_floor(floor);

    let size = || std::fs::metadata(&path).unwrap().len();
    let mut shrank = false;
    let mut before = size();
    for i in 0..60 {
        world
            .create_event(created(&format!("wrun_{i}"), "input"))
            .unwrap();
        shrank |= size() < before;
        before = size();
    }
    assert!(shrank, "the file only grew: {before} bytes");
    // 60 copies of a world this size would be many times the floor.
    assert!(before < 8 * floor, "{before} bytes");
    assert!(world.verify_live().unwrap().signed);
    world.close().unwrap();

    let mut reopened = LiveRvfWorld::open(&path, Some(key)).unwrap();
    assert_eq!(reopened.stats().run_count, 60);
    assert_eq!(reopened.verify_live().unwrap().event_count, 60);
    reopened
        .create_event(created("wrun_after", "input"))
        .unwrap();
}

#[test]
fn a_failed_compaction_keeps_the_write_and_refuses_the_next() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("w.rvf");
    let mut world = LiveRvfWorld::open_or_create(&path, None).unwrap();
    world.set_compaction_floor(0);
    // A directory where compaction writes its new file.
    let blocker = path.with_extension("rvf.compact.tmp");
    std::fs::create_dir(&blocker).unwrap();

    world.create_event(created("wrun_kept", "input")).unwrap();
    let err = world
        .create_event(created("wrun_refused", "input"))
        .unwrap_err();
    assert!(
        matches!(&err, LiveWorldError::Internal(m) if m.contains("compacting the store failed")),
        "{err:?}"
    );
    drop(world);
    std::fs::remove_dir(&blocker).unwrap();

    let reopened = LiveRvfWorld::open(&path, None).unwrap();
    assert!(reopened.get_run("wrun_kept", None).is_ok());
    assert!(reopened.get_run("wrun_refused", None).is_err());
}
