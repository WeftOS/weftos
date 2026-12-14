//! In-memory fakes of the six ports, for tests (feature `test-util`).
//!
//! Every fake is deterministic: no clock, no randomness, no I/O. Failures are injected
//! explicitly. Digests are placeholders, never TS-25 digests, so no fixture can pin one.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bot_proto::ids::{
    AttemptId, DurationMs, EntryId, Generation, OperationId, RecordId, Seq, TimestampMs,
};

use crate::prompt::{Redact, RedactFailed};
use crate::redacted::Redacted;

use super::{
    Appended, Capabilities, Clock, Committed, CoreEvent, EntryRead, EpochCommitted, EventSink,
    Gate, GateOutcome, Journal, JournalWrite, Locality, Model, ModelFailure, ModelRequest, Paging,
    RecallHit, RecallQuery, SpillName, SpillRef, SpillStore, StreamPoll,
};

/// A redactor with no secrets registered: it returns the text unchanged. A test names it
/// where the code under test needs a [`Redacted`] and the test is not about redaction.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSecrets;

impl Redact for NoSecrets {
    fn redact(&self, text: &str) -> Result<String, RedactFailed> {
        Ok(text.to_owned())
    }
}

/// The error every fake returns when a failure is injected or an input is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("fake port failure: {0}")]
pub struct FakeError(pub String);

/// A settable clock. Clones share one instant, so a test can hand a clone to the code under
/// test and advance it from outside.
#[derive(Debug, Clone, Default)]
pub struct FakeClock(Arc<AtomicU64>);

impl FakeClock {
    /// A clock at `at`.
    #[must_use]
    pub fn at(at: TimestampMs) -> Self {
        Self(Arc::new(AtomicU64::new(at.0)))
    }

    /// Moves the clock forward by `by`.
    pub fn advance(&self, by: DurationMs) {
        self.0.fetch_add(by.0, Ordering::SeqCst);
    }

    /// Sets the clock. Setting it backwards is allowed only to model a test scenario
    /// explicitly; the port contract says real clocks never go back.
    pub fn set(&self, at: TimestampMs) {
        self.0.store(at.0, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn now(&self) -> TimestampMs {
        TimestampMs(self.0.load(Ordering::SeqCst))
    }
}

/// An in-memory journal with op-keyed idempotence and compare-and-set pointers.
#[derive(Debug, Clone, Default)]
pub struct FakeJournal {
    committed: Vec<Committed>,
    pointers: BTreeMap<String, Generation>,
    fail_next: Option<String>,
}

impl FakeJournal {
    /// An empty journal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes the next append (gated or not) fail with `reason` and write nothing.
    pub fn fail_next_append(&mut self, reason: &str) {
        self.fail_next = Some(reason.to_owned());
    }

    /// Every committed record, in commit order.
    #[must_use]
    pub fn records(&self) -> &[Committed] {
        &self.committed
    }

    fn take_failure(&mut self) -> Result<(), FakeError> {
        match self.fail_next.take() {
            Some(reason) => Err(FakeError(reason)),
            None => Ok(()),
        }
    }

    fn find_op(&self, op: &OperationId) -> Option<&Committed> {
        self.committed
            .iter()
            .find(|c| matches!(&c.write, JournalWrite::Entry(e) if e.op.as_ref() == Some(op)))
    }

    fn push(&mut self, write: &JournalWrite) -> Result<Appended, FakeError> {
        let seq = self.watermark().next();
        let record_id = RecordId::new(format!("rec-{}", seq.0))
            .map_err(|e| FakeError(format!("record id: {e}")))?;
        let digest = format!("fake-digest-{}", seq.0);
        self.committed.push(Committed {
            seq,
            record_id: record_id.clone(),
            digest: digest.clone(),
            write: write.clone(),
        });
        Ok(Appended {
            seq,
            record_id,
            digest,
            replayed: false,
        })
    }

    fn append_inner(&mut self, write: &JournalWrite) -> Result<Appended, FakeError> {
        if let JournalWrite::Entry(entry) = write
            && let Some(op) = &entry.op
            && let Some(done) = self.find_op(op)
        {
            return Ok(Appended {
                seq: done.seq,
                record_id: done.record_id.clone(),
                digest: done.digest.clone(),
                replayed: true,
            });
        }
        self.push(write)
    }
}

impl Journal for FakeJournal {
    type Error = FakeError;

    fn append(&mut self, write: &JournalWrite) -> Result<Appended, FakeError> {
        self.take_failure()?;
        self.append_inner(write)
    }

    fn append_gated(
        &mut self,
        gate: &Gate,
        write: &JournalWrite,
    ) -> Result<GateOutcome, FakeError> {
        self.take_failure()?;
        let current = self.generation(&gate.pointer)?;
        if current != gate.expected {
            return Ok(GateOutcome::Stale { current });
        }
        let appended = self.append_inner(write)?;
        let generation = current.next();
        self.pointers.insert(gate.pointer.clone(), generation);
        Ok(GateOutcome::Committed {
            appended,
            generation,
        })
    }

    fn generation(&self, pointer: &str) -> Result<Generation, FakeError> {
        Ok(self.pointers.get(pointer).copied().unwrap_or_default())
    }

    fn lookup_op(&self, op: &OperationId) -> Result<Option<Committed>, FakeError> {
        Ok(self.find_op(op).cloned())
    }

    fn read_entry(&self, entry: &EntryId) -> Result<Option<EntryRead>, FakeError> {
        let found = self.committed.iter().rev().find_map(|c| match &c.write {
            JournalWrite::Entry(e) if &e.entry_id == entry => Some(e),
            _ => None,
        });
        Ok(found.map(|e| EntryRead {
            entry_id: e.entry_id.clone(),
            kind: e.kind.clone(),
            revision: 0,
            principal: e.principal.clone(),
            actor_bot: e.actor_bot.clone(),
            fields: e.fields.clone(),
        }))
    }

    fn since(&self, after: Seq) -> Result<Vec<Committed>, FakeError> {
        Ok(self
            .committed
            .iter()
            .filter(|c| c.seq > after)
            .cloned()
            .collect())
    }

    fn watermark(&self) -> Seq {
        self.committed.last().map_or(Seq(0), |c| c.seq)
    }
}

/// One scripted provider attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Script {
    /// `start` refuses the attempt with this failure.
    Refuse(ModelFailure),
    /// `start` succeeds and polls return these answers in order; once they run out, every
    /// poll answers [`StreamPoll::Pending`] (a stall).
    Stream(Vec<StreamPoll>),
}

/// A scripted provider: one [`Script`] per `start`, in order.
#[derive(Debug, Clone)]
pub struct ScriptedModel {
    capabilities: Capabilities,
    scripts: VecDeque<Script>,
    live: Option<(AttemptId, VecDeque<StreamPoll>)>,
    requests: Vec<ModelRequest>,
    cancelled: Vec<AttemptId>,
}

impl ScriptedModel {
    /// A provider that runs `scripts` in order. Capabilities default to an on-mesh,
    /// streaming, tool-calling provider with a 200,000-token window.
    #[must_use]
    pub fn new(scripts: impl IntoIterator<Item = Script>) -> Self {
        Self {
            capabilities: Capabilities {
                streaming: true,
                tool_calls: true,
                images: false,
                context_tokens: 200_000,
                locality: Locality::OnMesh,
            },
            scripts: scripts.into_iter().collect(),
            live: None,
            requests: Vec::new(),
            cancelled: Vec::new(),
        }
    }

    /// Replaces the declared capabilities.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Every request started, in order (refused ones included).
    #[must_use]
    pub fn requests(&self) -> &[ModelRequest] {
        &self.requests
    }

    /// Every attempt cancelled, in order.
    #[must_use]
    pub fn cancelled(&self) -> &[AttemptId] {
        &self.cancelled
    }

    /// Scripts not yet started.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.scripts.len()
    }
}

impl Model for ScriptedModel {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn start(&mut self, request: &ModelRequest) -> Result<(), ModelFailure> {
        self.requests.push(request.clone());
        self.live = None;
        match self.scripts.pop_front() {
            Some(Script::Refuse(failure)) => Err(failure),
            Some(Script::Stream(polls)) => {
                self.live = Some((request.attempt.clone(), polls.into()));
                Ok(())
            }
            None => Err(ModelFailure {
                causes: Vec::new(),
                retry_after: None,
                message: "script exhausted".into(),
            }),
        }
    }

    fn poll(&mut self, attempt: &AttemptId) -> StreamPoll {
        match &mut self.live {
            Some((live, polls)) if live == attempt => {
                polls.pop_front().unwrap_or(StreamPoll::Pending)
            }
            _ => StreamPoll::Failed(ModelFailure {
                causes: Vec::new(),
                retry_after: None,
                message: "attempt not live".into(),
            }),
        }
    }

    fn cancel(&mut self, attempt: &AttemptId) {
        if matches!(&self.live, Some((live, _)) if live == attempt) {
            self.live = None;
            self.cancelled.push(attempt.clone());
        }
    }
}

/// A paging index that answers preset hits and records every call.
#[derive(Debug, Clone, Default)]
pub struct FakePaging {
    hits: Vec<RecallHit>,
    queries: Vec<RecallQuery>,
    epochs: Vec<EpochCommitted>,
    fail: Option<String>,
}

impl FakePaging {
    /// An index that answers `hits` to every recall (truncated to the query's limit).
    #[must_use]
    pub fn with_hits(hits: Vec<RecallHit>) -> Self {
        Self {
            hits,
            ..Self::default()
        }
    }

    /// Makes every later call fail with `reason`.
    pub fn fail_with(&mut self, reason: &str) {
        self.fail = Some(reason.to_owned());
    }

    /// Recall queries received.
    #[must_use]
    pub fn queries(&self) -> &[RecallQuery] {
        &self.queries
    }

    /// Epoch commits received.
    #[must_use]
    pub fn epochs(&self) -> &[EpochCommitted] {
        &self.epochs
    }

    fn check(&self) -> Result<(), FakeError> {
        match &self.fail {
            Some(reason) => Err(FakeError(reason.clone())),
            None => Ok(()),
        }
    }
}

impl Paging for FakePaging {
    type Error = FakeError;

    fn recall(&mut self, query: &RecallQuery) -> Result<Vec<RecallHit>, FakeError> {
        self.queries.push(query.clone());
        self.check()?;
        let limit = usize::try_from(query.limit).unwrap_or(usize::MAX);
        Ok(self.hits.iter().take(limit).cloned().collect())
    }

    fn epoch_committed(&mut self, epoch: &EpochCommitted) -> Result<(), FakeError> {
        self.epochs.push(*epoch);
        self.check()
    }
}

/// An event sink that keeps every event.
#[derive(Debug, Clone, Default)]
pub struct RecordingSink {
    events: Vec<CoreEvent>,
    fail: Option<String>,
}

impl RecordingSink {
    /// An empty sink.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes every later emit fail with `reason` (the event is still recorded, so a test can
    /// see it was attempted).
    pub fn fail_with(&mut self, reason: &str) {
        self.fail = Some(reason.to_owned());
    }

    /// Events emitted, in order.
    #[must_use]
    pub fn events(&self) -> &[CoreEvent] {
        &self.events
    }
}

impl EventSink for RecordingSink {
    type Error = FakeError;

    fn emit(&mut self, event: CoreEvent) -> Result<(), FakeError> {
        self.events.push(event);
        match &self.fail {
            Some(reason) => Err(FakeError(reason.clone())),
            None => Ok(()),
        }
    }
}

/// An in-memory tool-output directory.
#[derive(Debug, Clone, Default)]
pub struct MemorySpill {
    files: BTreeMap<SpillName, String>,
    fail: Option<String>,
}

impl MemorySpill {
    /// An empty directory.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes every later write fail with `reason` (disk pressure, write failure).
    pub fn fail_with(&mut self, reason: &str) {
        self.fail = Some(reason.to_owned());
    }

    /// The stored text of `name`.
    #[must_use]
    pub fn file(&self, name: &SpillName) -> Option<&str> {
        self.files.get(name).map(String::as_str)
    }

    /// Number of stored files.
    #[must_use]
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether the directory is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

impl SpillStore for MemorySpill {
    type Error = FakeError;

    fn write(&mut self, name: &SpillName, text: &Redacted) -> Result<SpillRef, FakeError> {
        if let Some(reason) = &self.fail {
            return Err(FakeError(reason.clone()));
        }
        if self.files.contains_key(name) {
            return Err(FakeError(format!("{name} already exists")));
        }
        self.files.insert(name.clone(), text.as_str().to_owned());
        Ok(SpillRef {
            path: format!("tool-output/{name}"),
            bytes: u64::try_from(text.len()).unwrap_or(u64::MAX),
        })
    }

    fn remove_all(&mut self) -> Result<(), FakeError> {
        self.files.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::collections::BTreeMap;

    use bot_proto::ids::{AgentId, PrincipalId};

    use super::*;
    use crate::ports::{EntryWrite, StreamEvent};

    fn entry(id: &str, op: Option<&str>) -> JournalWrite {
        JournalWrite::Entry(EntryWrite {
            entry_id: EntryId::new(id).unwrap(),
            kind: "delivery".into(),
            principal: PrincipalId::new("owner").unwrap(),
            actor_bot: AgentId::new("bot-a").unwrap(),
            fields: BTreeMap::from([("text".to_owned(), "hi".to_owned())]),
            op: op.map(|o| OperationId::new(o).unwrap()),
        })
    }

    #[test]
    fn fake_journal_is_idempotent_on_op_and_gates_generations() {
        let mut j = FakeJournal::new();
        let first = j.append(&entry("e1", Some("op-1"))).unwrap();
        let again = j.append(&entry("e1", Some("op-1"))).unwrap();
        assert!(!first.replayed);
        assert!(again.replayed);
        assert_eq!(again.seq, first.seq);
        assert_eq!(j.watermark(), Seq(1));

        let gate = Gate {
            pointer: "run".into(),
            expected: Generation(0),
        };
        let ok = j.append_gated(&gate, &entry("e2", None)).unwrap();
        assert!(matches!(
            ok,
            GateOutcome::Committed {
                generation: Generation(1),
                ..
            }
        ));
        let stale = j.append_gated(&gate, &entry("e3", None)).unwrap();
        assert_eq!(
            stale,
            GateOutcome::Stale {
                current: Generation(1)
            }
        );
        assert_eq!(j.watermark(), Seq(2));
        assert_eq!(j.since(Seq(1)).unwrap().len(), 1);
        assert!(
            j.lookup_op(&OperationId::new("op-1").unwrap())
                .unwrap()
                .is_some()
        );
        assert!(
            j.read_entry(&EntryId::new("e2").unwrap())
                .unwrap()
                .is_some()
        );

        j.fail_next_append("disk");
        assert!(j.append(&entry("e4", None)).is_err());
        assert_eq!(j.watermark(), Seq(2));
    }

    #[test]
    fn scripted_model_streams_then_stalls_and_cancels() {
        let attempt = AttemptId::new("att-1").unwrap();
        let mut m = ScriptedModel::new([Script::Stream(vec![StreamPoll::Event(
            StreamEvent::TextDelta { text: "a".into() },
        )])]);
        let req = ModelRequest {
            attempt: attempt.clone(),
            role: "coder".into(),
            system: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
        };
        m.start(&req).unwrap();
        assert!(matches!(m.poll(&attempt), StreamPoll::Event(_)));
        assert_eq!(m.poll(&attempt), StreamPoll::Pending);
        m.cancel(&attempt);
        assert_eq!(m.cancelled(), std::slice::from_ref(&attempt));
        assert!(matches!(m.poll(&attempt), StreamPoll::Failed(_)));
        assert!(m.start(&req).is_err());
    }

    #[test]
    fn fake_clock_clones_share_time() {
        let c = FakeClock::at(TimestampMs(1_000));
        let d = c.clone();
        c.advance(DurationMs(500));
        assert_eq!(d.now(), TimestampMs(1_500));
    }

    #[test]
    fn spill_names_cannot_leave_the_directory() {
        for bad in ["", ".", "..", "a/b", "a\\b", "x\ny"] {
            assert!(SpillName::try_new(bad).is_err(), "{bad:?}");
        }
        let name = SpillName::try_new("out-1.txt").unwrap();
        let mut s = MemorySpill::new();
        let abc = Redacted::through(&NoSecrets, "abc").unwrap();
        assert_eq!(s.write(&name, &abc).unwrap().bytes, 3);
        assert!(s.write(&name, &abc).is_err());
        s.remove_all().unwrap();
        assert!(s.is_empty());
    }
}
