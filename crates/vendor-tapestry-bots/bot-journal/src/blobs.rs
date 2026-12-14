//! A per-bot content-addressed blob store (TS-1, TS-7).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::keys::sha256_hex;
use crate::{Error, Faults};

/// A reference to a blob: its content address (SHA-256 hex) and size.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct BlobRef {
    /// SHA-256 hex of the payload.
    pub addr: String,
    /// Payload length in bytes.
    pub size: u64,
}

/// The blob store of one bot.
#[derive(Debug, Clone)]
pub struct BlobStore {
    dir: PathBuf,
    faults: Faults,
}

impl BlobStore {
    pub(crate) fn open(dir: &Path, faults: Faults) -> Result<Self, Error> {
        crate::durable::create_dir_all_synced(dir)?;
        // A temporary copy left by a crash mid-write is garbage (listing skips dot files).
        for entry in fs::read_dir(dir)?.filter_map(Result::ok) {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') && name.ends_with(".tmp") {
                let _ = fs::remove_file(entry.path());
            }
        }
        Ok(Self {
            dir: dir.to_path_buf(),
            faults,
        })
    }

    /// The file of a content address: exactly 64 lowercase hex digits, so an address read from
    /// a record can never name a file outside this directory.
    fn path(&self, addr: &str) -> Result<PathBuf, Error> {
        let valid =
            addr.len() == 64 && addr.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if valid {
            Ok(self.dir.join(addr))
        } else {
            Err(Error::BadName(addr.chars().take(64).collect()))
        }
    }

    /// Writes `bytes` durably under its content address (written to a temporary name, synced,
    /// renamed). An existing blob with the same address is kept when it is intact; a damaged
    /// one is replaced.
    ///
    /// # Errors
    ///
    /// I/O failures.
    pub fn write(&self, bytes: &[u8]) -> Result<BlobRef, Error> {
        let addr = sha256_hex(bytes);
        let p = self.path(&addr)?;
        if !(p.exists() && self.intact(&addr)) {
            let tmp = self.dir.join(format!(".{addr}.tmp"));
            let mut f = fs::File::create(&tmp)?;
            f.write_all(bytes)?;
            f.sync_all()?;
            crate::durable::rename_synced(&tmp, &p)?;
        }
        Ok(BlobRef {
            addr,
            size: bytes.len() as u64,
        })
    }

    /// Reads a blob and checks its content address.
    ///
    /// # Errors
    ///
    /// [`Error::BlobMissing`] if absent or damaged.
    pub fn read(&self, addr: &str) -> Result<Vec<u8>, Error> {
        let missing = || Error::BlobMissing(addr.to_owned());
        let b = fs::read(self.path(addr).map_err(|_| missing())?).map_err(|_| missing())?;
        if sha256_hex(&b) == addr {
            Ok(b)
        } else {
            Err(Error::BlobMissing(addr.to_owned()))
        }
    }

    /// Whether the blob exists and matches its address.
    #[must_use]
    pub fn intact(&self, addr: &str) -> bool {
        self.read(addr).is_ok()
    }

    /// Whether a file exists under the address.
    #[must_use]
    pub fn exists(&self, addr: &str) -> bool {
        self.path(addr).is_ok_and(|p| p.exists())
    }

    /// Deletes a blob (a missing blob counts as deleted).
    ///
    /// # Errors
    ///
    /// [`Error::DeleteFailed`] when the fault plan makes it fail.
    pub fn delete(&self, addr: &str) -> Result<(), Error> {
        if self.faults.blob_delete_fails(addr) {
            return Err(Error::DeleteFailed(addr.to_owned()));
        }
        match fs::remove_file(self.path(addr)?) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    /// Every stored address, sorted.
    ///
    /// # Errors
    ///
    /// I/O failures.
    pub fn list(&self) -> Result<Vec<String>, Error> {
        let mut v: Vec<String> = fs::read_dir(&self.dir)?
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.'))
            .collect();
        v.sort();
        Ok(v)
    }

    /// Total bytes held (the TS-9 size measure).
    ///
    /// # Errors
    ///
    /// I/O failures.
    pub fn total_size(&self) -> Result<u64, Error> {
        let mut n = 0;
        for a in self.list()? {
            n += fs::metadata(self.dir.join(&a))?.len();
        }
        Ok(n)
    }
}
