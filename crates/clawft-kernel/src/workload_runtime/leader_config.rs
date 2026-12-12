//! Configuration of the `leader` adapter.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

/// Where the adapter looks up an environment variable it is asked to forward.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What the adapter needs.
#[derive(Clone)]
pub struct LeaderConfig {
    /// Directory the per-principal instance directories are created under. Its
    /// parent is the runtime directory, which a leader's home may never be or
    /// contain.
    pub root: PathBuf,
    /// The binaries this node may run as a leader, by path. A body naming any
    /// other is refused: without this list any caller who may place a leader would
    /// choose what the daemon executes. Compared after symlinks are resolved.
    pub allowed_binaries: Vec<PathBuf>,
    /// Refused at load: the adapter does not hand its directories to another user
    /// (see the module docs). Kept so a config that asks for it fails loudly.
    pub(super) run_as: Option<(u32, u32)>,
    /// The only environment variable names a leader may be given. A body naming
    /// another is refused.
    pub(super) env_allow: Vec<String>,
    /// Operator-chosen homes, by principal.
    pub(super) homes: HashMap<String, PathBuf>,
    /// The uid the daemon runs as, for the binary ownership check. Unset: the
    /// owner of `root`, which the adapter creates private.
    pub(super) daemon_uid: Option<u32>,
    pub(super) env: EnvLookup,
}

impl LeaderConfig {
    /// A config under `root` that runs only `allowed_binaries`, forwarding
    /// nothing until [`Self::with_env_allow`] names variables.
    pub fn new(
        root: impl Into<PathBuf>,
        allowed_binaries: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        Self {
            root: root.into(),
            allowed_binaries: allowed_binaries.into_iter().collect(),
            run_as: None,
            env_allow: Vec::new(),
            homes: HashMap::new(),
            daemon_uid: None,
            env: Arc::new(|n| std::env::var(n).ok()),
        }
    }

    /// Ask for a drop to `(uid, gid)`. The adapter refuses every load while this
    /// is set; it exists so a configuration that wants it is told so.
    pub fn with_run_as(mut self, uid: u32, gid: u32) -> Self {
        self.run_as = Some((uid, gid));
        self
    }

    /// Read forwarded variables from `lookup` instead of the process environment.
    pub fn with_env_lookup(mut self, lookup: EnvLookup) -> Self {
        self.env = lookup;
        self
    }

    /// The variable names a leader may be given, from the operator's file.
    pub fn with_env_allow(mut self, names: impl IntoIterator<Item = String>) -> Self {
        self.env_allow = names.into_iter().collect();
        self
    }

    /// Give `principal` the home `home` instead of its directory under `root`.
    /// Only the operator's file calls this: a placed order has no home.
    pub fn with_home(mut self, principal: impl Into<String>, home: impl Into<PathBuf>) -> Self {
        self.homes.insert(principal.into(), home.into());
        self
    }

    /// The uid the daemon runs as: root and this user may own the binary.
    pub fn with_daemon_uid(mut self, uid: u32) -> Self {
        self.daemon_uid = Some(uid);
        self
    }
}
