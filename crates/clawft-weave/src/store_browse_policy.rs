//! `store-browse.json`: which principal may browse which prefixes of which store from the hosted
//! dashboard (WO-067). Node-local, written by the operator, never by an action.
//!
//! Default deny. A missing file allows nothing. A file that is group- or world-writable, owned by
//! another user, too large, not version 1 or not JSON is an error, and the browse handler refuses
//! every request until it is fixed. A rule that is not well formed allows nothing.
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
    pub fn load(dir: &Path) -> Result<Self, String> {
        let path = dir.join(POLICY_FILE);
        let Ok(m) = std::fs::metadata(&path) else {
            return Ok(Self::default());
        };
        crate::project_fetch_grants::private_file_ok(&path, &m)?;
        if m.len() > MAX_BYTES {
            return Err(format!("{} is too large", path.display()));
        }
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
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
