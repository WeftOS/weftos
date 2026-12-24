//! A daemon must be able to read its own write-ahead log back.
//!
//! The log stores events as JSON and replay recomputes each payload hash from
//! the parsed value, so every `f64` has to parse to exactly the value that was
//! written. That needs `serde_json`'s `float_roundtrip` feature.
#![cfg(feature = "exochain")]

use std::time::Duration;

use clawft_kernel::ChainManager;
use serde_json::json;

#[test]
fn float_payloads_survive_a_restart_from_the_log() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (wal, rvf) = (dir.path().join("chain.wal"), dir.path().join("chain.rvf"));

    let before = ChainManager::new(7, 0);
    before.attach_wal(&wal, &rvf, None).expect("log attaches");
    let mut last = 0;
    // A Weyl sequence over [0, 1): ordinary scores. Without the feature about
    // one in ten of these parses one step off.
    for i in 1..=500_u32 {
        let score = (f64::from(i) * 0.618_033_988_749_894_9).fract();
        let payload = json!({ "effect_magnitude": score });
        last = before.append("governance", "governance.permit", Some(payload)).sequence;
    }
    before
        .wait_durable(last, Duration::from_secs(30))
        .expect("events reach disk");
    drop(before);

    let after = ChainManager::new(7, 0);
    after
        .attach_wal(&wal, &rvf, None)
        .expect("the node reads its own log back");
    assert_eq!(after.head_sequence(), last, "every event is replayed");
}
