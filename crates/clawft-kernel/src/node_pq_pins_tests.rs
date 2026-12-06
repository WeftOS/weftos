//! ADR-133 pin store internals: reservation, off-lock writes, rollback and
//! the file's hardening.

use std::time::{Duration, Instant};

use super::*;
use crate::node_pq::{MlDsa65SigningKey, sign_binding};
use clawft_substrate::signed::weftos_substrate_envelope::ed25519_dalek::SigningKey;

const T0: u64 = 1_800_000_000_000;

fn binding(seed: u8, ml_seed: u8) -> VerifiedPqBinding {
    let ed = SigningKey::from_bytes(&[seed; 32]);
    let ml = MlDsa65SigningKey::from_seed(&[ml_seed; 32]);
    let sig = sign_binding(&ed, &ml, b"s").expect("sign binding");
    VerifiedPqBinding::verify(&ed.verifying_key().to_bytes(), ml.verifying_key().clone(), b"s", &sig)
        .expect("binding verifies")
}

/// Poll `cond` for up to five seconds.
fn wait_for(cond: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !cond() {
        assert!(Instant::now() < until, "condition not reached in 5 s");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_reservation_refuses_a_rival_while_the_write_is_in_flight() {
    let dir = tempfile::tempdir().unwrap();
    let pins = PqPins::load(dir.path().join(NODE_PQ_PINS_FILE)).unwrap();
    let first = binding(1, 1);
    let rival = binding(1, 2);
    let id = first.node_id();

    // Hold the writer: the pin below reserves, then waits to write.
    let writer = pins.inner.writer.lock().unwrap();
    let racer = {
        let pins = pins.clone();
        let first = first.clone();
        std::thread::spawn(move || pins.pin(&first, PinSource::Admission, T0))
    };
    wait_for(|| pins.get(&id).is_some());

    // The store lock is free while the write waits: checks run, and the
    // reservation already refuses a different key.
    assert_eq!(
        pins.check(&id, rival.ed25519(), Some(rival.ml_dsa65())),
        Err(PinError::Mismatch)
    );
    assert_eq!(pins.pin(&rival, PinSource::Admission, T0), Err(PinError::Mismatch));
    // The same key is not admitted on the strength of a write that may still
    // roll back: it is told to retry.
    assert_eq!(pins.pin(&first, PinSource::Admission, T0), Err(PinError::Pending));
    assert!(!dir.path().join(NODE_PQ_PINS_FILE).exists(), "nothing written yet");

    drop(writer);
    assert_eq!(racer.join().unwrap(), Ok(PinOutcome::Pinned));
    assert_eq!(pins.pin(&first, PinSource::Admission, T0), Ok(PinOutcome::AlreadyPinned));
    let reloaded = PqPins::load(dir.path().join(NODE_PQ_PINS_FILE)).unwrap();
    assert_eq!(reloaded.get(&id).unwrap().ml_dsa65, *first.ml_dsa65());
}

#[test]
fn a_failed_write_rolls_the_reservation_back() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("blocked");
    let pins = PqPins::load(blocked.join(NODE_PQ_PINS_FILE)).unwrap();
    // A regular file where the store's directory should be.
    std::fs::write(&blocked, b"not a directory").unwrap();

    let b = binding(1, 1);
    assert!(matches!(pins.pin(&b, PinSource::Admission, T0), Err(PinError::Persist(_))));
    assert!(pins.get(&b.node_id()).is_none(), "rolled back");
    assert!(pins.is_empty());

    // Once the directory can be made, the same node pins normally.
    std::fs::remove_file(&blocked).unwrap();
    assert_eq!(pins.pin(&b, PinSource::Admission, T0), Ok(PinOutcome::Pinned));
}

#[test]
fn a_failed_rotation_write_keeps_the_old_pin() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let path = store_dir.join(NODE_PQ_PINS_FILE);
    let pins = PqPins::load(&path).unwrap();
    let ed = SigningKey::from_bytes(&[1; 32]);
    let b = binding(1, 1);
    pins.pin(&b, PinSource::Admission, T0).unwrap();

    std::fs::remove_dir_all(&store_dir).unwrap();
    std::fs::write(&store_dir, b"not a directory").unwrap();
    let old = MlDsa65SigningKey::from_seed(&[1; 32]);
    let new = MlDsa65SigningKey::from_seed(&[2; 32]);
    let rot = crate::node_pq::PqRotation::sign(&ed, &old, &new, 1).unwrap().verify().unwrap();
    assert!(matches!(pins.rotate(&rot, T0), Err(PinError::Persist(_))));
    let pin = pins.get(&b.node_id()).unwrap();
    assert_eq!((pin.ml_dsa65, pin.epoch), (old.verifying_key().clone(), 0));
}

#[tokio::test]
async fn pin_async_writes_off_the_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    let pins = PqPins::load(&path).unwrap();
    let b = binding(3, 3);
    assert_eq!(pins.pin_async(&b, PinSource::Admission, T0).await, Ok(PinOutcome::Pinned));
    assert_eq!(pins.pin_async(&b, PinSource::Admission, T0).await, Ok(PinOutcome::AlreadyPinned));
    assert_eq!(PqPins::load(&path).unwrap().len(), 1);
}

#[cfg(unix)]
#[test]
fn the_temporary_file_never_follows_a_planted_symlink() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    let victim = dir.path().join("victim");
    std::fs::write(&victim, b"keep me").unwrap();
    std::os::unix::fs::symlink(&victim, path.with_extension("json.tmp")).unwrap();

    let pins = PqPins::load(&path).unwrap();
    pins.pin(&binding(1, 1), PinSource::Admission, T0).unwrap();
    assert_eq!(std::fs::read(&victim).unwrap(), b"keep me");
    assert!(!path.with_extension("json.tmp").exists());
    let meta = std::fs::symlink_metadata(&path).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_file_over_the_cap_refuses_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    let entry = serde_json::json!({
        "ed25519": "00", "ml_dsa65": "", "pinned_at_ms": 0, "source": "admission",
    });
    let pins: serde_json::Map<String, serde_json::Value> =
        (0..=MAX_PINS).map(|i| (format!("{i:032x}"), entry.clone())).collect();
    let body = serde_json::json!({ "version": 1, "pins": pins });
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    let err = PqPins::load(&path).unwrap_err();
    assert!(err.to_string().contains("more than"), "{err}");
}
