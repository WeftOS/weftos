//! Event families with sequence, resume and replay (GW-2, GW-18). Node N16.
//!
//! The host keeps the current state of every entity (an upsert keyed by family and entity id,
//! with a version; a deletion is a tombstone) and, per subscription, a log of the events sent
//! on it. Every event:
//! - is dropped when an equal or newer version of its entity is already known, so an older
//!   version never overwrites a newer one;
//! - passes the [`Redactor`] before it is stored for any subscriber;
//! - reaches only subscriptions whose families include it, whose grant carries the event's
//!   scope and whose resource restriction covers its bot.
//!
//! A transcript event carries its spec 13 TS-27 change sequence as its position and is held
//! back until the bot's commit watermark reaches it, so no uncommitted change is shown.
//!
//! A reconnect names its subscription id and last sequence. Inside the replay window the host
//! replays every later event. Outside it, or for an unknown or expired subscription id, the
//! host answers with a snapshot (for an unknown id, under a new subscription id), and events
//! continue after the snapshot's sequence with no gap and no duplicate.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use bot_core::prompt::{Redact, RedactFailed};
use bot_proto::event::{EventBody, Family};
use bot_proto::ids::{AgentId, DurationMs, Seq, TimestampMs};
use serde::{Deserialize, Serialize};

use crate::transport::{Grant, Restriction, Scope};

/// Default replay window by count: at least 10,000 events (GW-18 limits).
pub const REPLAY_MIN_EVENTS: usize = 10_000;

/// Default replay window by age: at least 15 minutes (GW-18 limits).
pub const REPLAY_MIN_AGE: DurationMs = DurationMs(15 * 60 * 1000);

/// The replay window (GW-18 Retention): an event is kept while either bound still holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayWindow {
    min_events: usize,
    min_age: DurationMs,
}

/// A replay-window value outside one quarter to four times its default (GW-18 fixture).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WindowError {
    /// The event count is out of range.
    #[error("replay window event count {0} is outside 2500 to 40000")]
    Events(usize),
    /// The age is out of range.
    #[error("replay window age {0} ms is outside 225000 to 3600000")]
    Age(u64),
}

impl ReplayWindow {
    /// A window of `min_events` events and `min_age`, each within one quarter to four times
    /// its default.
    ///
    /// # Errors
    ///
    /// The first value out of range.
    pub fn new(min_events: usize, min_age: DurationMs) -> Result<Self, WindowError> {
        let events_ok = (REPLAY_MIN_EVENTS / 4..=REPLAY_MIN_EVENTS * 4).contains(&min_events);
        if !events_ok {
            return Err(WindowError::Events(min_events));
        }
        let age_ok = (REPLAY_MIN_AGE.0 / 4..=REPLAY_MIN_AGE.0 * 4).contains(&min_age.0);
        if !age_ok {
            return Err(WindowError::Age(min_age.0));
        }
        Ok(Self {
            min_events,
            min_age,
        })
    }

    /// The window's age bound.
    #[must_use]
    pub fn min_age(&self) -> DurationMs {
        self.min_age
    }
}

impl Default for ReplayWindow {
    fn default() -> Self {
        Self {
            min_events: REPLAY_MIN_EVENTS,
            min_age: REPLAY_MIN_AGE,
        }
    }
}

/// Redacts an event body before it is stored for any subscriber (spec 12 SE-16). A failure
/// withholds the event: the hub stores and sends nothing for it and counts the failure.
pub trait Redactor {
    /// The body with every registered secret value replaced.
    ///
    /// # Errors
    ///
    /// [`RedactFailed`] when the body cannot be redacted; it must not be shown.
    fn redact(&self, body: EventBody) -> Result<EventBody, RedactFailed>;
}

/// A redactor that changes nothing. For tests and for tools that build a hub with no sealed
/// set; the host binary does not use it (it passes a [`JsonRedactor`] over the store's
/// redactor).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRedaction;

impl Redactor for NoRedaction {
    fn redact(&self, body: EventBody) -> Result<EventBody, RedactFailed> {
        Ok(body)
    }
}

/// Redacts an event body by running a text redactor over every string in its JSON form (an
/// object's keys stay). A body that no longer decodes after redaction, or a redactor that
/// fails, withholds the event.
#[derive(Debug, Clone)]
pub struct JsonRedactor<R>(R);

impl<R: Redact> JsonRedactor<R> {
    /// Wraps `inner`.
    #[must_use]
    pub fn new(inner: R) -> Self {
        Self(inner)
    }
}

fn redact_strings(
    value: &mut serde_json::Value,
    redactor: &impl Redact,
) -> Result<(), RedactFailed> {
    match value {
        serde_json::Value::String(text) => *text = redactor.redact(text)?,
        serde_json::Value::Array(items) => {
            for item in items {
                redact_strings(item, redactor)?;
            }
        }
        serde_json::Value::Object(map) => {
            for item in map.values_mut() {
                redact_strings(item, redactor)?;
            }
        }
        _ => {}
    }
    Ok(())
}

impl<R: Redact> Redactor for JsonRedactor<R> {
    fn redact(&self, body: EventBody) -> Result<EventBody, RedactFailed> {
        let mut value = serde_json::to_value(&body).map_err(|_| RedactFailed)?;
        redact_strings(&mut value, &self.0)?;
        serde_json::from_value(value).map_err(|_| RedactFailed)
    }
}

/// A durable subscription id (GW-18).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SubscriptionId(pub String);

/// One entity change, as the host emits it. Build it with [`Emit::upsert`] or
/// [`Emit::tombstone`], so the family always matches the body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Emit {
    family: Family,
    actor_bot: AgentId,
    entity: String,
    version: u64,
    body: Option<EventBody>,
    scope: Scope,
    position: Option<Seq>,
}

impl Emit {
    /// An upsert of `entity` at `version` about `actor_bot`, visible to subscribers whose
    /// grant carries `scope`. The family is the body's.
    #[must_use]
    pub fn upsert(
        actor_bot: AgentId,
        entity: impl Into<String>,
        version: u64,
        body: EventBody,
        scope: Scope,
    ) -> Self {
        Self {
            family: family_of(&body),
            actor_bot,
            entity: entity.into(),
            version,
            body: Some(body),
            scope,
            position: None,
        }
    }

    /// A deletion of `entity` in `family` at `version`.
    #[must_use]
    pub fn tombstone(
        family: Family,
        actor_bot: AgentId,
        entity: impl Into<String>,
        version: u64,
        scope: Scope,
    ) -> Self {
        Self {
            family,
            actor_bot,
            entity: entity.into(),
            version,
            body: None,
            scope,
            position: None,
        }
    }

    /// Sets the TS-27 change sequence of a transcript change.
    #[must_use]
    pub fn at_position(mut self, position: Seq) -> Self {
        self.position = Some(position);
        self
    }
}

/// The family an event body belongs to.
#[must_use]
pub fn family_of(body: &EventBody) -> Family {
    body.family()
}

/// One event as a subscriber receives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// The per-subscription sequence.
    pub seq: Seq,
    /// When the host emitted it.
    pub at: TimestampMs,
    /// The family.
    pub family: Family,
    /// The bot it is about.
    pub actor_bot: AgentId,
    /// The entity id.
    pub entity: String,
    /// The entity version.
    pub version: u64,
    /// The redacted body, or `None` for a tombstone.
    pub body: Option<EventBody>,
    /// For transcript families: the TS-27 change sequence.
    pub position: Option<Seq>,
}

/// The current state of one entity, as a snapshot holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntityState {
    /// The family.
    pub family: Family,
    /// The bot.
    pub actor_bot: AgentId,
    /// The entity id.
    pub entity: String,
    /// Its version.
    pub version: u64,
    /// Its redacted body.
    pub body: EventBody,
    /// For transcript families: the TS-27 change sequence.
    pub position: Option<Seq>,
}

/// What a subscribe or reconnect answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// Every event after the client's last sequence, in order.
    Replay {
        /// The subscription.
        id: SubscriptionId,
        /// The events.
        events: Vec<Event>,
    },
    /// The current state up to sequence `upto`; events continue after it.
    Snapshot {
        /// The subscription (new for a fresh or unknown id).
        id: SubscriptionId,
        /// The sequence the snapshot stands at.
        upto: Seq,
        /// The live entities the subscriber may see.
        entities: Vec<EntityState>,
    },
}

/// What reading a subscription's log from a cursor found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Polled {
    /// The events after the cursor, oldest first, at most the limit asked for. `head` is the
    /// newest sequence the subscription has emitted, so `head` equal to the last event's
    /// sequence (or to the cursor, for none) means the reader has caught up.
    Events {
        /// The events.
        events: Vec<Event>,
        /// The subscription's newest sequence.
        head: Seq,
    },
    /// The subscription is unknown or has expired.
    Gone,
    /// The log no longer holds the event after the cursor (the replay window passed it).
    Behind,
}

impl Opened {
    /// The sequence after which a push should start, when the open answer fixes it: the
    /// snapshot's `upto`, or the sequence before the first replayed event. `None` for a replay
    /// that holds no events (the reader is caught up: start at the subscription's head).
    #[must_use]
    pub fn push_after(&self) -> Option<Seq> {
        match self {
            Opened::Snapshot { upto, .. } => Some(*upto),
            Opened::Replay { events, .. } => events.first().map(|e| Seq(e.seq.0.saturating_sub(1))),
        }
    }

    /// The subscription this answer opened or resumed.
    #[must_use]
    pub fn id(&self) -> &SubscriptionId {
        match self {
            Opened::Replay { id, .. } | Opened::Snapshot { id, .. } => id,
        }
    }
}

/// A subscribe request, after authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Open {
    /// The families wanted; empty means all.
    pub families: BTreeSet<Family>,
    /// For a reconnect: the subscription id and the last sequence the client applied.
    pub resume: Option<(SubscriptionId, Seq)>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct EntityKey {
    family: Family,
    entity: String,
}

#[derive(Debug, Clone)]
struct Current {
    actor_bot: AgentId,
    version: u64,
    body: Option<EventBody>,
    scope: Scope,
    position: Option<Seq>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Filter {
    families: BTreeSet<Family>,
    scopes: BTreeSet<Scope>,
    restriction: Restriction,
}

impl Filter {
    fn admits(&self, family: Family, scope: Scope, bot: &AgentId) -> bool {
        (self.families.is_empty() || self.families.contains(&family))
            && self.scopes.contains(&scope)
            && match &self.restriction {
                Restriction::AllOwned => true,
                Restriction::Bots(bots) => bots.contains(bot),
            }
    }
}

#[derive(Debug, Clone)]
struct Subscription {
    filter: Filter,
    log: VecDeque<Event>,
    last: Seq,
    disconnected_at: Option<TimestampMs>,
}

/// The host's event hub.
#[derive(Debug)]
pub struct EventHub<R> {
    window: ReplayWindow,
    redactor: R,
    current: BTreeMap<EntityKey, Current>,
    held: BTreeMap<AgentId, Vec<(Emit, TimestampMs)>>,
    watermark: BTreeMap<AgentId, Seq>,
    subs: BTreeMap<SubscriptionId, Subscription>,
    next_id: u64,
    id_prefix: String,
    redaction_failures: u64,
}

impl<R: Redactor> EventHub<R> {
    /// An empty hub.
    #[must_use]
    pub fn new(window: ReplayWindow, redactor: R) -> Self {
        Self {
            window,
            redactor,
            current: BTreeMap::new(),
            held: BTreeMap::new(),
            watermark: BTreeMap::new(),
            subs: BTreeMap::new(),
            next_id: 1,
            id_prefix: "sub".to_owned(),
            redaction_failures: 0,
        }
    }

    /// Makes every subscription id this hub issues start `sub-<epoch>-`. A host that restarts
    /// gives its hub a new epoch, so an id issued before the restart can never match a
    /// subscription of the new run (the new hub would otherwise reissue `sub-1` and replay
    /// another stream's events to a client resuming from the old one).
    #[must_use]
    pub fn with_epoch(mut self, epoch: &str) -> Self {
        self.id_prefix = format!("sub-{epoch}");
        self
    }

    /// How many events were withheld because the redactor failed.
    #[must_use]
    pub fn redaction_failures(&self) -> u64 {
        self.redaction_failures
    }

    /// Opens a subscription for `grant`, or resumes one (GW-18).
    pub fn open(&mut self, grant: &Grant, open: Open, now: TimestampMs) -> Opened {
        self.expire(now);
        let filter = Filter {
            families: open.families,
            scopes: grant.scopes.clone(),
            restriction: grant.restriction.clone(),
        };
        if let Some((id, last)) = open.resume
            && let Some(sub) = self.subs.get_mut(&id)
        {
            sub.disconnected_at = None;
            // The log was filtered by the old grant and families; a changed filter must not
            // replay events the new one would refuse, so it answers with a fresh snapshot.
            let same_filter = sub.filter == filter;
            if !same_filter {
                sub.filter = filter;
                sub.log.clear();
            }
            let oldest = sub.log.front().map_or(sub.last.next(), |e| e.seq);
            let in_window = same_filter && last <= sub.last && last.next() >= oldest;
            if in_window {
                let events = sub.log.iter().filter(|e| e.seq > last).cloned().collect();
                return Opened::Replay { id, events };
            }
            let upto = sub.last;
            let entities = snapshot(&self.current, &sub.filter);
            return Opened::Snapshot { id, upto, entities };
        }
        let id = SubscriptionId(format!("{}-{}", self.id_prefix, self.next_id));
        self.next_id += 1;
        let entities = snapshot(&self.current, &filter);
        self.subs.insert(
            id.clone(),
            Subscription {
                filter,
                log: VecDeque::new(),
                last: Seq(0),
                disconnected_at: None,
            },
        );
        Opened::Snapshot {
            id,
            upto: Seq(0),
            entities,
        }
    }

    /// Marks a subscription disconnected at `now`. Its id is kept for the replay window.
    pub fn disconnect(&mut self, id: &SubscriptionId, now: TimestampMs) {
        if let Some(sub) = self.subs.get_mut(id) {
            sub.disconnected_at = Some(now);
        }
    }

    /// Events on `id` after `after`, in order. Empty for an unknown subscription.
    #[must_use]
    pub fn poll(&self, id: &SubscriptionId, after: Seq) -> Vec<Event> {
        self.subs.get(id).map_or_else(Vec::new, |sub| {
            sub.log.iter().filter(|e| e.seq > after).cloned().collect()
        })
    }

    /// Reads up to `limit` events of `id` after `after`, without cloning the whole log. A
    /// reader that stays inside the replay window sees every event once, in order.
    #[must_use]
    pub fn poll_from(&self, id: &SubscriptionId, after: Seq, limit: usize) -> Polled {
        let Some(sub) = self.subs.get(id) else {
            return Polled::Gone;
        };
        if after >= sub.last {
            return Polled::Events {
                events: Vec::new(),
                head: sub.last,
            };
        }
        // The log is contiguous: sequences rise by one and only the front is trimmed.
        let oldest = sub.log.front().map_or(sub.last.next(), |e| e.seq);
        if after.next() < oldest {
            return Polled::Behind;
        }
        let skip = usize::try_from(after.next().0 - oldest.0).unwrap_or(usize::MAX);
        Polled::Events {
            events: sub.log.iter().skip(skip).take(limit).cloned().collect(),
            head: sub.last,
        }
    }

    /// Emits one entity change at `now`. A transcript change above the bot's commit watermark
    /// is held until [`EventHub::advance_watermark`] passes it; one without a position is
    /// dropped. Returns whether the change was applied now (`false` when it is held, dropped,
    /// or not newer than the known version).
    pub fn emit(&mut self, change: Emit, now: TimestampMs) -> bool {
        if change.family == Family::Transcript {
            let committed = self
                .watermark
                .get(&change.actor_bot)
                .copied()
                .unwrap_or(Seq(0));
            match change.position {
                // A transcript change without its change sequence is never shown (GW-18).
                None => return false,
                Some(position) if position <= committed => {}
                Some(_) => {
                    self.held
                        .entry(change.actor_bot.clone())
                        .or_default()
                        .push((change, now));
                    return false;
                }
            }
        }
        self.apply(change, now)
    }

    /// Raises `bot`'s commit watermark (TS-27) and releases the transcript changes it passes,
    /// in position order.
    pub fn advance_watermark(&mut self, bot: &AgentId, watermark: Seq, now: TimestampMs) {
        let current = self.watermark.entry(bot.clone()).or_insert(Seq(0));
        if watermark > *current {
            *current = watermark;
        }
        let Some(held) = self.held.remove(bot) else {
            return;
        };
        let (mut ready, rest): (Vec<_>, Vec<_>) = held
            .into_iter()
            .partition(|(c, _)| c.position.is_some_and(|p| p <= watermark));
        if !rest.is_empty() {
            self.held.insert(bot.clone(), rest);
        }
        ready.sort_by_key(|(c, _)| c.position);
        for (change, _) in ready {
            self.apply(change, now);
        }
    }

    fn apply(&mut self, change: Emit, now: TimestampMs) -> bool {
        let key = EntityKey {
            family: change.family,
            entity: change.entity.clone(),
        };
        if let Some(known) = self.current.get(&key)
            && known.version >= change.version
        {
            return false;
        }
        let body = match change.body.map(|b| self.redactor.redact(b)).transpose() {
            Ok(body) => body,
            Err(RedactFailed) => {
                // Fail closed: nothing is stored or sent for this change.
                self.redaction_failures += 1;
                return false;
            }
        };
        self.current.insert(
            key,
            Current {
                actor_bot: change.actor_bot.clone(),
                version: change.version,
                body: body.clone(),
                scope: change.scope,
                position: change.position,
            },
        );
        for sub in self.subs.values_mut() {
            if !sub
                .filter
                .admits(change.family, change.scope, &change.actor_bot)
            {
                continue;
            }
            sub.last = sub.last.next();
            sub.log.push_back(Event {
                seq: sub.last,
                at: now,
                family: change.family,
                actor_bot: change.actor_bot.clone(),
                entity: change.entity.clone(),
                version: change.version,
                body: body.clone(),
                position: change.position,
            });
            trim(&mut sub.log, self.window, now);
        }
        true
    }

    /// Drops subscriptions disconnected for longer than the replay window's age bound, and
    /// trims every log to the window.
    pub fn expire(&mut self, now: TimestampMs) {
        let age = self.window.min_age;
        self.subs.retain(|_, sub| {
            sub.disconnected_at
                .is_none_or(|at| now.0.saturating_sub(at.0) <= age.0)
        });
        for sub in self.subs.values_mut() {
            trim(&mut sub.log, self.window, now);
        }
    }
}

/// Keeps an event while it is among the newest `min_events` or younger than `min_age`.
fn trim(log: &mut VecDeque<Event>, window: ReplayWindow, now: TimestampMs) {
    while log.len() > window.min_events {
        let Some(front) = log.front() else { break };
        if now.0.saturating_sub(front.at.0) <= window.min_age.0 {
            break;
        }
        log.pop_front();
    }
}

fn snapshot(current: &BTreeMap<EntityKey, Current>, filter: &Filter) -> Vec<EntityState> {
    current
        .iter()
        .filter(|(k, c)| filter.admits(k.family, c.scope, &c.actor_bot))
        .filter_map(|(k, c)| {
            c.body.clone().map(|body| EntityState {
                family: k.family,
                actor_bot: c.actor_bot.clone(),
                entity: k.entity.clone(),
                version: c.version,
                body,
                position: c.position,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeSet;

    use bot_proto::event::ChangeNotice;

    fn grant() -> Grant {
        Grant {
            principal: bot_proto::ids::PrincipalId::new("owner").expect("id"),
            scopes: BTreeSet::from([Scope::Read]),
            restriction: Restriction::AllOwned,
            expires_at: TimestampMs(u64::MAX),
        }
    }

    fn open_hub(hub: &mut EventHub<NoRedaction>) -> SubscriptionId {
        let open = Open {
            families: BTreeSet::new(),
            resume: None,
        };
        hub.open(&grant(), open, TimestampMs(0)).id().clone()
    }

    fn notice(hub: &mut EventHub<NoRedaction>, n: u64, at: u64) {
        let bot = AgentId::new("bot-a").expect("id");
        let body = EventBody::Attention(ChangeNotice {
            actor_bot: Some(bot.clone()),
            detail: format!("n{n}"),
        });
        hub.emit(
            Emit::upsert(bot, format!("e{n}"), 1, body, Scope::Read),
            TimestampMs(at),
        );
    }

    #[test]
    fn poll_from_reads_after_a_cursor_in_pages_and_names_why_it_cannot() {
        let mut hub = EventHub::new(ReplayWindow::default(), NoRedaction);
        let id = open_hub(&mut hub);
        for n in 0..5 {
            notice(&mut hub, n, 1);
        }
        let seqs = |p: Polled| match p {
            Polled::Events { events, head } => {
                (events.iter().map(|e| e.seq.0).collect::<Vec<_>>(), head.0)
            }
            other => panic!("expected events, got {other:?}"),
        };
        assert_eq!(seqs(hub.poll_from(&id, Seq(0), 2)), (vec![1, 2], 5));
        assert_eq!(seqs(hub.poll_from(&id, Seq(2), 10)), (vec![3, 4, 5], 5));
        assert_eq!(seqs(hub.poll_from(&id, Seq(5), 10)), (vec![], 5));
        assert_eq!(seqs(hub.poll_from(&id, Seq(99), 10)), (vec![], 5));
        let other = SubscriptionId("sub-other".to_owned());
        assert_eq!(hub.poll_from(&other, Seq(0), 1), Polled::Gone);
    }

    #[test]
    fn poll_from_says_behind_when_the_window_passed_the_cursor() {
        let window = ReplayWindow::new(2_500, DurationMs(225_000)).expect("window");
        let mut hub = EventHub::new(window, NoRedaction);
        let id = open_hub(&mut hub);
        for n in 0..2_600 {
            notice(&mut hub, n, 0);
        }
        notice(&mut hub, 9_999, 300_000);
        assert_eq!(hub.poll_from(&id, Seq(0), 1), Polled::Behind);
        assert_eq!(hub.poll_from(&id, Seq(100), 1), Polled::Behind);
        assert!(matches!(
            hub.poll_from(&id, Seq(101), 1),
            Polled::Events { .. }
        ));
    }

    #[test]
    fn an_epoch_keeps_subscription_ids_unique_across_hub_lifetimes() {
        let mut first = EventHub::new(ReplayWindow::default(), NoRedaction).with_epoch("a1");
        let mut second = EventHub::new(ReplayWindow::default(), NoRedaction).with_epoch("b2");
        let a = open_hub(&mut first);
        let b = open_hub(&mut second);
        assert_eq!(a.0, "sub-a1-1");
        assert_ne!(a, b);
        let mut plain = EventHub::new(ReplayWindow::default(), NoRedaction);
        assert_eq!(open_hub(&mut plain).0, "sub-1");
    }

    #[test]
    fn window_bounds_are_a_quarter_to_four_times() {
        assert!(ReplayWindow::new(2_500, REPLAY_MIN_AGE).is_ok());
        assert!(ReplayWindow::new(40_000, REPLAY_MIN_AGE).is_ok());
        assert_eq!(
            ReplayWindow::new(2_499, REPLAY_MIN_AGE),
            Err(WindowError::Events(2_499))
        );
        assert_eq!(
            ReplayWindow::new(REPLAY_MIN_EVENTS, DurationMs(3_600_001)),
            Err(WindowError::Age(3_600_001))
        );
    }
}
