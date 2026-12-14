//! Cost ceilings (IR-14). Node N09.
//!
//! A [`Budget`] is one role's ceiling (per bot when the bot overrides it). Before each attempt
//! the router reserves the attempt's upper-bound cost ([`upper_bound`]) against the remaining
//! budget (ceiling minus settled spend minus open reservations) in one step; the closing usage
//! record replaces the reservation with the real cost. Every settlement is charged to the
//! period of its reservation. The budget is rebuilt from the usage records after a restart
//! ([`Budget::from_records`]), so reservations survive it.

use std::collections::{BTreeMap, BTreeSet};

use bot_proto::ids::{AttemptId, TimestampMs};
use serde::{Deserialize, Serialize};

use crate::roles::Afford;
use crate::usage::{Record, Tokens, attempts};

/// Tokens per price unit: prices are minor currency units per million tokens.
pub const TOKENS_PER_PRICE_UNIT: u64 = 1_000_000;

/// Milliseconds in a UTC day.
const DAY_MS: u64 = 86_400_000;

/// The owner's price for one (provider, model), in minor currency units per million tokens of
/// each class (IR-14). An on-mesh entry is priced explicitly; zero is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Price {
    /// Input tokens.
    pub input: u64,
    /// Output tokens.
    pub output: u64,
    /// Cache-read tokens.
    pub cache_read: u64,
    /// Cache-write tokens.
    pub cache_write: u64,
}

fn priced(tokens: u64, per_million: u64) -> u128 {
    u128::from(tokens) * u128::from(per_million)
}

fn to_units(scaled: u128) -> u64 {
    // Round up: a fraction of a minor unit is charged as a whole one, so the bound holds.
    let units = scaled.div_ceil(u128::from(TOKENS_PER_PRICE_UNIT));
    u64::try_from(units).unwrap_or(u64::MAX)
}

impl Price {
    /// The real cost of known usage, or `None` when any token class is unknown (IR-11: unknown
    /// is charged at the reservation, never as zero).
    #[must_use]
    pub fn cost(&self, t: &Tokens) -> Option<u64> {
        let scaled = priced(t.input?, self.input)
            + priced(t.output?, self.output)
            + priced(t.cache_read?, self.cache_read)
            + priced(t.cache_write?, self.cache_write);
        Some(to_units(scaled))
    }

    /// The highest input-side price: input, cache-read or cache-write (IR-14 round 5).
    #[must_use]
    pub fn input_bound(&self) -> u64 {
        self.input.max(self.cache_read).max(self.cache_write)
    }
}

/// How the input of a request is counted for the bound (IR-14 round 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputCount {
    /// Counted exactly with the entry's declared tokenizer.
    Tokens(u64),
    /// No tokenizer: one token per byte of the request.
    Bytes(u64),
}

impl InputCount {
    fn tokens(self) -> u64 {
        match self {
            Self::Tokens(n) | Self::Bytes(n) => n,
        }
    }
}

/// The reservation of an attempt: an upper bound on what it can bill (IR-14 round 4). Input
/// is priced at the highest input-side price; output at the output price for the full limit.
#[must_use]
pub fn upper_bound(price: &Price, input: InputCount, output_limit: u64) -> u64 {
    to_units(priced(input.tokens(), price.input_bound()) + priced(output_limit, price.output))
}

/// Counts streamed output against the output limit (IR-14 round 4): the router cancels the
/// call (end cause cancelled) when the count reaches the limit. Without a tokenizer each byte
/// of streamed text counts as one token, which never undercounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputMeter {
    limit: u64,
    count: u64,
}

impl OutputMeter {
    /// A meter for `limit` output tokens.
    #[must_use]
    pub const fn new(limit: u64) -> Self {
        Self { limit, count: 0 }
    }

    /// Adds `tokens`; true once the limit is reached and the call must be cancelled.
    pub fn add(&mut self, tokens: u64) -> bool {
        self.count = self.count.saturating_add(tokens);
        self.reached()
    }

    /// Adds streamed text at one token per byte.
    pub fn add_text(&mut self, text: &str) -> bool {
        self.add(u64::try_from(text.len()).unwrap_or(u64::MAX))
    }

    /// Whether the limit is reached.
    #[must_use]
    pub const fn reached(&self) -> bool {
        self.count >= self.limit
    }

    /// The count so far.
    #[must_use]
    pub const fn count(&self) -> u64 {
        self.count
    }
}

/// The accounting period of a ceiling (IR-14): UTC calendar day by default.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Period {
    /// One UTC calendar day.
    #[default]
    Day,
    /// One UTC week, Monday to Sunday.
    Week,
    /// One UTC calendar month.
    Month,
}

/// One budget period: a day, week or month index from the epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PeriodKey(pub i64);

/// Days from the epoch to (year, month), month 1..=12, by the civil-from-days inverse.
fn year_month(days: i64) -> (i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month)
}

impl Period {
    /// The period holding the UTC time `at`.
    #[must_use]
    pub fn key(self, at: TimestampMs) -> PeriodKey {
        let days = i64::try_from(at.0 / DAY_MS).unwrap_or(i64::MAX);
        match self {
            Self::Day => PeriodKey(days),
            // The epoch was a Thursday; shift so weeks start on Monday.
            Self::Week => PeriodKey((days + 3).div_euclid(7)),
            Self::Month => {
                let (y, m) = year_month(days);
                PeriodKey(y * 12 + m - 1)
            }
        }
    }
}

/// A maximum spend per role over a period, in minor currency units (IR-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ceiling {
    /// The limit.
    pub limit: u64,
    /// The accounting period.
    #[serde(default)]
    pub period: Period,
}

/// An open reservation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Open {
    period: PeriodKey,
    amount: u64,
}

/// What a settlement charged (IR-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settled {
    /// The period charged: the reservation's.
    pub period: PeriodKey,
    /// The amount charged.
    pub charged: u64,
    /// The provider billed more than the reservation; charged in full.
    pub over_reservation: bool,
    /// Usage was unknown; charged at the reservation.
    pub unknown: bool,
}

/// A settlement named no open reservation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no open reservation for the attempt")]
pub struct NoReservationError;

/// One role's budget (IR-14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Budget {
    ceiling: Ceiling,
    settled: BTreeMap<PeriodKey, u64>,
    open: BTreeMap<AttemptId, Open>,
    told: BTreeSet<PeriodKey>,
}

impl Budget {
    /// An empty budget.
    #[must_use]
    pub fn new(ceiling: Ceiling) -> Self {
        Self {
            ceiling,
            settled: BTreeMap::new(),
            open: BTreeMap::new(),
            told: BTreeSet::new(),
        }
    }

    /// Rebuilds the budget from usage records of this role after a restart (IR-11, IR-14):
    /// open attempts keep their reservations; closed ones are charged at their cost or, with
    /// unknown usage, at their reservation; each in the period of its reservation.
    #[must_use]
    pub fn from_records(ceiling: Ceiling, role: &str, records: &[Record]) -> Self {
        let mut b = Self::new(ceiling);
        for a in attempts(records)
            .into_iter()
            .filter(|a| a.open.role == role)
        {
            let period = ceiling.period.key(a.open.started_at);
            match a.close {
                None => {
                    b.open.insert(
                        a.open.attempt,
                        Open {
                            period,
                            amount: a.open.reservation,
                        },
                    );
                }
                Some(c) => {
                    let charged = c.cost.unwrap_or(a.open.reservation);
                    let s = b.settled.entry(period).or_default();
                    *s = s.saturating_add(charged);
                }
            }
        }
        b
    }

    /// The ceiling.
    #[must_use]
    pub fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    /// Settled spend of the period holding `at`.
    #[must_use]
    pub fn settled(&self, at: TimestampMs) -> u64 {
        self.settled
            .get(&self.ceiling.period.key(at))
            .copied()
            .unwrap_or(0)
    }

    /// Open reservations of the period holding `at`.
    #[must_use]
    pub fn reserved(&self, at: TimestampMs) -> u64 {
        let key = self.ceiling.period.key(at);
        self.open
            .values()
            .filter(|o| o.period == key)
            .map(|o| o.amount)
            .fold(0, u64::saturating_add)
    }

    /// Ceiling minus settled spend minus open reservations, for the period holding `at`.
    #[must_use]
    pub fn remaining(&self, at: TimestampMs) -> u64 {
        self.ceiling
            .limit
            .saturating_sub(self.settled(at))
            .saturating_sub(self.reserved(at))
    }

    /// Whether a reservation of `amount` at `at` would fit, without reserving.
    #[must_use]
    pub fn check(&self, amount: u64, at: TimestampMs) -> Afford {
        // Round 5: once settled spend reaches the ceiling nothing more starts this period.
        if self.settled(at) >= self.ceiling.limit {
            return Afford::Exhausted;
        }
        let remaining = self.remaining(at);
        if remaining == 0 {
            Afford::Exhausted
        } else if amount > remaining {
            Afford::Unaffordable
        } else {
            Afford::Fits
        }
    }

    /// Checks and, when it fits, reserves `amount` for `attempt` in one step.
    pub fn reserve(&mut self, attempt: &AttemptId, amount: u64, at: TimestampMs) -> Afford {
        let afford = self.check(amount, at);
        if afford == Afford::Fits {
            self.open.insert(
                attempt.clone(),
                Open {
                    period: self.ceiling.period.key(at),
                    amount,
                },
            );
        }
        afford
    }

    /// Replaces the reservation of `attempt` with its real cost; `None` (unknown usage, or an
    /// interrupted close) charges the reservation and flags it. Charged to the reservation's
    /// period.
    ///
    /// # Errors
    ///
    /// [`NoReservationError`] when `attempt` has no open reservation.
    pub fn settle(
        &mut self,
        attempt: &AttemptId,
        cost: Option<u64>,
    ) -> Result<Settled, NoReservationError> {
        let open = self.open.remove(attempt).ok_or(NoReservationError)?;
        let charged = cost.unwrap_or(open.amount);
        let s = self.settled.entry(open.period).or_default();
        *s = s.saturating_add(charged);
        Ok(Settled {
            period: open.period,
            charged,
            over_reservation: charged > open.amount,
            unknown: cost.is_none(),
        })
    }

    /// Whether the owner should be told of a budget refusal now: true once per period.
    pub fn tell_owner(&mut self, at: TimestampMs) -> bool {
        self.told.insert(self.ceiling.period.key(at))
    }
}
