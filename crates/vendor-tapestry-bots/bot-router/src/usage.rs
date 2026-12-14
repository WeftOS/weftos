//! IR-11 usage records: the attempt-open and closing records on the journal. Node N09.
//!
//! One record pair per provider attempt: an attempt-open record appended before dispatch
//! (attempt id, role, provider, model, started-at, the IR-14 reservation and, for the
//! embedding role, the binding list), and a closing record with the usage. Retries and
//! fallbacks each get their own pair. After a restart an open attempt without a close is
//! closed as interrupted with unknown tokens; its reservation stays charged; the router never
//! repeats the call. Records hold ids, names and numbers only: no text, no vector, no value.
//!
//! Records travel through the journal port as entries of kind [`USAGE_KIND`] whose field
//! [`RECORD_FIELD`] holds the record as JSON.

use std::collections::{BTreeMap, BTreeSet};

use bot_core::ports::{EntryWrite, Journal, JournalWrite};
use bot_proto::ids::{AgentId, AttemptId, EntryId, PrincipalId, RequestId, Seq, TimestampMs};
use bot_proto::locality::{self, OutageMark};
use bot_proto::turn::Usage;
use serde::{Deserialize, Serialize};

use crate::roles::{Candidate, Role};

/// Entry kind of a usage record.
pub const USAGE_KIND: &str = "usage";
/// Entry kind of a routing change (IR-12, IR-13).
pub const ROUTING_KIND: &str = "routing_change";
/// Entry kind of a router outcome the owner is told about (review skipped, locality
/// unavailable, budget refusals).
pub const OUTCOME_KIND: &str = "router_outcome";
/// Field holding the record's JSON.
pub const RECORD_FIELD: &str = "record";

/// One binding of an embedding attempt (IR-11 round 11b, PG-34): pointers and digests only.
/// Same serde shape as the binding `bot-journal` writes for the paging index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "binding", rename_all = "snake_case")]
pub enum Binding {
    /// A chunk of an admitted entry.
    Chunk {
        /// Entry id.
        entry_id: String,
        /// Entry revision.
        revision: u64,
        /// Field path.
        field: String,
        /// Byte offset in the corrected form.
        offset: u64,
        /// Byte length.
        len: u64,
        /// The TS-25 digest of the original entry's record.
        entry_digest: String,
    },
    /// A recall query.
    Recall {
        /// The recall tool call's operation id (TR-27).
        op_id: String,
        /// The digest of the runner's intent record for that call.
        intent_digest: String,
    },
}

/// Token counts; `None` is unknown, never zero (IR-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Tokens {
    /// Input tokens, excluding cache reads and writes.
    pub input: Option<u64>,
    /// Output tokens.
    pub output: Option<u64>,
    /// Cache-read tokens.
    pub cache_read: Option<u64>,
    /// Cache-write tokens.
    pub cache_write: Option<u64>,
}

/// How a provider counts input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCounting {
    /// Input already excludes cache reads and writes.
    Separate,
    /// Input includes cache reads and writes (overlapping totals).
    Overlapping,
}

impl Tokens {
    /// All unknown.
    #[must_use]
    pub const fn unknown() -> Self {
        Self {
            input: None,
            output: None,
            cache_read: None,
            cache_write: None,
        }
    }

    /// Normalizes a provider report to the IR-11 rule: input excludes cache tokens.
    #[must_use]
    pub fn from_report(u: Usage, counting: InputCounting) -> Self {
        let input = match counting {
            InputCounting::Separate => u.input,
            InputCounting::Overlapping => u
                .input
                .saturating_sub(u.cache_read)
                .saturating_sub(u.cache_write),
        };
        Self {
            input: Some(input),
            output: Some(u.output),
            cache_read: Some(u.cache_read),
            cache_write: Some(u.cache_write),
        }
    }

    /// Whether any field is unknown.
    #[must_use]
    pub fn any_unknown(&self) -> bool {
        self.input.is_none()
            || self.output.is_none()
            || self.cache_read.is_none()
            || self.cache_write.is_none()
    }
}

/// How an attempt ended (IR-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum EndCause {
    /// Finished normally.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled (stall, supersede, cancel, output limit).
    Cancelled,
    /// Closed at restart with no closing append.
    Interrupted,
}

/// The attempt-open record, appended before dispatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Open {
    /// Durable attempt id (TR-27).
    pub attempt: AttemptId,
    /// The provider.
    pub provider: String,
    /// The model.
    pub model: String,
    /// The router role.
    pub role: String,
    /// The bot.
    pub bot: AgentId,
    /// The owner principal.
    pub principal: PrincipalId,
    /// The logical request.
    pub request: RequestId,
    /// The step of the turn.
    pub step: u32,
    /// The attempt number of the step, from 1.
    pub attempt_number: u32,
    /// Position in the resolved list (0 is the primary).
    pub fallback_position: u32,
    /// UTC milliseconds.
    pub started_at: TimestampMs,
    /// The IR-14 reservation in minor units (0 for a role without a ceiling).
    pub reservation: u64,
    /// The embedding binding list (empty for other roles).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<Binding>,
}

/// The closing record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Close {
    /// The attempt it closes.
    pub attempt: AttemptId,
    /// UTC milliseconds.
    pub ended_at: TimestampMs,
    /// How it ended.
    pub end: EndCause,
    /// Usage; unknown fields are `None`.
    pub tokens: Tokens,
    /// The real cost in minor units, when the usage is known and the role is priced.
    pub cost: Option<u64>,
    /// The provider billed above the reservation (IR-14).
    #[serde(default)]
    pub over_reservation: bool,
}

/// One usage record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Record {
    /// Attempt-open.
    Open(Open),
    /// Closing.
    Close(Close),
}

/// A usage record could not be written or read.
#[derive(Debug, thiserror::Error)]
pub enum UsageError<E: std::error::Error + 'static> {
    /// The journal failed.
    #[error("journal failed")]
    Journal(#[source] E),
    /// The record is malformed or lacks its principal or acting bot (IR-11).
    #[error("usage record rejected: {0}")]
    Rejected(String),
}

/// Builds the attempt-open record for a candidate (IR-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptInfo {
    /// The attempt id.
    pub attempt: AttemptId,
    /// The role.
    pub role: Role,
    /// The bot.
    pub bot: AgentId,
    /// The owner principal.
    pub principal: PrincipalId,
    /// The logical request.
    pub request: RequestId,
    /// The step.
    pub step: u32,
    /// The attempt number of the step, from 1.
    pub attempt_number: u32,
}

impl Open {
    /// The open record of `info` on `candidate`, started at `now`.
    #[must_use]
    pub fn new(
        info: &AttemptInfo,
        candidate: &Candidate,
        now: TimestampMs,
        reservation: u64,
    ) -> Self {
        Self {
            attempt: info.attempt.clone(),
            provider: candidate.entry.provider.clone(),
            model: candidate.entry.model.clone(),
            role: info.role.as_str().to_owned(),
            bot: info.bot.clone(),
            principal: info.principal.clone(),
            request: info.request.clone(),
            step: info.step,
            attempt_number: info.attempt_number,
            fallback_position: u32::try_from(candidate.position).unwrap_or(u32::MAX),
            started_at: now,
            reservation,
            bindings: Vec::new(),
        }
    }
}

fn entry_id<E: std::error::Error>(prefix: &str, a: &AttemptId) -> Result<EntryId, UsageError<E>> {
    EntryId::new(format!("{prefix}-{}", a.as_str()))
        .map_err(|e| UsageError::Rejected(e.to_string()))
}

/// Appends one usage record for `bot` and `principal`.
///
/// # Errors
///
/// [`UsageError::Rejected`] when the record's bot or principal differ from the writer's (a
/// record without them cannot be built: ids are never empty); a journal failure.
pub fn append<J: Journal>(
    journal: &mut J,
    principal: &PrincipalId,
    bot: &AgentId,
    record: &Record,
) -> Result<Seq, UsageError<J::Error>> {
    let (prefix, attempt) = match record {
        Record::Open(o) => {
            if &o.principal != principal || &o.bot != bot {
                return Err(UsageError::Rejected(
                    "principal or acting bot differs from the writer".into(),
                ));
            }
            ("usage-open", &o.attempt)
        }
        Record::Close(c) => ("usage-close", &c.attempt),
    };
    let json = serde_json::to_string(record).map_err(|e| UsageError::Rejected(e.to_string()))?;
    let write = JournalWrite::Entry(EntryWrite {
        entry_id: entry_id(prefix, attempt)?,
        kind: USAGE_KIND.to_owned(),
        principal: principal.clone(),
        actor_bot: bot.clone(),
        fields: BTreeMap::from([(RECORD_FIELD.to_owned(), json)]),
        op: None,
    });
    journal
        .append(&write)
        .map(|a| a.seq)
        .map_err(UsageError::Journal)
}

/// Every usage record on the journal, in commit order.
///
/// # Errors
///
/// A journal failure, or a malformed record.
pub fn records<J: Journal>(journal: &J) -> Result<Vec<Record>, UsageError<J::Error>> {
    let mut out = Vec::new();
    for c in journal.since(Seq(0)).map_err(UsageError::Journal)? {
        if let JournalWrite::Entry(e) = &c.write
            && e.kind == USAGE_KIND
        {
            let text = e
                .fields
                .get(RECORD_FIELD)
                .ok_or_else(|| UsageError::Rejected("no record field".into()))?;
            let r: Record =
                serde_json::from_str(text).map_err(|err| UsageError::Rejected(err.to_string()))?;
            if let Record::Open(o) = &r
                && (o.principal != e.principal || o.bot != e.actor_bot)
            {
                return Err(UsageError::Rejected(
                    "principal or acting bot mismatch".into(),
                ));
            }
            out.push(r);
        }
    }
    Ok(out)
}

/// An attempt with its open record and, once closed, its close (IR-11).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptRecord {
    /// The open record.
    pub open: Open,
    /// The close, if any.
    pub close: Option<Close>,
}

/// Pairs open and close records by attempt id, in open order.
#[must_use]
pub fn attempts(records: &[Record]) -> Vec<AttemptRecord> {
    let closes: BTreeMap<&AttemptId, &Close> = records
        .iter()
        .filter_map(|r| match r {
            Record::Close(c) => Some((&c.attempt, c)),
            Record::Open(_) => None,
        })
        .collect();
    records
        .iter()
        .filter_map(|r| match r {
            Record::Open(o) => Some(AttemptRecord {
                open: o.clone(),
                close: closes.get(&o.attempt).map(|c| (*c).clone()),
            }),
            Record::Close(_) => None,
        })
        .collect()
}

/// Closes every attempt left open by a crash as interrupted with unknown tokens (IR-11 crash
/// recovery). The reservation stays charged (the close has no cost, so the budget charges
/// the reservation); the router does not repeat the call. Returns the attempts closed.
///
/// # Errors
///
/// A journal failure.
pub fn recover<J: Journal>(
    journal: &mut J,
    principal: &PrincipalId,
    bot: &AgentId,
    now: TimestampMs,
) -> Result<Vec<AttemptId>, UsageError<J::Error>> {
    let open: Vec<AttemptId> = attempts(&records(journal)?)
        .into_iter()
        .filter(|a| a.close.is_none() && &a.open.bot == bot)
        .map(|a| a.open.attempt)
        .collect();
    for attempt in &open {
        let close = Record::Close(Close {
            attempt: attempt.clone(),
            ended_at: now,
            end: EndCause::Interrupted,
            tokens: Tokens::unknown(),
            cost: None,
            over_reservation: false,
        });
        append(journal, principal, bot, &close)?;
    }
    Ok(open)
}

fn clearing_json(c: &crate::roles::Clearing) -> serde_json::Value {
    match c {
        crate::roles::Clearing::Role(r) => serde_json::json!({ "role": r.as_str() }),
        crate::roles::Clearing::BotEmbedding(b) => {
            serde_json::json!({ "bot_embedding": b.as_str() })
        }
    }
}

/// Records an accepted routing change on the journal (IR-12: each change of roles, fallbacks
/// and ceilings is recorded; IR-13 clearings likewise). Call after [`crate::roles::Routing::apply`]
/// accepted it; the change is written by the owner principal.
///
/// # Errors
///
/// A journal failure, or a change that cannot be encoded.
pub fn record_routing<J: Journal>(
    journal: &mut J,
    owner: &PrincipalId,
    bot: &AgentId,
    change: &crate::roles::Change,
) -> Result<Seq, UsageError<J::Error>> {
    use crate::roles::Change;
    let body = match change {
        Change::Load(raw) => serde_json::json!({ "load": raw }),
        Change::Clear(c) => serde_json::json!({ "clear": clearing_json(c) }),
        Change::Restore(c) => serde_json::json!({ "restore": clearing_json(c) }),
    };
    let id = EntryId::new(format!("routing-{}", journal.watermark().0 + 1))
        .map_err(|e| UsageError::Rejected(e.to_string()))?;
    let write = JournalWrite::Entry(EntryWrite {
        entry_id: id,
        kind: ROUTING_KIND.to_owned(),
        principal: owner.clone(),
        actor_bot: bot.clone(),
        fields: BTreeMap::from([(RECORD_FIELD.to_owned(), body.to_string())]),
        op: None,
    });
    journal
        .append(&write)
        .map(|a| a.seq)
        .map_err(UsageError::Journal)
}

fn outage_marks<J: Journal>(
    journal: &J,
    bot: &AgentId,
    role: Role,
) -> Result<Vec<OutageMark>, UsageError<J::Error>> {
    let mut marks = Vec::new();
    for c in journal.since(Seq(0)).map_err(UsageError::Journal)? {
        if let JournalWrite::Entry(e) = &c.write
            && &e.actor_bot == bot
            && e.fields.get(locality::ROLE_FIELD).map(String::as_str) == Some(role.as_str())
        {
            match e.kind.as_str() {
                locality::UNAVAILABLE_KIND => marks.push(OutageMark::Unavailable),
                locality::SERVED_KIND => marks.push(OutageMark::Served),
                _ => {}
            }
        }
    }
    Ok(marks)
}

fn locality_write(
    journal_next: Seq,
    principal: &PrincipalId,
    bot: &AgentId,
    role: Role,
    kind: &str,
) -> Result<JournalWrite, String> {
    let id = EntryId::new(format!("locality-{}", journal_next.0)).map_err(|e| e.to_string())?;
    Ok(JournalWrite::Entry(EntryWrite {
        entry_id: id,
        kind: kind.to_owned(),
        principal: principal.clone(),
        actor_bot: bot.clone(),
        fields: BTreeMap::from([(locality::ROLE_FIELD.to_owned(), role.as_str().to_owned())]),
        op: None,
    }))
}

/// Whether a locality outage of `role` is open for `bot` on the journal (Q12, the rule of
/// [`bot_proto::locality::outage_open`]).
///
/// # Errors
///
/// A journal failure.
pub fn locality_outage_open<J: Journal>(
    journal: &J,
    bot: &AgentId,
    role: Role,
) -> Result<bool, UsageError<J::Error>> {
    Ok(locality::outage_open(outage_marks(journal, bot, role)?))
}

/// Records a locality-unavailable outcome (IR-13, Q12): when no outage of `role` is open for
/// `bot`, appends the value-free locality-unavailable record and returns `true` (tell the
/// owner now); inside an open outage it appends nothing and returns `false`, also after a
/// restart.
///
/// # Errors
///
/// A journal failure.
pub fn record_locality_unavailable<J: Journal>(
    journal: &mut J,
    principal: &PrincipalId,
    bot: &AgentId,
    role: Role,
) -> Result<bool, UsageError<J::Error>> {
    if !locality::notice_due(outage_marks(journal, bot, role)?) {
        return Ok(false);
    }
    let next = Seq(journal.watermark().0 + 1);
    let write = locality_write(next, principal, bot, role, locality::UNAVAILABLE_KIND)
        .map_err(UsageError::Rejected)?;
    journal.append(&write).map_err(UsageError::Journal)?;
    Ok(true)
}

/// Records that an on-mesh entry served `role` for `bot`: ends an open outage (the next one
/// notifies again, Q12). Appends nothing when no outage is open; returns whether it appended.
///
/// # Errors
///
/// A journal failure.
pub fn record_locality_served<J: Journal>(
    journal: &mut J,
    principal: &PrincipalId,
    bot: &AgentId,
    role: Role,
) -> Result<bool, UsageError<J::Error>> {
    if !locality_outage_open(journal, bot, role)? {
        return Ok(false);
    }
    let next = Seq(journal.watermark().0 + 1);
    let write = locality_write(next, principal, bot, role, locality::SERVED_KIND)
        .map_err(UsageError::Rejected)?;
    journal.append(&write).map_err(UsageError::Journal)?;
    Ok(true)
}

/// Sums of one token class: known values only, with the unknown count beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sum {
    /// The sum of known values.
    pub known: u64,
    /// Records whose value is unknown.
    pub unknown: u64,
}

impl Sum {
    fn add(&mut self, v: Option<u64>) {
        match v {
            Some(n) => self.known = self.known.saturating_add(n),
            None => self.unknown += 1,
        }
    }
}

/// The settings summary of one (provider, role) (IR-11).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Summary {
    /// Logical requests: distinct request ids.
    pub requests: u64,
    /// Attempts: records.
    pub attempts: u64,
    /// Input tokens.
    pub input: Sum,
    /// Output tokens.
    pub output: Sum,
    /// Cache-read tokens.
    pub cache_read: Sum,
    /// Cache-write tokens.
    pub cache_write: Sum,
}

/// Summaries per (provider, role); an open attempt counts its tokens as unknown.
#[must_use]
pub fn summarize(records: &[Record]) -> BTreeMap<(String, String), Summary> {
    let mut out: BTreeMap<(String, String), Summary> = BTreeMap::new();
    let mut requests: BTreeMap<(String, String), BTreeSet<RequestId>> = BTreeMap::new();
    for a in attempts(records) {
        let key = (a.open.provider.clone(), a.open.role.clone());
        let s = out.entry(key.clone()).or_default();
        s.attempts += 1;
        let t = a.close.map_or_else(Tokens::unknown, |c| c.tokens);
        s.input.add(t.input);
        s.output.add(t.output);
        s.cache_read.add(t.cache_read);
        s.cache_write.add(t.cache_write);
        requests.entry(key).or_default().insert(a.open.request);
    }
    for (key, ids) in requests {
        if let Some(s) = out.get_mut(&key) {
            s.requests = ids.len() as u64;
        }
    }
    out
}
