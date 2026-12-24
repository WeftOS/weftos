//! The names this crate folds from the chain are ones replication refuses
//! (`clawft_kernel::chain::is_local_only`). A renamed constant fails here
//! instead of reopening the fold to a peer.

#![cfg(feature = "exochain")]

use clawft_kernel::chain::is_local_only;
use clawft_weave::client_store_snapshot::SNAPSHOT_KIND;
use clawft_weave::client_store_state::SOURCE;
use clawft_weave::project_boot_run::KIND_GENESIS;

#[test]
fn replication_refuses_what_the_daemon_folds() {
    assert!(is_local_only(SOURCE, SNAPSHOT_KIND, None));
    assert!(is_local_only(SOURCE, "store.client.gate.grant", None));
    assert!(is_local_only("project", KIND_GENESIS, None));
}
