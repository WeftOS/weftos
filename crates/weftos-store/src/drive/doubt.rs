//! Deletes that a stopped run may or may not have made.
//!
//! Before a push asks the store to delete a path it appends the path to `.drive/delete.intent.jsonl`.
//! One that was asked for and is not recorded in the saved index is unknown: the answer was lost,
//! the delete marker was not written, or the run stopped. Deleting it again could delete a file that
//! someone has put back since. So its index entry is dropped instead, after which neither side
//! deletes anything: a file still here is sent as new, and one still in the store is brought back by
//! the next pull. Such a delete is thereby undone, never repeated. A delete that was never asked for
//! is not written down, and is made by the next push.
//!
//! A pull writes down, before the first of them, the files it is about to remove. After one that
//! did not save its index, a file that is gone would be taken by the next push for a delete made
//! here, so its entry is dropped too. A file put back with the same bytes is not the one recorded,
//! and is forgotten as well.
//!
//! Everything here is called under the drive lock.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::alias::Names;
use super::index::{Entry, Index, Local, local_state, mtime_ns};
use super::mounts::Mounts;
use super::{DRIVE_DIR, DriveError, Result, log_event};

const NAME: &str = "delete.intent.jsonl";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Line {
    /// Asked of the store by a push.
    Asked(String),
    /// Gone from the store, and about to be removed here by a pull.
    Pulled(String),
}

#[derive(Debug, Default)]
struct Doubt {
    asked: BTreeSet<String>,
    pulled: BTreeSet<String>,
}

fn path(dest: &Path) -> PathBuf {
    dest.join(DRIVE_DIR).join(NAME)
}

/// Add `lines` and make them durable before returning.
fn append(dest: &Path, lines: impl Iterator<Item = Line>) -> Result<()> {
    let mut text = Vec::new();
    for line in lines {
        serde_json::to_writer(&mut text, &line)?;
        text.push(b'\n');
    }
    if text.is_empty() {
        return Ok(());
    }
    let path = path(dest);
    // Made this way, the new name is itself durable.
    if !path.try_exists()? {
        crate::fs::write_atomic(&path, b"").map_err(|e| DriveError::Io(e.to_string()))?;
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    file.write_all(&text)?;
    file.sync_data()?;
    Ok(())
}

impl Doubt {
    /// `None` when nothing is written down. A file that is there and cannot be read is an error:
    /// taken as empty it would let a delete be repeated.
    fn load(dest: &Path) -> Result<Option<Self>> {
        let file = path(dest);
        let bytes = match std::fs::read(&file) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut d = Self::default();
        // A last line without its newline was being written when the run stopped, so what it
        // names was not yet asked for or removed.
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let Some(line) = line.strip_suffix(b"\n") else { break };
            match serde_json::from_slice(line) {
                Ok(Line::Asked(p)) => d.asked.insert(p),
                Ok(Line::Pulled(p)) => d.pulled.insert(p),
                Err(e) => {
                    return Err(DriveError::Json(format!(
                        "{}: {e}. It names deletes that may already have been made. Before removing \
                         it, check that no file it was meant to protect has been put back",
                        file.display()
                    )));
                }
            };
        }
        Ok(Some(d))
    }

    /// Replace what is written down.
    fn save(self, dest: &Path) -> Result<()> {
        if self.asked.is_empty() && self.pulled.is_empty() {
            return match std::fs::remove_file(path(dest)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
                _ => Ok(()),
            };
        }
        let asked = self.asked.into_iter().map(Line::Asked);
        let mut text = Vec::new();
        for line in asked.chain(self.pulled.into_iter().map(Line::Pulled)) {
            serde_json::to_writer(&mut text, &line)?;
            text.push(b'\n');
        }
        crate::fs::write_atomic(&path(dest), &text).map_err(|e| DriveError::Io(e.to_string()))
    }
}

#[cfg(test)]
thread_local! {
    /// Set by a test to stop a run just before it saves its index.
    pub(crate) static STOP: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Where a test stops a run dead.
pub(crate) fn stop_here() -> Result<()> {
    #[cfg(test)]
    if STOP.with(std::cell::Cell::get) {
        return Err(DriveError::Io("stopped by a test".into()));
    }
    Ok(())
}

/// Write down that the store is about to be asked to delete `rel`.
pub(crate) fn asking(dest: &Path, rel: &str) -> Result<()> {
    append(dest, std::iter::once(Line::Asked(rel.to_owned())))
}

/// Write down what a pull is about to remove.
pub(crate) fn plan_pull<'a>(dest: &Path, deletes: impl Iterator<Item = &'a str>) -> Result<()> {
    append(dest, deletes.map(|p| Line::Pulled(p.to_owned())))
}

/// End a push whose index is saved: of what it asked for, only the paths in `asked` (the store may
/// have deleted them) can still be doubtful.
pub(crate) fn finish(dest: &Path, index: &mut Index, asked: &BTreeSet<String>) -> Result<()> {
    let Some(mut d) = Doubt::load(dest)? else { return Ok(()) };
    let mounts = Mounts::look(dest, index);
    // One under a mount was not looked at by this run: it stays written down.
    d.asked.retain(|p| asked.contains(p) || mounts.holding_now(p));
    d.save(dest)?;
    recover(dest, index)
}

/// Drop from the index what is written down and in doubt. The index is saved before the paths are
/// taken off the list, so a crash in between leaves it to be done again.
pub(crate) fn recover(dest: &Path, index: &mut Index) -> Result<()> {
    // Saved even when nothing is left in it, which clears a line cut off by a stopped run.
    let Some(d) = Doubt::load(dest)? else { return Ok(()) };
    let mounts = Mounts::look(dest, index);
    let mut seen = Names::default();
    // A conflict is the store refusing the delete: that one is settled.
    let open = |p: &String| index.entries.contains_key(p) && !index.conflicts.contains_key(p);
    let mut forget = BTreeSet::new();
    let mut waiting = Doubt::default();
    for rel in d.asked.iter().filter(|p| open(p)) {
        if mounts.holding_now(rel) {
            waiting.asked.insert(rel.clone());
        // A rename by case only, on a volume that ignores case: the old name's delete is part of
        // it, and dropping the entry would bring the old name back over the new one.
        } else if seen.there(dest, rel)? || std::fs::symlink_metadata(dest.join(rel)).is_err() {
            forget.insert(rel.clone());
        }
    }
    for rel in d.pulled.iter().filter(|p| open(p)) {
        if mounts.holding_now(rel) {
            waiting.pulled.insert(rel.clone());
        } else if !seen.there(dest, rel)?
            || index
                .entries
                .get(rel)
                .map_or(Ok(false), |e| put_back_since(dest, rel, e))?
        {
            forget.insert(rel.clone());
        }
    }
    if !forget.is_empty() {
        for rel in &forget {
            index.entries.remove(rel);
            log_event(dest, "delete-unknown", rel);
        }
        index.save(dest)?;
    }
    waiting.save(dest)
}

/// Whether the file at `rel` holds the recorded bytes and yet is not the file that was recorded:
/// it was written again. A delete applied to it would take what someone put back. One with other
/// bytes is an edit, which no delete removes.
fn put_back_since(dest: &Path, rel: &str, entry: &Entry) -> Result<bool> {
    let md = std::fs::symlink_metadata(dest.join(rel))?;
    if (md.len(), mtime_ns(&md)) == (entry.size, entry.mtime_ns) {
        return Ok(false);
    }
    let local = local_state(dest, rel, Some(entry), u64::MAX, entry.link)?;
    Ok(matches!(local, Local::Unchanged))
}
