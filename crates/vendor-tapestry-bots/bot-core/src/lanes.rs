//! Lane and watchdog policy (GW-6, GW-7, GW-8, GW-16 policy part): three lanes with the GR-12
//! agent-lane tiers (Q6), the run lifecycle with holds, flag and zombie classification with
//! exempt waits, and the zombie fencing rule. Node N07 (lane A).
//!
//! Pure: callers pass the current time. The durable half of fencing (the journal append that
//! invalidates the run's generation and attempt) is the runner's (N15).

use std::collections::{BTreeMap, BTreeSet};

use bot_proto::ids::{AgentId, AttemptId, DurationMs, Generation, RequestId, TimestampMs};
use bot_proto::lane::{
    ActiveRun, LANE_CAPACITY, Lane, LaneDepths, QueueItem, QueueReport, RequestSource, RunHealth,
    WatchdogPolicy,
};
use bot_proto::turn::{Activity, Hold, InterruptReason, Lifecycle, TurnStage};

use crate::ports::{Progress, WaitKind};

/// The tier of a queued item inside its lane (GW-6, GR-12, Q6): in the agent lane, room turns
/// started by an owner post first, then priority bot messages, then the rest.
#[must_use]
pub fn tier(item: &QueueItem) -> u8 {
    if item.lane != Lane::Agent {
        return 0;
    }
    if item.source == RequestSource::RoomOwnerPost {
        0
    } else if item.priority {
        1
    } else {
        2
    }
}

/// A lane is full: the send is rejected with `queue_full` (GW-13). Nothing accepted is dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("lane {0:?} is full")]
pub struct QueueFull(pub Lane);

/// One queued item with its acceptance sequence number (GR-12: equal tiers run in acceptance
/// order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Queued {
    /// The acceptance sequence number.
    pub seq: u64,
    /// The item.
    pub item: QueueItem,
}

/// A bot's run queue: three lanes, strict priority, never preemptive (GW-6).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunQueue {
    items: Vec<Queued>,
    next_seq: u64,
}

impl RunQueue {
    /// An empty queue.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueues an item in acceptance order.
    ///
    /// # Errors
    ///
    /// The item's lane already holds [`LANE_CAPACITY`] items.
    pub fn push(&mut self, item: QueueItem) -> Result<u64, QueueFull> {
        let in_lane = self
            .items
            .iter()
            .filter(|q| q.item.lane == item.lane)
            .count();
        if in_lane >= LANE_CAPACITY {
            return Err(QueueFull(item.lane));
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.items.push(Queued { seq, item });
        Ok(seq)
    }

    /// Restores an item under its recorded acceptance sequence (recovery, TR-29 ordering).
    pub fn restore(&mut self, queued: Queued) {
        self.next_seq = self.next_seq.max(queued.seq.saturating_add(1));
        self.items.push(queued);
    }

    fn order(&self) -> Vec<&Queued> {
        let mut sorted: Vec<&Queued> = self.items.iter().collect();
        sorted.sort_by_key(|q| (q.item.lane.rank(), tier(&q.item), q.seq));
        sorted
    }

    /// Takes the next item to run. Ask only when nothing is running: the picker never
    /// preempts (GW-6, TR-20).
    pub fn pop_next(&mut self) -> Option<Queued> {
        let seq = self.order().first().map(|q| q.seq)?;
        let at = self.items.iter().position(|q| q.seq == seq)?;
        Some(self.items.remove(at))
    }

    /// The 1-based run position of `request`, or `None` when it is not queued (GW-6).
    #[must_use]
    pub fn position(&self, request: &RequestId) -> Option<usize> {
        self.order()
            .iter()
            .position(|q| &q.item.request == request)
            .map(|i| i + 1)
    }

    /// Removes a queued item (cancel before it runs).
    pub fn remove(&mut self, request: &RequestId) -> Option<Queued> {
        let at = self.items.iter().position(|q| &q.item.request == request)?;
        Some(self.items.remove(at))
    }

    /// Depth by lane (GW-6, GW-7).
    #[must_use]
    pub fn depths(&self) -> LaneDepths {
        let count = |lane: Lane| {
            let n = self.items.iter().filter(|q| q.item.lane == lane).count();
            u32::try_from(n).unwrap_or(u32::MAX)
        };
        LaneDepths {
            user: count(Lane::User),
            agent: count(Lane::Agent),
            background: count(Lane::Background),
        }
    }

    /// Items queued.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether nothing is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The age of the oldest waiting user-lane item (GW-7), from its acceptance time.
    #[must_use]
    pub fn oldest_user_wait(&self, now: TimestampMs) -> Option<DurationMs> {
        self.items
            .iter()
            .filter(|q| q.item.lane == Lane::User)
            .map(|q| q.item.accepted_at.unwrap_or(q.item.enqueued_at))
            .min()
            .map(|at| now.since(at))
    }
}

/// The running item as the scheduler sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Running {
    /// The request.
    pub request: RequestId,
    /// Its lane.
    pub lane: Lane,
    /// Its source.
    pub source: RequestSource,
    /// When it started.
    pub started_at: TimestampMs,
    /// The turn stage it is in.
    pub phase: TurnStage,
}

/// The GW-7 diagnostics of one bot.
#[must_use]
pub fn diagnostics(
    actor_bot: &AgentId,
    queue: &RunQueue,
    running: Option<&Running>,
    now: TimestampMs,
) -> QueueReport {
    QueueReport {
        actor_bot: actor_bot.clone(),
        depths: queue.depths(),
        oldest_user_wait: queue.oldest_user_wait(now),
        active: running.map(|r| ActiveRun {
            request: r.request.clone(),
            lane: r.lane,
            source: r.source,
            runtime: now.since(r.started_at),
            phase: r.phase,
        }),
    }
}

/// The run-level watchdog of one running attempt (GW-7, GW-16, TR-24).
///
/// Any runner event is progress. Every [`WaitKind`] is an exempt wait while it is open: owner
/// waits (approval, widget, secret request), the approval FIFO, backoff, an armed first-token
/// deadline, a found-running lookup wait and the summarization wait.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Watchdog {
    policy: WatchdogPolicy,
    last_progress: TimestampMs,
    /// Open waits, one entry per began-not-ended wait.
    open_waits: Vec<WaitKind>,
}

impl Watchdog {
    /// Starts watching at `now` with `policy`.
    #[must_use]
    pub fn new(policy: WatchdogPolicy, now: TimestampMs) -> Self {
        Self {
            policy,
            last_progress: now,
            open_waits: Vec::new(),
        }
    }

    /// Records a progress event at `now`.
    pub fn progress(&mut self, progress: Progress, now: TimestampMs) {
        self.last_progress = self.last_progress.max(now);
        match progress {
            Progress::Activity => {}
            Progress::WaitBegan(kind) => self.open_waits.push(kind),
            Progress::WaitEnded(kind) => {
                if let Some(at) = self.open_waits.iter().position(|k| *k == kind) {
                    self.open_waits.swap_remove(at);
                }
            }
        }
    }

    /// Whether an exempt wait is open.
    #[must_use]
    pub fn waiting(&self) -> bool {
        !self.open_waits.is_empty()
    }

    /// Classifies the run at `now`: healthy while an exempt wait is open, otherwise by the
    /// time since the last progress (GW-7: flag at 120 s, zombie 30 s later, both tunable).
    #[must_use]
    pub fn health(&self, now: TimestampMs) -> RunHealth {
        if self.waiting() {
            return RunHealth::Healthy;
        }
        self.policy.classify(now.since(self.last_progress))
    }
}

/// What a fenced attempt tried to do after it became a zombie (GW-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LateAction {
    /// A tool call.
    ToolCall,
    /// A delivery.
    Delivery,
    /// A completion (settlement).
    Completion,
}

/// A fenced attempt's action was refused (GW-16).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{action:?} from fenced attempt {attempt} (generation {generation:?}) refused")]
pub struct Fenced {
    /// The attempt.
    pub attempt: AttemptId,
    /// Its run generation.
    pub generation: Generation,
    /// What it tried.
    pub action: LateAction,
}

/// The fencing table of one bot: attempts invalidated by the watchdog, a supersede or a
/// cancel (GW-16, TR-20). After an attempt is fenced, every action, delivery or completion
/// carrying it is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fence {
    fenced: BTreeMap<AttemptId, Generation>,
    current_generation: Generation,
}

impl Fence {
    /// An empty fence.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The live run generation.
    #[must_use]
    pub const fn generation(&self) -> Generation {
        self.current_generation
    }

    /// Fences `attempt` and moves the run generation on. The caller makes this durable in the
    /// journal before the queue moves on (GW-16 fencing order). Returns the new generation.
    pub fn fence(&mut self, attempt: &AttemptId) -> Generation {
        self.fenced.insert(attempt.clone(), self.current_generation);
        self.current_generation = self.current_generation.next();
        self.current_generation
    }

    /// Admits an action of `attempt` at `generation`.
    ///
    /// # Errors
    ///
    /// The attempt is fenced, or it carries a generation older than the live one.
    pub fn admit(
        &self,
        attempt: &AttemptId,
        generation: Generation,
        action: LateAction,
    ) -> Result<(), Fenced> {
        if self.fenced.contains_key(attempt) || generation < self.current_generation {
            return Err(Fenced {
                attempt: attempt.clone(),
                generation,
                action,
            });
        }
        Ok(())
    }
}

/// A lifecycle flag's new state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Flag {
    /// Set.
    Raised,
    /// Cleared.
    Cleared,
}

/// The run lifecycle of a session (GW-8, TR-19): in-flight count, begin and end exactly once
/// per run, composing and retrying flags, the current activity with holds, the last request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunLifecycle {
    actor_bot: AgentId,
    open: BTreeSet<RequestId>,
    begins: u64,
    ends: u64,
    composing: bool,
    retrying: bool,
    activity: Activity,
    held: Option<(Activity, Hold)>,
    last_request: Option<RequestId>,
}

impl RunLifecycle {
    /// An idle lifecycle for `actor_bot`.
    #[must_use]
    pub fn new(actor_bot: AgentId) -> Self {
        Self {
            actor_bot,
            open: BTreeSet::new(),
            begins: 0,
            ends: 0,
            composing: false,
            retrying: false,
            activity: Activity::Idle,
            held: None,
            last_request: None,
        }
    }

    /// Begins a run: `Some(started)` the first time for `request`, `None` after that.
    pub fn begin(&mut self, request: &RequestId) -> Option<Lifecycle> {
        if !self.open.insert(request.clone()) {
            return None;
        }
        self.begins += 1;
        self.last_request = Some(request.clone());
        Some(Lifecycle::Started {
            request: request.clone(),
            actor_bot: self.actor_bot.clone(),
        })
    }

    /// Ends a run: `Some(ended)` exactly once for a begun run, `None` otherwise.
    pub fn end(
        &mut self,
        request: &RequestId,
        interrupted: Option<InterruptReason>,
    ) -> Option<Lifecycle> {
        if !self.open.remove(request) {
            return None;
        }
        self.ends += 1;
        if self.open.is_empty() {
            self.composing = false;
            self.retrying = false;
            self.activity = Activity::Idle;
        }
        Some(Lifecycle::Ended {
            request: request.clone(),
            actor_bot: self.actor_bot.clone(),
            interrupted,
        })
    }

    /// Runs in flight.
    #[must_use]
    pub fn in_flight(&self) -> usize {
        self.open.len()
    }

    /// Begin and end counts so far.
    #[must_use]
    pub const fn counts(&self) -> (u64, u64) {
        (self.begins, self.ends)
    }

    /// The last request begun.
    #[must_use]
    pub fn last_request(&self) -> Option<&RequestId> {
        self.last_request.as_ref()
    }

    /// Raises or clears the composing flag.
    pub fn composing(&mut self, flag: Flag) {
        self.composing = flag == Flag::Raised;
    }

    /// Raises or clears the retrying flag.
    pub fn retrying(&mut self, flag: Flag) {
        self.retrying = flag == Flag::Raised;
    }

    /// The composing and retrying flags.
    #[must_use]
    pub const fn flags(&self) -> (bool, bool) {
        (self.composing, self.retrying)
    }

    /// Sets the current activity. With `hold`, the new activity stays visible until
    /// `now + hold` even if a later activity replaces it (GW-8 holds).
    pub fn set_activity(
        &mut self,
        activity: Activity,
        now: TimestampMs,
        hold: Option<(&str, DurationMs)>,
    ) {
        if let Some((name, length)) = hold {
            self.held = Some((
                activity.clone(),
                Hold {
                    name: name.to_owned(),
                    until: now.plus(length),
                },
            ));
        }
        self.activity = activity;
    }

    /// The activity shown at `now`: a held activity while its hold lasts, else the current.
    #[must_use]
    pub fn visible_activity(&self, now: TimestampMs) -> &Activity {
        match &self.held {
            Some((held, hold)) if now < hold.until => held,
            _ => &self.activity,
        }
    }
}
