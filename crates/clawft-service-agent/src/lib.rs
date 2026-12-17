//! WeftOS agent service — daemon-side wrapper around
//! [`clawft_core::agent::AgentLoop`] that owns per-conversation locking,
//! cancellation tokens, and a single `dispatch` entry point shaped for
//! the `agent.chat` JSON-RPC handler.
//!
//! # Why this crate exists
//!
//! `clawft-core::agent::AgentLoop` is the production tool loop (the
//! Rust translation of nanobot referenced in the agent module headers).
//! Today (commit `e6f8c816`), the `agent.chat` RPC inlines a fresh
//! ~360-line tool loop in `clawft-weave::daemon::handle_agent_chat`
//! — the "vertical-slice spike". The plan in
//! `docs/plans/agent-core-v1.md` retires that spike in favor of having
//! the daemon delegate to a service that drives `AgentLoop::handle_turn`
//! per request, so the panel and the CLI share one execution core.
//!
//! This crate is the home of that service.
//!
//! # Crate layout
//!
//! - [`service`] — [`AgentService`], the per-daemon dispatcher with
//!   per-conv locks and cancel tokens.
//! - [`protocol`] — [`AgentChatParams`], [`AgentChatResult`], and the
//!   helper message/tool-call structs. Phase C2 will delete the
//!   duplicate definitions from `clawft-weave::protocol` and re-export
//!   from here.
//!
//! # Phasing
//!
//! - **C1 (this commit)** — skeleton: in-memory defaults
//!   ([`NoopGate`](clawft_core::agent::gate::NoopGate),
//!   [`InMemorySink`](clawft_core::agent::sink::InMemorySink) — both
//!   inherited from B1/B2). Public surface fixed; tests cover the
//!   lock / cancel / shutdown semantics with a stubbed
//!   [`AgentLoopHandle`](crate::service::AgentLoopHandle).
//! - **C2** — daemon wiring (`DAEMON_AGENT` OnceLock + boot order).
//! - **C3** — substrate-backed `ConversationSink`.
//! - **D2** — kernel-backed [`EffectGate`](clawft_core::agent::gate::EffectGate).
//! - **D3** — spike deletion; `agent.chat` always via `AgentService::dispatch`.
//! - **WEFT-497** — removed residual empty `agent-core-chat` Cargo feature.

#![deny(rust_2018_idioms)]
#![warn(missing_docs)]

pub mod atom_registry;
pub mod defer_broker;
pub mod enrich_queue;
pub mod dialogue_act;
pub mod enrichment_classifier;
pub mod interrupt_router;
pub mod kernel_gate;
pub mod protocol;
pub mod service;
mod session_forest;
pub mod session_tier;
pub mod spawn_registry;
pub mod subagent;
pub mod routing_log;
pub mod soul_journal;
pub mod substrate_budget;
pub mod substrate_sink;
pub mod system_service;
pub mod text_structure;
pub mod turn_classifier;
pub mod verbalize;
/// WEFT-350: STT → agent.chat_stream → TTS hooks.
pub mod voice_stream;

pub use atom_registry::{
    AtomKey, AtomLocator, AtomRegistry, ConsistencyIssue, ConsistencyReport, Disposition,
    IssueSeverity, ProjectionAuditRow,
};
pub use enrich_queue::{EnrichJob, EnrichQueue};
pub use dialogue_act::{Act, Intent, RefinedAct, SpeechActClass};
pub use enrichment_classifier::{
    parse_enrichment_envelope, EnrichmentClassifier, DEFAULT_ENRICHMENT_MAX_TOKENS,
    ENRICHMENT_SYSTEM_PROMPT,
};
pub use interrupt_router::{
    InterruptAction, InterruptCtx, InterruptOutcome, InterruptRouter, InterruptSignals,
};
pub use defer_broker::{
    ApprovalRecorder, ApproverPolicy, DeferPromptPublisher, InteractiveDeferBroker, NoopDeferPublisher,
    defer_object, defer_subject,
};
pub use kernel_gate::KernelEffectGate;
pub use text_structure::{Argument, EntityKind, EntitySpan, Structure, UtteranceShape};
pub use protocol::{
    AgentChatError, AgentChatMessage, AgentChatParams, AgentChatResult, AgentChatToolCall,
    ChainAppendParams, ChainAppendResult, WitnessRecord,
};
pub use service::{AgentLoopHandle, AgentService, AgentServiceError, ReplySubmitter};
pub use session_tier::SessionTier;
pub use system_service::{
    AgentChatMetrics, AgentChatStatusSnapshot, AgentChatSystemService,
    AGENT_CHAT_CONTRACT_METHODS, AGENT_CHAT_SERVICE_NAME,
};
pub use routing_log::SubstrateRouterDecisionLog;
pub use soul_journal::{SubstrateSoulJournal, SubstrateSoulJournalReader};
pub use spawn_registry::{SharedSpawnRegistry, SpawnRegistry, TaskRecord};
pub use subagent::{DaemonSubagentSpawner, SubagentConfig, SubagentForest};
pub use substrate_budget::SubstrateBudgetStore;
pub use turn_classifier::{
    arousal_of, ClassificationVector, KeywordTurnClassifier, Tier, TurnClassifier, Vad,
};
pub use verbalize::{
    verbalize_classification, verbalize_classification_value, verbalize_turn,
    verbalize_voice_analysis,
};
pub use substrate_sink::{
    AudioRef, Clock, HEARTBEAT_PERIOD, KernelSubstrateClient, KernelTurnAnchor, NoopTurnAnchor,
    SubstrateClient, SubstrateConversationSink, SystemClock, TurnAnchor, TurnContent,
    TurnContentPart,
};
pub use voice_stream::{
    build_voice_chat_params, resolve_input_audio, simulate_stream, tts_units_from_frames,
    user_turn_content,
};
