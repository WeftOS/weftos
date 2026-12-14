//! Reads over the archive (TS-28, TS-17): the archived prefix of the chain, blobs from the live
//! store or the archive, the store status, salvage of the live journal after a prune, and the
//! prune records read back from the journal.

use std::collections::BTreeSet;
use std::fs;

use super::{Intent, StoreStatus};
use crate::envelope::GENESIS_DIGEST;
use crate::keys::sha256_hex;
use crate::store::{BotStore, Change, SalvageReport, body_change};
use crate::{Error, Record};

impl BotStore {
    /// Reads every archived segment, decrypted and verified (checksum, digest, signature, link,
    /// sequence, manifest range), as the prefix of the chain.
    pub(in crate::store) fn load_archive(&mut self) -> Result<(Vec<Record>, Vec<String>), Error> {
        self.archive.load()?;
        let mut records: Vec<Record> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        for (e, _) in &self.archive.manifest {
            let blocked =
                |why: &str| Error::RecoveryBlocked(format!("archive seg-{}: {why}", e.segment));
            let sealed = fs::read(self.archive.seg_dir(e.segment).join("journal.enc"))
                .map_err(|_| blocked("journal copy missing"))?;
            let plain = self
                .ctx
                .owner
                .open(&sealed)
                .map_err(|_| blocked("journal copy does not decrypt"))?;
            if sha256_hex(&plain) != e.journal_checksum {
                return Err(blocked("journal checksum"));
            }
            let text = String::from_utf8(plain).map_err(|_| blocked("journal text"))?;
            for line in text.lines() {
                let r = Record::parse_checked(line, &self.ctx.registry)
                    .map_err(|why| blocked(&format!("{why:?}")))?;
                let (want_seq, want_prev) = records
                    .last()
                    .map_or((1, GENESIS_DIGEST), |p| (p.seq + 1, p.digest.as_str()));
                if r.seq != want_seq || r.prev_digest != want_prev {
                    return Err(blocked("link"));
                }
                records.push(r);
                lines.push(line.to_owned());
            }
            let first = records.iter().find(|r| r.seq == e.first_seq);
            let last = records.last();
            if first.map(|r| r.digest.as_str()) != Some(e.first_digest.as_str())
                || last.map(|r| (r.seq, r.digest.as_str()))
                    != Some((e.last_seq, e.last_digest.as_str()))
            {
                return Err(blocked("manifest range"));
            }
        }
        Ok((records, lines))
    }

    /// The live journal file may still begin with the records of the latest segment when a
    /// crash stopped the prune after its manifest line and before the split: those lines are
    /// dropped here (their bytes are in the verified archive) and the live file is rewritten.
    pub(in crate::store) fn archived_prefix_len(
        &self,
        archived: &[String],
        live_lines: &[&str],
    ) -> usize {
        let Some((e, _)) = self.archive.manifest.last() else {
            return 0;
        };
        let n = usize::try_from(e.last_seq - e.first_seq + 1).unwrap_or(usize::MAX);
        let archived = &archived[archived.len().saturating_sub(n)..];
        if live_lines.len() >= n && live_lines[..n].iter().zip(archived).all(|(a, b)| a == b) {
            n
        } else {
            0
        }
    }

    /// Reads a blob from the live store, or else from the archive (owner-scoped decryption,
    /// content address checked).
    pub(in crate::store) fn read_blob(&self, addr: &str) -> Result<Vec<u8>, Error> {
        if let Ok(b) = self.blobs.read(addr) {
            return Ok(b);
        }
        let missing = || Error::BlobMissing(addr.to_owned());
        let path = self.archive.blob_path(addr).ok_or_else(missing)?;
        let sealed = fs::read(path).map_err(|_| missing())?;
        let plain = self.ctx.owner.open(&sealed).map_err(|_| missing())?;
        if sha256_hex(&plain) == addr {
            Ok(plain)
        } else {
            Err(missing())
        }
    }

    /// Whether a blob is present and intact, in the live store or the archive.
    pub(in crate::store) fn blob_intact(&self, addr: &str) -> bool {
        self.blobs.intact(addr) || self.read_blob(addr).is_ok()
    }

    /// The store status: live size (TS-9), hard limit, archive size and segments.
    ///
    /// # Errors
    ///
    /// I/O failure.
    pub fn status(&self) -> Result<StoreStatus, Error> {
        Ok(StoreStatus {
            live_bytes: self.size_bytes()?,
            hard_limit: self.cfg.hard_limit,
            archive_bytes: self.archive.size()?,
            segments: self.archive.manifest.len() as u64,
        })
    }

    /// Salvage of the live journal file alone (TS-17 after a prune): it starts at the
    /// segment-link record, whose previous digest and sequence must continue the archive
    /// manifest's last segment and which must name that manifest line's checksum; then the
    /// usual digest, signature, link, sequence and blob checks. Without an archive this is
    /// [`BotStore::salvage`].
    #[must_use]
    pub fn salvage_live(&self) -> SalvageReport {
        let Some((e, line)) = self.archive.manifest.last() else {
            return self.salvage();
        };
        let mut rep = SalvageReport::default();
        let live = &self.records[self.live_start..];
        let Some(first) = live.first() else {
            return rep;
        };
        let link_ok = first.seq == e.last_seq + 1
            && first.prev_digest == e.last_digest
            && matches!(
                body_change(first),
                Some(Change::SegmentLink { segment, ref archived_last_digest, ref manifest_checksum, .. })
                    if segment == e.segment
                        && *archived_last_digest == e.last_digest
                        && *manifest_checksum == sha256_hex(line.as_bytes())
            );
        if !link_ok {
            rep.rejected = Some((0, "segment-link".into()));
            return rep;
        }
        let mut ids = BTreeSet::new();
        for (i, r) in live.iter().enumerate() {
            let prev = if i == 0 {
                e.last_digest.as_str()
            } else {
                live[i - 1].digest.as_str()
            };
            let why = if let Err(err) = r.check(&self.ctx.registry) {
                Some(format!("{err:?}"))
            } else if r.seq != first.seq + i as u64 || r.prev_digest != prev {
                Some("link".into())
            } else if !ids.insert(r.id.clone()) {
                Some("duplicate-id".into())
            } else if body_change(r)
                .is_some_and(|c| c.blobs().iter().any(|b| !self.blob_intact(&b.addr)))
            {
                Some("missing-blob".into())
            } else {
                None
            };
            if let Some(why) = why {
                rep.rejected = Some((i, why));
                return rep;
            }
            rep.valid = i + 1;
        }
        rep
    }

    pub(super) fn intents(&self) -> Vec<Intent> {
        self.committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::PruneIntent {
                    prune,
                    segment,
                    anchor_seq,
                    blobs,
                    ..
                } => Some(Intent {
                    prune: prune.clone(),
                    segment: *segment,
                    anchor_seq: *anchor_seq,
                    blobs: blobs.clone(),
                }),
                _ => None,
            })
            .collect()
    }

    pub(super) fn has(&self, f: impl Fn(&Change) -> bool) -> bool {
        self.committed.iter().any(|c| f(&c.change))
    }
}
