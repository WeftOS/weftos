//! Bot directory (MB-1): this node's bots, persisted, plus the merge of
//! several nodes' listings into one mesh view.
//!
//! A node owns the records of the bots it hosts. The mesh view is built by
//! asking each node (`mesh.bot.list` on the signed `workload.ctl` wire) and
//! merging with [`merge_mesh`]: every node block says when it was fetched
//! and whether it answered, and a node that did not answer is named with its
//! error and contributes no bots, so stale values are never shown as
//! current (R13-3).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use clawft_types::mesh_bot::{BotRecord, BotState, BotUri};
use serde::{Deserialize, Serialize};

use crate::parent_policy::write_atomic_0600;

/// Persisted file name.
pub const DIRECTORY_FILE: &str = "directory.json";
/// Most bots one node lists.
pub const MAX_BOTS_PER_NODE: usize = 1024;

/// This node's bots.
pub struct BotDirectory {
    path: PathBuf,
    bots: Mutex<BTreeMap<String, BotRecord>>,
}

impl std::fmt::Debug for BotDirectory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotDirectory")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl BotDirectory {
    /// Open `<dir>/directory.json`. Records loaded from disk that claim to be
    /// alive are marked `dead` until their host re-registers them: after a
    /// daemon restart nothing is running until proven otherwise.
    pub fn open(dir: &Path) -> Result<Self, String> {
        let path = dir.join(DIRECTORY_FILE);
        let mut bots: BTreeMap<String, BotRecord> = match std::fs::read(&path) {
            Ok(b) => {
                serde_json::from_slice(&b).map_err(|e| format!("bot directory corrupt: {e}"))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(format!("bot directory: {e}")),
        };
        for r in bots.values_mut() {
            if r.state != BotState::Dead {
                r.state = BotState::Dead;
                r.reason = Some("daemon restarted; not re-registered yet".into());
                r.pid = None;
            }
        }
        Ok(Self {
            path,
            bots: Mutex::new(bots),
        })
    }

    fn save(&self, map: &BTreeMap<String, BotRecord>) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(map).map_err(|e| e.to_string())?;
        write_atomic_0600(&self.path, &bytes).map_err(|e| format!("bot directory: {e}"))
    }

    /// Insert or replace a record.
    pub fn upsert(&self, rec: BotRecord) -> Result<(), String> {
        let mut map = self
            .bots
            .lock()
            .map_err(|_| "bot directory lock poisoned")?;
        if !map.contains_key(rec.uri.as_str()) && map.len() >= MAX_BOTS_PER_NODE {
            return Err(format!("this node already lists {MAX_BOTS_PER_NODE} bots"));
        }
        map.insert(rec.uri.to_string(), rec);
        self.save(&map)
    }

    /// Change one bot's state.
    pub fn set_state(
        &self,
        uri: &BotUri,
        state: BotState,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let mut map = self
            .bots
            .lock()
            .map_err(|_| "bot directory lock poisoned")?;
        let rec = map
            .get_mut(uri.as_str())
            .ok_or_else(|| format!("no bot {uri} on this node"))?;
        rec.state = state;
        rec.reason = reason;
        rec.last_heartbeat = now;
        if state == BotState::Dead {
            rec.pid = None;
        }
        self.save(&map)
    }

    /// Mark every live record whose PID `alive` reports gone as `dead` (the
    /// supervisor's process table is the truth). Returns how many changed.
    pub fn reconcile(&self, alive: impl Fn(u64) -> bool, now: DateTime<Utc>) -> usize {
        let Ok(mut map) = self.bots.lock() else {
            return 0;
        };
        let mut n = 0;
        for r in map.values_mut() {
            if r.state == BotState::Dead {
                continue;
            }
            match r.pid {
                Some(pid) if alive(pid) => r.last_heartbeat = now,
                _ => {
                    r.state = BotState::Dead;
                    r.reason = Some("process is gone".into());
                    r.pid = None;
                    n += 1;
                }
            }
        }
        if n > 0 {
            let _ = self.save(&map);
        }
        n
    }

    /// One bot.
    pub fn lookup(&self, uri: &BotUri) -> Option<BotRecord> {
        self.bots.lock().ok()?.get(uri.as_str()).cloned()
    }

    /// Every bot on this node.
    pub fn list(&self) -> Vec<BotRecord> {
        self.bots
            .lock()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default()
    }
}

/// One node's answer in a mesh listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeListing {
    /// Node id.
    pub node_id: String,
    /// When this listing was taken.
    pub fetched_at: DateTime<Utc>,
    /// Whether the node answered.
    pub reachable: bool,
    /// Why not, when it did not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Its bots (empty when unreachable: never stale values).
    #[serde(default)]
    pub bots: Vec<BotRecord>,
}

impl NodeListing {
    /// A node that answered.
    pub fn answered(node_id: &str, bots: Vec<BotRecord>, now: DateTime<Utc>) -> Self {
        Self {
            node_id: node_id.to_string(),
            fetched_at: now,
            reachable: true,
            error: None,
            bots,
        }
    }

    /// A node that did not.
    pub fn unreachable(node_id: &str, error: &str, now: DateTime<Utc>) -> Self {
        Self {
            node_id: node_id.to_string(),
            fetched_at: now,
            reachable: false,
            error: Some(error.chars().take(256).collect()),
            bots: Vec::new(),
        }
    }
}

/// The merged mesh view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeshDirectory {
    /// Per-node blocks, by node id.
    pub nodes: Vec<NodeListing>,
    /// Every bot from a reachable node, by URI. A URI listed by two nodes
    /// keeps the most recent heartbeat and is reported in `conflicts`.
    pub bots: Vec<BotRecord>,
    /// URIs claimed by more than one node.
    #[serde(default)]
    pub conflicts: Vec<String>,
}

/// Merge node listings. A bot a node lists under another node id is dropped
/// (a node speaks only for its own bots).
pub fn merge_mesh(listings: Vec<NodeListing>) -> MeshDirectory {
    let mut by_uri: BTreeMap<String, BotRecord> = BTreeMap::new();
    let mut conflicts = Vec::new();
    let mut nodes = listings;
    nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    for n in nodes.iter().filter(|n| n.reachable) {
        for b in n.bots.iter().filter(|b| b.node_id == n.node_id) {
            match by_uri.get(b.uri.as_str()) {
                Some(prev) if prev.node_id != b.node_id => {
                    if !conflicts.contains(&b.uri.to_string()) {
                        conflicts.push(b.uri.to_string());
                    }
                    if b.last_heartbeat > prev.last_heartbeat {
                        by_uri.insert(b.uri.to_string(), b.clone());
                    }
                }
                _ => {
                    by_uri.insert(b.uri.to_string(), b.clone());
                }
            }
        }
    }
    MeshDirectory {
        nodes,
        bots: by_uri.into_values().collect(),
        conflicts,
    }
}
