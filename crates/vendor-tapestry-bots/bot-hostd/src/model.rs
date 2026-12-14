//! The model for one attempt: the script model (harnesses) or the loopback gateway reached
//! through the role table (IR-1, IR-9, IR-10).
//!
//! The script model is the router's [`FakeProvider`] loaded with one attempt chosen from
//! directives in the input text, so a run replays the same way across a restart:
//!
//! | Directive | Effect |
//! |---|---|
//! | `[stall:N]` | attempts 1 to N of the work stall before the first token (TR-8a) |
//! | `[error:N]` | attempts 1 to N fail with a transient reset before any output (TR-8) |
//! | `[fatal]` | every attempt fails terminally (TR-8c): the turn fails |
//! | `[silent]` | the first pass ends with no text (TR-2): the turn is redriven |
//! | `[silent2]` | both passes end with no text: the owner gets the unanswered notice |
//! | `[tool]` | the first pass makes one tool call and no delivery (row 10): redriven |
//! | `[slow:MS]` | the text arrives after MS milliseconds of streaming silence |
//!
//! Otherwise the attempt streams `ack: <text>` (the text with its directives removed). A model
//! call that follows owner steers (TR-20) adds ` (steered: <text>)` for each, in order, and has
//! no `[slow:MS]` delay, so a steer can be seen in the delivered text.

use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use bot_core::ports::StreamEvent;
use bot_core::ports::{Capabilities, Cause, Clock, Locality, Model, TransientClass};
use bot_proto::ids::{AgentId, DurationMs, TimestampMs};
use bot_router::provider::{Attempt, FakeProvider, Step, failure};
use bot_router::roles::RoleTable;

/// The wall clock, as the core's clock port.
#[derive(Debug, Clone, Copy, Default)]
pub struct WallClock;

impl Clock for WallClock {
    fn now(&self) -> TimestampMs {
        now()
    }
}

/// Milliseconds since the Unix epoch (0 if the system clock is before it).
#[must_use]
pub fn now() -> TimestampMs {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    TimestampMs(ms)
}

/// The capabilities the script model declares.
pub const SCRIPT_CAPABILITIES: Capabilities = Capabilities {
    streaming: true,
    tool_calls: true,
    images: false,
    context_tokens: 200_000,
    locality: Locality::OnMesh,
};

/// Which pass of a work an attempt belongs to (TR-21: the redrive is the second pass).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pass {
    /// The turn itself.
    First,
    /// The automatic redrive of a silent first pass.
    Redrive,
}

/// The directives of an input text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Directives {
    stall: u32,
    error: u32,
    fatal: bool,
    silent: u8,
    tool: bool,
    slow_ms: u64,
}

impl Directives {
    /// Reads the bracketed directives of `text`.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut d = Self::default();
        for token in bracketed(text) {
            let (name, arg) = token.split_once(':').unwrap_or((token, ""));
            let n = arg.parse::<u64>().unwrap_or(1);
            let n32 = u32::try_from(n).unwrap_or(u32::MAX);
            match name {
                "stall" => d.stall = n32,
                "error" => d.error = n32,
                "fatal" => d.fatal = true,
                "silent" => d.silent = 1,
                "silent2" => d.silent = 2,
                "tool" => d.tool = true,
                "slow" => d.slow_ms = n,
                _ => {}
            }
        }
        d
    }

    /// The script attempt for the `n`-th attempt (from 1) of a work, in `pass`.
    #[must_use]
    pub fn attempt(&self, text: &str, pass: Pass, n: u32, steers: &[String]) -> Attempt {
        if self.fatal {
            return Attempt::Refuse(failure(Cause::Terminal, "scripted terminal failure"));
        }
        if n <= self.stall {
            return Attempt::Steps(vec![Step::Stall]);
        }
        if n <= self.stall.saturating_add(self.error) {
            return Attempt::Steps(vec![Step::Fail(failure(
                Cause::Transient(TransientClass::Reset),
                "scripted connection reset",
            ))]);
        }
        let silent = match pass {
            Pass::First => self.silent >= 1,
            Pass::Redrive => self.silent >= 2,
        };
        if silent {
            return Attempt::silent();
        }
        if self.tool && pass == Pass::First {
            return Attempt::tool_call("call-1", "noop");
        }
        let mut steps = Vec::new();
        if self.slow_ms > 0 && steers.is_empty() {
            steps.push(Step::Delay(DurationMs(self.slow_ms)));
        }
        let mut reply = format!("ack: {}", strip(text));
        for steer in steers {
            reply.push_str(&format!(" (steered: {steer})"));
        }
        steps.push(Step::Emit(StreamEvent::TextDelta { text: reply }));
        steps.push(Step::Finish);
        Attempt::Steps(steps)
    }
}

fn bracketed(text: &str) -> impl Iterator<Item = &str> {
    text.split('[')
        .skip(1)
        .filter_map(|rest| rest.split_once(']').map(|(inside, _)| inside.trim()))
}

/// The text without its bracketed directives.
#[must_use]
pub fn strip(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0u32;
    for c in text.chars() {
        match c {
            '[' => depth += 1,
            ']' if depth > 0 => depth -= 1,
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Why no model could be made for an attempt.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    /// The role table maps nothing that can serve the bot's chat role.
    #[error("no model: {0}")]
    Unresolved(String),
}

/// Makes the model of each attempt.
#[derive(Debug, Clone)]
pub enum Models {
    /// The script model.
    Script,
    /// The loopback gateway with the role table.
    Gateway {
        /// The gateway address (loopback, checked at config load).
        addr: SocketAddr,
        /// The role table.
        roles: RoleTable,
    },
}

/// The model of one attempt, and the label the host logs for it.
pub struct Made {
    /// The model.
    pub model: Box<dyn Model>,
    /// `role/model` for the log.
    pub label: String,
}

impl Models {
    /// The model for the `n`-th attempt of an owner 1:1 work on `bot` in `pass` (IR-9: the
    /// owner's 1:1 turn resolves the chat role).
    ///
    /// # Errors
    ///
    /// The role table resolves nothing the loopback client can reach.
    pub fn make(
        &self,
        _bot: &AgentId,
        text: &str,
        pass: Pass,
        n: u32,
        steers: &[String],
    ) -> Result<Made, ModelError> {
        match self {
            Models::Script => {
                let attempt = Directives::parse(text).attempt(text, pass, n, steers);
                Ok(Made {
                    model: Box::new(FakeProvider::new(WallClock, SCRIPT_CAPABILITIES, [attempt])),
                    label: "script".to_owned(),
                })
            }
            Models::Gateway { .. } => Err(ModelError::Unresolved(
                "the model gateway is not part of this build; use the script model".to_owned(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directives_parse_and_strip() {
        let text = "[stall:2] [error] hello [silent]";
        let d = Directives::parse(text);
        assert_eq!(d.stall, 2);
        assert_eq!(d.error, 1);
        assert_eq!(d.silent, 1);
        assert_eq!(strip(text), "hello");
    }

    #[test]
    fn stall_then_error_then_text() {
        let d = Directives::parse("[stall:1][error:1] x");
        assert_eq!(
            d.attempt("x", Pass::First, 1, &[]),
            Attempt::Steps(vec![Step::Stall])
        );
        assert!(matches!(
            d.attempt("x", Pass::First, 2, &[]),
            Attempt::Steps(ref s) if matches!(s[0], Step::Fail(_))
        ));
        assert_eq!(
            d.attempt("[stall:1][error:1] x", Pass::First, 3, &[]),
            Attempt::text("ack: x", None)
        );
    }
}
