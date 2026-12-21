//! Interactive defer broker — WEFT-331.
//!
//! Bridges the agent loop's [`DeferInteractor`](clawft_core::agent::defer::DeferInteractor)
//! to the panel RPC `agent.chat.defer_decide`:
//!
//! 1. Loop hits `GateDecision::Defer` → calls [`InteractiveDeferBroker::await_decision`].
//! 2. Broker mints a `defer_id`, stores a oneshot, publishes the prompt
//!    via the optional [`DeferPromptPublisher`].
//! 3. Panel shows the prompt and fires `agent.chat.defer_decide`.
//! 4. [`InteractiveDeferBroker::decide`] resolves the oneshot.
//! 5. Loop resumes (allow → run tool; deny/cancel/timeout → structured
//!    envelope, no tool dispatch).
//!
//! # Timeout / default-deny
//!
//! Wait budget defaults to
//! [`DEFER_DEFAULT_TIMEOUT_MS`](clawft_types::agent_chat::DEFER_DEFAULT_TIMEOUT_MS)
//! (120s). On expiry the waiter resolves as [`DeferOutcome::Timeout`]
//! (default-deny). Per-conv cancel (WEFT-323) maps to
//! [`DeferOutcome::Cancelled`].
//!
//! # Approver identity (mesh bots Phase A, MB-13 / MB-34)
//!
//! With [`ApproverPolicy::RequireSigned`] an `allow` must carry a
//! [`SignedApproval`] from a key in the node's approver set, naming
//! `defer:<defer_id>` and this defer's exact object ([`defer_object`]). An
//! unsigned, mis-signed, expired, replayed or wrong-object `allow` is refused
//! and the waiter stays pending, so a refused approval decides nothing.
//! `deny` and `cancel` need no signature: refusing is always safe.
//! [`ApproverPolicy::Open`] is the pre-Phase-A behaviour and stays the
//! default until the owner installs an approver set.
//!
//! A signed `allow` must also be recorded: under `RequireSigned` with no
//! approval recorder ([`InteractiveDeferBroker::set_approval_recorder`], wired
//! to the chain by the daemon) every `allow` is refused with a clear error,
//! so an approval is never accepted without a record of it.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use clawft_core::agent::defer::{DeferInteractor, DeferOutcome, DeferRequest};
use clawft_types::agent_chat::{
    AgentChatDeferDecideResult, DEFER_DEFAULT_TIMEOUT_MS, DeferPromptEvent, DeferUserDecision,
};
use clawft_types::mesh_bot::{ApprovalDecision, ApproverSet, SignedApproval};
use dashmap::DashMap;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

/// Publishes a pending defer prompt for panel consumption.
///
/// Daemon implements this by writing an `awaiting_defer` stream frame
/// plus the dedicated `chat_defer_path` substrate value.
#[async_trait]
pub trait DeferPromptPublisher: Send + Sync + 'static {
    /// Surface a new pending defer to the panel.
    async fn publish_prompt(&self, prompt: &DeferPromptEvent);
    /// Clear the pending prompt after decide / timeout / cancel.
    async fn clear_prompt(&self, conv_id: &str, defer_id: &str);
}

/// No-op publisher used in unit tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopDeferPublisher;

#[async_trait]
impl DeferPromptPublisher for NoopDeferPublisher {
    async fn publish_prompt(&self, _prompt: &DeferPromptEvent) {}
    async fn clear_prompt(&self, _conv_id: &str, _defer_id: &str) {}
}

struct PendingSlot {
    conv_id: String,
    /// The exact object an approval must name ([`defer_object`]).
    object: String,
    tx: oneshot::Sender<DeferUserDecision>,
}

/// Who may approve a Defer.
#[derive(Debug, Clone, Default)]
pub enum ApproverPolicy {
    /// Any caller that reaches `agent.chat.defer_decide` (pre-Phase-A).
    #[default]
    Open,
    /// An `allow` needs a signature from a key in this set.
    RequireSigned(Arc<ApproverSet>),
}

/// Where the outcome of each signed `allow` is recorded (the daemon appends
/// it to the chain). Gets the conversation, defer id, outcome and the
/// approval's key id, nonce and object digest, never the object text.
pub type ApprovalRecorder = Arc<dyn Fn(serde_json::Value) + Send + Sync>;

/// The object a signed approval of a defer must name: conversation, tool
/// and the argument preview the gate deferred. A changed argument is a
/// changed object, so an earlier approval is void for it (MB-12).
pub fn defer_object(conv_id: &str, tool: &str, arguments_preview: &str) -> String {
    format!("defer conv={conv_id} tool={tool} args={arguments_preview}")
}

/// Subject string a signed approval of `defer_id` names.
pub fn defer_subject(defer_id: &str) -> String {
    format!("defer:{defer_id}")
}

/// Most live approval nonces remembered. Nonces of expired approvals are
/// dropped first (an expired approval is refused anyway); if the store is
/// still full, signed approvals are refused (fail closed).
const MAX_USED_NONCES: usize = 8192;

/// A per-broker random start for defer ids. The ids of one daemon run never
/// repeat those of an earlier run (to within 2^-32), so an approval captured
/// for `defer:<id>` in one run cannot be replayed against a same-numbered
/// defer after a restart, when the in-memory nonce store is empty.
fn random_id_base() -> u64 {
    // The low 80 bits of a ULID are random; keep 32 of them for the high half.
    let random = ulid::Ulid::new().random();
    ((random as u64) & 0xffff_ffff) << 32 | 1
}

/// Shared broker: loop waiters + panel decision RPC.
pub struct InteractiveDeferBroker {
    pending: DashMap<String, PendingSlot>,
    /// Latest defer_id per conv (for diagnostics / single-pending UI).
    by_conv: DashMap<String, String>,
    counter: AtomicU64,
    publisher: Arc<dyn DeferPromptPublisher>,
    default_timeout: Duration,
    policy: std::sync::RwLock<ApproverPolicy>,
    recorder: std::sync::RwLock<Option<ApprovalRecorder>>,
    /// Nonce to the expiry of the approval that used it.
    used_nonces: DashMap<String, chrono::DateTime<chrono::Utc>>,
}

impl InteractiveDeferBroker {
    /// Construct a broker with the given publisher and default timeout.
    pub fn new(publisher: Arc<dyn DeferPromptPublisher>, default_timeout: Duration) -> Self {
        Self {
            pending: DashMap::new(),
            by_conv: DashMap::new(),
            counter: AtomicU64::new(random_id_base()),
            publisher,
            default_timeout: if default_timeout.is_zero() {
                Duration::from_millis(DEFER_DEFAULT_TIMEOUT_MS)
            } else {
                default_timeout
            },
            policy: std::sync::RwLock::new(ApproverPolicy::Open),
            recorder: std::sync::RwLock::new(None),
            used_nonces: DashMap::new(),
        }
    }

    /// Set who may approve (see the module docs).
    pub fn set_approver_policy(&self, policy: ApproverPolicy) {
        *self.policy.write().expect("approver policy lock poisoned") = policy;
    }

    /// True when an `allow` needs an owner signature.
    pub fn requires_signed_approval(&self) -> bool {
        self.policy
            .read()
            .map(|p| matches!(*p, ApproverPolicy::RequireSigned(_)))
            .unwrap_or(true)
    }

    /// Broker with no-op publisher and the wire default timeout.
    pub fn with_noop_publisher() -> Self {
        Self::new(
            Arc::new(NoopDeferPublisher),
            Duration::from_millis(DEFER_DEFAULT_TIMEOUT_MS),
        )
    }

    /// Resolve a pending defer from `agent.chat.defer_decide` with no
    /// signed approval (refused for `allow` under
    /// [`ApproverPolicy::RequireSigned`]).
    pub fn decide(
        &self,
        conv_id: &str,
        defer_id: &str,
        decision: DeferUserDecision,
    ) -> AgentChatDeferDecideResult {
        self.decide_signed(conv_id, defer_id, decision, None)
    }

    /// [`Self::decide`] with an optional owner-signed approval.
    ///
    /// Under [`ApproverPolicy::RequireSigned`] every `allow`, accepted or
    /// refused, is handed to the approval recorder
    /// ([`Self::set_approval_recorder`]; the daemon appends it to the chain).
    pub fn decide_signed(
        &self,
        conv_id: &str,
        defer_id: &str,
        decision: DeferUserDecision,
        approval: Option<&SignedApproval>,
    ) -> AgentChatDeferDecideResult {
        let signed = decision == DeferUserDecision::Allow && self.requires_signed_approval();
        let result = self.decide_checked(conv_id, defer_id, decision, approval);
        if signed {
            self.record_approval(conv_id, approval, &result);
        }
        result
    }

    /// Set where approval outcomes are recorded (replaces any earlier one).
    pub fn set_approval_recorder(&self, recorder: ApprovalRecorder) {
        *self.recorder.write().expect("approval recorder lock poisoned") = Some(recorder);
    }

    fn record_approval(
        &self,
        conv_id: &str,
        approval: Option<&SignedApproval>,
        result: &AgentChatDeferDecideResult,
    ) {
        let Some(rec) = self.recorder.read().expect("approval recorder lock poisoned").clone() else {
            return;
        };
        let st = approval.map(|a| &a.statement);
        rec(serde_json::json!({
            "conv_id": conv_id,
            "defer_id": result.defer_id,
            "accepted": result.accepted,
            "error": result.error,
            "approver_key_id": st.map(|s| s.approver_key_id.as_str()),
            "nonce": st.map(|s| s.nonce.as_str()),
            "object_digest": st.map(|s| s.object_digest.as_str()),
        }));
    }

    fn decide_checked(
        &self,
        conv_id: &str,
        defer_id: &str,
        decision: DeferUserDecision,
        approval: Option<&SignedApproval>,
    ) -> AgentChatDeferDecideResult {
        if decision == DeferUserDecision::Allow
            && let Err(e) = self
                .check_recordable()
                .and_then(|()| self.check_approval(conv_id, defer_id, approval))
        {
            warn!(conv_id, defer_id, error = %e, "defer allow refused: approver not verified");
            return AgentChatDeferDecideResult {
                accepted: false,
                defer_id: defer_id.into(),
                decision: decision.as_str().into(),
                error: Some(e),
            };
        }
        match self.pending.remove(defer_id) {
            Some((_, slot)) => {
                if slot.conv_id != conv_id {
                    // Put it back — wrong conv must not steal another waiter's
                    // decision (belt-and-suspenders against id guessing).
                    // But we already removed the oneshot; resolve as not
                    // accepted rather than re-inserting a broken half.
                    warn!(
                        defer_id,
                        expected = %slot.conv_id,
                        got = %conv_id,
                        "defer_decide conv_id mismatch"
                    );
                    // Drop the sender without sending → waiter sees hangover
                    // as cancelled/timeout. Better: send Cancel so the wait
                    // unblocks safely without running the tool.
                    let _ = slot.tx.send(DeferUserDecision::Cancel);
                    return AgentChatDeferDecideResult {
                        accepted: false,
                        defer_id: defer_id.into(),
                        decision: decision.as_str().into(),
                        error: Some("conv_id mismatch for defer_id".into()),
                    };
                }
                self.by_conv
                    .remove_if(conv_id, |_, id| id == defer_id);
                let dec_str = decision.as_str().to_string();
                match slot.tx.send(decision) {
                    Ok(()) => {
                        info!(conv_id, defer_id, decision = %dec_str, "defer decision accepted");
                        AgentChatDeferDecideResult {
                            accepted: true,
                            defer_id: defer_id.into(),
                            decision: dec_str,
                            error: None,
                        }
                    }
                    Err(_) => AgentChatDeferDecideResult {
                        accepted: false,
                        defer_id: defer_id.into(),
                        decision: dec_str,
                        error: Some("waiter dropped".into()),
                    },
                }
            }
            None => AgentChatDeferDecideResult {
                accepted: false,
                defer_id: defer_id.into(),
                decision: decision.as_str().into(),
                error: Some("no pending defer with that id".into()),
            },
        }
    }

    /// Under [`ApproverPolicy::RequireSigned`] an `allow` must be recorded
    /// (module docs): with no approval recorder (a daemon whose chain is off)
    /// every `allow` is refused before its signature or nonce is looked at.
    fn check_recordable(&self) -> Result<(), String> {
        let has_recorder = self
            .recorder
            .read()
            .expect("approval recorder lock poisoned")
            .is_some();
        if self.requires_signed_approval() && !has_recorder {
            return Err(
                "signed approvals are refused: approver keys are installed but this node has no \
                 chain to record them on (turn the chain on, or remove the approver keys)"
                    .into(),
            );
        }
        Ok(())
    }

    /// Under [`ApproverPolicy::RequireSigned`], verify `approval` for this
    /// pending defer and burn its nonce. Leaves the waiter untouched.
    fn check_approval(
        &self,
        conv_id: &str,
        defer_id: &str,
        approval: Option<&SignedApproval>,
    ) -> Result<(), String> {
        let set = match self.policy.read().map_err(|_| "approver policy unavailable".to_string())?.clone() {
            ApproverPolicy::Open => return Ok(()),
            ApproverPolicy::RequireSigned(set) => set,
        };
        let approval = approval.ok_or_else(|| {
            clawft_types::mesh_bot::ApprovalError::Missing.to_string()
        })?;
        let object = match self.pending.get(defer_id) {
            Some(slot) if slot.conv_id == conv_id => slot.object.clone(),
            Some(_) => return Err("conv_id mismatch for defer_id".into()),
            None => return Err("no pending defer with that id".into()),
        };
        let now = chrono::Utc::now();
        approval
            .verify(
                &set,
                &defer_subject(defer_id),
                &object,
                ApprovalDecision::Allow,
                now,
            )
            .map_err(|e| e.to_string())?;
        // `verify` parsed this already; a failure here is a malformed field.
        let expires = chrono::DateTime::parse_from_rfc3339(&approval.statement.expires_at)
            .map_err(|_| "approval field `expires_at` is malformed".to_string())?
            .with_timezone(&chrono::Utc);
        if self.used_nonces.len() >= MAX_USED_NONCES {
            self.used_nonces.retain(|_, exp| *exp > now);
        }
        if self.used_nonces.len() >= MAX_USED_NONCES {
            return Err("approval nonce store is full; refusing (fail closed)".into());
        }
        match self.used_nonces.entry(approval.statement.nonce.clone()) {
            dashmap::mapref::entry::Entry::Occupied(_) => {
                Err(clawft_types::mesh_bot::ApprovalError::Replay.to_string())
            }
            dashmap::mapref::entry::Entry::Vacant(v) => {
                v.insert(expires);
                Ok(())
            }
        }
    }

    /// Peek at the active defer id for a conversation, if any.
    pub fn pending_defer_id(&self, conv_id: &str) -> Option<String> {
        self.by_conv.get(conv_id).map(|e| e.value().clone())
    }

    fn mint_id(&self) -> String {
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        format!("defer-{n:016x}")
    }
}

#[async_trait]
impl DeferInteractor for InteractiveDeferBroker {
    async fn await_decision(
        &self,
        request: DeferRequest,
        cancel: &CancellationToken,
    ) -> DeferOutcome {
        let timeout = if request.timeout_ms == 0 {
            self.default_timeout
        } else {
            Duration::from_millis(request.timeout_ms)
        };
        let gate_reason = request.reason.clone();
        let defer_id = self.mint_id();
        let mut prompt = request.into_prompt_event(&defer_id);
        prompt.ts_ms = Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
        );
        let conv_id = prompt.conv_id.clone();
        let object = defer_object(&conv_id, &prompt.tool, &prompt.arguments_preview);

        let (tx, rx) = oneshot::channel();
        self.pending.insert(
            defer_id.clone(),
            PendingSlot {
                conv_id: conv_id.clone(),
                object,
                tx,
            },
        );
        self.by_conv.insert(conv_id.clone(), defer_id.clone());

        self.publisher.publish_prompt(&prompt).await;
        debug!(%conv_id, %defer_id, tool = %prompt.tool, "defer waiter registered");

        let outcome = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                DeferOutcome::Cancelled
            }
            res = rx => {
                match res {
                    Ok(decision) => DeferOutcome::from_user(decision, gate_reason.clone()),
                    Err(_) => {
                        // Sender dropped without decide — treat as cancel.
                        DeferOutcome::Cancel
                    }
                }
            }
            _ = tokio::time::sleep(timeout) => {
                warn!(%conv_id, %defer_id, "defer timed out — default-deny");
                DeferOutcome::Timeout
            }
        };

        // Cleanup pending slot if still present (timeout / cancel paths).
        self.pending.remove(&defer_id);
        self.by_conv
            .remove_if(&conv_id, |_, id| id == &defer_id);
        self.publisher.clear_prompt(&conv_id, &defer_id).await;

        outcome
    }
}

#[cfg(test)]
#[path = "defer_broker_approval_tests.rs"]
mod approval_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingPublisher {
        prompts: Mutex<Vec<DeferPromptEvent>>,
        clears: Mutex<Vec<(String, String)>>,
    }

    impl RecordingPublisher {
        fn new() -> Self {
            Self {
                prompts: Mutex::new(Vec::new()),
                clears: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DeferPromptPublisher for RecordingPublisher {
        async fn publish_prompt(&self, prompt: &DeferPromptEvent) {
            self.prompts.lock().unwrap().push(prompt.clone());
        }
        async fn clear_prompt(&self, conv_id: &str, defer_id: &str) {
            self.clears
                .lock()
                .unwrap()
                .push((conv_id.into(), defer_id.into()));
        }
    }

    #[tokio::test]
    async fn decide_allow_unblocks_waiter() {
        let pubr = Arc::new(RecordingPublisher::new());
        let broker = Arc::new(InteractiveDeferBroker::new(
            pubr.clone(),
            Duration::from_secs(30),
        ));
        let broker2 = broker.clone();
        let handle = tokio::spawn(async move {
            broker2
                .await_decision(
                    DeferRequest {
                        conv_id: "c1".into(),
                        tool: "write_file".into(),
                        reason: "review".into(),
                        arguments_preview: "{}".into(),
                        timeout_ms: 30_000,
                    },
                    &CancellationToken::new(),
                )
                .await
        });

        // Spin until the prompt is published.
        let defer_id = loop {
            if let Some(p) = pubr.prompts.lock().unwrap().last() {
                break p.defer_id.clone();
            }
            tokio::task::yield_now().await;
        };

        let result = broker.decide("c1", &defer_id, DeferUserDecision::Allow);
        assert!(result.accepted, "{result:?}");

        let outcome = handle.await.unwrap();
        assert_eq!(outcome, DeferOutcome::Allow);
        assert!(!pubr.clears.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn timeout_default_denies() {
        let broker = Arc::new(InteractiveDeferBroker::new(
            Arc::new(NoopDeferPublisher),
            Duration::from_millis(30),
        ));
        let outcome = broker
            .await_decision(
                DeferRequest {
                    conv_id: "c-timeout".into(),
                    tool: "echo".into(),
                    reason: "r".into(),
                    arguments_preview: "{}".into(),
                    timeout_ms: 30,
                },
                &CancellationToken::new(),
            )
            .await;
        assert_eq!(outcome, DeferOutcome::Timeout);
    }

    #[tokio::test]
    async fn cancel_token_aborts_wait() {
        let broker = Arc::new(InteractiveDeferBroker::with_noop_publisher());
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        let handle = tokio::spawn(async move {
            broker
                .await_decision(
                    DeferRequest {
                        conv_id: "c-cancel".into(),
                        tool: "echo".into(),
                        reason: "r".into(),
                        arguments_preview: "{}".into(),
                        timeout_ms: 60_000,
                    },
                    &c2,
                )
                .await
        });
        tokio::task::yield_now().await;
        cancel.cancel();
        assert_eq!(handle.await.unwrap(), DeferOutcome::Cancelled);
    }

    #[test]
    fn decide_missing_id_is_not_accepted() {
        let broker = InteractiveDeferBroker::with_noop_publisher();
        let r = broker.decide("c", "missing", DeferUserDecision::Allow);
        assert!(!r.accepted);
        assert!(r.error.is_some());
    }
}
