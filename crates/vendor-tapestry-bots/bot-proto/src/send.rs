//! Exactly-once owner input (spec 15 GW-4, GW-5; spec 01 TR-9).
//!
//! A client sends [`SendPrompt`] with a nonce. The host digests the input **without the nonce**
//! (and without `proto_version`, which is envelope, not input) and looks the nonce up in its
//! acceptance ledger: not found runs the send; found with the same digest returns the first
//! result; found with another digest is `nonce_digest_mismatch`. A nonce the ledger may have
//! evicted gets an honest "unknown, maybe lost", never a false "not found".
//!
//! [`AcceptanceLedger`] is a pure reference model of those rules (the fixtures' oracle). The
//! durable ledger is M2.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::{CanonicalError, sha256, value_to_canonical};
use crate::entry::AttachmentRef;
use crate::error::ErrorCode;
use crate::ids::{
    AcceptanceId, AgentId, Digest, EntryId, MessageAddress, Nonce, PrincipalId, TimestampMs,
};
use crate::policy::Principals;
use crate::version::ProtoVersion;
use crate::wire_enum;

/// Records the acceptance ledger keeps (GW-5).
pub const LEDGER_CAPACITY: usize = 256;
/// Degraded windows the ledger keeps before merging (GW-5).
pub const DEGRADED_WINDOWS_MAX: usize = 8;
/// Create nonces the host remembers (GW-4).
pub const CREATE_NONCES_REMEMBERED: usize = 64;

/// Where a send forks the conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkPoint {
    /// The message the fork starts after.
    pub after: MessageAddress,
}

/// `mesh.bot.send`: an owner message to a bot (GW-4, GW-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPrompt {
    /// The writer's schema version. Not part of the digest.
    pub proto_version: ProtoVersion,
    /// The human sending. Part of the digest.
    pub principal: PrincipalId,
    /// The bot addressed. Part of the digest.
    pub actor_bot: AgentId,
    /// The text; trimmed text and no attachments is rejected (`empty_input`).
    pub text: String,
    /// Rich text as Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rich_text: Option<String>,
    /// The message replied to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageAddress>,
    /// Fork point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork: Option<ForkPoint>,
    /// Attachments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentRef>,
    /// An existing transcript entry this send repeats: with no attachments, no reply context and
    /// equal text, the host resumes instead of appending (TR-9).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<EntryId>,
    /// The idempotency key. Not part of the digest.
    pub nonce: Nonce,
}

/// Fields of [`SendPrompt`] that are not part of its digest.
pub const DIGEST_EXCLUDED_FIELDS: &[&str] = &["nonce", "proto_version"];

impl SendPrompt {
    /// The canonical form of the input: the canonical JSON of the send without
    /// [`DIGEST_EXCLUDED_FIELDS`]. Includes `principal` and `actor_bot`.
    ///
    /// # Errors
    ///
    /// Fails only if the value has no canonical form.
    pub fn canonical_input(&self) -> Result<String, CanonicalError> {
        let mut v = serde_json::to_value(self)?;
        if let Value::Object(map) = &mut v {
            for f in DIGEST_EXCLUDED_FIELDS {
                map.remove(*f);
            }
        }
        value_to_canonical(&v)
    }

    /// SHA-256 over [`SendPrompt::canonical_input`].
    ///
    /// # Errors
    ///
    /// Fails only if the value has no canonical form.
    pub fn digest(&self) -> Result<Digest, CanonicalError> {
        Ok(sha256(self.canonical_input()?.as_bytes()))
    }

    /// Whether the input is empty (trimmed text and no attachments).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

impl Principals for SendPrompt {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// Why a nonce's fate is unknown.
    pub enum GapReason {
        /// Records before the eviction horizon may be gone.
        Evicted = "evicted",
        /// The ledger was not writable during a window that covers the nonce.
        Degraded = "degraded",
        /// The ledger was reset after corruption.
        CorruptReset = "corrupt_reset",
    }
}

/// The answer to a send or to a status query by nonce (GW-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Acceptance {
    /// Accepted; the echo entry is written. The turn runs afterwards.
    Accepted {
        /// The durable acceptance id (GW-13, GW-19); `mesh.bot.await` and recovery use it.
        id: AcceptanceId,
        /// The echo entry.
        echo: EntryId,
        /// When.
        accepted_at: TimestampMs,
    },
    /// Rejected with a code.
    Rejected {
        /// Why.
        code: ErrorCode,
    },
    /// Recorded, not yet accepted.
    Pending,
    /// The ledger cannot say: the record may have been lost. Never a false "not found".
    UnknownMaybeLost {
        /// Why.
        reason: GapReason,
    },
}

/// `mesh.bot.send.status`: await a send by nonce ("await, never re-send").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendStatusQuery {
    /// The human who sent.
    pub principal: PrincipalId,
    /// The bot addressed.
    pub actor_bot: AgentId,
    /// The nonce.
    pub nonce: Nonce,
}

impl Principals for SendStatusQuery {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// One acceptance ledger record (GW-5). The ledger key is (principal, nonce).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerRecord {
    /// The human who sent.
    pub principal: PrincipalId,
    /// The bot addressed.
    pub actor_bot: AgentId,
    /// The nonce.
    pub nonce: Nonce,
    /// The input digest.
    pub digest: Digest,
    /// When the record was made.
    pub recorded_at: TimestampMs,
    /// The answer.
    pub acceptance: Acceptance,
}

/// A span of time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct TimeWindow {
    /// Start, inclusive.
    pub from: TimestampMs,
    /// End, inclusive.
    pub to: TimestampMs,
}

/// What the ledger knows it may have lost (GW-5).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LedgerGaps {
    /// Records made before this instant may have been evicted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eviction_horizon: Option<TimestampMs>,
    /// Periods when the ledger was not writable; at most 8, merged when over.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub degraded: Vec<TimeWindow>,
    /// When the ledger was last reset after corruption.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corrupt_reset_at: Option<TimestampMs>,
    /// Since when the ledger has not been writable, while it still is not: a degraded window
    /// with no end yet. It closes into [`LedgerGaps::degraded`] at the next durable write.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub degraded_open_since: Option<TimestampMs>,
}

impl LedgerGaps {
    /// Adds a degraded window, keeping at most [`DEGRADED_WINDOWS_MAX`] by merging the two
    /// closest neighbours when over the cap.
    pub fn add_degraded(&mut self, window: TimeWindow) {
        self.degraded.push(window);
        self.degraded.sort_unstable();
        while self.degraded.len() > DEGRADED_WINDOWS_MAX {
            let closest = self
                .degraded
                .windows(2)
                .enumerate()
                .min_by_key(|(_, w)| w[1].from.0.saturating_sub(w[0].to.0))
                .map(|(i, _)| i);
            let Some(i) = closest else { break };
            let next = self.degraded.remove(i + 1);
            let cur = &mut self.degraded[i];
            cur.to = cur.to.max(next.to);
        }
    }

    /// Opens a degraded window that has no end yet, from `since` (the earliest time involved
    /// in the failed write). A window already open keeps its earlier start.
    pub fn open_degraded(&mut self, since: TimestampMs) {
        self.degraded_open_since = Some(self.degraded_open_since.map_or(since, |s| s.min(since)));
    }

    /// Closes the open degraded window at `at`, the time of the next durable write, into the
    /// retained windows. Does nothing when no window is open.
    pub fn close_degraded(&mut self, at: TimestampMs) {
        if let Some(from) = self.degraded_open_since.take() {
            self.add_degraded(TimeWindow {
                from,
                to: at.max(from),
            });
        }
    }

    /// Why a nonce first sent at `sent_at` might have been lost, or `None` if a missing record
    /// really means "never received". `sent_at` is the client's own send time. The windows are
    /// taken as recorded; see [`LedgerGaps::explains_within`] for the clock-skew allowance.
    #[must_use]
    pub fn explains(&self, sent_at: TimestampMs) -> Option<GapReason> {
        self.explains_within(sent_at, 0)
    }

    /// As [`LedgerGaps::explains`], with each degraded window, retained or open, widened at both
    /// ends by `skew_ms`, the allowance for the client's clock differing from the host's
    /// (GW-5, spec question Q13). The allowance only widens a window; the corrupt-reset time and
    /// the eviction horizon are host times and are not widened.
    #[must_use]
    pub fn explains_within(&self, sent_at: TimestampMs, skew_ms: u64) -> Option<GapReason> {
        if self.corrupt_reset_at.is_some_and(|t| sent_at <= t) {
            return Some(GapReason::CorruptReset);
        }
        let widened = |w: &TimeWindow| {
            w.from.0.saturating_sub(skew_ms) <= sent_at.0
                && sent_at.0 <= w.to.0.saturating_add(skew_ms)
        };
        let in_open = self
            .degraded_open_since
            .is_some_and(|from| from.0.saturating_sub(skew_ms) <= sent_at.0);
        if in_open || self.degraded.iter().any(widened) {
            return Some(GapReason::Degraded);
        }
        if self.eviction_horizon.is_some_and(|t| sent_at <= t) {
            return Some(GapReason::Evicted);
        }
        None
    }

    /// The answer for a nonce with no record whose request carries no first-send time: the
    /// client cannot say when it first sent, so the answer is unknown while any degraded window
    /// is retained or open, and `None` (as for a fresh nonce) otherwise (GW-5, spec question
    /// Q13).
    #[must_use]
    pub fn explains_without_time(&self) -> Option<GapReason> {
        (!self.degraded.is_empty() || self.degraded_open_since.is_some())
            .then_some(GapReason::Degraded)
    }
}

/// What the ledger says about an incoming send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LedgerAnswer {
    /// First time: record pending and run it.
    Fresh,
    /// Seen with the same digest: return this result without re-running.
    Replay(Acceptance),
    /// Seen with another digest.
    Mismatch,
}

/// A pure in-memory model of the acceptance ledger (GW-5). Not durable; the oracle for fixtures.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct AcceptanceLedger {
    /// Records, oldest first, at most [`LEDGER_CAPACITY`].
    pub records: Vec<LedgerRecord>,
    /// Known gaps.
    pub gaps: LedgerGaps,
}

impl AcceptanceLedger {
    fn find(&self, principal: &PrincipalId, nonce: &Nonce) -> Option<&LedgerRecord> {
        self.records
            .iter()
            .find(|r| &r.principal == principal && &r.nonce == nonce)
    }

    /// Checks an incoming send.
    #[must_use]
    pub fn check(&self, principal: &PrincipalId, nonce: &Nonce, digest: &Digest) -> LedgerAnswer {
        match self.find(principal, nonce) {
            None => LedgerAnswer::Fresh,
            Some(r) if r.digest == *digest => LedgerAnswer::Replay(r.acceptance.clone()),
            Some(_) => LedgerAnswer::Mismatch,
        }
    }

    /// Records or updates a result; evicts the oldest record past capacity and moves the
    /// eviction horizon to its time.
    pub fn record(&mut self, rec: LedgerRecord) {
        if let Some(existing) = self
            .records
            .iter_mut()
            .find(|r| r.principal == rec.principal && r.nonce == rec.nonce)
        {
            existing.acceptance = rec.acceptance;
            return;
        }
        self.records.push(rec);
        while self.records.len() > LEDGER_CAPACITY {
            let gone = self.records.remove(0);
            let horizon = self
                .gaps
                .eviction_horizon
                .map_or(gone.recorded_at, |h| h.max(gone.recorded_at));
            self.gaps.eviction_horizon = Some(horizon);
        }
    }

    /// Answers a status query: the recorded result, or an honest unknown, or `None` when the
    /// nonce was never received.
    #[must_use]
    pub fn status(
        &self,
        principal: &PrincipalId,
        nonce: &Nonce,
        sent_at: TimestampMs,
    ) -> Option<Acceptance> {
        if let Some(r) = self.find(principal, nonce) {
            return Some(r.acceptance.clone());
        }
        self.gaps
            .explains(sent_at)
            .map(|reason| Acceptance::UnknownMaybeLost { reason })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn degraded_windows_merge_past_the_cap() {
        let mut g = LedgerGaps::default();
        for i in 0..10u64 {
            g.add_degraded(TimeWindow {
                from: TimestampMs(i * 100),
                to: TimestampMs(i * 100 + 10),
            });
        }
        assert_eq!(g.degraded.len(), DEGRADED_WINDOWS_MAX);
        assert_eq!(g.explains(TimestampMs(905)), Some(GapReason::Degraded));
    }

    fn window(from: u64, to: u64) -> TimeWindow {
        TimeWindow {
            from: TimestampMs(from),
            to: TimestampMs(to),
        }
    }

    #[test]
    fn skew_widens_a_degraded_window_at_both_ends_and_nothing_else() {
        let mut g = LedgerGaps::default();
        g.add_degraded(window(1_000, 2_000));
        g.eviction_horizon = Some(TimestampMs(100));
        g.corrupt_reset_at = Some(TimestampMs(50));
        let at = |t, skew| g.explains_within(TimestampMs(t), skew);
        assert_eq!(at(900, 0), None);
        assert_eq!(at(900, 100), Some(GapReason::Degraded));
        assert_eq!(at(899, 100), None);
        assert_eq!(at(2_100, 100), Some(GapReason::Degraded));
        assert_eq!(at(2_101, 100), None);
        // The host-time bounds are not widened.
        assert_eq!(at(101, 0), None);
        assert_eq!(at(101, 100), None);
        assert_eq!(at(100, 0), Some(GapReason::Evicted));
        assert_eq!(at(50, 100), Some(GapReason::CorruptReset));
    }

    #[test]
    fn an_open_window_covers_everything_from_its_start_until_it_closes() {
        let mut g = LedgerGaps::default();
        g.open_degraded(TimestampMs(5_000));
        g.open_degraded(TimestampMs(7_000));
        assert_eq!(
            g.degraded_open_since,
            Some(TimestampMs(5_000)),
            "earlier start kept"
        );
        g.open_degraded(TimestampMs(4_000));
        assert_eq!(
            g.degraded_open_since,
            Some(TimestampMs(4_000)),
            "earlier start wins"
        );
        assert_eq!(g.explains(TimestampMs(3_999)), None);
        assert_eq!(g.explains(TimestampMs(4_000)), Some(GapReason::Degraded));
        assert_eq!(
            g.explains(TimestampMs(9_999_999)),
            Some(GapReason::Degraded)
        );
        assert_eq!(
            g.explains_within(TimestampMs(3_900), 100),
            Some(GapReason::Degraded)
        );
        g.close_degraded(TimestampMs(6_000));
        assert_eq!(g.degraded_open_since, None);
        assert_eq!(g.degraded, [window(4_000, 6_000)]);
        assert_eq!(
            g.explains(TimestampMs(6_001)),
            None,
            "closed: later times are clear"
        );
        g.close_degraded(TimestampMs(9_000));
        assert_eq!(g.degraded.len(), 1, "closing a closed window adds nothing");
    }

    #[test]
    fn no_first_send_time_is_unknown_while_any_window_is_retained_or_open() {
        let mut g = LedgerGaps::default();
        assert_eq!(g.explains_without_time(), None);
        g.eviction_horizon = Some(TimestampMs(10));
        assert_eq!(
            g.explains_without_time(),
            None,
            "an eviction horizon alone is not a window"
        );
        g.open_degraded(TimestampMs(5));
        assert_eq!(g.explains_without_time(), Some(GapReason::Degraded));
        g.close_degraded(TimestampMs(6));
        assert_eq!(
            g.explains_without_time(),
            Some(GapReason::Degraded),
            "retained"
        );
    }

    #[test]
    fn an_old_gap_state_without_the_open_field_still_reads() {
        let g: LedgerGaps = serde_json::from_str(r#"{"degraded":[{"from":1,"to":2}]}"#)
            .expect("an old gap state reads");
        assert_eq!(g.degraded_open_since, None);
        let text = serde_json::to_string(&g).expect("serialises");
        assert!(!text.contains("degraded_open_since"), "{text}");
    }
}
