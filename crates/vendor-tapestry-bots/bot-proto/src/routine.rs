//! Routines (spec 04): schedules, triggers, fires, rejection reasons, run history, the status
//! reminder and the spend guard.
//!
//! The schedule parser and matcher work on **local civil time fields** (minute, hour, day,
//! month, weekday) already converted to the routine's zone; zone conversion and next-fire
//! search need a time-zone database and are M5 (spec question Q1 on daylight-saving days).
//! [`validate_fire`] is the pure rule for the seven rejection reasons (RT-6).

use serde::{Deserialize, Serialize};

use crate::ids::{AgentId, Digest, DurationMs, FireId, PrincipalId, RoutineId, RunId, TimestampMs};
use crate::policy::Principals;
use crate::wire_enum;

/// Routines per bot (spec 04 data model).
pub const ROUTINES_MAX_PER_AGENT: usize = 50;
/// Runs kept per routine, newest first.
pub const RUNS_KEPT: usize = 20;
/// Longest routine name.
pub const NAME_MAX: usize = 80;
/// Longest run detail.
pub const RUN_DETAIL_MAX: usize = 300;
/// Most events in one wake (RT-10).
pub const EVENTS_PER_WAKE_MAX: usize = 25;
/// Event payload caps (RT-7): ids, text, titles, URLs.
pub const EVENT_ID_MAX: usize = 200;
/// See [`EVENT_ID_MAX`].
pub const EVENT_TEXT_MAX: usize = 4_000;
/// See [`EVENT_ID_MAX`].
pub const EVENT_TITLE_MAX: usize = 400;
/// See [`EVENT_ID_MAX`].
pub const EVENT_URL_MAX: usize = 600;

/// A schedule that did not parse.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid schedule {input:?}: {reason}")]
pub struct ScheduleError {
    /// What was given.
    pub input: String,
    /// Why it failed.
    pub reason: String,
}

fn err(input: &str, reason: impl Into<String>) -> ScheduleError {
    ScheduleError {
        input: input.to_owned(),
        reason: reason.into(),
    }
}

/// One parsed cron field: the set of allowed values as a bit set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CronField {
    bits: u64,
    restricted: bool,
}

impl CronField {
    fn parse(text: &str, min: u32, max: u32, input: &str) -> Result<Self, ScheduleError> {
        let mut bits = 0u64;
        let restricted = text != "*";
        for part in text.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((r, s)) => {
                    let step: u32 = s
                        .parse()
                        .map_err(|_| err(input, format!("bad step {s:?}")))?;
                    if step == 0 {
                        return Err(err(input, "step 0"));
                    }
                    (r, step)
                }
                None => (part, 1),
            };
            let (lo, hi) = if range == "*" {
                (min, max)
            } else if let Some((a, b)) = range.split_once('-') {
                (num(a, input)?, num(b, input)?)
            } else {
                let v = num(range, input)?;
                // A single value with a step runs from that value to the field's end.
                if step > 1 { (v, max) } else { (v, v) }
            };
            if lo < min || hi > max || lo > hi {
                return Err(err(input, format!("{part:?} out of range {min}-{max}")));
            }
            let mut v = lo;
            while v <= hi {
                bits |= 1u64 << v;
                v += step;
            }
        }
        Ok(Self { bits, restricted })
    }

    /// Whether `v` is allowed.
    #[must_use]
    pub fn contains(&self, v: u32) -> bool {
        v < 64 && self.bits & (1u64 << v) != 0
    }
}

fn num(s: &str, input: &str) -> Result<u32, ScheduleError> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(err(input, format!("bad number {s:?}")));
    }
    s.parse()
        .map_err(|_| err(input, format!("bad number {s:?}")))
}

/// A parsed five-field cron expression (RT-1): minute, hour, day of month, month, weekday
/// (0 or 7 is Sunday). Named aliases: `hourly`, `daily`, `weekly`, `monthly`, `weekdays`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cron {
    minute: CronField,
    hour: CronField,
    day: CronField,
    month: CronField,
    weekday: CronField,
}

/// Local civil time fields, in the routine's zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct CivilTime {
    /// 0 to 59.
    pub minute: u32,
    /// 0 to 23.
    pub hour: u32,
    /// 1 to 31.
    pub day: u32,
    /// 1 to 12.
    pub month: u32,
    /// 0 (Sunday) to 6.
    pub weekday: u32,
}

impl Cron {
    /// Parses an expression or alias.
    ///
    /// # Errors
    ///
    /// Returns [`ScheduleError`] for a wrong field count, a bad number, range or step.
    pub fn parse(input: &str) -> Result<Self, ScheduleError> {
        let expanded = match input.trim() {
            "hourly" => "0 * * * *",
            "daily" => "0 0 * * *",
            "weekly" => "0 0 * * 0",
            "monthly" => "0 0 1 * *",
            "weekdays" => "0 9 * * 1-5",
            other => other,
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        let [mi, h, d, mo, w] = fields.as_slice() else {
            return Err(err(input, format!("want 5 fields, got {}", fields.len())));
        };
        let mut weekday = CronField::parse(w, 0, 7, input)?;
        if weekday.contains(7) {
            weekday.bits |= 1;
        }
        Ok(Self {
            minute: CronField::parse(mi, 0, 59, input)?,
            hour: CronField::parse(h, 0, 23, input)?,
            day: CronField::parse(d, 1, 31, input)?,
            month: CronField::parse(mo, 1, 12, input)?,
            weekday,
        })
    }

    /// Whether the schedule fires at `t`. When both day of month and weekday are restricted,
    /// a day matches if **either** matches (RT-1).
    #[must_use]
    pub fn matches(&self, t: CivilTime) -> bool {
        let day_ok = match (self.day.restricted, self.weekday.restricted) {
            (true, true) => self.day.contains(t.day) || self.weekday.contains(t.weekday),
            _ => self.day.contains(t.day) && self.weekday.contains(t.weekday),
        };
        self.minute.contains(t.minute)
            && self.hour.contains(t.hour)
            && self.month.contains(t.month)
            && day_ok
    }
}

wire_enum! {
    /// Interval units (RT-2).
    pub enum IntervalUnit {
        /// Seconds.
        Seconds = "s",
        /// Minutes.
        Minutes = "m",
        /// Hours.
        Hours = "h",
        /// Days.
        Days = "d",
    }
}

/// A schedule (RT-1, RT-2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// A five-field cron expression in a zone.
    Cron {
        /// The expression or alias.
        expr: String,
        /// IANA zone name; `None` uses the owner's zone.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        zone: Option<String>,
    },
    /// Every `every` units. Intervals under a minute are legal.
    Interval {
        /// The count, at least 1.
        every: u32,
        /// The unit.
        unit: IntervalUnit,
    },
}

impl Schedule {
    /// Parses the text form `every <n><s|m|h|d>` or a cron expression (with an optional
    /// trailing ` in <Zone>`).
    ///
    /// # Errors
    ///
    /// Returns [`ScheduleError`] when neither form parses.
    pub fn parse(input: &str) -> Result<Self, ScheduleError> {
        let t = input.trim();
        if let Some(rest) = t.strip_prefix("every ") {
            let rest = rest.trim();
            let split = rest
                .find(|c: char| !c.is_ascii_digit())
                .ok_or_else(|| err(input, "missing unit"))?;
            let (n, u) = rest.split_at(split);
            let every = num(n, input)?;
            if every == 0 {
                return Err(err(input, "interval must be at least 1"));
            }
            let unit: IntervalUnit = u
                .parse()
                .map_err(|_| err(input, format!("bad unit {u:?}")))?;
            return Ok(Schedule::Interval { every, unit });
        }
        let (expr, zone) = match t.split_once(" in ") {
            Some((e, z)) if !z.trim().is_empty() => (e.trim(), Some(z.trim().to_owned())),
            Some(_) => return Err(err(input, "empty zone")),
            None => (t, None),
        };
        Cron::parse(expr)?;
        Ok(Schedule::Cron {
            expr: expr.to_owned(),
            zone,
        })
    }

    /// The interval length, for interval schedules.
    #[must_use]
    pub fn interval(&self) -> Option<DurationMs> {
        match self {
            Schedule::Interval { every, unit } => {
                let n = u64::from(*every);
                Some(match unit {
                    IntervalUnit::Seconds => DurationMs::secs(n),
                    IntervalUnit::Minutes => DurationMs::mins(n),
                    IntervalUnit::Hours => DurationMs::hours(n),
                    IntervalUnit::Days => DurationMs::days(n),
                })
            }
            Schedule::Cron { .. } => None,
        }
    }
}

wire_enum! {
    /// Event sources for listeners. v1: code host and team chat first; mail later (owner answer 8).
    pub enum TriggerSource {
        /// Events from the code host (pushes, pull requests, issues).
        CodeHost = "code_host",
        /// Events from the team chat workspace.
        TeamChat = "team_chat",
        /// Mail (after v1).
        Mail = "mail",
    }
}

/// An event listener: a source and a filter over event attributes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listener {
    /// The source.
    pub source: TriggerSource,
    /// Event type within the source (for example `pull_request.opened`).
    pub event: String,
    /// Attribute filters; every one must equal the event's attribute.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub filters: Vec<(String, String)>,
}

/// A trigger: schedules and listeners; any member fires the same prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trigger {
    /// Schedules.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub schedules: Vec<Schedule>,
    /// Listeners.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listeners: Vec<Listener>,
}

impl Trigger {
    /// A routine with listeners and no schedule is event-only.
    #[must_use]
    pub fn event_only(&self) -> bool {
        self.schedules.is_empty() && !self.listeners.is_empty()
    }
}

wire_enum! {
    /// What started a run.
    pub enum RunTrigger {
        /// A schedule.
        Schedule = "schedule",
        /// The owner, by hand.
        Manual = "manual",
        /// An event.
        Event = "event",
    }
}

wire_enum! {
    /// A run's status.
    pub enum RunStatus {
        /// Running.
        Running = "running",
        /// Succeeded.
        Ok = "ok",
        /// Failed.
        Error = "error",
    }
}

/// One run in a routine's history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunRecord {
    /// The run.
    pub id: RunId,
    /// What started it.
    pub trigger: RunTrigger,
    /// Start.
    pub started_at: TimestampMs,
    /// Finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<TimestampMs>,
    /// Status.
    pub status: RunStatus,
    /// Detail, at most 300 characters.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Fires merged into this run (RT-10); a redelivery of any of them is already done.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coalesced: Vec<FireId>,
}

/// A routine: a stored instruction paired with a trigger (spec 04 data model).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Routine {
    /// The routine.
    pub id: RoutineId,
    /// The human it serves.
    pub principal: PrincipalId,
    /// The bot that runs it.
    pub actor_bot: AgentId,
    /// Name, at most 80 characters.
    pub name: String,
    /// The instruction, written as intent.
    pub prompt: String,
    /// The trigger.
    pub trigger: Trigger,
    /// Paused routines keep their history.
    pub enabled: bool,
    /// Digest of the definition; a fire carrying another revision is rejected (RT-6).
    pub revision: Digest,
    /// Created.
    pub created_at: TimestampMs,
    /// Last run start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<TimestampMs>,
    /// One-time notices already raised (RT-14).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    /// Runs, newest first, at most 20.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<RunRecord>,
}

impl Principals for Routine {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// An event that fired a listener. Text is untrusted (RT-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerEvent {
    /// The source as received; an unknown source is `event_unrecognised`.
    pub source: String,
    /// Event type.
    pub event: String,
    /// Attributes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<(String, String)>,
    /// Text, at most 4,000 characters, neutralised before it reaches a prompt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// One delivery of a trigger (RT-6, RT-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fire {
    /// The fire; runs are idempotent on it.
    pub id: FireId,
    /// The human the routine serves.
    pub principal: PrincipalId,
    /// The bot.
    pub actor_bot: AgentId,
    /// The routine.
    pub routine: RoutineId,
    /// When it was produced.
    pub at: TimestampMs,
    /// The definition revision it was produced for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Digest>,
    /// The event, for event fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<TriggerEvent>,
    /// The scheduled instant, for schedule fires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_for: Option<TimestampMs>,
}

impl Principals for Fire {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// The seven reasons a fire is rejected (RT-6). A rejected fire is still completed as failed.
    pub enum FireRejection {
        /// The routine does not exist.
        RoutineMissing = "routine_missing",
        /// The routine is paused.
        RoutineDisabled = "routine_disabled",
        /// The definition changed since the fire was produced.
        DefinitionChanged = "definition_changed",
        /// The event's source is not recognised.
        EventUnrecognised = "event_unrecognised",
        /// The event no longer matches the trigger.
        EventMismatch = "event_mismatch",
        /// A bare fire with no event for an event-only routine.
        MissingEventContext = "missing_event_context",
        /// A scheduled fire at or before the last run.
        AlreadyRan = "already_ran",
    }
}

/// Validates a fire before it runs (RT-6). Checks in the order the reasons are listed.
///
/// # Errors
///
/// Returns the first [`FireRejection`] that applies.
pub fn validate_fire(routine: Option<&Routine>, fire: &Fire) -> Result<(), FireRejection> {
    let r = routine.ok_or(FireRejection::RoutineMissing)?;
    if !r.enabled {
        return Err(FireRejection::RoutineDisabled);
    }
    if fire.revision.is_some_and(|rev| rev != r.revision) {
        return Err(FireRejection::DefinitionChanged);
    }
    match &fire.event {
        Some(ev) => {
            let source: TriggerSource = ev
                .source
                .parse()
                .map_err(|_| FireRejection::EventUnrecognised)?;
            let matches = r.trigger.listeners.iter().any(|l| {
                l.source == source
                    && l.event == ev.event
                    && l.filters
                        .iter()
                        .all(|f| ev.attributes.iter().any(|a| a == f))
            });
            if !matches {
                return Err(FireRejection::EventMismatch);
            }
        }
        None if r.trigger.event_only() => return Err(FireRejection::MissingEventContext),
        None => {}
    }
    if let (Some(when), Some(last)) = (fire.scheduled_for, r.last_run_at)
        && when <= last
    {
        return Err(FireRejection::AlreadyRan);
    }
    Ok(())
}

impl Routine {
    /// Whether a fire was already handled by a recorded run (RT-8): a redelivered fire id is
    /// answered from the run history and never runs again. A run's `coalesced` list names every
    /// fire it handled, its own first fire included.
    #[must_use]
    pub fn handled(&self, fire: &FireId) -> bool {
        self.runs.iter().any(|r| r.coalesced.contains(fire))
    }
}

wire_enum! {
    /// Per-fire delivery state (RT-8, RT-18), in order.
    pub enum FireState {
        /// Received and de-duplicated by fire id, in one journal append.
        Received = "received",
        /// Claimed by exactly one consumer.
        Claimed = "claimed",
        /// Running.
        Running = "running",
        /// Finished; not yet reported.
        Completed = "completed",
        /// Reported and acknowledged.
        Reported = "reported",
    }
}

impl FireState {
    /// The state a fire is put in when the host restarts (RT-18): a claimed or running fire is
    /// **not** run again; it is completed as failed with the interrupted cause (at most one
    /// run per fire). The flag says whether that happened.
    #[must_use]
    pub const fn after_restart(self) -> (FireState, bool) {
        match self {
            FireState::Claimed | FireState::Running => (FireState::Completed, true),
            other => (other, false),
        }
    }
}

/// The result of a fire, reported until acknowledged (RT-6, RT-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FireReport {
    /// The fire.
    pub fire: FireId,
    /// Whether it succeeded.
    pub ok: bool,
    /// The rejection, if it was rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejection: Option<FireRejection>,
    /// Lateness: report time minus fire time.
    pub lateness: DurationMs,
    /// The run it produced or matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<RunId>,
    /// The run was cut off by a restart and is reported as failed with the interrupted cause
    /// (RT-18). Then `ok` is false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub interrupted: bool,
}

wire_enum! {
    /// Last-run summary in the status reminder (RT-13).
    pub enum LastRun {
        /// Never run.
        Never = "never",
        /// Running now.
        Running = "running",
        /// Last run succeeded.
        Ok = "ok",
        /// Last run failed.
        Error = "error",
    }
}

/// One line of the status reminder (RT-13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoutineStatusLine {
    /// The routine.
    pub id: RoutineId,
    /// Name.
    pub name: String,
    /// Enabled.
    pub enabled: bool,
    /// Human description of the trigger.
    pub trigger: String,
    /// Next run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_run: Option<TimestampMs>,
    /// Last run.
    pub last_run: LastRun,
}

/// The status reminder injected into routine turns (RT-13). Empty `routines` is the cleared form.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReminder {
    /// The bot.
    pub actor_bot: AgentId,
    /// The live list.
    pub routines: Vec<RoutineStatusLine>,
}

/// Spend guard thresholds (RT-16).
pub const GUARD_UNVIEWED: DurationMs = DurationMs::days(3);
/// Unread items that arm the guard.
pub const GUARD_UNREAD: u32 = 15;
/// Fires since last view that arm the guard.
pub const GUARD_FIRES: u32 = 20;
/// How long an unanswered nudge waits before pausing.
pub const GUARD_NUDGE_WAIT: DurationMs = DurationMs::days(3);
/// Snooze after "keep running".
pub const GUARD_SNOOZE: DurationMs = DurationMs::days(30);

/// The spend guard's state for one bot (RT-16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GuardState {
    /// Watching.
    Watching,
    /// The nudge card is out.
    Nudged {
        /// When.
        at: TimestampMs,
    },
    /// The guard paused these routines.
    Paused {
        /// When.
        at: TimestampMs,
        /// Exactly the routines it paused.
        routines: Vec<RoutineId>,
    },
    /// Snoozed.
    Snoozed {
        /// Until.
        until: TimestampMs,
    },
    /// The owner opted out.
    OptedOut,
}

impl GuardState {
    /// Whether the guard should nudge now, given the time since the owner last viewed the bot,
    /// unread items and fires since then.
    #[must_use]
    pub fn should_nudge(
        &self,
        unviewed_for: DurationMs,
        unread: u32,
        fires: u32,
        now: TimestampMs,
    ) -> bool {
        let armed =
            unviewed_for >= GUARD_UNVIEWED && (unread >= GUARD_UNREAD || fires >= GUARD_FIRES);
        match self {
            GuardState::Watching => armed,
            GuardState::Snoozed { until } => armed && now >= *until,
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(minute: u32, hour: u32, day: u32, month: u32, weekday: u32) -> CivilTime {
        CivilTime {
            minute,
            hour,
            day,
            month,
            weekday,
        }
    }

    #[test]
    fn either_day_rule() {
        let c = Cron::parse("0 9 1 * 1").expect("cron");
        assert!(c.matches(t(0, 9, 1, 5, 3)));
        assert!(c.matches(t(0, 9, 14, 5, 1)));
        assert!(!c.matches(t(0, 9, 14, 5, 3)));
    }

    #[test]
    fn interval_forms() {
        assert_eq!(
            Schedule::parse("every 30s").expect("s").interval(),
            Some(DurationMs::secs(30))
        );
        assert!(Schedule::parse("every 0m").is_err());
        assert!(Schedule::parse("every 5w").is_err());
    }
}
