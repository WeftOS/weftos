//! The names this crate folds from the chain are ones replication refuses
//! (`clawft_kernel::chain::is_local_only`). A renamed constant fails here
//! instead of reopening the fold to a peer.

#![cfg(all(unix, feature = "exochain"))]

mod common;

use clawft_kernel::chain::is_local_only;
use clawft_weave::client_store_snapshot::SNAPSHOT_KIND;
use clawft_weave::client_store_state::SOURCE;
use clawft_weave::project_boot_run::KIND_GENESIS;
use serde_json::json;

#[test]
fn replication_refuses_what_the_daemon_folds() {
    assert!(is_local_only(SOURCE, SNAPSHOT_KIND, None));
    assert!(is_local_only(SOURCE, "store.client.gate.grant", None));
    assert!(is_local_only("project", KIND_GENESIS, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn chain_append_refuses_what_the_daemon_folds() {
    let _serial = common::SERIAL.lock().await;
    let daemon = common::spawn().await;
    let append = |source: &'static str, kind: &'static str| {
        let params = json!({"source": source, "record": {
            "kind": kind, "entries": [], "hash_before": "", "hash_after": "", "ts": "",
        }});
        common::rpc(&daemon.sock, "chain.append", params, Some("admin"), None)
    };
    for (source, kind) in [(SOURCE, "store.client.gate.grant"), ("graphify", KIND_GENESIS)] {
        let reply = append(source, kind).await;
        assert_eq!(reply["ok"], false, "{source}/{kind}: {reply}");
    }
    let reply = append("agent.x", "agent.note").await;
    assert_eq!(reply["ok"], true, "control: an ordinary record is accepted: {reply}");
    let _ = daemon.shutdown.send(true);
}
