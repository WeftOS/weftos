//! The event pump: feeds each pushed connection from its subscription's log.
//!
//! The hub (`bot_host::events`) keeps, per subscription, a replay log of events numbered by a
//! per-stream sequence. A pushed connection holds a cursor into that log. Each pump reads what
//! follows the cursor and offers it to the connection's queue; the cursor moves only for a
//! line the queue accepted. So an event is queued once and in order (no gap, no duplicate),
//! and a connection that cannot keep up simply stays behind in the log. Nothing here blocks.
//!
//! A queue that stays full without progress for [`PumpConfig::stall`] drops the connection as
//! a slow consumer; a cursor the log no longer reaches drops it as behind the window. Either
//! way the close names its reason, and the client resumes from its own position (or takes a
//! snapshot). A quiet connection gets a heartbeat naming the stream's newest sequence, so a
//! client can tell "nothing happened" from "something was lost".

use bot_host::events::{Event, EventHub, Polled, Redactor, SubscriptionId};
use bot_proto::PROTO_VERSION;
use bot_proto::event::EventEnvelope;
use bot_proto::ids::{PrincipalId, Seq, StreamId, TimestampMs};
use serde_json::{Value, json};

use crate::config::EventsConfig;
use crate::server::{CloseReason, EventFeed, Offer};

/// The pump's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PumpConfig {
    /// Events read from the log per step.
    pub batch: usize,
    /// Quiet time before a heartbeat, in milliseconds.
    pub heartbeat_ms: u64,
    /// Time a full queue may make no progress, in milliseconds.
    pub stall_ms: u64,
}

impl From<&EventsConfig> for PumpConfig {
    fn from(c: &EventsConfig) -> Self {
        Self {
            batch: c.batch,
            heartbeat_ms: c.heartbeat_ms,
            stall_ms: c.stall_ms,
        }
    }
}

/// One pushed connection.
#[derive(Debug)]
struct Pusher<F> {
    conn: u64,
    feed: F,
    id: SubscriptionId,
    after: Seq,
    beat_at: u64,
    full_since: Option<u64>,
}

/// What a pump step decided about one connection.
enum Fate {
    Keep,
    /// The connection is finished; close it with `reason` when it is still reachable.
    Drop(Option<CloseReason>),
}

/// Every pushed connection of the host.
#[derive(Debug)]
pub struct Pushers<F> {
    list: Vec<Pusher<F>>,
    cfg: PumpConfig,
}

/// The wire form of one hub event: `{"event": <envelope>}`. A tombstone, or a body that does
/// not encode, keeps its sequence with a null body so the stream stays contiguous.
#[must_use]
pub fn event_line(owner: &PrincipalId, stream: &SubscriptionId, event: &Event) -> Option<String> {
    let body = event
        .body
        .as_ref()
        .and_then(|b| serde_json::to_value(b).ok())
        .and_then(|v| v.get("body").cloned())
        .unwrap_or(Value::Null);
    let envelope = EventEnvelope {
        proto_version: PROTO_VERSION,
        stream: StreamId::new(stream.0.as_str()).ok()?,
        seq: event.seq,
        at: event.at,
        principal: owner.clone(),
        actor_bot: event.actor_bot.clone(),
        family: event.family.as_str().to_owned(),
        body,
    };
    Some(json!({"event": envelope}).to_string())
}

/// The wire form of a heartbeat.
#[must_use]
pub fn heartbeat_line(stream: &SubscriptionId, head: Seq, at: TimestampMs) -> String {
    json!({"heartbeat": {"stream": stream.0, "seq": head.0, "at": at.0}}).to_string()
}

impl<F: EventFeed> Pushers<F> {
    /// No connections.
    #[must_use]
    pub fn new(cfg: PumpConfig) -> Self {
        Self {
            list: Vec::new(),
            cfg,
        }
    }

    /// How many connections are being pushed to.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether no connection is being pushed to.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Starts pushing `id` to connection `conn`, from the event after `after`. A connection
    /// has one feed and a subscription is pushed to one connection: an earlier feed of either
    /// ends (silently; its client has moved on).
    pub fn register(&mut self, conn: u64, feed: F, id: SubscriptionId, after: Seq, now: u64) {
        self.list.retain(|p| p.conn != conn && p.id != id);
        self.list.push(Pusher {
            conn,
            feed,
            id,
            after,
            beat_at: now,
            full_since: None,
        });
    }

    /// Feeds every connection what its subscription has logged since its cursor, then
    /// heartbeats the quiet ones. Connections that ended are removed and their subscriptions
    /// marked disconnected, so their replay window starts.
    pub fn pump<R: Redactor>(
        &mut self,
        hub: &mut EventHub<R>,
        owner: &PrincipalId,
        now: TimestampMs,
    ) {
        for mut p in std::mem::take(&mut self.list) {
            match self.step(&mut p, hub, owner, now) {
                Fate::Keep => self.list.push(p),
                Fate::Drop(reason) => {
                    hub.disconnect(&p.id, now);
                    if let Some(reason) = reason {
                        crate::log(&format!("events: closing {} ({})", p.id.0, reason.as_str()));
                        p.feed.close(reason);
                    }
                }
            }
        }
    }

    fn step<R: Redactor>(
        &self,
        p: &mut Pusher<F>,
        hub: &EventHub<R>,
        owner: &PrincipalId,
        now: TimestampMs,
    ) -> Fate {
        if !p.feed.armed() {
            return Fate::Keep;
        }
        let mut progressed = false;
        let mut full = false;
        'batches: loop {
            match hub.poll_from(&p.id, p.after, self.cfg.batch) {
                Polled::Gone => return Fate::Drop(None),
                Polled::Behind => return Fate::Drop(Some(CloseReason::BehindWindow)),
                Polled::Events { events, .. } => {
                    if events.is_empty() {
                        break;
                    }
                    for event in &events {
                        let Some(line) = event_line(owner, &p.id, event) else {
                            return Fate::Drop(None);
                        };
                        match p.feed.offer(line) {
                            Offer::Queued => {
                                p.after = event.seq;
                                progressed = true;
                            }
                            Offer::Full => {
                                full = true;
                                break 'batches;
                            }
                            Offer::Gone => return Fate::Drop(None),
                        }
                    }
                }
            }
        }
        if progressed {
            p.beat_at = now.0;
        }
        if full {
            let since = *p.full_since.get_or_insert(now.0);
            if progressed {
                p.full_since = Some(now.0);
            } else if now.0.saturating_sub(since) >= self.cfg.stall_ms {
                return Fate::Drop(Some(CloseReason::SlowConsumer));
            }
            return Fate::Keep;
        }
        p.full_since = None;
        if now.0.saturating_sub(p.beat_at) >= self.cfg.heartbeat_ms {
            let Polled::Events { head, .. } = hub.poll_from(&p.id, p.after, 0) else {
                return Fate::Drop(None);
            };
            match p.feed.offer(heartbeat_line(&p.id, head, now)) {
                Offer::Queued => p.beat_at = now.0,
                Offer::Full => p.full_since = Some(now.0),
                Offer::Gone => return Fate::Drop(None),
            }
        }
        Fate::Keep
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

    use std::cell::RefCell;
    use std::collections::BTreeSet;
    use std::rc::Rc;

    use bot_host::events::{Emit, NoRedaction, Open, Opened, ReplayWindow};
    use bot_host::transport::{Grant, Restriction, Scope};
    use bot_proto::event::EventBody;
    use bot_proto::ids::{AgentId, DurationMs};

    use super::*;

    #[derive(Debug, Default)]
    struct State {
        lines: Vec<String>,
        capacity: usize,
        armed: bool,
        gone: bool,
        closed: Option<CloseReason>,
    }

    #[derive(Debug, Clone)]
    struct Fake(Rc<RefCell<State>>);

    impl Fake {
        fn new(capacity: usize) -> Self {
            Self(Rc::new(RefCell::new(State {
                capacity,
                armed: true,
                ..State::default()
            })))
        }

        /// The client reads `n` queued lines.
        fn drain(&self, n: usize) -> Vec<String> {
            let mut s = self.0.borrow_mut();
            let n = n.min(s.lines.len());
            s.lines.drain(..n).collect()
        }

        fn seqs(lines: &[String]) -> Vec<u64> {
            lines
                .iter()
                .filter_map(|l| serde_json::from_str::<Value>(l).ok())
                .filter_map(|v| v["event"]["seq"].as_u64())
                .collect()
        }
    }

    impl EventFeed for Fake {
        fn armed(&self) -> bool {
            self.0.borrow().armed
        }

        fn offer(&self, line: String) -> Offer {
            let mut s = self.0.borrow_mut();
            if s.gone {
                Offer::Gone
            } else if s.lines.len() >= s.capacity {
                Offer::Full
            } else {
                s.lines.push(line);
                Offer::Queued
            }
        }

        fn close(self, reason: CloseReason) {
            self.0.borrow_mut().closed = Some(reason);
        }
    }

    const OWNER: &str = "owner";
    const CFG: PumpConfig = PumpConfig {
        batch: 4,
        heartbeat_ms: 1_000,
        stall_ms: 500,
    };

    fn owner() -> PrincipalId {
        PrincipalId::new(OWNER).unwrap()
    }

    fn grant() -> Grant {
        Grant {
            principal: owner(),
            scopes: BTreeSet::from([Scope::Read]),
            restriction: Restriction::AllOwned,
            expires_at: TimestampMs(u64::MAX),
        }
    }

    fn hub(window: ReplayWindow) -> (EventHub<NoRedaction>, SubscriptionId) {
        let mut hub = EventHub::new(window, NoRedaction);
        let opened = hub.open(
            &grant(),
            Open {
                families: BTreeSet::new(),
                resume: None,
            },
            TimestampMs(0),
        );
        let Opened::Snapshot { id, .. } = opened else {
            panic!("a fresh subscription opens with a snapshot");
        };
        (hub, id)
    }

    fn emit(hub: &mut EventHub<NoRedaction>, n: u64, at: u64) {
        let body = EventBody::Ready {
            topic: format!("t{n}"),
        };
        let bot = AgentId::new("bot-a").unwrap();
        hub.emit(
            Emit::upsert(bot, format!("e{n}"), 1, body, Scope::Read),
            TimestampMs(at),
        );
    }

    fn pushers(feed: &Fake, id: &SubscriptionId) -> Pushers<Fake> {
        let mut p = Pushers::new(CFG);
        p.register(1, feed.clone(), id.clone(), Seq(0), 0);
        p
    }

    #[test]
    fn events_arrive_once_and_in_order_across_pumps() {
        let (mut hub, id) = hub(ReplayWindow::default());
        let feed = Fake::new(100);
        let mut p = pushers(&feed, &id);
        let mut got = Vec::new();
        for round in 0..5u64 {
            for k in 0..3 {
                emit(&mut hub, round * 3 + k, 10);
            }
            p.pump(&mut hub, &owner(), TimestampMs(10 + round));
            p.pump(&mut hub, &owner(), TimestampMs(10 + round));
            got.extend(Fake::seqs(&feed.drain(100)));
        }
        assert_eq!(got, (1..=15).collect::<Vec<u64>>());
    }

    #[test]
    fn a_full_queue_pauses_the_stream_without_loss_and_resumes_when_it_drains() {
        let (mut hub, id) = hub(ReplayWindow::default());
        let feed = Fake::new(3);
        let mut p = pushers(&feed, &id);
        for n in 0..10 {
            emit(&mut hub, n, 10);
        }
        let mut got = Vec::new();
        // The client reads two lines per pump, well inside the stall bound.
        for step in 0..20 {
            p.pump(&mut hub, &owner(), TimestampMs(20 + step * 10));
            got.extend(Fake::seqs(&feed.drain(2)));
        }
        assert_eq!(got, (1..=10).collect::<Vec<u64>>());
        assert_eq!(p.len(), 1, "a reader that makes progress is never dropped");
        assert_eq!(feed.0.borrow().closed, None);
    }

    #[test]
    fn a_queue_with_no_progress_past_the_stall_bound_is_dropped_as_slow() {
        let (mut hub, id) = hub(ReplayWindow::default());
        let feed = Fake::new(2);
        let mut p = pushers(&feed, &id);
        for n in 0..10 {
            emit(&mut hub, n, 10);
        }
        p.pump(&mut hub, &owner(), TimestampMs(100));
        assert_eq!(p.len(), 1, "full, but not for long enough");
        p.pump(&mut hub, &owner(), TimestampMs(100 + CFG.stall_ms - 1));
        assert_eq!(p.len(), 1);
        p.pump(&mut hub, &owner(), TimestampMs(100 + CFG.stall_ms));
        assert_eq!(p.len(), 0, "the slow consumer is dropped");
        assert_eq!(feed.0.borrow().closed, Some(CloseReason::SlowConsumer));
        // What was queued stays queued for the client to read before the close.
        assert_eq!(Fake::seqs(&feed.drain(10)), vec![1, 2]);
    }

    #[test]
    fn a_cursor_the_replay_window_passed_is_closed_as_behind() {
        let window = ReplayWindow::new(2_500, DurationMs(225_000)).unwrap();
        let (mut hub, id) = hub(window);
        let feed = Fake::new(10);
        let mut p = pushers(&feed, &id);
        feed.0.borrow_mut().armed = false;
        for n in 0..2_600 {
            emit(&mut hub, n, 0);
        }
        // One event far later trims the oldest ones out of the log.
        emit(&mut hub, 9_999, 300_000);
        feed.0.borrow_mut().armed = true;
        p.pump(&mut hub, &owner(), TimestampMs(300_000));
        assert_eq!(p.len(), 0);
        assert_eq!(feed.0.borrow().closed, Some(CloseReason::BehindWindow));
        assert!(feed.0.borrow().lines.is_empty(), "no event past a hole");
    }

    #[test]
    fn a_quiet_stream_heartbeats_with_its_newest_sequence() {
        let (mut hub, id) = hub(ReplayWindow::default());
        let feed = Fake::new(10);
        let mut p = pushers(&feed, &id);
        emit(&mut hub, 0, 10);
        emit(&mut hub, 1, 10);
        p.pump(&mut hub, &owner(), TimestampMs(10));
        assert_eq!(Fake::seqs(&feed.drain(10)), vec![1, 2]);
        p.pump(&mut hub, &owner(), TimestampMs(500));
        assert!(feed.drain(10).is_empty(), "not quiet long enough");
        p.pump(&mut hub, &owner(), TimestampMs(10 + CFG.heartbeat_ms));
        let lines = feed.drain(10);
        assert_eq!(lines.len(), 1);
        let beat: Value = serde_json::from_str(&lines[0]).unwrap();
        assert_eq!(beat["heartbeat"]["seq"], 2);
        assert_eq!(beat["heartbeat"]["stream"], id.0);
    }

    #[test]
    fn nothing_is_offered_before_the_reply_is_written_and_a_gone_feed_is_dropped() {
        let (mut hub, id) = hub(ReplayWindow::default());
        let feed = Fake::new(10);
        feed.0.borrow_mut().armed = false;
        let mut p = pushers(&feed, &id);
        emit(&mut hub, 0, 10);
        p.pump(&mut hub, &owner(), TimestampMs(10));
        assert!(feed.drain(10).is_empty());
        feed.0.borrow_mut().armed = true;
        p.pump(&mut hub, &owner(), TimestampMs(11));
        assert_eq!(Fake::seqs(&feed.drain(10)), vec![1]);
        feed.0.borrow_mut().gone = true;
        emit(&mut hub, 1, 12);
        p.pump(&mut hub, &owner(), TimestampMs(12));
        assert_eq!(p.len(), 0);
        assert_eq!(
            feed.0.borrow().closed,
            None,
            "a gone peer gets no close line"
        );
    }

    #[test]
    fn a_connection_has_one_feed_and_a_subscription_one_connection() {
        let (hub, id) = hub(ReplayWindow::default());
        let _ = hub;
        let (first, second, third) = (Fake::new(1), Fake::new(1), Fake::new(1));
        let mut p = Pushers::new(CFG);
        p.register(1, first, id.clone(), Seq(0), 0);
        p.register(1, second, id.clone(), Seq(0), 0);
        assert_eq!(p.len(), 1, "same connection: the earlier feed ends");
        p.register(2, third, id, Seq(0), 0);
        assert_eq!(p.len(), 1, "same subscription: the earlier connection ends");
    }
}
