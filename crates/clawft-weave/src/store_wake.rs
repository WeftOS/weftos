//! The daemon's wake sink for the L1 follower view (ADR-126 §4a, owner answers on ADR-131).
//!
//! `store_ingest` tells a [`WakeSink`] about every bucket notification that concerns one of this
//! daemon's stores. [`RegistryWakeSink`] keeps the ones that touch a worktree registry entry (or its
//! signature object), turns them into slug hints with `weftos_store::wake::registry_hints`, and
//! queues them on a bounded channel for the follower loop (`WakeRx::next_poll`). It does no I/O and
//! never blocks the receiver: a full queue drops the event, which is fine because a wake-up is only a
//! hint and the 30-60 s poll is the source of truth.
//!
//! Not here: the hop to other devices over the mesh relay. A relay publisher reads the same `WakeRx`.

use weftos_store::wake::{WakeTx, registry_hints};

use crate::store_ingest::WakeSink;

/// Queues registry hints from bucket notifications.
pub struct RegistryWakeSink {
    tx: WakeTx,
}

impl RegistryWakeSink {
    pub fn new(tx: WakeTx) -> Self {
        Self { tx }
    }
}

impl WakeSink for RegistryWakeSink {
    /// `bucket` is the bucket of one of this daemon's stores; only that bucket's registry keys count.
    fn notified(&self, store: &str, bucket: &str, body: &str) {
        self.tx.send(store, registry_hints(body, bucket));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use weftos_store::wake::{Hint, PollReason, Waker, wake_channel};

    use super::*;

    fn body(bucket: &str, key: &str, event: &str) -> String {
        format!(
            r#"{{"EventName":"{event}","Key":"{bucket}/{key}","Records":[{{"eventName":"{event}","s3":{{"bucket":{{"name":"{bucket}"}},"object":{{"key":"{}","size":9}}}}}}]}}"#,
            key.replace('/', "%2F")
        )
    }

    #[test]
    fn only_registry_keys_of_the_stores_own_bucket_wake_the_follower() {
        let (tx, rx) = wake_channel(8);
        let sink: Arc<dyn WakeSink> = Arc::new(RegistryWakeSink::new(tx.clone()));
        sink.notified("weftos://p", "p-1", &body("p-1", "docs/plan.md", "s3:ObjectCreated:Put"));
        sink.notified("weftos://p", "p-1", &body("p-1", "worktrees/feat-a.json", "s3:ObjectAccessed:Get"));
        sink.notified("weftos://p", "p-1", &body("p-2", "worktrees/feat-a.json", "s3:ObjectCreated:Put"));
        assert_eq!(tx.dropped(), 0, "ignored notifications are not queued, so none are dropped");
        sink.notified("weftos://p", "p-1", &body("p-1", "worktrees/feat-a.json", "s3:ObjectCreated:Put"));
        sink.notified("weftos://p", "p-1", &body("p-1", "worktrees.sig/feat-a.json", "s3:ObjectCreated:Put"));
        sink.notified("weftos://p", "p-1", &body("p-1", "worktrees/feat-b.json", "s3:ObjectRemoved:Delete"));
        let t0 = std::time::Instant::now();
        let clock = move || t0.elapsed().as_millis() as u64;
        let mut w = Waker::new(10, 5_000, clock());
        assert_eq!(
            rx.next_poll(&mut w, &clock),
            PollReason::Hinted(vec![Hint { slug: "feat-a".into(), removed: false }, Hint { slug: "feat-b".into(), removed: true }]),
            "the entry and its signature object are one hint; the removal is its own"
        );
        assert!(clock() < 1_000, "woken by the hint, not the fallback");
    }
}
