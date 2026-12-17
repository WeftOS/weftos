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
//! owner's approver keys are read from `<runtime>/approvers.json`, which only
//! the owner edits.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use clawft_types::mesh_bot::ApproverSet;
use serde_json::Value;

pub mod directory;
pub mod gate;
pub mod grants;
pub mod identity;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod gate_tests;

pub use directory::{BotDirectory, MeshDirectory, NodeListing, merge_mesh};
pub use gate::BotGrantGate;
pub use grants::{GrantError, GrantRegistry};
pub use identity::{BotIdentity, BotKeyStore, IdentityError};

/// Chain source of every mesh-bot event.
pub const CHAIN_SOURCE: &str = "mesh_bot";
/// Directory under the runtime dir.
pub const BOTS_DIR: &str = "bots";
/// The owner's approver keys, under the runtime dir.
pub const APPROVERS_FILE: &str = "approvers.json";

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

/// What `approvers.json` says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproversFile {
    /// No file: approvals stay open (pre-Phase-A behaviour).
    Absent,
    /// A valid set.
    Set(Arc<ApproverSet>),
    /// The file exists but cannot be used. Callers fail closed: an empty
    /// set, so no signed approval verifies.
    Unusable(String),
}

/// Read `<runtime>/approvers.json`.
pub fn load_approvers(runtime_dir: &Path) -> ApproversFile {
    let path = runtime_dir.join(APPROVERS_FILE);
    match std::fs::read(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ApproversFile::Absent,
        Err(e) => ApproversFile::Unusable(format!("{}: {e}", path.display())),
        Ok(b) => match serde_json::from_slice::<ApproverSet>(&b) {
            Err(e) => ApproversFile::Unusable(format!("{}: {e}", path.display())),
            Ok(set) => match validate_approvers(&set) {
                Ok(()) => ApproversFile::Set(Arc::new(set)),
                Err(e) => ApproversFile::Unusable(format!("{}: {e}", path.display())),
            },
        },
    }
}

fn validate_approvers(set: &ApproverSet) -> Result<(), String> {
    if set.is_empty() {
        return Err("no approver keys".into());
    }
    for (id, e) in &set.approvers {
        let pk: [u8; 32] = clawft_types::project::canon::hex_decode(&e.pubkey)
            .ok_or_else(|| format!("approver {id}: pubkey is not 64 lowercase hex"))?;
        if clawft_types::project::cert::key_id(&pk) != *id {
            return Err(format!("approver {id}: key id does not match its pubkey"));
        }
    }
    Ok(())
}
