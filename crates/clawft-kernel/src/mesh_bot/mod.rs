//! Mesh bots, Phase A (PDR `docs/grok-build-fork/pdr-mesh-bots.md` section
//! 9; design note `docs/grok-build-fork/phase-a-design.md`).
//!
//! - [`identity`]: durable per-bot Ed25519 keys (MB-3).
//! - [`grants`]: grant sets bound to a bot key, three standing-approval
//!   classes, expiry, chained changes (MB-16, MB-17).
//! - [`gate`]: the grants in front of the governance gate.
//! - [`directory`]: this node's bots and the merged mesh view (MB-1).
//!
//! Every on-disk file lives under `<runtime>/bots/` with mode 0600. The
//! owner's approver keys are NOT in the runtime dir (bots can reach that): they
//! are read from an owner-only directory, see [`approvers`].

use std::path::{Path, PathBuf};

use serde_json::Value;

pub mod approvers;
pub mod directory;
pub mod gate;
pub mod grants;
pub mod identity;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod approvers_tests;
#[cfg(test)]
mod gate_tests;

pub use approvers::{
    APPROVERS_DIR, APPROVERS_DIR_ENV, APPROVERS_FILE, ApproversFile, approvers_dir,
    install_approvers, legacy_location_notice, load_approvers, load_approvers_at,
    process_approvers_dir, warn_legacy_location_once,
};
pub use directory::{BotDirectory, MeshDirectory, NodeListing, merge_mesh};
pub use gate::BotGrantGate;
pub use grants::{GrantError, GrantRegistry};
pub use identity::{BotIdentity, BotKeyStore, IdentityError};

/// Chain source of every mesh-bot event.
pub const CHAIN_SOURCE: &str = "mesh_bot";
/// Directory under the runtime dir.
pub const BOTS_DIR: &str = "bots";

/// `<runtime>/bots`.
pub fn bots_dir(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join(BOTS_DIR)
}

/// Where mesh-bot events are recorded (the chain in a daemon, a vector in
/// tests).
pub trait BotJournal: Send + Sync {
    /// Record one event.
    fn record(&self, kind: &str, payload: Value);
}

/// Records nothing.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoJournal;

impl BotJournal for NoJournal {
    fn record(&self, _kind: &str, _payload: Value) {}
}

#[cfg(feature = "exochain")]
impl BotJournal for crate::chain::ChainManager {
    fn record(&self, kind: &str, payload: Value) {
        self.append(CHAIN_SOURCE, kind, Some(payload));
    }
}
