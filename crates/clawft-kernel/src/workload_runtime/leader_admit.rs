//! What the `leader` adapter checks before it loads or starts a leader: the
//! binary, the payload's environment and `run_as`, and the principal's home.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::leader::{LeaderRuntime, refuse};
use super::leader_fs::{check_home, check_trusted, private_dir};
use super::types::{LeaderPayload, RuntimeError};

impl LeaderRuntime {
    /// The uid whose files the daemon trusts besides root's.
    pub(super) fn daemon_uid(&self) -> Result<u32, RuntimeError> {
        if let Some(u) = self.cfg.daemon_uid {
            return Ok(u);
        }
        // The adapter creates `root` private, and only an owner (or root) can make
        // a directory private, so its owner is the daemon's user.
        private_dir(&self.cfg.root)?;
        std::fs::metadata(&self.cfg.root)
            .map(|m| m.uid())
            .map_err(|e| RuntimeError::Backend(format!("stat {}: {e}", self.cfg.root.display())))
    }

    /// Whether `real`, a canonical path, is one of the operator's allowed binaries.
    pub(super) fn is_allowlisted(&self, real: &Path) -> bool {
        self.cfg
            .allowed_binaries
            .iter()
            .any(|a| std::fs::canonicalize(a).is_ok_and(|a| a == real))
    }

    /// The binary must be on the allowlist, exist, be a regular file, be
    /// executable, and be one nobody but root and the daemon's user can replace.
    /// Returns the resolved path, which is what gets run, so a symlink swapped
    /// afterwards changes nothing.
    pub(super) fn check_binary(&self, p: &Path) -> Result<PathBuf, RuntimeError> {
        let shown = p.display();
        let real =
            std::fs::canonicalize(p).map_err(|e| refuse(format!("leader binary {shown}: {e}")))?;
        if !self.is_allowlisted(&real) {
            return Err(refuse(format!(
                "leader binary {shown} is not on this node's allowlist"
            )));
        }
        let meta =
            std::fs::metadata(&real).map_err(|e| refuse(format!("leader binary {shown}: {e}")))?;
        if !meta.is_file() {
            return Err(refuse(format!(
                "leader binary {shown} is not a regular file"
            )));
        }
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(refuse(format!("leader binary {shown} is not executable")));
        }
        check_trusted(&real, self.daemon_uid()?)
            .map_err(|why| refuse(format!("leader binary {shown}: {why}")))?;
        Ok(real)
    }

    /// What a payload may ask of this node besides its binary: no `run_as`, and
    /// only variables the operator allowed.
    pub(super) fn check_payload(&self, p: &LeaderPayload) -> Result<(), RuntimeError> {
        if self.cfg.run_as.is_some() {
            return Err(refuse(
                "run_as is not supported: the adapter does not hand its directories to another \
                 user, so a leader dropped to one could not write its home or bind its socket",
            ));
        }
        if let Some(n) = p
            .env_passthrough
            .iter()
            .find(|n| !self.cfg.env_allow.contains(n))
        {
            return Err(refuse(format!(
                "env_passthrough names {n}, which this node's env_allow does not list"
            )));
        }
        Ok(())
    }

    /// Create the instance directory and the home of `principal` and return the
    /// home's canonical path. The home is the principal's own `dir/home` unless the
    /// operator gave it another ([`LeaderConfig::with_home`]); the checks run on the
    /// path as written and again once symlinks are resolved.
    pub(super) fn resolve_home(
        &self,
        principal: &str,
        dir: &Path,
    ) -> Result<PathBuf, RuntimeError> {
        let root = &self.cfg.root;
        private_dir(root)?;
        private_dir(dir)?;
        let default_home = dir.join("home");
        let wanted = self.cfg.homes.get(principal).unwrap_or(&default_home);
        check_home(wanted, root, &default_home).map_err(refuse)?;
        private_dir(wanted)?;
        let resolve = |p: &Path| {
            std::fs::canonicalize(p)
                .map_err(|e| RuntimeError::Backend(format!("resolve {}: {e}", p.display())))
        };
        let home = resolve(wanted)?;
        check_home(&home, &resolve(root)?, &resolve(dir)?.join("home")).map_err(refuse)?;
        Ok(home)
    }
}
