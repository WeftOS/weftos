//! The archive manifest and directory of a bot store (TS-28): the manifest lines, the segment
//! and temporary paths, and the load of the manifest with torn-line repair.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::Error;

/// One manifest line: a segment's range, digests and blob list. No text, no value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ManifestEntry {
    pub(super) segment: u64,
    pub(super) prune: String,
    pub(super) first_seq: u64,
    pub(super) last_seq: u64,
    pub(super) first_digest: String,
    pub(super) last_digest: String,
    pub(super) anchor_seq: u64,
    pub(super) blobs: Vec<String>,
    pub(super) journal_checksum: String,
}

/// One line of the manifest file: a segment's entry, or the mark that every finish step of the
/// segment's prune has been checked and nothing is left to do. The mark is its own line (the
/// entry line is never rewritten: the segment-link record holds its checksum). A manifest
/// without marks, as older code wrote it, is read as before and gets its marks at the next open.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ManifestLine {
    Entry(ManifestEntry),
    Verified { verified: u64 },
}

/// The per-bot archive directory and its manifest.
#[derive(Debug, Clone)]
pub(in crate::store) struct Archive {
    pub(super) dir: PathBuf,
    pub(super) manifest: Vec<(ManifestEntry, String)>,
    /// Segments whose finish steps are marked complete.
    pub(super) verified: BTreeSet<u64>,
}

impl Archive {
    pub(in crate::store) fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            manifest: Vec::new(),
            verified: BTreeSet::new(),
        }
    }

    pub(super) fn manifest_path(&self) -> PathBuf {
        self.dir.join("manifest.jsonl")
    }

    pub(super) fn seg_dir(&self, segment: u64) -> PathBuf {
        self.dir.join(format!("seg-{segment}"))
    }

    pub(super) fn tmp_dir(&self, prune: &str) -> PathBuf {
        self.dir.join(format!("tmp-{prune}"))
    }

    pub(super) fn load(&mut self) -> Result<(), Error> {
        self.manifest.clear();
        self.verified.clear();
        let p = self.manifest_path();
        if !p.exists() {
            return Ok(());
        }
        let raw = fs::read(&p)?;
        let complete = raw.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
        if complete < raw.len() {
            // A torn last line: the append of a manifest line a crash cut short. The prune
            // that wrote it has not got past that step (the step is idempotent and appends the
            // line again), so the bytes are kept aside and the manifest is cut back to its
            // last whole line instead of failing every open.
            let torn = p.with_extension("jsonl.torn");
            crate::durable::write_synced_replace(
                &p.with_extension("jsonl.torn.tmp"),
                &torn,
                &raw[complete..],
            )?;
            crate::durable::write_synced_replace(
                &p.with_extension("jsonl.tmp"),
                &p,
                &raw[..complete],
            )?;
        }
        let text = String::from_utf8_lossy(&raw[..complete]);
        for line in text.lines() {
            match serde_json::from_str::<ManifestLine>(line)? {
                ManifestLine::Entry(e) => self.manifest.push((e, line.to_owned())),
                ManifestLine::Verified { verified } => {
                    self.verified.insert(verified);
                }
            }
        }
        Ok(())
    }

    pub(super) fn is_verified(&self, segment: u64) -> bool {
        self.verified.contains(&segment)
    }

    pub(super) fn entry(&self, segment: u64) -> Option<&(ManifestEntry, String)> {
        self.manifest.iter().find(|(e, _)| e.segment == segment)
    }

    /// The anchor checkpoint's commit sequence of the latest prune: a replay cursor below it
    /// lies inside an archived segment.
    pub(in crate::store) fn anchor_seq(&self) -> Option<u64> {
        self.manifest.last().map(|(e, _)| e.anchor_seq)
    }

    pub(super) fn blob_path(&self, addr: &str) -> Option<PathBuf> {
        self.manifest
            .iter()
            .find(|(e, _)| e.blobs.iter().any(|b| b == addr))
            .map(|(e, _)| self.seg_dir(e.segment).join("blobs").join(addr))
    }

    pub(super) fn size(&self) -> Result<u64, Error> {
        fn walk(d: &Path) -> Result<u64, Error> {
            let mut n = 0;
            for e in fs::read_dir(d)? {
                let e = e?;
                let p = e.path();
                n += if p.is_dir() {
                    walk(&p)?
                } else {
                    e.metadata()?.len()
                };
            }
            Ok(n)
        }
        if self.dir.exists() {
            walk(&self.dir)
        } else {
            Ok(0)
        }
    }
}
