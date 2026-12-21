//! The owner's approver keys: where they live and how they are read.
//!
//! The file is `<approvers dir>/approvers.json`, an [`ApproverSet`] (public
//! keys only). The directory is outside the runtime dir, which bots and
//! sandboxed agents can read and write, so an agent with file tools cannot
//! plant a key of its own:
//!
//! 1. `$WEFTOS_APPROVERS_DIR` when set and non-blank (tests, isolated runs);
//! 2. else `<home>/.weftos/approvers`.
//!
//! The directory is mode 0700 and the file 0600 ([`install_approvers`] makes
//! them so). A file there that others can write, or that is a symlink, is
//! refused: no approval verifies (fail closed).
//!
//! The pre-existing location `<runtime>/approvers.json` is still read when the
//! new one is absent, so an installed node keeps working through the move, but
//! never silently: the loader returns [`ApproversFile::Legacy`] and the caller
//! logs [`legacy_location_notice`]. Nothing deletes the old file.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};

use clawft_types::mesh_bot::ApproverSet;
use rand::RngCore;

/// File name of the approver set.
pub const APPROVERS_FILE: &str = "approvers.json";
/// Directory under `<home>/.weftos` that holds it.
pub const APPROVERS_DIR: &str = "approvers";
/// Environment variable that overrides the directory.
pub const APPROVERS_DIR_ENV: &str = "WEFTOS_APPROVERS_DIR";

/// What the approvers file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproversFile {
    /// No file anywhere: approvals stay open (pre-Phase-A behaviour).
    Absent,
    /// A valid set at the owner-only location.
    Set(Arc<ApproverSet>),
    /// A valid set, but at the old location inside the runtime dir. Used so an
    /// existing install keeps working; the caller must warn
    /// ([`legacy_location_notice`]).
    Legacy {
        /// The keys.
        set: Arc<ApproverSet>,
        /// The old file.
        path: PathBuf,
    },
    /// A file exists but cannot be used. Callers fail closed: an empty set, so
    /// no signed approval verifies.
    Unusable(String),
}

/// The approvers directory: `env` (a raw `$WEFTOS_APPROVERS_DIR`) when
/// non-blank, else `<home>/.weftos/approvers`. `None` when neither is known.
pub fn approvers_dir(env: Option<&str>, home: Option<&Path>) -> Option<PathBuf> {
    match env.map(str::trim).filter(|v| !v.is_empty()) {
        Some(v) => Some(clawft_types::runtime_paths::absolutize(Path::new(v))),
        None => home.map(|h| clawft_types::runtime_paths::user_weftos_dir(h).join(APPROVERS_DIR)),
    }
}

/// The approvers directory for this process (environment and real home).
pub fn process_approvers_dir() -> Option<PathBuf> {
    approvers_dir(
        std::env::var(APPROVERS_DIR_ENV).ok().as_deref(),
        clawft_types::runtime_paths::home_dir().as_deref(),
    )
}

/// Read the approver set for a node with runtime dir `runtime_dir`, from the
/// process's approvers directory ([`process_approvers_dir`]).
pub fn load_approvers(runtime_dir: &Path) -> ApproversFile {
    load_approvers_at(process_approvers_dir().as_deref(), runtime_dir)
}

/// [`load_approvers`] with the approvers directory given.
///
/// The owner-only file wins; if it exists but is unusable the result is
/// `Unusable` (it is not rescued by an old file). Only when it is absent is
/// `<runtime_dir>/approvers.json` read, and then as [`ApproversFile::Legacy`].
pub fn load_approvers_at(dir: Option<&Path>, runtime_dir: &Path) -> ApproversFile {
    let legacy = runtime_dir.join(APPROVERS_FILE);
    if let Some(dir) = dir {
        let path = dir.join(APPROVERS_FILE);
        match read_set(&path, true) {
            Read::Missing => {}
            Read::Found(Ok(set)) => {
                if fs::symlink_metadata(&legacy).is_ok() {
                    warn_ignored_legacy_once(&legacy, &path);
                }
                return ApproversFile::Set(set);
            }
            Read::Found(Err(e)) => return ApproversFile::Unusable(e),
        }
    }
    match read_set(&legacy, false) {
        Read::Missing => ApproversFile::Absent,
        Read::Found(Ok(set)) => ApproversFile::Legacy { set, path: legacy },
        Read::Found(Err(e)) => ApproversFile::Unusable(e),
    }
}

/// The one-time notice for a set read from the old location: what to do, and
/// that the file is not trusted any more than it was.
pub fn legacy_location_notice(old: &Path, new_dir: &Path) -> String {
    format!(
        "approver keys were read from {} inside the runtime directory, which bots and agents \
         with file access can write. They are used for now, but move it to {} (mode 0600, \
         directory 0700; `weaver bot owner-key <key> --install` does this) and delete the old file",
        old.display(),
        new_dir.join(APPROVERS_FILE).display()
    )
}

/// Log [`legacy_location_notice`] once per process (the daemon and the bot
/// host both load the file; the owner should read the notice once).
pub fn warn_legacy_location_once(old: &Path) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let new_dir = process_approvers_dir().unwrap_or_else(|| PathBuf::from(APPROVERS_DIR));
        tracing::warn!("{}", legacy_location_notice(old, &new_dir));
    });
}

fn warn_ignored_legacy_once(old: &Path, new: &Path) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        tracing::warn!(
            old = %old.display(),
            new = %new.display(),
            "an approvers.json also sits in the runtime directory; it is ignored (the owner-only file wins). Delete it"
        );
    });
}

enum Read {
    Missing,
    Found(Result<Arc<ApproverSet>, String>),
}

fn read_set(path: &Path, owner_only: bool) -> Read {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Read::Missing,
        Err(e) => return Read::Found(Err(format!("{}: {e}", path.display()))),
    };
    if owner_only && let Err(e) = check_private(path, &meta) {
        return Read::Found(Err(e));
    }
    let parsed = fs::read(path)
        .map_err(|e| format!("{}: {e}", path.display()))
        .and_then(|b| {
            serde_json::from_slice::<ApproverSet>(&b).map_err(|e| format!("{}: {e}", path.display()))
        })
        .and_then(|set| {
            validate(&set)
                .map(|()| Arc::new(set))
                .map_err(|e| format!("{}: {e}", path.display()))
        });
    Read::Found(parsed)
}

/// The owner-only file must be a regular file nobody else can write, in a
/// directory nobody else can write.
fn check_private(path: &Path, meta: &fs::Metadata) -> Result<(), String> {
    if !meta.file_type().is_file() {
        return Err(format!("{} is not a regular file (symlinks are refused)", path.display()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o022 != 0 {
            return Err(format!("{} is mode {mode:o}, writable beyond its owner (chmod 600)", path.display()));
        }
        if let Some(dir) = path.parent()
            && let Ok(dm) = fs::metadata(dir)
        {
            let dmode = dm.permissions().mode() & 0o777;
            if dmode & 0o022 != 0 {
                return Err(format!(
                    "{} is mode {dmode:o}, writable beyond its owner (chmod 700)",
                    dir.display()
                ));
            }
        }
    }
    Ok(())
}

fn validate(set: &ApproverSet) -> Result<(), String> {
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

/// Add `set`'s keys to `<dir>/approvers.json`, creating `dir` (0700) and the
/// file (0600) as needed, and return the file's path.
///
/// Existing keys are kept. An existing file that cannot be used is an error,
/// never overwritten. The write is a private temp file then a rename, so a
/// reader never sees a partial file.
///
/// # Errors
///
/// I/O failure, or an existing approvers file that is unusable.
pub fn install_approvers(dir: &Path, set: &ApproverSet) -> io::Result<PathBuf> {
    make_private_dir(dir)?;
    let path = dir.join(APPROVERS_FILE);
    let mut merged = match read_set(&path, true) {
        Read::Missing => ApproverSet::default(),
        Read::Found(Ok(existing)) => (*existing).clone(),
        Read::Found(Err(e)) => return Err(io::Error::new(io::ErrorKind::InvalidData, e)),
    };
    merged.approvers.extend(set.approvers.clone());
    validate(&merged).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let bytes = serde_json::to_vec_pretty(&merged).map_err(io::Error::other)?;

    let tmp = dir.join(format!(
        ".{APPROVERS_FILE}.{}.{:016x}.tmp",
        std::process::id(),
        rand::rngs::OsRng.next_u64()
    ));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    let written = (|| {
        let mut f = opts.open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, &path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    written?;
    Ok(path)
}

fn make_private_dir(dir: &Path) -> io::Result<()> {
    let mut b = fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // An existing directory may be looser than we want.
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}
