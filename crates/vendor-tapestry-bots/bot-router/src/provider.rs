//! Providers (IR-1, IR-10 declarations): the scripted fake provider behind
//! [`bot_core::ports::Model`]. Node N10. (The loopback streaming client is not part of this
//! vendored snapshot; see VENDORED.md.)
//!
//! Every provider declares its capabilities ([`declared_capabilities`]); the router reaches a
//! provider only through the role table (IR-1). The fake provider is deterministic: it runs on
//! a [`Clock`] (a fake clock in tests) and its mixed scripts come from a seed, so the soak and
//! stall harnesses can replay a run exactly.

use std::collections::VecDeque;
use std::fmt;

use bot_core::ports::{
    Capabilities, Cause, Clock, Locality, Model, ModelFailure, ModelRequest, StreamEvent,
    StreamPoll, TransientClass,
};
use bot_proto::ids::{AttemptId, DurationMs, TimestampMs, ToolCallId};
use bot_proto::turn::Usage;
use serde_json::json;

use crate::roles::{Declared, Entry};

/// The port capabilities of an entry (IR-10, IR-13): undeclared locality is hosted.
#[must_use]
pub fn declared_capabilities(entry: &Entry) -> Capabilities {
    from_declared(&entry.declared, entry.effective_locality())
}

/// The port capabilities of a declaration at a locality.
#[must_use]
pub fn from_declared(declared: &Declared, locality: Locality) -> Capabilities {
    Capabilities {
        streaming: declared.streaming,
        tool_calls: declared.tool_calls,
        images: declared.vision,
        context_tokens: declared.max_context,
        locality,
    }
}

/// A provider credential from the vault (IR-12). It is injected only into the provider client:
/// it has no `Display`, no serde form, and its `Debug` is redacted, so it cannot reach model
/// context, a transcript, a usage record or diagnostics by formatting.
#[derive(Clone, PartialEq, Eq)]
pub struct Credential(String);

impl Credential {
    /// Wraps a secret handed over by the vault.
    #[must_use]
    pub fn new(secret: String) -> Self {
        Self(secret)
    }

    /// The secret, for the provider client's authorization header only. Its one caller, the
    /// loopback client, is not part of this snapshot.
    #[allow(dead_code)]
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credential(<redacted>)")
    }
}

/// One step of a fake attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Emit an event.
    Emit(StreamEvent),
    /// Nothing is ready until the clock has advanced by this much (slow stream).
    Delay(DurationMs),
    /// Never produce anything again (stall).
    Stall,
    /// Fail the attempt.
    Fail(ModelFailure),
    /// Finish normally.
    Finish,
}

/// One scripted attempt of the fake provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// `start` refuses with this failure.
    Refuse(ModelFailure),
    /// `start` succeeds and the steps run in order. Running out of steps finishes the attempt.
    Steps(Vec<Step>),
}

impl Attempt {
    /// An attempt that streams `text` in one delta, reports `usage` and finishes.
    #[must_use]
    pub fn text(text: &str, usage: Option<Usage>) -> Self {
        let mut steps = vec![Step::Emit(StreamEvent::TextDelta {
            text: text.to_owned(),
        })];
        if let Some(u) = usage {
            steps.push(Step::Emit(StreamEvent::Usage(u)));
        }
        steps.push(Step::Finish);
        Attempt::Steps(steps)
    }

    /// An attempt that makes one complete tool call and finishes (a tool-only step).
    #[must_use]
    pub fn tool_call(call: &str, name: &str) -> Self {
        let call = ToolCallId::new(call).ok();
        match call {
            Some(call) => Attempt::Steps(vec![
                Step::Emit(StreamEvent::ToolCall {
                    call,
                    name: name.to_owned(),
                    input: json!({}),
                }),
                Step::Finish,
            ]),
            None => Attempt::Refuse(failure(Cause::Terminal, "bad call id")),
        }
    }

    /// An attempt that streams nothing at all (silence) and finishes.
    #[must_use]
    pub fn silent() -> Self {
        Attempt::Steps(vec![Step::Finish])
    }

    /// An attempt that emits `prefix` and then stalls.
    #[must_use]
    pub fn stall_after(prefix: &str) -> Self {
        Attempt::Steps(vec![
            Step::Emit(StreamEvent::TextDelta {
                text: prefix.to_owned(),
            }),
            Step::Stall,
        ])
    }

    /// An attempt that fails with a retryable transient error after `prefix`.
    #[must_use]
    pub fn transient_after(prefix: &str) -> Self {
        Attempt::Steps(vec![
            Step::Emit(StreamEvent::TextDelta {
                text: prefix.to_owned(),
            }),
            Step::Fail(failure(
                Cause::Transient(TransientClass::Reset),
                "connection reset",
            )),
        ])
    }
}

/// A failure with one cause and no retry-after hint.
#[must_use]
pub fn failure(cause: Cause, message: &str) -> ModelFailure {
    ModelFailure {
        causes: vec![cause],
        retry_after: None,
        message: message.to_owned(),
    }
}

/// What one started attempt looked like, for assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    /// The request.
    pub request: ModelRequest,
    /// When `start` was called.
    pub at: TimestampMs,
}

#[derive(Debug, Clone)]
struct Live {
    attempt: AttemptId,
    steps: VecDeque<Step>,
    ready_at: TimestampMs,
}

/// The scripted fake provider: deterministic, clocked, with stall, error and slow-stream
/// injection. One [`Attempt`] per `start`, in order.
#[derive(Debug, Clone)]
pub struct FakeProvider<C> {
    clock: C,
    capabilities: Capabilities,
    attempts: VecDeque<Attempt>,
    live: Option<Live>,
    started: Vec<Started>,
    cancelled: Vec<AttemptId>,
}

impl<C: Clock> FakeProvider<C> {
    /// A provider running `attempts` in order on `clock`, with `capabilities`.
    #[must_use]
    pub fn new(
        clock: C,
        capabilities: Capabilities,
        attempts: impl IntoIterator<Item = Attempt>,
    ) -> Self {
        Self {
            clock,
            capabilities,
            attempts: attempts.into_iter().collect(),
            live: None,
            started: Vec::new(),
            cancelled: Vec::new(),
        }
    }

    /// A provider whose `count` attempts are drawn from `seed`: a deterministic mix of text,
    /// silence, tool-only steps, transient errors, stalls and slow streams. The same seed gives
    /// the same scripts.
    #[must_use]
    pub fn seeded(clock: C, capabilities: Capabilities, seed: u64, count: usize) -> Self {
        let mut rng = SplitMix(seed);
        let attempts: Vec<Attempt> = (0..count).map(|i| mixed(&mut rng, i)).collect();
        Self::new(clock, capabilities, attempts)
    }

    /// Adds attempts at the end of the script.
    pub fn push(&mut self, attempt: Attempt) {
        self.attempts.push_back(attempt);
    }

    /// Every started attempt, in order (refused ones included).
    #[must_use]
    pub fn started(&self) -> &[Started] {
        &self.started
    }

    /// Every cancelled attempt, in order.
    #[must_use]
    pub fn cancelled(&self) -> &[AttemptId] {
        &self.cancelled
    }

    /// Scripted attempts not yet started.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.attempts.len()
    }
}

impl<C: Clock> Model for FakeProvider<C> {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    fn start(&mut self, request: &ModelRequest) -> Result<(), ModelFailure> {
        let now = self.clock.now();
        self.started.push(Started {
            request: request.clone(),
            at: now,
        });
        self.live = None;
        match self.attempts.pop_front() {
            Some(Attempt::Refuse(f)) => Err(f),
            Some(Attempt::Steps(steps)) => {
                self.live = Some(Live {
                    attempt: request.attempt.clone(),
                    steps: steps.into(),
                    ready_at: now,
                });
                Ok(())
            }
            None => Err(failure(Cause::Terminal, "script exhausted")),
        }
    }

    fn poll(&mut self, attempt: &AttemptId) -> StreamPoll {
        let now = self.clock.now();
        let Some(live) = self.live.as_mut().filter(|l| &l.attempt == attempt) else {
            return StreamPoll::Failed(failure(Cause::Terminal, "attempt not live"));
        };
        loop {
            if now < live.ready_at {
                return StreamPoll::Pending;
            }
            match live.steps.pop_front() {
                Some(Step::Delay(d)) => {
                    live.ready_at = TimestampMs(now.0.saturating_add(d.0));
                }
                Some(Step::Emit(e)) => return StreamPoll::Event(e),
                Some(Step::Stall) => {
                    live.steps.push_front(Step::Stall);
                    return StreamPoll::Pending;
                }
                Some(Step::Fail(f)) => {
                    self.live = None;
                    return StreamPoll::Failed(f);
                }
                Some(Step::Finish) | None => {
                    self.live = None;
                    return StreamPoll::Finished;
                }
            }
        }
    }

    fn cancel(&mut self, attempt: &AttemptId) {
        if self.live.as_ref().is_some_and(|l| &l.attempt == attempt) {
            self.live = None;
            self.cancelled.push(attempt.clone());
        }
    }
}

/// A small deterministic generator (SplitMix64); not for anything secret.
#[derive(Debug, Clone)]
struct SplitMix(u64);

impl SplitMix {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

fn mixed(rng: &mut SplitMix, i: usize) -> Attempt {
    let usage = Usage {
        input: 10,
        output: 5,
        cache_read: 0,
        cache_write: 0,
    };
    match rng.next() % 6 {
        0 => Attempt::text(&format!("reply {i}"), Some(usage)),
        1 => Attempt::silent(),
        2 => Attempt::tool_call(&format!("call-{i}"), "search"),
        3 => Attempt::transient_after("partial"),
        4 => Attempt::stall_after("partial"),
        _ => Attempt::Steps(vec![
            Step::Delay(DurationMs(rng.next() % 5_000)),
            Step::Emit(StreamEvent::TextDelta {
                text: format!("slow {i}"),
            }),
            Step::Finish,
        ]),
    }
}
