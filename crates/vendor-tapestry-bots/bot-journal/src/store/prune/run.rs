//! The prune itself and its recovery (TS-28): the five steps with their crash points, the
//! finish after the commit record, and the recovery at open.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;

use super::archive::ManifestEntry;
use super::{Intent, OwnerSession, PruneOutcome, system, write_synced};
use crate::Error;
use crate::keys::{random_suffix, sha256_hex};
use crate::store::{BotStore, Change, Committed};

impl BotStore {
    /// The owner's archive prune (TS-28 hard-limit recovery; CT-67). Archives the segment up
    /// to the newest committed checkpoint with the blobs only it references; nothing is
    /// deleted outright and the chain stays verifiable. Runs under this store's lease (its
    /// fencing token is checked on every append).
    ///
    /// # Errors
    ///
    /// [`Error::Unauthenticated`] without an authenticated owner session and
    /// [`Error::NotPrunable`] when a precondition fails (no committed checkpoint in the live
    /// journal, a change committed above it, an outstanding prepare, an unfinished
    /// pending-correction record); nothing changes in either case. A crash or I/O failure
    /// otherwise (the store is reopened and recovery abandons or finishes the prune).
    pub fn prune(&mut self, session: &OwnerSession) -> Result<PruneOutcome, Error> {
        let OwnerSession::Authenticated { .. } = session else {
            return Err(Error::Unauthenticated);
        };
        if self.outstanding.is_some() {
            return Err(Error::NotPrunable("an outstanding prepare".into()));
        }
        let live: Vec<&Committed> = self
            .committed
            .iter()
            .filter(|c| c.prepare >= self.live_start)
            .collect();
        let Some(ai) = live
            .iter()
            .rposition(|c| matches!(c.change, Change::Checkpoint { .. }))
        else {
            return Err(Error::NotPrunable(
                "no committed checkpoint in the live journal".into(),
            ));
        };
        if live[ai + 1..].iter().any(|c| {
            !matches!(
                c.change,
                Change::PruneIntent { .. } | Change::PruneAbandon { .. }
            )
        }) {
            return Err(Error::NotPrunable(
                "a change is committed above the checkpoint".into(),
            ));
        }
        let done: BTreeSet<&str> = self
            .committed
            .iter()
            .filter_map(|c| match &c.change {
                Change::DoneMarker { pending, .. } => Some(pending.as_str()),
                _ => None,
            })
            .collect();
        if live.iter().any(|c| {
            matches!(c.change, Change::PendingCorrection { .. })
                && !done.contains(self.records[c.prepare].id.as_str())
        }) {
            return Err(Error::NotPrunable(
                "an unfinished pending-correction record".into(),
            ));
        }
        let anchor = live[ai];
        let Change::Checkpoint { root, blobs, .. } = &anchor.change else {
            return Err(Error::NotPrunable("anchor".into()));
        };
        let anchor_state: BTreeSet<&str> = root
            .iter()
            .chain(blobs.iter())
            .map(String::as_str)
            .collect();
        let referenced: BTreeSet<String> = live
            .iter()
            .flat_map(|c| c.change.blobs().into_iter().map(|b| b.addr.clone()))
            .collect();
        let now = self.ctx.clock.now();
        let (mut moved, mut kept) = (Vec::new(), Vec::new());
        for addr in referenced {
            let pending = self
                .gc
                .pending
                .get(&addr)
                .is_some_and(|t| now < t + self.cfg.grace_secs);
            // CN-20 wins: a targeted blob, or one holding a sealed value, stays live.
            let cn20 = self.sealed.targeted(&addr)
                || self
                    .blobs
                    .read(&addr)
                    .is_ok_and(|b| !self.sealed.find(&self.ctx.owner, &b).is_empty());
            if anchor_state.contains(addr.as_str()) || pending || cn20 || !self.blobs.exists(&addr)
            {
                kept.push(addr);
            } else {
                moved.push(addr);
            }
        }
        let segment = self.archive.manifest.len() as u64 + 1;
        let prune = format!("prune-{segment}-{}", random_suffix()?);
        let anchor_record = &self.records[anchor.prepare];
        let (anchor_seq, anchor_digest) = (anchor.commit_seq, anchor_record.digest.clone());
        let first_seq = self.records[self.live_start].seq;
        // Step 1.
        self.commit_change(
            Change::PruneIntent {
                prune: prune.clone(),
                segment,
                anchor_seq,
                anchor_digest,
                first_seq,
                blobs: moved.clone(),
                provenance: system(&prune),
            },
            "prune-intent",
        )?;
        self.ctx.faults.hit("prune.after_intent")?;
        // Step 2: encrypted, verified copies in a temporary directory.
        let tmp = self.archive.tmp_dir(&prune);
        crate::durable::create_dir_all_synced(&tmp.join("blobs"))?;
        for addr in &moved {
            let plain = self.blobs.read(addr)?;
            let path = tmp.join("blobs").join(addr);
            write_synced(&path, &self.ctx.owner.seal(&plain)?)?;
            if self.ctx.owner.open(&fs::read(&path)?)? != plain {
                return Err(Error::BlobMissing(addr.clone()));
            }
        }
        let list = serde_json::to_vec(&moved)?;
        write_synced(&tmp.join("blobs.json"), &list)?;
        self.ctx.faults.hit("prune.after_copy")?;
        // Step 3.
        crate::durable::rename_synced(&tmp, &self.archive.seg_dir(segment))?;
        self.ctx.faults.hit("prune.after_rename")?;
        // Step 4.
        self.commit_change(
            Change::PruneCommit {
                prune: prune.clone(),
                blobs_checksum: sha256_hex(&list),
                provenance: system(&prune),
            },
            "prune-commit",
        )?;
        self.ctx.faults.hit("prune.after_commit")?;
        // Step 5.
        let intent = Intent {
            prune,
            segment,
            anchor_seq,
            blobs: moved.clone(),
        };
        self.finish_prune(&intent)?;
        let (e, _) = self
            .archive
            .entry(segment)
            .ok_or_else(|| Error::RecoveryBlocked("manifest line missing".into()))?;
        Ok(PruneOutcome {
            segment,
            seqs: (e.first_seq, e.last_seq),
            moved,
            kept,
        })
    }

    /// Step 5, idempotent: archive the journal bytes, the manifest line, the split, the
    /// segment link, the blob removal. Returns whether anything was done.
    fn finish_prune(&mut self, p: &Intent) -> Result<bool, Error> {
        let mut did = false;
        if self.archive.entry(p.segment).is_none() {
            let commit_prepare = self
                .committed
                .iter()
                .find(
                    |c| matches!(&c.change, Change::PruneCommit { prune, .. } if *prune == p.prune),
                )
                .map(|c| c.prepare)
                .ok_or_else(|| Error::RecoveryBlocked("prune commit missing".into()))?;
            let end = commit_prepare + 1;
            if end + 1 != self.records.len() || commit_prepare < self.live_start {
                return Err(Error::RecoveryBlocked(
                    "records after the prune commit".into(),
                ));
            }
            let mut plain = Vec::new();
            for l in &self.lines[self.live_start..=end] {
                plain.extend_from_slice(l.as_bytes());
                plain.push(b'\n');
            }
            let dir = self.archive.seg_dir(p.segment);
            crate::durable::create_dir_all_synced(&dir)?;
            let path = dir.join("journal.enc");
            write_synced(&path, &self.ctx.owner.seal(&plain)?)?;
            if self.ctx.owner.open(&fs::read(&path)?)? != plain {
                return Err(Error::RecoveryBlocked("archived journal copy".into()));
            }
            self.ctx.faults.hit("prune.after_archive_journal")?;
            let entry = ManifestEntry {
                segment: p.segment,
                prune: p.prune.clone(),
                first_seq: self.records[self.live_start].seq,
                last_seq: self.records[end].seq,
                first_digest: self.records[self.live_start].digest.clone(),
                last_digest: self.records[end].digest.clone(),
                anchor_seq: p.anchor_seq,
                blobs: p.blobs.clone(),
                journal_checksum: sha256_hex(&plain),
            };
            let line = serde_json::to_string(&entry)?;
            crate::durable::create_dir_all_synced(&self.archive.dir)?;
            let manifest = self.archive.manifest_path();
            let existed = manifest.exists();
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&manifest)?;
            f.write_all(format!("{line}\n").as_bytes())?;
            f.sync_all()?;
            crate::durable::sync_if_created(existed, &manifest)?;
            self.archive.manifest.push((entry, line));
            did = true;
            self.ctx.faults.hit("prune.after_manifest")?;
        }
        let (entry, line) = self
            .archive
            .entry(p.segment)
            .cloned()
            .ok_or_else(|| Error::RecoveryBlocked("manifest line missing".into()))?;
        let archived = usize::try_from(entry.last_seq).unwrap_or(usize::MAX);
        if self.live_start < archived {
            self.live_start = archived;
            self.persist_lines()?;
            did = true;
            self.ctx.faults.hit("prune.after_split")?;
        }
        if !self.has(|c| matches!(c, Change::SegmentLink { segment, .. } if *segment == p.segment))
        {
            self.commit_change(
                Change::SegmentLink {
                    segment: p.segment,
                    archived_last_digest: entry.last_digest.clone(),
                    manifest_checksum: sha256_hex(line.as_bytes()),
                    provenance: system(&p.prune),
                },
                "segment-link",
            )?;
            did = true;
            self.ctx.faults.hit("prune.after_link")?;
        }
        // A live record written after the prune may reference the same content again.
        let live_refs: BTreeSet<String> = self
            .committed
            .iter()
            .filter(|c| c.prepare >= self.live_start)
            .flat_map(|c| c.change.blobs().into_iter().map(|b| b.addr.clone()))
            .collect();
        let now = self.ctx.clock.now();
        let mut waiting = false;
        for addr in &entry.blobs {
            let pending = self
                .gc
                .pending
                .get(addr)
                .is_some_and(|t| now < t + self.cfg.grace_secs);
            if !self.blobs.exists(addr) || live_refs.contains(addr) {
                continue;
            }
            if pending {
                waiting = true; // a pending write in its grace: removed on a later open
                continue;
            }
            // The archived copy is checked before the live copy goes.
            let path = self.archive.seg_dir(p.segment).join("blobs").join(addr);
            let copy = self.ctx.owner.open(&fs::read(&path)?)?;
            if sha256_hex(&copy) != *addr {
                return Err(Error::RecoveryBlocked(format!("archived blob {addr}")));
            }
            self.blobs.delete(addr)?;
            self.gc.pending.remove(addr);
            self.gc.first_unreachable.remove(addr);
            self.save_gc()?;
            did = true;
        }
        if !waiting && !self.archive.is_verified(p.segment) {
            self.mark_verified(p.segment)?;
        }
        Ok(did)
    }

    /// Appends the verified mark of a segment to the manifest (synced), so later opens skip
    /// its finish steps.
    fn mark_verified(&mut self, segment: u64) -> Result<(), Error> {
        let line = serde_json::to_string(&serde_json::json!({ "verified": segment }))?;
        let manifest = self.archive.manifest_path();
        let mut f = fs::OpenOptions::new().append(true).open(&manifest)?;
        f.write_all(format!("{line}\n").as_bytes())?;
        f.sync_all()?;
        self.archive.verified.insert(segment);
        Ok(())
    }

    /// Prune recovery at open: a prune without its commit is abandoned (copies discarded, a
    /// `prune-abandon` record); a committed one is finished. Returns whether anything was done.
    pub(in crate::store) fn recover_prune(&mut self) -> Result<bool, Error> {
        let mut did = false;
        for p in self.intents() {
            let committed =
                self.has(|c| matches!(c, Change::PruneCommit { prune, .. } if *prune == p.prune));
            let abandoned =
                self.has(|c| matches!(c, Change::PruneAbandon { prune, .. } if *prune == p.prune));
            if committed {
                if self.archive.is_verified(p.segment) {
                    continue;
                }
                self.report.prune_rechecks += 1;
                did |= self.finish_prune(&p)?;
            } else if !abandoned {
                let tmp = self.archive.tmp_dir(&p.prune);
                if tmp.exists() {
                    fs::remove_dir_all(&tmp)?;
                }
                let seg = self.archive.seg_dir(p.segment);
                if seg.exists() && self.archive.entry(p.segment).is_none() {
                    fs::remove_dir_all(&seg)?;
                }
                self.commit_change(
                    Change::PruneAbandon {
                        prune: p.prune.clone(),
                        provenance: system(&p.prune),
                    },
                    "prune-abandon",
                )?;
                did = true;
            }
        }
        Ok(did)
    }
}
