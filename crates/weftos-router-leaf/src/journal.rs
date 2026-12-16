//! File-backed `OfflineJournal`.
//!
//! The parent's replay floor accepts only `floor + 1`, so `next_seq` must
//! survive a reboot. Keep the journal on persistent storage (default
//! `/etc/weftos/journal.cbor`); a journal in RAM is lost at reboot and the
//! parent then refuses every new sequence until the floor is reset.
//! Writes are atomic: temp file, fsync, rename, fsync of the directory.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use weftos_leaf_types::link::{LinkError, OfflineJournal, PublishAck};

use crate::identity::Identity;

/// 64 frames of up to 16 KiB plus certificate copies stay well under this.
const MAX_JOURNAL_FILE: u64 = 2 * 1024 * 1024;

pub struct Journal {
    path: PathBuf,
    pub queue: OfflineJournal,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Enqueued {
    Stored(u64),
    Full,
}

impl Journal {
    pub fn open(path: &Path, id: &Identity) -> Result<Self, String> {
        let queue = match std::fs::metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => OfflineJournal::default(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
            Ok(meta) if meta.len() > MAX_JOURNAL_FILE => {
                return Err(format!("{}: journal exceeds {MAX_JOURNAL_FILE} bytes", path.display()));
            }
            Ok(_) => {
                let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
                weftos_leaf_types::decode(&bytes)
                    .map_err(|e| format!("{}: decode journal: {e:?}", path.display()))?
            }
        };
        queue.validate(&id.cert).map_err(|e| format!("{}: journal invalid: {e:?}", path.display()))?;
        Ok(Self { path: path.to_path_buf(), queue })
    }

    fn persist(&self, next: &OfflineJournal) -> Result<(), String> {
        let bytes = weftos_leaf_types::encode(next).map_err(|e| format!("encode journal: {e:?}"))?;
        let dir = self.path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let tmp = self.path.with_extension("cbor.tmp");
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut file = opts.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.write_all(&bytes).and_then(|_| file.sync_all()).map_err(|e| format!("{}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        if let Ok(d) = File::open(dir) {
            let _ = d.sync_all();
        }
        Ok(())
    }

    /// Sign and durably store one publish. `Full` means the bounded journal
    /// refused it; the caller drops this observation (telemetry is
    /// latest-wins) rather than evicting an unacknowledged older frame.
    pub fn enqueue(&mut self, id: &Identity, target: String, payload: Vec<u8>) -> Result<Enqueued, String> {
        let mut next = self.queue.clone();
        let seq = match next.enqueue(&id.cert, &id.key, target, payload) {
            Ok(frame) => frame.seq,
            Err(LinkError::JournalFull) => return Ok(Enqueued::Full),
            Err(e) => return Err(format!("sign publish: {e:?}")),
        };
        self.persist(&next)?;
        self.queue = next;
        Ok(Enqueued::Stored(seq))
    }

    /// Drop the oldest frame only for a parent-signed ACK of exactly it, and
    /// only after the shortened journal is on disk.
    pub fn acknowledge(&mut self, ack: &PublishAck) -> Result<(), String> {
        let mut next = self.queue.clone();
        next.acknowledge(ack).map_err(|e| format!("signed ACK rejected: {e:?}"))?;
        self.persist(&next)?;
        self.queue = next;
        Ok(())
    }
}
