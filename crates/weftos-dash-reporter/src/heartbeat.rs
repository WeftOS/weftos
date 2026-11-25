//! The primary path: one `POST /api/nodes/heartbeat` per tick, with the raw
//! `vsrgrp.metrics.v1` block as `report.metrics` (vsgrp-cp `docs/MESH-CONTRACT.md`
//! rules 1-6, `docs/OBSERVABILITY.md` section 3).
//!
//! The body is `{node_id, installation_id, report}`; `report` keeps the stock
//! weaver fields (`host`, `weaver_version`, `kind`, `observed`) and adds
//! `metrics` and, optionally, `views` ([`crate::views`]). The serialized report
//! is kept under the 60 KiB client trim ([`REPORT_BUDGET_BYTES`]; the dashboard
//! cap is 64 KiB), in this order: drop the `other` cards from `views`, drop
//! `views`, shorten the labels of `card.*.other` to `bus_id`, `index` and
//! `module_id`, then move whole readings, largest first, to `errors`. Nothing is
//! downsampled or converted.
//!
//! The `wft_` token is read from its file on every beat and is never logged.
//! A 401 or 403 is [`Beat::Rejected`] and the reporter keeps running (with a
//! 401 it first retries once with the token re-read, in case a rotation just
//! landed). Every failure backs off by doubling, capped at 15 minutes.

use std::path::PathBuf;
use std::time::Duration;

use clawft_types::cog_topics::{MetricError, MetricsV1};
use serde_json::{Value, json};

use crate::http::actions::{ActionBook, Pass};
use crate::http::client::{ControlPlane, Heartbeat};
use crate::http::token::Token;
use crate::views::History;

/// Client trim for the serialized `report` (the stock weaver's `REPORT_BUDGET_BYTES`).
pub const REPORT_BUDGET_BYTES: usize = 60 * 1024;
/// The dashboard's cap (`MAX_REPORT_BYTES`).
pub const MAX_REPORT_BYTES: usize = 64 * 1024;
/// Longest wait between attempts while failing.
pub const MAX_BACKOFF: Duration = Duration::from_secs(900);
/// Labels kept on `card.*.other` samples at budget step three.
const SHORT_LABELS: [&str; 3] = ["bus_id", "index", "module_id"];

/// What the heartbeat needs to know about this node.
#[derive(Debug, Clone)]
pub struct NodeConfig {
    /// Control plane base URL.
    pub cp_url: String,
    /// File holding the `wft_` token (mode 0600).
    pub token_file: PathBuf,
    /// Node-API UUID.
    pub node_id: String,
    /// `report.host` and the body's `installation_id`.
    pub installation_id: String,
    /// `report.kind`.
    pub kind: String,
    /// Report budget (at most [`REPORT_BUDGET_BYTES`]).
    pub budget_bytes: usize,
    /// Emit `report.views`.
    pub views: bool,
    /// Per-request timeout.
    pub timeout: Duration,
}

/// Outcome of one beat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beat {
    /// 2xx; what the action pass did.
    Ok(Pass),
    /// 401 or 403: the token is not accepted (403: revoked). Keep running.
    Rejected(u16),
    /// 413: the report was refused as too large; its serialized length.
    TooLarge(usize),
    /// 400: the dashboard could not read the heartbeat.
    BadRequest,
    /// Not sent or no usable answer: token file, budget, transport, other status.
    Failed(String),
}

/// Serialized length of a JSON value.
#[must_use]
pub fn len(v: &Value) -> usize {
    serde_json::to_vec(v).map_or(usize::MAX, |b| b.len())
}

/// The heartbeat reporter: client, action book, view history, failure count.
#[derive(Debug)]
pub struct Reporter {
    cfg: NodeConfig,
    cp: ControlPlane,
    book: ActionBook,
    history: History,
    failures: u32,
}

impl Reporter {
    /// Builds the client.
    ///
    /// # Errors
    ///
    /// When the HTTP client cannot be built.
    pub fn new(cfg: NodeConfig) -> Result<Self, String> {
        let cp = ControlPlane::new(&cfg.cp_url, cfg.timeout)?;
        Ok(Self {
            cfg,
            cp,
            book: ActionBook::default(),
            history: History::default(),
            failures: 0,
        })
    }

    /// The `report` for one tick, fitted to the budget. Records the tick in the
    /// view history first.
    ///
    /// # Errors
    ///
    /// The serialized length when even the trimmed report is over budget.
    pub fn report(&mut self, mut tick: MetricsV1) -> Result<Value, usize> {
        self.history.record(&tick);
        let stock = |metrics: &MetricsV1| -> Value {
            json!({
                "host": self.cfg.installation_id,
                "weaver_version": env!("CARGO_PKG_VERSION"),
                "kind": self.cfg.kind,
                "observed": {},
                "metrics": metrics,
            })
        };
        let budget = self.cfg.budget_bytes;
        let mut report = stock(&tick);
        if self.cfg.views {
            for include_other in [true, false] {
                report["views"] = self.history.render(&tick, include_other);
                if len(&report) <= budget {
                    return Ok(report);
                }
            }
            report = stock(&tick);
        }
        if len(&report) <= budget {
            return Ok(report);
        }
        for (name, series) in &mut tick.readings {
            if name.starts_with("card.") && name.ends_with(".other") {
                for s in &mut series.samples {
                    s.labels.retain(|k, _| SHORT_LABELS.contains(&k.as_str()));
                }
            }
        }
        report = stock(&tick);
        while len(&report) > budget {
            let Some(biggest) = tick
                .readings
                .iter()
                .max_by_key(|(_, s)| serde_json::to_vec(s).map_or(0, |b| b.len()))
                .map(|(n, _)| n.clone())
            else {
                return Err(len(&report));
            };
            tick.readings.remove(&biggest);
            tick.errors.push(MetricError {
                name: biggest,
                message: format!("omitted: report over the {budget}-byte budget"),
            });
            report = stock(&tick);
        }
        Ok(report)
    }

    /// The full heartbeat body for `report`.
    #[must_use]
    pub fn body(&self, report: Value) -> Value {
        json!({ "node_id": self.cfg.node_id, "installation_id": self.cfg.installation_id, "report": report })
    }

    /// Sends one heartbeat for `tick` and answers delivered actions.
    pub fn beat(&mut self, tick: MetricsV1) -> Beat {
        let beat = self.try_beat(tick);
        self.failures = if matches!(beat, Beat::Ok(_)) {
            0
        } else {
            self.failures.saturating_add(1)
        };
        beat
    }

    fn try_beat(&mut self, tick: MetricsV1) -> Beat {
        // Fail closed: no readable, well-formed token, nothing is sent.
        let mut token = match Token::read(&self.cfg.token_file) {
            Ok(t) => t,
            Err(e) => return Beat::Failed(e.to_string()),
        };
        let report = match self.report(tick) {
            Ok(r) => r,
            Err(n) => return Beat::Failed(format!("report is {n} bytes even after trimming")),
        };
        let size = len(&report);
        let body = self.body(report);
        for attempt in 0..2 {
            match self.cp.heartbeat(&token, &body) {
                Heartbeat::Accepted(answer) => {
                    self.book.ingest(&answer);
                    let (cp, book) = (&self.cp, &mut self.book);
                    return Beat::Ok(book.process(&mut |id, status, result| {
                        cp.action_result(&token, id, status, result)
                    }));
                }
                Heartbeat::Unauthorized => match Token::read(&self.cfg.token_file) {
                    Ok(t) if attempt == 0 && t != token => token = t,
                    _ => return Beat::Rejected(401),
                },
                Heartbeat::Forbidden => return Beat::Rejected(403),
                Heartbeat::TooLarge => return Beat::TooLarge(size),
                Heartbeat::BadRequest => return Beat::BadRequest,
                Heartbeat::Status(s) => {
                    return Beat::Failed(format!("dashboard answered HTTP {s}"));
                }
                Heartbeat::Transport(e) => return Beat::Failed(e),
            }
        }
        Beat::Rejected(401)
    }

    /// Delay before the next beat: `interval`, doubled per consecutive failure, capped.
    #[must_use]
    pub fn next_delay(&self, interval: Duration) -> Duration {
        backoff(interval, self.failures)
    }
}

/// `interval` doubled `failures` times, capped at [`MAX_BACKOFF`] (or the interval if larger).
#[must_use]
pub fn backoff(interval: Duration, failures: u32) -> Duration {
    if failures == 0 {
        return interval;
    }
    interval
        .saturating_mul(1u32 << failures.min(10))
        .min(MAX_BACKOFF.max(interval))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps_at_15_minutes() {
        let i = Duration::from_secs(15);
        assert_eq!(backoff(i, 0), i);
        assert_eq!(backoff(i, 1), Duration::from_secs(30));
        assert_eq!(backoff(i, 6), Duration::from_secs(900));
        assert_eq!(backoff(i, 30), MAX_BACKOFF);
    }
}
