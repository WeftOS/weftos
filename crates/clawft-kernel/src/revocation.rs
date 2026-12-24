//! Persistent host revocation (ban list).
//!
//! Stores a JSON file at `RuntimePaths::revoked_hosts()` containing
//! hosts that have been banned from joining the mesh. The ban list is
//! loaded at kernel boot and checked during mesh peer handshake.
//!
//! The list also revokes package ids, signer keys and artifact hashes
//! (ADR-099 section 7); see [`RevocationKind`] and
//! [`RevocationList::revoke_subject`]. Those persist in a sibling file.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::{debug, error, info, warn};

mod subjects;
#[cfg(test)]
mod subjects_tests;
pub use subjects::{
    AUDIT_REVOKE_KIND, AUDIT_UNREVOKE_KIND, AuditSink, MAX_PACKAGE_ID_LEN, RevocationError,
    RevocationKind, RevokedSubject, SUBJECTS_FILE_NAME,
};

/// A single revocation entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokedHost {
    /// The host/node ID that was revoked.
    pub host_id: String,
    /// Unix timestamp (seconds) when the revocation was recorded.
    pub revoked_at: u64,
    /// Human-readable reason for revocation.
    pub reason: String,
}

/// Persistent host revocation manager.
///
/// Thread-safe via internal `Mutex`. Reads and writes a JSON file
/// on disk so that bans survive kernel restarts.
pub struct RevocationList {
    inner: Mutex<RevocationInner>,
    /// Where every subject revocation and un-revocation is recorded (the
    /// kernel chain, set at boot). Held here so no caller can skip it.
    audit: std::sync::OnceLock<AuditSink>,
    /// Bumped on every subject change (see `generation`).
    generation: std::sync::atomic::AtomicU64,
    /// Called with the host id after a host is newly revoked.
    on_host_revoked: std::sync::OnceLock<HostRevokedHook>,
}

/// A callback run when a host is newly revoked
/// ([`RevocationList::on_host_revoked`]).
pub type HostRevokedHook = Box<dyn Fn(&str) + Send + Sync>;

struct RevocationInner {
    hosts: Vec<RevokedHost>,
    /// Why the ban list on disk could not be read. While set, every host is
    /// revoked and the file is left as it is.
    hosts_unreadable: Option<String>,
    path: PathBuf,
    subjects: subjects::SubjectState,
}

impl RevocationList {
    /// Create a new empty revocation list that persists to `path`.
    pub fn new(path: PathBuf) -> Self {
        Self {
            inner: Mutex::new(RevocationInner {
                hosts: Vec::new(),
                hosts_unreadable: None,
                subjects: subjects::SubjectState::empty(&path),
                path,
            }),
            audit: std::sync::OnceLock::new(),
            generation: std::sync::atomic::AtomicU64::new(0),
            on_host_revoked: std::sync::OnceLock::new(),
        }
    }

    /// Load the ban list from disk. A missing file is an empty list.
    ///
    /// A file that exists but cannot be read or parsed revokes every host
    /// until it is repaired or removed: the bans it holds are unknown. See
    /// [`RevocationList::hosts_error`].
    pub fn load(path: PathBuf) -> Self {
        let (hosts, hosts_unreadable) = match read_hosts(&path) {
            Ok(list) => (list, None),
            Err(why) => {
                error!(error = %why, path = %path.display(), "host ban list is unreadable; refusing every host until it is repaired or removed");
                (Vec::new(), Some(why))
            }
        };

        Self {
            inner: Mutex::new(RevocationInner {
                hosts,
                hosts_unreadable,
                subjects: subjects::SubjectState::load(&path),
                path,
            }),
            audit: std::sync::OnceLock::new(),
            generation: std::sync::atomic::AtomicU64::new(0),
            on_host_revoked: std::sync::OnceLock::new(),
        }
    }

    /// Run `hook` with the host id each time a host is newly revoked (after
    /// the ban is recorded and the list lock is released). One hook per
    /// list; a second call returns the hook back unused.
    ///
    /// The kernel uses this to drop a revoked node from the node registry
    /// ([`crate::node_registry::NodeRegistry::follow_revocations`]).
    pub fn on_host_revoked(
        &self,
        hook: impl Fn(&str) + Send + Sync + 'static,
    ) -> Result<(), HostRevokedHook> {
        self.on_host_revoked.set(Box::new(hook))
    }

    /// Revoke a host. Adds to the ban list and persists to disk.
    ///
    /// Returns `true` if newly added, `false` if already revoked (which every
    /// host is while the list is unreadable).
    pub fn revoke_host(&self, host_id: &str, reason: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.hosts_unreadable.is_some() || inner.hosts.iter().any(|h| h.host_id == host_id) {
            return false;
        }

        let entry = RevokedHost {
            host_id: host_id.to_owned(),
            revoked_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            reason: reason.to_owned(),
        };
        inner.hosts.push(entry);
        Self::save_inner(&inner);
        drop(inner);
        info!(host_id, reason, "host revoked");
        if let Some(hook) = self.on_host_revoked.get() {
            hook(host_id);
        }
        true
    }

    /// Check whether a host is currently revoked.
    pub fn is_revoked(&self, host_id: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.hosts_unreadable.is_some() || inner.hosts.iter().any(|h| h.host_id == host_id)
    }

    /// Why the ban list on disk could not be read, when it could not.
    pub fn hosts_error(&self) -> Option<String> {
        self.inner.lock().unwrap().hosts_unreadable.clone()
    }

    /// List all revoked hosts.
    pub fn list_revoked(&self) -> Vec<RevokedHost> {
        let inner = self.inner.lock().unwrap();
        inner.hosts.clone()
    }

    /// Remove a host from the ban list. Returns `true` if it was present.
    pub fn unrevoke_host(&self, host_id: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let before = inner.hosts.len();
        inner.hosts.retain(|h| h.host_id != host_id);
        let removed = inner.hosts.len() < before;
        if removed {
            Self::save_inner(&inner);
            info!(host_id, "host unrevoked");
        }
        removed
    }

    /// Return the number of revoked hosts.
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap().hosts.len()
    }

    /// Check if the revocation list is empty.
    pub fn is_empty(&self) -> bool {
        self.inner.lock().unwrap().hosts.is_empty()
    }

    /// Get the file path used for persistence.
    pub fn path(&self) -> PathBuf {
        self.inner.lock().unwrap().path.clone()
    }

    /// Replace the file on disk with the current list. Only reached after a
    /// change, and an unreadable list never changes.
    fn save_inner(inner: &RevocationInner) {
        if let Some(parent) = inner.path.parent()
            && let Err(e) = std::fs::create_dir_all(parent)
        {
            warn!(error = %e, "failed to create revocation dir");
            return;
        }
        match serde_json::to_string_pretty(&inner.hosts) {
            Ok(json) => {
                if let Err(e) = weftos_fsutil::write_atomic(&inner.path, json.as_bytes()) {
                    warn!(error = %e, path = %inner.path.display(), "failed to write revocation file");
                }
            }
            Err(e) => {
                warn!(error = %e, "failed to serialize revocation list");
            }
        }
    }
}

/// The bans on disk at `path`; a missing file holds none.
fn read_hosts(path: &Path) -> Result<Vec<RevokedHost>, String> {
    let data = match std::fs::read_to_string(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            debug!(path = %path.display(), "no revocation file found, starting empty");
            return Ok(Vec::new());
        }
        Err(e) => return Err(e.to_string()),
    };
    let list: Vec<RevokedHost> = serde_json::from_str(&data).map_err(|e| e.to_string())?;
    info!(count = list.len(), path = %path.display(), "loaded host revocation list");
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revoke_and_check() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let list = RevocationList::new(path);

        assert!(!list.is_revoked("host-1"));
        assert!(list.revoke_host("host-1", "misbehaving"));
        assert!(list.is_revoked("host-1"));
        assert_eq!(list.len(), 1);

        // Duplicate revoke returns false
        assert!(!list.revoke_host("host-1", "second attempt"));
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn unrevoke() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let list = RevocationList::new(path);

        list.revoke_host("host-1", "test");
        assert!(list.unrevoke_host("host-1"));
        assert!(!list.is_revoked("host-1"));
        assert!(list.is_empty());

        // Unrevoke nonexistent returns false
        assert!(!list.unrevoke_host("host-1"));
    }

    #[test]
    fn persistence_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");

        // Write with first instance
        {
            let list = RevocationList::new(path.clone());
            list.revoke_host("host-1", "reason-a");
            list.revoke_host("host-2", "reason-b");
        }

        // Load with second instance
        let list = RevocationList::load(path);
        assert_eq!(list.len(), 2);
        assert!(list.is_revoked("host-1"));
        assert!(list.is_revoked("host-2"));
        assert!(!list.is_revoked("host-3"));
    }

    #[test]
    fn load_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nonexistent.json");
        let list = RevocationList::load(path);
        assert!(list.is_empty());
    }

    /// A damaged ban list must not read as "nobody is banned".
    #[test]
    fn a_damaged_ban_list_refuses_every_host_and_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bad.json");
        for damaged in ["not valid json{{{", ""] {
            std::fs::write(&path, damaged).unwrap();
            let list = RevocationList::load(path.clone());
            assert!(list.hosts_error().is_some(), "{damaged:?}");
            assert!(list.is_revoked("any-host"), "{damaged:?}");

            // Changing the list must not replace the file with one that has
            // lost the entries it could not read.
            list.revoke_host("host-1", "banned");
            list.unrevoke_host("host-1");
            assert!(list.is_revoked("host-1"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), damaged);
        }
    }

    /// The file is replaced whole, so an interrupted write leaves the old one.
    #[cfg(unix)]
    #[test]
    fn the_ban_list_is_replaced_not_rewritten() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let list = RevocationList::new(path.clone());
        list.revoke_host("host-1", "first");
        let before = std::fs::metadata(&path).unwrap().ino();
        list.revoke_host("host-2", "second");
        assert_ne!(std::fs::metadata(&path).unwrap().ino(), before);
        assert_eq!(RevocationList::load(path).len(), 2);
    }

    #[test]
    fn list_revoked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("revoked.json");
        let list = RevocationList::new(path);

        list.revoke_host("a", "reason-a");
        list.revoke_host("b", "reason-b");

        let entries = list.list_revoked();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].host_id, "a");
        assert_eq!(entries[1].host_id, "b");
    }
}
