//! Transcript entries, projections and reads (spec 13 TS-2, TS-3, TS-7; spec 14 UI-5 to UI-8).
//!
//! Entries are stored and exchanged as JSONL: one canonical-JSON [`Entry`] per line
//! ([`crate::canonical::to_jsonl_line`]). Where the transcript lives is still open (chain-backed
//! or a local store with chain digests); [`TranscriptStore`] is the seam.

use serde::{Deserialize, Serialize};

use crate::card::Card;
use crate::delivery::{Delivery, ImageRef};
use crate::directory::Priority;
use crate::ids::{
    AgentId, Digest, EntryId, MessageAddress, PrincipalId, Seq, TimestampMs, ToolCallId,
};
use crate::policy::Principals;
use crate::wire::{is_false, is_zero};
use crate::wire_enum;

/// Payloads larger than this many bytes go to a side blob instead of inline (TS-7).
/// Exactly this size stays inline.
pub const INLINE_PAYLOAD_MAX_BYTES: usize = 5_000_000;

wire_enum! {
    /// Where a payload is stored (TS-7).
    pub enum PayloadPlacement {
        /// In the entry.
        Inline = "inline",
        /// In a content-addressed side blob.
        SideBlob = "side_blob",
    }
}

/// Where a payload of `len` bytes goes (TS-7).
#[must_use]
pub const fn placement_for(len: usize) -> PayloadPlacement {
    if len > INLINE_PAYLOAD_MAX_BYTES {
        PayloadPlacement::SideBlob
    } else {
        PayloadPlacement::Inline
    }
}

/// A payload moved to a side blob.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SideBlobRef {
    /// Content digest.
    pub digest: Digest,
    /// Size in bytes.
    pub len: u64,
}

/// A file the owner attached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentRef {
    /// `file:` or `https:` link.
    pub url: String,
    /// Display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Set when the payload lives in a side blob.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<SideBlobRef>,
}

wire_enum! {
    /// A tool call's progress.
    pub enum ToolStatus {
        /// Running.
        Running = "running",
        /// Finished.
        Done = "done",
        /// Failed.
        Failed = "failed",
        /// Held for approval.
        Held = "held",
    }
}

wire_enum! {
    /// Severity of a status notice.
    pub enum NoticeLevel {
        /// Information.
        Info = "info",
        /// A warning.
        Warning = "warning",
        /// An error.
        Error = "error",
    }
}

wire_enum! {
    /// Timeline events shown in the transcript (UI-5).
    pub enum TimelineKind {
        /// A routine fired.
        RoutineFired = "routine_fired",
        /// The spend guard acted.
        SpendGuard = "spend_guard",
        /// A member joined a room.
        Joined = "joined",
        /// A member left a room.
        Left = "left",
    }
}

/// What an entry holds. One kind per entry (TS-2, UI-5).
///
/// The set is open: a body whose kind this reader does not know, or whose fields do not fit
/// its kind, reads as [`EntryBody::Unknown`] instead of failing the entry or the page that
/// holds it, so a client can draw the inert placeholder UI-5 asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self", tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EntryBody {
    /// A message from the owner.
    UserMessage {
        /// The text.
        text: String,
        /// Rich text as Markdown, when the composer produced it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rich_text: Option<String>,
        /// Attachments.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentRef>,
    },
    /// A bot's delivery: the only bot words the owner sees (TR-1).
    Delivery {
        /// The delivery.
        delivery: Delivery,
    },
    /// A tool call, collapsed by default in the UI.
    ToolActivity {
        /// The call.
        call: ToolCallId,
        /// The tool name.
        tool: String,
        /// Progress.
        status: ToolStatus,
        /// Short summary.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
    /// A file the owner attached on its own.
    UserAttachment {
        /// The file.
        attachment: AttachmentRef,
    },
    /// A system notice.
    SystemNotice {
        /// The text.
        text: String,
    },
    /// A card.
    Card {
        /// The card's current state.
        card: Card,
    },
    /// A status notice.
    StatusNotice {
        /// The text.
        text: String,
        /// Severity.
        level: NoticeLevel,
    },
    /// A timeline event.
    Timeline {
        /// What happened.
        event: TimelineKind,
        /// Detail.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// A bot-to-bot message (CA-2, CA-3).
    AgentMessage {
        /// The sender.
        from: AgentId,
        /// The receiver.
        to: AgentId,
        /// The text, at most 8,000 characters.
        text: String,
        /// Images.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageRef>,
        /// Priority.
        priority: Priority,
    },
    /// A reaction on another entry; a bot's reaction counts as delivery (UI-8, TR-1).
    Reaction {
        /// The entry reacted to.
        target: EntryId,
        /// The emoji.
        emoji: String,
        /// On (true) or off (false).
        on: bool,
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

impl Serialize for EntryBody {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            EntryBody::Unknown { kind, raw } => crate::wire::serialize_open(kind, raw, serializer),
            known => EntryBody::serialize(known, serializer),
        }
    }
}

impl<'de> Deserialize<'de> for EntryBody {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        crate::wire::open_body(
            deserializer,
            |value| EntryBody::deserialize(value),
            |kind, raw| EntryBody::Unknown { kind, raw },
        )
    }
}

wire_enum! {
    /// Entry kinds, for projections and coverage.
    #[non_exhaustive]
    pub enum EntryKind {
        /// See [`EntryBody::UserMessage`].
        UserMessage = "user_message",
        /// See [`EntryBody::Delivery`].
        Delivery = "delivery",
        /// See [`EntryBody::ToolActivity`].
        ToolActivity = "tool_activity",
        /// See [`EntryBody::UserAttachment`].
        UserAttachment = "user_attachment",
        /// See [`EntryBody::SystemNotice`].
        SystemNotice = "system_notice",
        /// See [`EntryBody::Card`].
        Card = "card",
        /// See [`EntryBody::StatusNotice`].
        StatusNotice = "status_notice",
        /// See [`EntryBody::Timeline`].
        Timeline = "timeline",
        /// See [`EntryBody::AgentMessage`].
        AgentMessage = "agent_message",
        /// See [`EntryBody::Reaction`].
        Reaction = "reaction",
    }
}

impl EntryBody {
    /// The kind of this body, or `None` for [`EntryBody::Unknown`].
    #[must_use]
    pub const fn kind(&self) -> Option<EntryKind> {
        Some(match self {
            EntryBody::UserMessage { .. } => EntryKind::UserMessage,
            EntryBody::Delivery { .. } => EntryKind::Delivery,
            EntryBody::ToolActivity { .. } => EntryKind::ToolActivity,
            EntryBody::UserAttachment { .. } => EntryKind::UserAttachment,
            EntryBody::SystemNotice { .. } => EntryKind::SystemNotice,
            EntryBody::Card { .. } => EntryKind::Card,
            EntryBody::StatusNotice { .. } => EntryKind::StatusNotice,
            EntryBody::Timeline { .. } => EntryKind::Timeline,
            EntryBody::AgentMessage { .. } => EntryKind::AgentMessage,
            EntryBody::Reaction { .. } => EntryKind::Reaction,
            EntryBody::Unknown { .. } => return None,
        })
    }

    /// The wire name of the kind, also for a kind this reader does not know.
    #[must_use]
    pub fn kind_name(&self) -> &str {
        match self {
            EntryBody::Unknown { kind, .. } => kind,
            known => known.kind().map_or("unknown", EntryKind::as_str),
        }
    }
}

/// One transcript entry: one JSONL line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Unique within the transcript.
    pub id: EntryId,
    /// Position in the transcript; strictly increasing.
    pub seq: Seq,
    /// When it was written.
    pub at: TimestampMs,
    /// The human the conversation belongs to.
    pub principal: PrincipalId,
    /// The bot whose transcript this is (for owner messages, the bot addressed).
    pub actor_bot: AgentId,
    /// Message address, for messages and deliveries (TR-5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<MessageAddress>,
    /// The message this replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageAddress>,
    /// On a side branch (fork); excluded from the window and main projections.
    #[serde(default, skip_serializing_if = "is_false")]
    pub branched: bool,
    /// Still being written (UI-6).
    #[serde(default, skip_serializing_if = "is_false")]
    pub streaming: bool,
    /// When it was last updated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<TimestampMs>,
    /// The host's revision of this entry: the journal change sequence of its latest change,
    /// so a later edit always has a higher number whatever the clocks say (C-3). A reader
    /// orders edits of one entry by it when both copies carry one, and by time otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    /// The content.
    pub body: EntryBody,
}

impl Principals for Entry {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        let mut out = vec![("principal", &self.principal)];
        if let EntryBody::Card { card } = &self.body {
            out.push(("body.card.principal", &card.principal));
        }
        out
    }
}

impl Entry {
    /// In the window index: everything but tool activity and branched entries (TS-2).
    #[must_use]
    pub fn in_window(&self) -> bool {
        !self.branched && self.body.kind() != Some(EntryKind::ToolActivity)
    }

    /// In the main transcript: deliveries, attachments, owner messages and bot-to-bot messages,
    /// not branched (TS-3).
    #[must_use]
    pub fn in_main(&self) -> bool {
        !self.branched
            && matches!(
                self.body.kind(),
                Some(
                    EntryKind::Delivery
                        | EntryKind::UserAttachment
                        | EntryKind::UserMessage
                        | EntryKind::AgentMessage
                )
            )
    }

    /// A divider anchor ("since you last looked"): in the main transcript and not
    /// owner-originated (TS-3).
    #[must_use]
    pub fn is_divider_anchor(&self) -> bool {
        self.in_main()
            && !matches!(
                self.body.kind(),
                Some(EntryKind::UserMessage | EntryKind::UserAttachment)
            )
    }
}

/// A transcript read (TS-3, UI-7). Topics: `mesh.bot.transcript.*`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "read", rename_all = "snake_case")]
pub enum TranscriptRead {
    /// Older entries before `before` (exclusive), newest first, at most `limit`.
    Page {
        /// Upper bound, exclusive; `None` from the tail.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<Seq>,
        /// Most entries.
        limit: u32,
    },
    /// The entries with `from <= seq <= to`.
    Window {
        /// Lower bound, inclusive.
        from: Seq,
        /// Upper bound, inclusive.
        to: Seq,
    },
    /// The newest `limit` entries.
    Tail {
        /// Most entries.
        limit: u32,
    },
    /// The tail, then a live subscription from the next sequence.
    Open {
        /// Most entries.
        limit: u32,
    },
    /// The entries of one thread.
    Thread {
        /// The thread root.
        root: MessageAddress,
    },
}

/// A transcript read request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptQuery {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot whose transcript is read.
    pub actor_bot: AgentId,
    /// Which projection: main transcript only, or the window index.
    #[serde(default, skip_serializing_if = "is_false")]
    pub window_index: bool,
    /// The read.
    pub read: TranscriptRead,
}

impl Principals for TranscriptQuery {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A page of entries, in ascending sequence order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntryPage {
    /// The entries.
    pub entries: Vec<Entry>,
    /// Whether older entries exist.
    pub has_more: bool,
    /// For `open`: the sequence the live subscription starts after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_after: Option<Seq>,
    /// How many rows of the range the host left out because their fields did not fit their
    /// body (H-9). Absent when none; an older reader never sees the field.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dropped_rows: u32,
}

/// A transcript store failure.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The write came from a stale generation (TS-6).
    #[error("stale generation")]
    StaleGeneration,
    /// The transcript is over its hard size limit (TS-9); a dead end for retry.
    #[error("conversation too large")]
    TooLarge,
    /// Anything else, described.
    #[error("{0}")]
    Other(String),
}

/// The seam for where transcripts live.
///
/// TODO(owner decision pending): the location is open. Today only digests reach the chain
/// (M0 gap audit, row 13). An implementation may be chain-backed (entries on the chain journal,
/// SQL index for paging) or a local JSONL store with digests on the chain. Either must keep:
/// one JSONL line per entry, sequence order, generation-gated writes (TS-6), and the
/// projections above. Implementations arrive in M2; this crate has none (no I/O).
pub trait TranscriptStore {
    /// Appends an entry; its `seq` must be the next one.
    ///
    /// # Errors
    ///
    /// Fails on a stale generation, an oversized conversation or a storage error.
    fn append(
        &mut self,
        generation: crate::ids::Generation,
        entry: &Entry,
    ) -> Result<(), StoreError>;

    /// Replaces an entry in place (streaming updates).
    ///
    /// # Errors
    ///
    /// Fails like [`TranscriptStore::append`].
    fn update(
        &mut self,
        generation: crate::ids::Generation,
        entry: &Entry,
    ) -> Result<(), StoreError>;

    /// Answers a read.
    ///
    /// # Errors
    ///
    /// Fails on a storage error.
    fn read(&self, query: &TranscriptQuery) -> Result<EntryPage, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_boundary_is_inclusive() {
        assert_eq!(placement_for(5_000_000), PayloadPlacement::Inline);
        assert_eq!(placement_for(5_000_001), PayloadPlacement::SideBlob);
    }

    #[test]
    fn dropped_rows_is_additive_on_the_page() {
        // A page written before the counter existed reads as zero.
        let old: EntryPage =
            serde_json::from_str(r#"{"entries":[],"has_more":false}"#).expect("old page");
        assert_eq!(old.dropped_rows, 0);
        // Zero is not written, so an old reader and the golden fixtures see the old bytes.
        assert_eq!(
            serde_json::to_string(&old).expect("page"),
            r#"{"entries":[],"has_more":false}"#
        );
        // A count is written and read back.
        let counted = EntryPage {
            dropped_rows: 2,
            ..old
        };
        let text = serde_json::to_string(&counted).expect("page");
        assert!(text.contains(r#""dropped_rows":2"#), "{text}");
        let back: EntryPage = serde_json::from_str(&text).expect("page");
        assert_eq!(back, counted);
    }
}
