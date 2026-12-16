//! `store-browse.json`: which principal may browse which prefixes of which store from the hosted
//! dashboard (WO-067). Node-local, written by the operator, never by an action.
//!
//! Default deny. A missing file allows nothing. A file that is a symlink, a FIFO or anything but a
//! regular file, group- or world-writable, owned by another user, too large, not version 1 or not
//! JSON is an error, and the browse handler refuses every request until it is fixed. A rule that
//! is not well formed allows nothing.
//!
//! ```json
//! {"version": 1,
//!  "rules": [{"principal": "member:<id>",
//!             "store": "weftos://<mesh>/projects/<ULID>/store",
//!             "prefixes": ["docs/", "reports/2026/"]}]}
//! ```
//!
//! A prefix is empty (the whole store) or ends with `/`. There are no wildcards: a rule names one
//! principal and one store. This is a second gate, not a grant: the store's own grant table still
//! decides every request ([`weftos_store::StoreService`]), so a rule without a matching read grant
//! still reads nothing.

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use weftos_store::{Principal, StoreName};

use crate::store_browse_path;

/// The policy file under the daemon's runtime dir.
pub const POLICY_FILE: &str = "store-browse.json";
/// The only version this build reads.
pub const VERSION: u64 = 1;
/// Most rules one file may hold.
pub const MAX_RULES: usize = 512;
/// Most prefixes one rule may hold.
pub const MAX_PREFIXES: usize = 64;
const MAX_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    principal: String,
    store: String,
    prefixes: Vec<String>,
}

/// One well-formed rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub principal: Principal,
    pub store: StoreName,
    pub prefixes: Vec<String>,
}

/// The rules a node holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub rules: Vec<Rule>,
}

fn well_formed(v: &Value) -> Option<Rule> {
    let r: RawRule = serde_json::from_value(v.clone()).ok()?;
    let principal = Principal::parse(&r.principal).ok()?;
    let store = StoreName::parse(&r.store).ok()?;
    if r.prefixes.is_empty() || r.prefixes.len() > MAX_PREFIXES {
        return None;
    }
    // One bad prefix voids the rule: a typo must not widen or silently narrow it.
    if r.prefixes.iter().any(|p| store_browse_path::prefix(p).is_err()) {
        return None;
    }
    Some(Rule { principal, store, prefixes: r.prefixes })
}

impl Policy {
    /// Parse the file's text.
    pub fn parse(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("{POLICY_FILE}: {e}"))?;
        if v["version"].as_u64() != Some(VERSION) {
            return Err(format!("{POLICY_FILE}: version must be {VERSION}"));
        }
        let Some(items) = v["rules"].as_array() else {
            return Err(format!("{POLICY_FILE}: rules must be an array"));
        };
        if items.len() > MAX_RULES {
            return Err(format!("{POLICY_FILE}: more than {MAX_RULES} rules"));
        }
        Ok(Self { rules: items.iter().filter_map(well_formed).collect() })
    }

    /// Read the policy under `dir`; an absent file is no rules.
    ///
    /// The file is opened without following a symlink (`O_NOFOLLOW`) and without blocking on a
    /// FIFO (`O_NONBLOCK`). Every check (a regular file, owner, mode, size) is made on the open
    /// descriptor (`fstat`), and the text is read from that same descriptor, so nothing can be
    /// swapped in between the check and the read. A symlink, FIFO, directory, device or socket is
    /// an error, which refuses every request: it fails closed, never open.
    pub fn load(dir: &Path) -> Result<Self, String> {
        Self::load_checked(dir, &crate::project_fetch_grants::private_file_ok)
    }

    /// [`Self::load`] with the owner and mode check given, so a test can name another owner.
    pub(crate) fn load_checked(dir: &Path, owner_ok: &dyn Fn(&Path, &std::fs::Metadata) -> Result<(), String>) -> Result<Self, String> {
        use std::io::Read;
        let path = dir.join(POLICY_FILE);
        let f = match open_no_follow(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(open_refusal(&path, &e)),
        };
        let m = f.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
        if !m.is_file() {
            return Err(format!("{} is not a regular file (a FIFO, directory, device or socket): every browse is refused", path.display()));
        }
        owner_ok(&path, &m)?;
        if m.len() > MAX_BYTES {
            return Err(format!("{} is too large", path.display()));
        }
        let mut text = String::new();
        f.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|e| format!("{}: {e}", path.display()))?;
        if text.len() as u64 > MAX_BYTES {
            return Err(format!("{} is too large", path.display()));
        }
        Self::parse(&text)
    }

    /// The prefixes `who` may browse in `store`, in file order without repeats (empty: none).
    pub fn roots(&self, who: &Principal, store: &StoreName) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for r in self.rules.iter().filter(|r| &r.principal == who && &r.store == store) {
            for p in &r.prefixes {
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        out
    }

    /// Every store `who` has a rule for, with its roots.
    pub fn stores_for(&self, who: &Principal) -> Vec<(StoreName, Vec<String>)> {
        let mut out: Vec<(StoreName, Vec<String>)> = Vec::new();
        for r in self.rules.iter().filter(|r| &r.principal == who) {
            if !out.iter().any(|(s, _)| s == &r.store) {
                out.push((r.store.clone(), self.roots(who, &r.store)));
            }
        }
        out
    }

    /// May `who` see `name` (an object name, or a folder prefix) in `store`? True when a root of
    /// theirs is a prefix of it. Roots end with `/` (or are empty), so this is folder containment.
    pub fn allows(&self, who: &Principal, store: &StoreName, name: &str) -> bool {
        self.roots(who, store).iter().any(|root| name.starts_with(root.as_str()))
    }
}

/// Open for reading, refusing a symlink as the last component, and not waiting for a writer when
/// the name is a FIFO (the `fstat` that follows refuses it).
#[cfg(unix)]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(path)
}

/// No `O_NOFOLLOW` here: refuse a symlink by its own metadata first (a narrower guarantee than unix).
#[cfg(not(unix))]
fn open_no_follow(path: &Path) -> std::io::Result<std::fs::File> {
    if std::fs::symlink_metadata(path)?.file_type().is_symlink() {
        return Err(std::io::Error::other("is a symlink"));
    }
    std::fs::File::open(path)
}

fn open_refusal(path: &Path, e: &std::io::Error) -> String {
    #[cfg(unix)]
    if e.raw_os_error() == Some(libc::ELOOP) {
        return format!("{} is a symlink: every browse is refused (write the file itself)", path.display());
    }
    format!("{}: {e}: every browse is refused", path.display())
}
