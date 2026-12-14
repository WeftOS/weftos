//! The clock port: the only source of time for `bot-core`.

use bot_proto::ids::TimestampMs;

/// A source of wall-clock time in milliseconds.
///
/// Serves the first-token inactivity deadline and backoff waits (TR-8a, TR-24), the
/// summarization deadline (TR-23), the found-running lookup wait (TR-30), the watchdog flag
/// period (GW-16) and every timestamp the core puts on a record. The host supplies a real
/// clock; tests use [`super::fakes::FakeClock`], so no test sleeps.
pub trait Clock {
    /// The current instant. Successive calls never go backwards.
    fn now(&self) -> TimestampMs;
}
