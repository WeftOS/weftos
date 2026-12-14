//! The encrypted quarantine (TS-23): byte-preserved copies, encrypted under the owner-scoped
//! key before the first byte is written, verified by an encrypt-then-decrypt read-back,
//! listed by id only.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keys::sha256_hex;
use crate::{Error, Faults, OwnerKey};

/// What a listing shows: id, owning run or registration, reason code, size and checksum.
/// Never content.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedItem {
    /// Quarantine id.
    pub id: String,
    /// The agent id.
    pub agent: String,
    /// The recovery run id, or the registration id for a CN-20 item.
    pub run: String,
    /// Created at (seconds).
    pub created_at: u64,
    /// A fixed reason code.
    pub reason: String,
    /// Plaintext byte size.
    pub size: u64,
    /// SHA-256 hex of the plaintext.
    pub checksum: String,
}

/// One quarantine directory.
#[derive(Debug, Clone)]
pub struct Quarantine {
    dir: PathBuf,
    key: OwnerKey,
    faults: Faults,
}

impl Quarantine {
    pub(crate) fn open(dir: &Path, key: OwnerKey, faults: Faults) -> Result<Self, Error> {
        crate::durable::create_dir_all_synced(dir)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            key,
            faults,
        })
    }

    /// Encrypts and stores `plain`, then verifies it by decrypting the stored copy and
    /// comparing checksums. Fails closed: on any failure nothing is listed.
    ///
    /// # Errors
    ///
    /// Crypto or I/O failure.
    pub(crate) fn put(&self, item: ListedItem, plain: &[u8]) -> Result<ListedItem, Error> {
        if self.faults.quarantine_put_fails(&item.reason) {
            return Err(Error::Crypto);
        }
        crate::durable::path_component(&item.id)?;
        let sealed = self.key.seal(plain)?;
        let data = self.dir.join(format!("{}.bin", item.id));
        Self::write_durable(&data, &sealed)?;
        let back = self.key.open(&fs::read(&data)?)?;
        if sha256_hex(&back) != item.checksum {
            let _ = fs::remove_file(&data);
            return Err(Error::Crypto);
        }
        // The listing entry goes last: an item is listed only once its copy is durable.
        Self::write_durable(
            &self.dir.join(format!("{}.json", item.id)),
            &serde_json::to_vec(&item)?,
        )?;
        Ok(item)
    }

    /// Writes through a synced temporary file and a directory-synced rename, so a crash
    /// leaves either the whole file or none.
    fn write_durable(path: &Path, bytes: &[u8]) -> Result<(), Error> {
        let tmp = path.with_extension("tmp");
        let mut f = fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        crate::durable::rename_synced(&tmp, path)
    }

    pub(crate) fn item(
        id: &str,
        agent: &str,
        run: &str,
        now: u64,
        reason: &str,
        plain: &[u8],
    ) -> ListedItem {
        ListedItem {
            id: id.to_owned(),
            agent: agent.to_owned(),
            run: run.to_owned(),
            created_at: now,
            reason: reason.to_owned(),
            size: plain.len() as u64,
            checksum: sha256_hex(plain),
        }
    }

    /// The listing, by id only. An entry that does not parse (none should exist, since
    /// entries are written atomically) is skipped rather than failing the listing of every
    /// bot that shares this directory.
    ///
    /// # Errors
    ///
    /// I/O failures.
    pub fn list(&self) -> Result<Vec<ListedItem>, Error> {
        let mut out = Vec::new();
        for e in fs::read_dir(&self.dir)? {
            let p = e?.path();
            if p.extension().is_some_and(|x| x == "json")
                && let Ok(item) = serde_json::from_slice(&fs::read(&p)?)
            {
                out.push(item);
            }
        }
        out.sort_by(|a: &ListedItem, b| a.id.cmp(&b.id));
        Ok(out)
    }

    /// Whether an item exists and its copy verifies.
    #[must_use]
    pub fn verified(&self, id: &str) -> bool {
        let Ok(items) = self.list() else { return false };
        items.iter().any(|i| {
            i.id == id
                && self
                    .read_for_recovery(id)
                    .is_ok_and(|b| sha256_hex(&b) == i.checksum)
        })
    }

    /// Decrypts an item. Only the recovery process calls this; its output passes the
    /// redactor before it is used anywhere (TS-19).
    pub(crate) fn read_for_recovery(&self, id: &str) -> Result<Vec<u8>, Error> {
        crate::durable::path_component(id)?;
        self.key
            .open(&fs::read(self.dir.join(format!("{id}.bin")))?)
    }

    /// Deletes an item outright. The copy goes first and the listing entry last, the mirror of
    /// `put`: a failure or crash in between leaves a listed item with no copy (which a
    /// listing tolerates and a retry finishes), never an unlisted copy that no retention
    /// pass could find.
    ///
    /// # Errors
    ///
    /// [`Error::DeleteFailed`] when the fault plan makes it fail.
    pub fn delete(&self, id: &str) -> Result<(), Error> {
        if self.faults.quarantine_delete_fails(id) {
            return Err(Error::DeleteFailed(id.to_owned()));
        }
        crate::durable::path_component(id)?;
        for ext in ["bin", "json"] {
            match fs::remove_file(self.dir.join(format!("{id}.{ext}"))) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quarantine_with_item(dir: &Path) -> Quarantine {
        let q = Quarantine::open(dir, OwnerKey::generate(), Faults::default()).expect("open");
        let item = Quarantine::item("q-1", "bot-test", "run-1", 10, "corrupt", b"evidence");
        q.put(item, b"evidence").expect("put");
        q
    }

    /// A crash between the two removals (the copy gone, the entry kept) is tolerated: the item
    /// stays listed, does not verify, and a retry finishes the delete (review 2026-12-11, 22).
    #[test]
    fn delete_crash_between_the_two_files_is_listed_and_retriable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let q = quarantine_with_item(dir.path());
        assert!(q.verified("q-1"));
        fs::remove_file(dir.path().join("q-1.bin")).expect("copy removed");
        assert_eq!(q.list().expect("list").len(), 1, "still listed");
        assert!(
            !q.verified("q-1"),
            "a listed item with no copy is not verified"
        );
        q.delete("q-1").expect("retry finishes");
        assert!(q.list().expect("list").is_empty());
    }

    /// A delete that fails on the copy leaves the entry listed, so the retention pass finds the
    /// item again; it never leaves a copy that nothing lists.
    #[test]
    fn delete_that_fails_on_the_copy_keeps_the_entry_listed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let q = quarantine_with_item(dir.path());
        let bin = dir.path().join("q-1.bin");
        fs::remove_file(&bin).expect("copy removed");
        fs::create_dir_all(bin.join("blocker")).expect("a directory where the copy was");
        assert!(q.delete("q-1").is_err(), "the copy cannot be removed");
        assert_eq!(q.list().expect("list").len(), 1, "entry kept for the retry");
        fs::remove_dir_all(&bin).expect("blocker gone");
        q.delete("q-1").expect("retry");
        assert!(q.list().expect("list").is_empty());
    }
}
