//! Structured cards (spec 14 card table, UI-12): one variant per card row, a lifecycle, and a
//! typed answer per kind.
//!
//! All interactive state lives in the host. A client renders a card and sends a
//! [`CardAnswer`]; it never resolves a card locally. Expiry is host-owned (sweeps on start,
//! TS-12; TTL and epoch, AR-8 and AR-9).

use serde::{Deserialize, Serialize};

use crate::approval::{ApprovalDecision, LocalCapability, Permission, Surface};
use crate::computer::HelpReason;
use crate::connector::{ConnectorPurpose, ServerStatusLine};
use crate::delivery::WidgetQuestion;
use crate::ids::{
    AgentId, ApprovalId, CardId, HandoffId, PrincipalId, RoutineId, TimestampMs, WorkloadId,
};
use crate::policy::Principals;
use crate::secret::SecretRequestData;
use crate::wire_enum;

wire_enum! {
    /// Card kinds. Each maps to a row of the spec 14 card table (see
    /// `bot-proto/spec-lists/cards.toml`).
    pub enum CardKind {
        /// A question with options (row "Widget (question)").
        WidgetQuestion = "widget_question",
        /// An action held for the owner (row "Auto-review approval").
        HeldAction = "held_action",
        /// A local tool permission choice (row "Local tool permission").
        ToolPermission = "tool_permission",
        /// A bot asks for a capability such as screen or file access (row "Permission request").
        CapabilityRequest = "capability_request",
        /// A secret request with a masked input (row "Secret request").
        SecretRequest = "secret_request",
        /// Connector install, sign-in or listener connect (row "Connector / connectors").
        Connector = "connector",
        /// Delegated work on the pool (replaces the hosted-agent row "Cloud agent").
        Workload = "workload",
        /// A drafted outgoing message for an outside channel (the team chat or email draft row).
        MessageDraft = "message_draft",
        /// A link with title and preview.
        Link = "link",
        /// A file.
        Attachment = "attachment",
        /// A plain notice.
        Notice = "notice",
        /// Spend guard: the one-time nudge (RT-16).
        SpendGuardNudge = "spend_guard_nudge",
        /// Spend guard: routines were paused (RT-16).
        SpendGuardPaused = "spend_guard_paused",
        /// The bot needs the owner on its desktop (row "Handoff / box help", BX-5).
        HelpRequest = "help_request",
    }
}

wire_enum! {
    /// Where a card is in its life (spec 14 card state machine). Every state but `open` is inert.
    pub enum CardState {
        /// Shown and answerable.
        Open = "open",
        /// Answered by the owner.
        Answered = "answered",
        /// Dismissed, either by the owner or by moving on (dismiss-on-move-on).
        Dismissed = "dismissed",
        /// Expired by the host (TTL, epoch, restart sweep).
        Expired = "expired",
    }
}

/// A card state change the lifecycle does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("card cannot move from {from} to {to}")]
pub struct IllegalCardMove {
    /// The current state.
    pub from: CardState,
    /// The requested state.
    pub to: CardState,
}

impl CardState {
    /// Whether the card is inert (read-only).
    #[must_use]
    pub const fn is_inert(self) -> bool {
        !matches!(self, CardState::Open)
    }

    /// Moves to `to`. Only `open` may move, and only to a terminal state.
    ///
    /// # Errors
    ///
    /// Returns [`IllegalCardMove`] for any other move.
    pub fn move_to(self, to: CardState) -> Result<CardState, IllegalCardMove> {
        match (self, to) {
            (CardState::Open, CardState::Answered | CardState::Dismissed | CardState::Expired) => {
                Ok(to)
            }
            _ => Err(IllegalCardMove { from: self, to }),
        }
    }
}

/// What a draft is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDraft {
    /// The outside channel kind (for example `chat` or `email`).
    pub channel: String,
    /// Recipients as shown.
    pub recipients: Vec<String>,
    /// Optional subject.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// The body.
    pub body: String,
}

wire_enum! {
    /// State of delegated work shown on a workload card.
    pub enum WorkloadState {
        /// Starting.
        Starting = "starting",
        /// Running.
        Running = "running",
        /// Finished.
        Done = "done",
        /// Failed.
        Failed = "failed",
        /// Cancelled.
        Cancelled = "cancelled",
    }
}

/// The body of a card, one variant per kind.
///
/// Like [`EntryBody`](crate::entry::EntryBody) the set is open: a body of a kind this reader
/// does not know, or whose fields do not fit its kind, reads as [`CardBody::Unknown`]. Such a
/// card is drawn as an inert placeholder and cannot be answered (UI-5, UI-C).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum CardBody {
    /// A question.
    WidgetQuestion {
        /// The question.
        question: WidgetQuestion,
    },
    /// A held action. The text is redacted (AR-4).
    HeldAction {
        /// The approval behind the card.
        approval: ApprovalId,
        /// The surface.
        surface: Surface,
        /// Redacted summary.
        summary: String,
        /// Why it was held.
        reason: String,
        /// When it expires, if it has a TTL.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expires_at: Option<TimestampMs>,
    },
    /// A local tool permission.
    ToolPermission {
        /// The capability.
        capability: LocalCapability,
        /// The target.
        target: String,
        /// Optional resource path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resource_path: Option<String>,
    },
    /// A capability request.
    CapabilityRequest {
        /// The capability asked for, in words.
        capability: String,
        /// Why the bot needs it.
        explanation: String,
    },
    /// A secret request. The value never appears here.
    SecretRequest {
        /// What is asked for.
        request: SecretRequestData,
    },
    /// Connector status and sign-in.
    Connector {
        /// Install, sign-in or listener connect.
        purpose: ConnectorPurpose,
        /// One line per server.
        servers: Vec<ServerStatusLine>,
        /// A sign-in link, when one is needed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sign_in_url: Option<String>,
    },
    /// Delegated work on the pool.
    Workload {
        /// The workload.
        workload: WorkloadId,
        /// Its state.
        state: WorkloadState,
        /// Branch, when the work is on a repository.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        branch: Option<String>,
        /// Change-request link.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        change_url: Option<String>,
        /// Number of files changed.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        files_changed: Option<u32>,
    },
    /// A drafted outgoing message; sending is a gated action.
    MessageDraft {
        /// The draft.
        draft: MessageDraft,
    },
    /// A link.
    Link {
        /// The URL.
        url: String,
        /// Title.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        /// Preview text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preview: Option<String>,
    },
    /// A file.
    Attachment {
        /// `file:` or `https:` link.
        url: String,
        /// Display name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// A notice.
    Notice {
        /// The text.
        text: String,
    },
    /// The spend-guard nudge (RT-16).
    SpendGuardNudge {
        /// Routines that would be paused.
        routines: Vec<RoutineId>,
        /// Unread items since the owner last looked.
        unread: u32,
        /// Fires since the owner last looked.
        fires: u32,
    },
    /// Routines paused by the spend guard (RT-16).
    SpendGuardPaused {
        /// The routines the guard paused (only these are resumed).
        paused: Vec<RoutineId>,
    },
    /// The bot needs the owner on its desktop (BX-5).
    HelpRequest {
        /// The hand-off.
        handoff: HandoffId,
        /// Why.
        reason: HelpReason,
        /// Detail shown to the owner.
        detail: String,
    },
    /// A body this reader cannot read: a kind it does not know, or a known kind whose fields
    /// do not fit. Kept as it arrived and written back unchanged.
    #[serde(skip)]
    Unknown {
        /// The `kind` the body arrived with.
        kind: String,
        /// Every other field of the body.
        raw: serde_json::Map<String, serde_json::Value>,
    },
}

impl Serialize for CardBody {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            CardBody::Unknown { kind, raw } => crate::wire::serialize_open(kind, raw, serializer),
            known => CardBody::serialize(known, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for CardBody {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::wire::open_body(
            deserializer,
            |value| CardBody::deserialize(value),
            |kind, raw| CardBody::Unknown { kind, raw },
        )
    }
}

impl CardBody {
    /// The kind of this body, or `None` for [`CardBody::Unknown`].
    #[must_use]
    pub const fn kind(&self) -> Option<CardKind> {
        Some(match self {
            CardBody::WidgetQuestion { .. } => CardKind::WidgetQuestion,
            CardBody::HeldAction { .. } => CardKind::HeldAction,
            CardBody::ToolPermission { .. } => CardKind::ToolPermission,
            CardBody::CapabilityRequest { .. } => CardKind::CapabilityRequest,
            CardBody::SecretRequest { .. } => CardKind::SecretRequest,
            CardBody::Connector { .. } => CardKind::Connector,
            CardBody::Workload { .. } => CardKind::Workload,
            CardBody::MessageDraft { .. } => CardKind::MessageDraft,
            CardBody::Link { .. } => CardKind::Link,
            CardBody::Attachment { .. } => CardKind::Attachment,
            CardBody::Notice { .. } => CardKind::Notice,
            CardBody::SpendGuardNudge { .. } => CardKind::SpendGuardNudge,
            CardBody::SpendGuardPaused { .. } => CardKind::SpendGuardPaused,
            CardBody::HelpRequest { .. } => CardKind::HelpRequest,
            CardBody::Unknown { .. } => return None,
        })
    }

    /// The wire name of the kind, also for a kind this reader does not know.
    #[must_use]
    pub fn kind_name(&self) -> &str {
        match self {
            CardBody::Unknown { kind, .. } => kind,
            known => known.kind().map_or("unknown", CardKind::as_str),
        }
    }
}

wire_enum! {
    /// The owner's choice on a spend-guard nudge (RT-16).
    pub enum NudgeChoice {
        /// Keep routines running and snooze the guard for 30 days.
        KeepRunning = "keep_running",
        /// Pause every enabled routine.
        PauseAll = "pause_all",
        /// Keep running and never ask again.
        OptOut = "opt_out",
    }
}

wire_enum! {
    /// The owner's choice on a spend-guard paused card (RT-16).
    pub enum PausedChoice {
        /// Re-enable only the routines the guard paused.
        Resume = "resume",
        /// Leave them paused.
        LeavePaused = "leave_paused",
    }
}

wire_enum! {
    /// The owner's answer to a desktop help request (BX-5).
    pub enum HandBack {
        /// The owner did what was needed; resume the waiting turn.
        Returned = "returned",
        /// The owner declined.
        Dismissed = "dismissed",
    }
}

/// A typed answer. Secret values are not card answers: they go through
/// `mesh.bot.secret.submit` so they never share a path with anything logged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum CardAnswerValue {
    /// A widget option value.
    Option {
        /// The chosen option's value.
        value: String,
    },
    /// A widget free-text answer (only when the question allows it).
    Custom {
        /// The text.
        text: String,
    },
    /// A decision on a held action.
    Approval {
        /// The decision.
        decision: ApprovalDecision,
    },
    /// A local tool permission choice.
    Permission {
        /// The choice.
        choice: Permission,
    },
    /// Grant or decline a capability request.
    Capability {
        /// Whether it is granted.
        granted: bool,
    },
    /// Pick a connector account slot.
    ConnectorAccount {
        /// The slot key.
        account: crate::ids::AccountKey,
    },
    /// Send or discard a draft.
    Draft {
        /// Whether to send.
        send: bool,
        /// An edited body, if the owner changed it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        edited_body: Option<String>,
    },
    /// Spend-guard nudge.
    Nudge {
        /// The choice.
        choice: NudgeChoice,
    },
    /// Spend-guard paused.
    Paused {
        /// The choice.
        choice: PausedChoice,
    },
    /// Desktop help request.
    HandBack {
        /// The decision.
        decision: HandBack,
    },
    /// Dismiss any card.
    Dismiss,
}

impl CardBody {
    /// Whether `answer` is a valid answer for this card body.
    #[must_use]
    pub fn accepts(&self, answer: &CardAnswerValue) -> bool {
        use CardAnswerValue as A;
        match (self, answer) {
            // A card of an unknown kind cannot be answered, not even dismissed (UI-C).
            (CardBody::Unknown { .. }, _) => false,
            (_, A::Dismiss) => true,
            (CardBody::WidgetQuestion { question }, A::Option { value }) => {
                question.options.iter().any(|o| &o.value == value)
            }
            (CardBody::WidgetQuestion { question }, A::Custom { .. }) => question.allow_custom,
            (CardBody::HeldAction { .. }, A::Approval { .. })
            | (CardBody::ToolPermission { .. }, A::Permission { .. })
            | (CardBody::CapabilityRequest { .. }, A::Capability { .. })
            | (CardBody::Connector { .. }, A::ConnectorAccount { .. })
            | (CardBody::MessageDraft { .. }, A::Draft { .. })
            | (CardBody::SpendGuardNudge { .. }, A::Nudge { .. })
            | (CardBody::SpendGuardPaused { .. }, A::Paused { .. })
            | (CardBody::HelpRequest { .. }, A::HandBack { .. }) => true,
            _ => false,
        }
    }
}

/// A card as the host holds it and clients render it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    /// The card.
    pub id: CardId,
    /// The human it is for.
    pub principal: PrincipalId,
    /// The bot that raised it.
    pub actor_bot: AgentId,
    /// Lifecycle state.
    pub state: CardState,
    /// When it was created.
    pub created_at: TimestampMs,
    /// Host-owned expiry, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<TimestampMs>,
    /// What it shows.
    pub body: CardBody,
    /// The answer, once answered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<CardAnswerValue>,
}

impl Principals for Card {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// `mesh.bot.card.answer` request (UI-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardAnswer {
    /// The card.
    pub card: CardId,
    /// Who answers.
    pub principal: PrincipalId,
    /// The answer.
    pub answer: CardAnswerValue,
}

impl Principals for CardAnswer {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_open_cards_move() {
        for to in [
            CardState::Answered,
            CardState::Dismissed,
            CardState::Expired,
        ] {
            assert_eq!(CardState::Open.move_to(to), Ok(to));
            for from in [
                CardState::Answered,
                CardState::Dismissed,
                CardState::Expired,
            ] {
                assert!(from.move_to(to).is_err());
            }
        }
        assert!(CardState::Open.move_to(CardState::Open).is_err());
    }
}
