//! The delivery destination: one append-only outbox file per bot, the stand-in for the owner's
//! client surface until the client lands (M3). It is lookup-capable by operation id (TR-30),
//! so a delivery whose outcome was not recorded before a crash is looked up, never repeated
//! blindly (TR-27).
//!
//! Each line is `{"op": .., "work": .., "text": ..}`, written in one `write` call and synced
//! before the delivery counts as performed. A crash can still cut the last line short; the
//! reader skips a line it cannot parse, and the next append starts on a fresh line so a torn
//! tail never swallows the delivery after it.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use bot_core::redacted::Redacted;
use bot_proto::ids::{AgentId, OperationId};
use bot_proto::journal::OperationResult;
use bot_runner::driver::Destination;
use bot_runner::lookup::{DestinationClass, LookupAnswer};
use serde::{Deserialize, Serialize};

use crate::crash::{CrashPoints, DELIVERY_AFTER_INTENT, DELIVERY_AFTER_PERFORM};

/// One delivered message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Delivered {
    /// The delivery operation id.
    pub op: String,
    /// The logical work it answers.
    pub work: String,
    /// The delivered text.
    pub text: String,
}

/// Reads every delivery in a bot's outbox file (an absent file is empty).
///
/// A line that does not parse is skipped: it is the torn tail of an append a crash cut short,
/// and that delivery never counted as performed (its outcome was not recorded).
///
/// # Errors
///
/// The file could not be read.
pub fn read(path: &Path) -> io::Result<Vec<Delivered>> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut out = Vec::new();
    for line in BufReader::new(file).lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(delivered) = serde_json::from_str(&line) {
            out.push(delivered);
        }
    }
    Ok(out)
}

/// Whether `path` holds bytes and its last byte is not a newline (a torn tail).
fn ends_mid_line(path: &Path) -> io::Result<bool> {
    let mut file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(len - 1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

/// The outbox file of `bot` under `dir`.
#[must_use]
pub fn path_of(dir: &Path, bot: &AgentId) -> PathBuf {
    dir.join(format!("{}.jsonl", bot.as_str()))
}

/// The outbox of one bot for one delivery, as a runner [`Destination`].
#[derive(Debug)]
pub struct Outbox<'a> {
    path: PathBuf,
    work: String,
    crash: &'a mut CrashPoints,
}

impl<'a> Outbox<'a> {
    /// The outbox of `bot` under `dir`, delivering for `work`.
    pub fn new(dir: &Path, bot: &AgentId, work: &str, crash: &'a mut CrashPoints) -> Self {
        Self {
            path: path_of(dir, bot),
            work: work.to_owned(),
            crash,
        }
    }
}

impl Destination for Outbox<'_> {
    type Error = io::Error;

    fn class(&self) -> DestinationClass {
        DestinationClass::LookupCapable
    }

    fn perform(&mut self, op: &OperationId, input: &Redacted) -> io::Result<OperationResult> {
        self.crash.reach(DELIVERY_AFTER_INTENT);
        if let Some(dir) = self.path.parent() {
            bot_journal::create_dir_all_synced(dir).map_err(io::Error::other)?;
        }
        let mut line = serde_json::to_string(&Delivered {
            op: op.to_string(),
            work: self.work.clone(),
            text: input.as_str().to_owned(),
        })
        .map_err(io::Error::other)?;
        line.push('\n');
        if ends_mid_line(&self.path)? {
            // Heal a torn tail: start this delivery on its own line.
            line.insert(0, '\n');
        }
        let existed = self.path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        // One write: the line and its newline reach the file together, never as two calls a
        // crash could separate.
        io::Write::write_all(&mut file, line.as_bytes())?;
        file.sync_all()?;
        if !existed && let Some(dir) = self.path.parent() {
            bot_journal::sync_dir(dir).map_err(io::Error::other)?;
        }
        self.crash.reach(DELIVERY_AFTER_PERFORM);
        Ok(OperationResult::Done)
    }

    fn lookup(&mut self, op: &OperationId) -> io::Result<LookupAnswer> {
        let found = read(&self.path)?.iter().any(|d| d.op == op.as_str());
        Ok(if found {
            LookupAnswer::FoundDone(OperationResult::Done)
        } else {
            LookupAnswer::NotFound
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perform_then_lookup_finds_it_once() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bot = AgentId::new("bot-a").expect("id");
        let op = OperationId::new("op-1").expect("id");
        let mut crash = CrashPoints::disarmed();
        let mut out = Outbox::new(dir.path(), &bot, "w", &mut crash);
        assert_eq!(out.lookup(&op).expect("lookup"), LookupAnswer::NotFound);
        assert_eq!(
            out.perform(&op, &Redacted::literal("hi")).expect("perform"),
            OperationResult::Done
        );
        assert_eq!(
            out.lookup(&op).expect("lookup"),
            LookupAnswer::FoundDone(OperationResult::Done)
        );
        let all = read(&path_of(dir.path(), &bot)).expect("read");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].text, "hi");
    }
    #[test]
    fn a_torn_tail_is_skipped_and_the_next_append_starts_on_its_own_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bot = AgentId::new("bot-a").expect("id");
        let path = path_of(dir.path(), &bot);
        let mut crash = CrashPoints::disarmed();
        let first = OperationId::new("op-1").expect("id");
        Outbox::new(dir.path(), &bot, "w", &mut crash)
            .perform(&first, &Redacted::literal("one"))
            .expect("perform");
        // A crash cut the next line short.
        let mut file = OpenOptions::new().append(true).open(&path).expect("open");
        io::Write::write_all(&mut file, b"{\"op\":\"op-2\",\"wor").expect("torn");
        drop(file);
        assert_eq!(
            read(&path).expect("read").len(),
            1,
            "the torn tail is skipped"
        );

        let third = OperationId::new("op-3").expect("id");
        let mut out = Outbox::new(dir.path(), &bot, "w", &mut crash);
        out.perform(&third, &Redacted::literal("three"))
            .expect("perform");
        let all = read(&path).expect("read");
        let ops: Vec<_> = all.iter().map(|d| d.op.as_str()).collect();
        assert_eq!(ops, ["op-1", "op-3"], "the new delivery was not swallowed");
        let second = OperationId::new("op-2").expect("id");
        assert_eq!(out.lookup(&second).expect("lookup"), LookupAnswer::NotFound);
    }
}
