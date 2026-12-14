//! Memory (spec 06): tiers, kinds, scopes, entries, change sets and apply outcomes.
//! Extraction, ranking, freeze-per-epoch and synthesis are M6.

use serde::{Deserialize, Serialize};

use crate::ids::{AgentId, EvidenceId, MemoryId, PrincipalId, TimestampMs};
use crate::policy::Principals;
use crate::wire::{TooLong, check_chars};
use crate::wire_enum;

/// Longest memory content, in characters (ME-3).
pub const CONTENT_MAX: usize = 500;
/// Projects injected per turn (ME-2).
pub const PROJECTS_PER_TURN: usize = 3;
/// Recency half-life of ranking, in days (ME-4).
pub const HALF_LIFE_DAYS: u64 = 30;

wire_enum! {
    /// Memory tiers (ME-1).
    pub enum Tier {
        /// Stable facts and preferences.
        Profile = "profile",
        /// Recent events.
        Log = "log",
    }
}

wire_enum! {
    /// Log entry kinds, by importance: episode > plain > note (ME-1, ME-4).
    pub enum MemoryKind {
        /// An explicit "remember this".
        Note = "note",
        /// An ordinary entry.
        Plain = "plain",
        /// A periodic summary of recent exchanges.
        Episode = "episode",
    }
}

wire_enum! {
    /// Who shares a memory (ME-2).
    pub enum Scope {
        /// This bot only.
        Agent = "agent",
        /// All of the principal's bots.
        User = "user",
        /// Bots attached to a project.
        Project = "project",
    }
}

wire_enum! {
    /// How a memory was written (ME-3).
    pub enum Origin {
        /// Asked for explicitly.
        Explicit = "explicit",
        /// Written by synthesis.
        Synthesis = "synthesis",
        /// Imported.
        Legacy = "legacy",
    }
}

/// A memory entry (ME-3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    /// The entry.
    pub id: MemoryId,
    /// The human it is about or for.
    pub principal: PrincipalId,
    /// The bot that wrote it (shard provenance, ME-15).
    pub actor_bot: AgentId,
    /// Tier.
    pub tier: Tier,
    /// Kind.
    pub kind: MemoryKind,
    /// Scope.
    pub scope: Scope,
    /// The project, for project scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Content, at most 500 characters.
    pub content: String,
    /// Origin.
    pub origin: Origin,
    /// Created.
    pub created_at: TimestampMs,
}

impl MemoryEntry {
    /// Checks the content limit.
    ///
    /// # Errors
    ///
    /// Returns [`TooLong`] when content is over 500 characters.
    pub fn check(&self) -> Result<(), TooLong> {
        check_chars("content", &self.content, CONTENT_MAX)
    }
}

impl Principals for MemoryEntry {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// One proposed change (ME-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum ChangeOp {
    /// Add an entry.
    Create {
        /// Tier.
        tier: Tier,
        /// Kind.
        kind: MemoryKind,
        /// Scope.
        scope: Scope,
        /// Content.
        content: String,
    },
    /// Replace an entry's content.
    Update {
        /// The entry.
        id: MemoryId,
        /// New content.
        content: String,
    },
    /// Remove an entry.
    Remove {
        /// The entry.
        id: MemoryId,
    },
}

/// A change and the evidence that justifies it (ME-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The change.
    #[serde(flatten)]
    pub op: ChangeOp,
    /// Evidence ids; must not be empty.
    pub evidence: Vec<EvidenceId>,
}

/// A change set from synthesis (ME-12, ME-13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeSet {
    /// The human whose memory changes.
    pub principal: PrincipalId,
    /// The bot whose memory changes.
    pub actor_bot: AgentId,
    /// The memory version the snapshot was taken at; a newer version makes the set outdated.
    pub base_version: u64,
    /// The changes.
    pub changes: Vec<Change>,
}

/// A change set that cannot be applied as given.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ChangeSetError {
    /// A change cited no evidence.
    #[error("change {index} cites no evidence")]
    MissingEvidence {
        /// Its position.
        index: usize,
    },
    /// A change's content was too long.
    #[error("change {index}: {source}")]
    TooLong {
        /// Its position.
        index: usize,
        /// The limit.
        source: TooLong,
    },
}

impl ChangeSet {
    /// Checks evidence and content limits (ME-3, ME-12). Verification against the evidence
    /// itself is the second pass, M6.
    ///
    /// # Errors
    ///
    /// Returns the first problem found.
    pub fn check(&self) -> Result<(), ChangeSetError> {
        for (index, c) in self.changes.iter().enumerate() {
            if c.evidence.is_empty() {
                return Err(ChangeSetError::MissingEvidence { index });
            }
            if let ChangeOp::Create { content, .. } | ChangeOp::Update { content, .. } = &c.op {
                check_chars("content", content, CONTENT_MAX)
                    .map_err(|source| ChangeSetError::TooLong { index, source })?;
            }
        }
        Ok(())
    }
}

impl Principals for ChangeSet {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

wire_enum! {
    /// The result of applying a change set (ME-13).
    pub enum ApplyOutcome {
        /// Applied.
        Applied = "applied",
        /// Nothing to change.
        NothingToDo = "nothing_to_do",
        /// The proposal did not parse.
        BadOutput = "bad_output",
        /// Verification refused it.
        Refused = "refused",
        /// Memory changed since the snapshot; discarded.
        Outdated = "outdated",
        /// Failed.
        Errored = "errored",
    }
}

/// `mesh.bot.memory.list` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryQuery {
    /// The human asking.
    pub principal: PrincipalId,
    /// The bot whose memory is listed.
    pub actor_bot: AgentId,
    /// Filter by tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<Tier>,
    /// Filter by scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<Scope>,
    /// Most entries (the UI list allows 1,000, ME-5).
    pub limit: u32,
}

impl Principals for MemoryQuery {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}
