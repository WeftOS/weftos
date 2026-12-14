//! Memory scope stores (spec 06): one file per scope, a version that advances on every
//! mutation (ME-21), the redactor last on every write (ME-19).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Error, Faults};

/// One memory item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    /// The item's text (redacted when written).
    pub text: String,
    /// When it was created or last changed (seconds).
    pub changed_at: u64,
}

/// One scope store.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scope {
    /// Advances on every mutation (ME-21).
    pub version: u64,
    /// Items by id.
    pub items: BTreeMap<String, MemoryItem>,
}

/// The memory scope stores of one owner on the host.
#[derive(Debug, Clone)]
pub struct MemoryStore {
    dir: PathBuf,
    faults: Faults,
}

impl MemoryStore {
    pub(crate) fn open(dir: &Path, faults: Faults) -> Result<Self, Error> {
        crate::durable::create_dir_all_synced(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            faults,
        })
    }

    fn path(&self, scope: &str) -> Result<PathBuf, Error> {
        crate::durable::path_component(scope)?;
        Ok(self.dir.join(format!("{scope}.json")))
    }

    /// Every scope name, sorted.
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn scopes(&self) -> Result<Vec<String>, Error> {
        let mut v: Vec<String> = fs::read_dir(&self.dir)?
            .filter_map(|e| {
                let n = e.ok()?.file_name().into_string().ok()?;
                n.strip_suffix(".json").map(str::to_owned)
            })
            .collect();
        v.sort();
        Ok(v)
    }

    /// Ids of the items in a scope's live store (no text).
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn item_ids(&self, scope: &str) -> Result<Vec<String>, Error> {
        Ok(self.load(scope)?.items.into_keys().collect())
    }

    /// The scope store's version (ME-21).
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn version(&self, scope: &str) -> Result<u64, Error> {
        Ok(self.load(scope)?.version)
    }

    /// The raw scope store. Only the gateway's redactor pass and memory paths behind the hold
    /// checks call this.
    pub(crate) fn load(&self, scope: &str) -> Result<Scope, Error> {
        let p = self.path(scope)?;
        if !p.exists() {
            return Ok(Scope::default());
        }
        Ok(serde_json::from_slice(&fs::read(p)?)?)
    }

    fn save(&self, scope: &str, s: &Scope) -> Result<(), Error> {
        let path = self.path(scope)?;
        let tmp = self.dir.join(format!(".{scope}.json.tmp"));
        crate::durable::write_synced_replace(&tmp, &path, &serde_json::to_vec(s)?)
    }

    /// Creates or replaces an item (text already redacted by the caller); the version advances.
    pub(crate) fn put(&self, scope: &str, id: &str, text: &str, now: u64) -> Result<u64, Error> {
        let mut s = self.load(scope)?;
        s.items.insert(
            id.to_owned(),
            MemoryItem {
                text: text.to_owned(),
                changed_at: now,
            },
        );
        s.version += 1;
        self.save(scope, &s)?;
        Ok(s.version)
    }

    /// The CN-20 in-place rewrite, as a store mutation (the version advances).
    pub(crate) fn rewrite(&self, scope: &str, id: &str, text: &str, now: u64) -> Result<(), Error> {
        if self.faults.memory_rewrite_fails(id) {
            return Err(Error::MemoryRewriteFailed(id.to_owned()));
        }
        self.put(scope, id, text, now).map(|_| ())
    }

    /// Removes an item as a store mutation. A missing item counts as removed.
    pub(crate) fn remove(&self, scope: &str, id: &str) -> Result<(), Error> {
        let mut s = self.load(scope)?;
        if s.items.remove(id).is_some() {
            s.version += 1;
            self.save(scope, &s)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scope file's bytes are synced before the rename (review 2026-12-11, Must-fix 2).
    #[test]
    fn put_syncs_the_scope_file_before_the_rename() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = MemoryStore::open(dir.path(), Faults::default()).expect("open");
        let before = crate::durable::file_syncs();
        let version = store.put("scope", "item", "text", 7).expect("put");
        assert_eq!(crate::durable::file_syncs(), before + 1);
        assert_eq!(store.version("scope").expect("version"), version);
    }
}
