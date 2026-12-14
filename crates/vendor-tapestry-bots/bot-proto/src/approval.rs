//! Governed actions (spec 03): surfaces, review modes, verdicts, held approvals, expiry causes,
//! local tool permissions and standing approvals (plan W3).
//!
//! The decision about an action comes from the owner's standing approvals (Auto / GO naming the
//! object / Never; silence means no) and the governance gate. A model-assisted reviewer may run
//! in shadow mode only: it logs what it would have decided and never decides
//! ([`ShadowReview`]). The pure rules a fixture needs (mode resolution AR-1, resolvability AR-9,
//! permission rank AR-13, standing lookup, the one-pending-per-tree gate AR-6) are implemented
//! here; everything with state is M4.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;
use crate::ids::{
    AgentId, ApprovalId, Digest, DurationMs, Epoch, Generation, GrantId, PrincipalId, StandingId,
    TimestampMs,
};
use crate::policy::Principals;
use crate::wire_enum;

wire_enum! {
    /// The seven action surfaces the gate covers (spec 03 "Surfaces").
    pub enum Surface {
        /// A shell on the owner's own machine.
        HostShell = "host_shell",
        /// A shell on the bot's computer (a pool workload of kind `computer`).
        ComputerShell = "computer_shell",
        /// A connector (tool server) call.
        ConnectorCall = "connector_call",
        /// Driving a graphical desktop.
        DesktopUse = "desktop_use",
        /// Writing a routine definition. Always off (AR-1).
        RoutineWrite = "routine_write",
        /// Launching or steering delegated work (workload kind `agent`).
        DelegatedWork = "delegated_work",
        /// Launching a child bot (subagent).
        ChildLaunch = "child_launch",
    }
}

wire_enum! {
    /// How the gate treats a surface (spec 03).
    pub enum ReviewMode {
        /// No review.
        Off = "off",
        /// Review and log; never hold.
        Shadow = "shadow",
        /// Review and hold.
        Enforce = "enforce",
    }
}

/// The inputs of mode resolution (AR-1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeSettings {
    /// The review feature as a whole.
    pub enabled: bool,
    /// A local override that sets every surface to one mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub override_mode: Option<ReviewMode>,
    /// Without an override: enforce (true) or shadow (false).
    pub enforce: bool,
}

impl ModeSettings {
    /// The mode of `surface` (AR-1): disabled gives off; an override applies to every surface;
    /// otherwise enforce or shadow applies to every surface except routine writes, which stay off.
    #[must_use]
    pub fn resolve(&self, surface: Surface) -> ReviewMode {
        if !self.enabled {
            return ReviewMode::Off;
        }
        if let Some(mode) = self.override_mode {
            return mode;
        }
        match (surface, self.enforce) {
            (Surface::RoutineWrite, _) => ReviewMode::Off,
            (_, true) => ReviewMode::Enforce,
            (_, false) => ReviewMode::Shadow,
        }
    }
}

/// A review verdict (AR-3). A review infrastructure failure, a non-success result or an
/// unrecognised verdict becomes [`Verdict::Reject`]; never an allow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Verdict {
    /// Run the action.
    Allow,
    /// Hold the action for the owner.
    Block {
        /// Why (at most [`REASON_MAX`] characters).
        reason: String,
        /// A standing rule the owner may adopt (at most [`RULE_MAX`] characters).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        proposed_rule: Option<String>,
    },
    /// Refuse; cannot be approved.
    Reject {
        /// Why.
        reason: String,
    },
}

/// What a shadow-mode reviewer would have decided. Logged only; nothing reads it to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowReview {
    /// The action's fingerprint.
    pub fingerprint: Digest,
    /// The would-be verdict.
    pub would: Verdict,
    /// When it was logged.
    pub at: TimestampMs,
}

/// Longest reason text (spec 03 approval record).
pub const REASON_MAX: usize = 500;
/// Longest summary text.
pub const SUMMARY_MAX: usize = 500;
/// Longest command text.
pub const COMMAND_MAX: usize = 4_000;
/// Longest proposed rule.
pub const RULE_MAX: usize = 500;
/// Most allow or block instructions, each at most [`INSTRUCTION_MAX`] characters (AR-4).
pub const INSTRUCTIONS_MAX: usize = 20;
/// Longest allow or block instruction.
pub const INSTRUCTION_MAX: usize = 1_000;
/// Most approvals pending per bot tree: the bot and all its children together (AR-6, D4).
/// The observed backstop of 4 per agent is not carried into v1; see [`PendingGate`].
pub const PENDING_MAX_PER_TREE: usize = 1;
/// Time to live of a non-parked approval (AR-8): 10 minutes, then it denies.
pub const APPROVAL_TTL: DurationMs = DurationMs::mins(10);

wire_enum! {
    /// Where an approval is in its life.
    pub enum ApprovalStatus {
        /// Waiting for the owner.
        Pending = "pending",
        /// Approved; the identical action may run.
        Approved = "approved",
        /// Denied.
        Denied = "denied",
        /// Expired; see [`ExpiryCause`].
        Expired = "expired",
        /// Approved and used: the identical action started, atomically with this state (AR-18,
        /// AR-20). A consumed approval never authorizes anything again.
        Consumed = "consumed",
    }
}

wire_enum! {
    /// Why a pending approval expired (AR-2, AR-9, AR-10).
    pub enum ExpiryCause {
        /// The TTL ran out.
        Ttl = "ttl",
        /// A new owner message began a new epoch; the old question is moot.
        UserRedirect = "user_redirect",
        /// The action's abort signal fired.
        Cancelled = "cancelled",
        /// The session ended.
        SessionEnd = "session_end",
        /// The host quiesced for an upgrade. The owner did not deny; the bot should re-run.
        Quiesce = "quiesce",
        /// The surface dropped out of enforce.
        SettingsChange = "settings_change",
        /// The host restarted (the host generation changed). Not a denial (AR-10 v1).
        Restart = "restart",
        /// The standing policy changed. Not a denial (AR-10 v1).
        PolicyChange = "policy_change",
    }
}

impl ExpiryCause {
    /// Whether the bot should propose the action again rather than treat the expiry as a
    /// refusal (AR-10: quiesce, restart and policy change are not denials). Proposing again
    /// needs a fresh approval (AR-18).
    #[must_use]
    pub const fn rerun_expected(self) -> bool {
        matches!(
            self,
            ExpiryCause::Quiesce | ExpiryCause::Restart | ExpiryCause::PolicyChange
        )
    }
}

/// How long an approval may wait (AR-8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExpiryPolicy {
    /// Turns and hand-back resumes park the approval with no timeout.
    Parked,
    /// Everything else expires (and denies) at the deadline.
    Ttl {
        /// The deadline.
        expires_at: TimestampMs,
    },
}

/// A held action (spec 03 "Approval record").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRecord {
    /// The approval.
    pub id: ApprovalId,
    /// The human the action acts for.
    pub principal: PrincipalId,
    /// The bot that proposed the action (the child's own id for a child's action).
    pub actor_bot: AgentId,
    /// The root of the bot tree the action belongs to: the bot itself, or the parent bot for
    /// a child's action. At most one approval is pending per tree (AR-6, D4), and a grant is
    /// bound to its tree (AR-18).
    pub bot_tree: AgentId,
    /// The surface.
    pub surface: Surface,
    /// SHA-256 over the canonical target, so the identical retry is recognised (AR-5).
    pub fingerprint: Digest,
    /// Why it was held (redacted, at most 500 characters).
    pub reason: String,
    /// What the action does (redacted, at most 500 characters).
    pub summary: String,
    /// The command or call (redacted, at most 4,000 characters).
    pub command: String,
    /// A standing rule the owner may adopt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_rule: Option<String>,
    /// The user-message epoch the approval belongs to (AR-9).
    pub epoch: Epoch,
    /// The host generation the approval belongs to (AR-9).
    pub generation: Generation,
    /// When it was created.
    pub created_at: TimestampMs,
    /// Parked or TTL.
    pub expiry: ExpiryPolicy,
    /// Where it is.
    pub status: ApprovalStatus,
    /// Set when `status` is `expired`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expiry_cause: Option<ExpiryCause>,
    /// Set when resolved: the principal who approved or denied (owner decision 2026-12-09).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<PrincipalId>,
}

/// Why an approval cannot be resolved now (AR-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum NotResolvable {
    /// It is no longer pending.
    #[error("approval is not pending")]
    NotPending,
    /// It belongs to an older host generation.
    #[error("approval belongs to an older host generation")]
    StaleGeneration,
    /// It belongs to an older user-message epoch.
    #[error("approval belongs to an older user-message epoch")]
    EpochMoved,
    /// Its TTL has passed.
    #[error("approval has expired")]
    Expired,
}

impl ApprovalRecord {
    /// Whether the owner may resolve this approval now (AR-9): pending, same host generation,
    /// same user-message epoch, and not past its TTL.
    ///
    /// # Errors
    ///
    /// Returns the first reason it cannot be resolved.
    pub fn resolvable(
        &self,
        generation: Generation,
        epoch: Epoch,
        now: TimestampMs,
    ) -> Result<(), NotResolvable> {
        if self.status != ApprovalStatus::Pending {
            return Err(NotResolvable::NotPending);
        }
        if self.generation != generation {
            return Err(NotResolvable::StaleGeneration);
        }
        if self.epoch != epoch {
            return Err(NotResolvable::EpochMoved);
        }
        if let ExpiryPolicy::Ttl { expires_at } = self.expiry
            && now >= expires_at
        {
            return Err(NotResolvable::Expired);
        }
        Ok(())
    }

    /// Whether this approval lets an action with `fingerprint` run (AR-5): only an approved
    /// record, and only for the identical action.
    #[must_use]
    pub fn permits(&self, fingerprint: &Digest) -> bool {
        self.status == ApprovalStatus::Approved && self.fingerprint == *fingerprint
    }
}

impl NotResolvable {
    /// The expiry cause the host records when it sweeps an approval for this reason (AR-9):
    /// a moved epoch (a new owner message) is `user_redirect`; a passed deadline is `ttl`; an
    /// older host generation is `restart` (AR-10 v1). A record that is no longer pending is
    /// not swept.
    #[must_use]
    pub const fn expiry_cause(self) -> Option<ExpiryCause> {
        match self {
            NotResolvable::EpochMoved => Some(ExpiryCause::UserRedirect),
            NotResolvable::Expired => Some(ExpiryCause::Ttl),
            NotResolvable::StaleGeneration => Some(ExpiryCause::Restart),
            NotResolvable::NotPending => None,
        }
    }
}

/// A state-changing proposal was refused because its bot tree already has an approval
/// pending (AR-6). The wire code is [`ErrorCode::AnotherActionWaiting`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bot tree {tree} already has approval {waiting} pending")]
pub struct AnotherActionWaiting {
    /// The tree.
    pub tree: AgentId,
    /// The approval it is waiting on.
    pub waiting: ApprovalId,
}

impl AnotherActionWaiting {
    /// The wire code for this refusal.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        ErrorCode::AnotherActionWaiting
    }
}

/// The one-pending-approval-per-bot-tree rule (AR-6, D4) as a pure reference model.
///
/// The host keeps this state on its journal; [`PendingGate::admit`] is the check-and-hold
/// step that the host performs as one atomic append, so two simultaneous proposals in one
/// tree yield one pending approval and one refusal. There is no separate store cap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PendingGate {
    held: BTreeMap<AgentId, ApprovalId>,
}

impl PendingGate {
    /// An empty gate.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Holds the tree's single slot for `approval`, or refuses.
    ///
    /// # Errors
    ///
    /// Returns [`AnotherActionWaiting`] if the tree already has a pending approval.
    pub fn admit(
        &mut self,
        tree: &AgentId,
        approval: &ApprovalId,
    ) -> Result<(), AnotherActionWaiting> {
        if let Some(waiting) = self.held.get(tree) {
            return Err(AnotherActionWaiting {
                tree: tree.clone(),
                waiting: waiting.clone(),
            });
        }
        self.held.insert(tree.clone(), approval.clone());
        Ok(())
    }

    /// Frees the tree's slot when `approval` leaves `pending` (any AR-20 transition out of
    /// pending). Returns whether the slot was held by that approval; a stale release for
    /// another approval changes nothing.
    pub fn release(&mut self, tree: &AgentId, approval: &ApprovalId) -> bool {
        if self.held.get(tree) == Some(approval) {
            self.held.remove(tree);
            true
        } else {
            false
        }
    }

    /// The approval pending for `tree`, if any.
    #[must_use]
    pub fn pending(&self, tree: &AgentId) -> Option<&ApprovalId> {
        self.held.get(tree)
    }
}

impl Principals for ApprovalRecord {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("principal", &self.principal)];
        if let Some(a) = &self.approver {
            out.push(("approver", a));
        }
        out
    }
}

/// The owner's answer to a held action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum ApprovalDecision {
    /// Run this one action.
    ApproveOnce,
    /// Run it and write a standing Auto record for the same object.
    ApproveAlways {
        /// The scope of the standing record (free text, shown back to the owner).
        scope: String,
    },
    /// Refuse. The bot is told not to retry the same action or route around it (AR-11).
    Deny,
}

/// `mesh.bot.approval.resolve` request (AR-6, AR-8 to AR-10).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResolution {
    /// The approval.
    pub approval: ApprovalId,
    /// Who decides; must be authenticated as this principal.
    pub approver: PrincipalId,
    /// The decision.
    pub decision: ApprovalDecision,
    /// The epoch the client saw; a mismatch is `epoch_moved`.
    pub epoch: Epoch,
    /// The host generation the client saw.
    pub generation: Generation,
}

impl Principals for ApprovalResolution {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("approver", &self.approver)]
    }
}

/// Approval controller events, from which clients render approval cards (AR-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalEvent {
    /// An action was held.
    Created {
        /// The new approval.
        approval: ApprovalRecord,
    },
    /// The owner resolved it.
    Resolved {
        /// The approval after resolution.
        approval: ApprovalRecord,
    },
    /// It expired.
    Expired {
        /// The approval after expiry.
        approval: ApprovalRecord,
    },
}

wire_enum! {
    /// A local tool permission level, ordered by rank: never < ask < always (AR-13).
    pub enum Permission {
        /// Never allowed.
        Never = "never",
        /// Ask each time (the default).
        Ask = "ask",
        /// Always allowed.
        Always = "always",
    }
}

impl Permission {
    /// The effective permission under an admin ceiling: the lower rank of the two (AR-13).
    #[must_use]
    pub fn under_ceiling(self, ceiling: Permission) -> Permission {
        self.min(ceiling)
    }
}

wire_enum! {
    /// The five local capabilities on the owner's own machine (spec 03 "Local tool permission").
    pub enum LocalCapability {
        /// Run a shell command.
        RunCommand = "run_command",
        /// Write input to a running command.
        FeedInput = "feed_input",
        /// Read a file.
        ReadFile = "read_file",
        /// List a folder.
        ListFolder = "list_folder",
        /// Write a file.
        WriteFile = "write_file",
    }
}

/// `mesh.bot.permission.resolve` request: the owner's choice for a local tool action (AR-13, AR-14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionChoice {
    /// Who chose.
    pub principal: PrincipalId,
    /// The bot asking.
    pub actor_bot: AgentId,
    /// The capability.
    pub capability: LocalCapability,
    /// The target (command or path).
    pub target: String,
    /// An optional resource path the grant is limited to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_path: Option<String>,
    /// The choice.
    pub choice: Permission,
}

impl Principals for PermissionChoice {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A stored "always" grant (AR-14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionGrant {
    /// The grant.
    pub id: GrantId,
    /// Who granted it.
    pub principal: PrincipalId,
    /// The capability.
    pub capability: LocalCapability,
    /// The target.
    pub target: String,
    /// An optional resource path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_path: Option<String>,
}

wire_enum! {
    /// The three standing-approval classes (plan W3, owner decision 1).
    pub enum StandingClass {
        /// Proceed without asking.
        Auto = "auto",
        /// Proceed only on a GO that names this exact object.
        Go = "go",
        /// Never proceed.
        Never = "never",
    }
}

/// The exact object a standing approval names. Void when the object's digest changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ObjectRef {
    /// What kind of object (for example a commit, a path, a command).
    pub kind: String,
    /// Human label.
    pub label: String,
    /// Digest of the object's canonical form.
    pub digest: Digest,
}

/// A signature over a standing record. Not a secret: the key id names a public key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    /// The signing key's public id.
    pub key: String,
    /// The signature bytes, lowercase hex.
    pub value: String,
}

/// An owner-written standing approval (plan W3). Explicit, scoped, off by default, signed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandingApproval {
    /// The record.
    pub id: StandingId,
    /// The principal who wrote it.
    pub principal: PrincipalId,
    /// The bot it applies to; `None` applies to every bot of the principal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor_bot: Option<AgentId>,
    /// The class.
    pub class: StandingClass,
    /// The surface.
    pub surface: Surface,
    /// The object.
    pub object: ObjectRef,
    /// When it was written.
    pub created_at: TimestampMs,
    /// When it lapses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<TimestampMs>,
    /// The principal's signature over the canonical record without this field. An unsigned
    /// record is refused (M4 exit criterion 1); verification is M4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<Signature>,
}

impl Principals for StandingApproval {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// The outcome of looking an action up in the standing approvals.
    pub enum StandingOutcome {
        /// An Auto record for this exact object.
        Proceed = "proceed",
        /// A GO record for this exact object: proceed, it was named.
        ProceedNamed = "proceed_named",
        /// A Never record.
        Refuse = "refuse",
        /// No usable record: silence means no, so hold for the owner.
        Hold = "hold",
    }
}

/// Looks an action up in the standing approvals (plan W3).
///
/// A record applies when it is signed, names the same surface and object digest, covers the
/// bot, and has not lapsed. Never wins over Auto and GO. Anything else is [`StandingOutcome::Hold`]:
/// silence means no. Signature verification itself is M4; here "signed" means present.
#[must_use]
pub fn standing_lookup(
    records: &[StandingApproval],
    surface: Surface,
    object: &Digest,
    bot: &AgentId,
    now: TimestampMs,
) -> StandingOutcome {
    let applies = |r: &&StandingApproval| {
        r.signature.is_some()
            && r.surface == surface
            && r.object.digest == *object
            && r.actor_bot.as_ref().is_none_or(|b| b == bot)
            && r.expires_at.is_none_or(|t| now < t)
    };
    let matching: Vec<&StandingApproval> = records.iter().filter(applies).collect();
    if matching.iter().any(|r| r.class == StandingClass::Never) {
        StandingOutcome::Refuse
    } else if matching.iter().any(|r| r.class == StandingClass::Go) {
        StandingOutcome::ProceedNamed
    } else if matching.iter().any(|r| r.class == StandingClass::Auto) {
        StandingOutcome::Proceed
    } else {
        StandingOutcome::Hold
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rank_matrix_takes_the_lower() {
        for user in Permission::ALL {
            for ceiling in Permission::ALL {
                let eff = user.under_ceiling(*ceiling);
                assert!(eff <= *user && eff <= *ceiling);
                assert!(eff == *user || eff == *ceiling);
            }
        }
    }

    #[test]
    fn routine_writes_stay_off() {
        let s = ModeSettings {
            enabled: true,
            override_mode: None,
            enforce: true,
        };
        assert_eq!(s.resolve(Surface::RoutineWrite), ReviewMode::Off);
        assert_eq!(s.resolve(Surface::HostShell), ReviewMode::Enforce);
    }
}
