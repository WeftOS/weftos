//! Shared harness for the kernel integration tests that boot a full kernel.
//!
//! `Kernel::boot` resolves its runtime files (node key, cluster peers, apps,
//! overlay, revoked hosts) through `RuntimePaths::resolve()`: `$WEFTOS_RUNTIME_DIR`,
//! else a project found by walking up from the cwd, else the user's
//! `~/.weftos` / `~/.clawft`. An isolated chain in the kernel config does not
//! change that. Without a pin a plain `cargo test` therefore either trips the
//! runtime-root guard (a debug build) or writes into a real runtime dir (any
//! build where the guard is off). Call [`isolate_runtime_root`] first in every
//! test that boots a kernel.
//!
//! The pin is `set_user_profile_at`, the resolver's own safe test seam: no
//! environment mutation. `HOME` is left alone because nothing these tests boot
//! reads it once the root and the chain are explicit (the default-chain path
//! that consults the home is bypassed by each config's isolated chain).

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::OnceLock;

static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Pin `RuntimePaths::resolve()` to one throwaway directory for this test
/// process and return it. Idempotent: the first caller pins it, concurrent
/// callers block until that is done, later callers get the same path.
pub fn isolate_runtime_root() -> &'static PathBuf {
    ROOT.get_or_init(|| {
        let root = tempfile::tempdir().expect("temp runtime root").keep();
        clawft_types::runtime_paths::set_user_profile_at(&root);
        root
    })
}
