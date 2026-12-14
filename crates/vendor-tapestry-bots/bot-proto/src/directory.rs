//! The bot directory and bot-to-bot messaging (spec 10 Part A): summaries, definitions,
//! send-to-agent, priority and wake cues.

use serde::{Deserialize, Serialize};

use crate::delivery::ImageRef;
use crate::ids::{AgentId, NodeId, Nonce, PrincipalId, RoomId};
use crate::policy::Principals;
use crate::wire::clamp_chars;
use crate::wire_enum;

/// Longest description in a directory summary (CA-1).
pub const DESCRIPTION_MAX: usize = 120;
/// Longest bot-to-bot message text (CA-2, GR-13).
pub const SEND_TEXT_MAX: usize = 8_000;
/// Longest image alt text in a bot-to-bot message (CA-3).
pub const IMAGE_ALT_MAX: usize = 200;
/// Most teammates and most groups listed in a bot's prompt (CA-1).
pub const DIRECTORY_PROMPT_MAX: usize = 40;

wire_enum! {
    /// Message priority (CA-2, CA-3). A priority message interrupts non-owner work.
    pub enum Priority {
        /// Ordinary.
        Normal = "normal",
        /// Interrupts the receiver's non-owner work.
        Urgent = "urgent",
    }
}

wire_enum! {
    /// How a hidden wake turn opens (CA-3, CA-4).
    pub enum WakeCue {
        /// Another bot wrote; not the owner typing, and the owner can see it.
        FromAgent = "from_agent",
        /// An administrative broadcast to every bot.
        Broadcast = "broadcast",
    }
}

wire_enum! {
    /// Special bot purposes (GW-3, GW-12).
    pub enum AgentPurpose {
        /// An ordinary bot.
        General = "general",
        /// Audits and frees disk space.
        SpaceReclaim = "space_reclaim",
        /// Helps the owner sign in to a service.
        SignInHelper = "sign_in_helper",
    }
}

/// A directory entry (CA-1).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSummary {
    /// The bot.
    pub id: AgentId,
    /// The human who owns it.
    pub principal: PrincipalId,
    /// Name.
    pub name: String,
    /// Description, clamped to 120 characters by [`AgentSummary::new`].
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Rooms it is a member of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rooms: Vec<RoomId>,
    /// Its home node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
    /// Its purpose.
    pub purpose: AgentPurpose,
}

impl AgentSummary {
    /// Builds a summary, clamping the description (CA-1).
    #[must_use]
    pub fn new(
        id: AgentId,
        principal: PrincipalId,
        name: String,
        description: &str,
        purpose: AgentPurpose,
    ) -> Self {
        Self {
            id,
            principal,
            name,
            description: clamp_chars(description, DESCRIPTION_MAX),
            rooms: Vec::new(),
            node: None,
            purpose,
        }
    }
}

impl Principals for AgentSummary {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// A bot definition for create and duplicate (CA-6, CA-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDef {
    /// The human who will own it.
    pub principal: PrincipalId,
    /// Name.
    pub name: String,
    /// Description.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Persona seed text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub persona: String,
    /// Purpose.
    pub purpose: AgentPurpose,
    /// Preferred home node; placement decides (GBF-002 decision 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node: Option<NodeId>,
}

impl Principals for AgentDef {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}

/// `mesh.bot.agent.send`: one bot messages another bot or a room (CA-2, GR-13).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendToAgent {
    /// The human the sender acts for.
    pub principal: PrincipalId,
    /// The sending bot.
    pub actor_bot: AgentId,
    /// The receiving bot or room.
    pub target: SendTarget,
    /// The text, clamped to 8,000 characters by [`SendToAgent::clamp`].
    pub text: String,
    /// Images, alt text clamped to 200 characters.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
    /// Priority.
    pub priority: Priority,
    /// Idempotency key.
    pub nonce: Nonce,
}

/// Where a bot-to-bot message goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum SendTarget {
    /// One bot.
    Agent(AgentId),
    /// A room of bots.
    Room(RoomId),
}

impl SendToAgent {
    /// Applies the text and alt-text clamps (CA-2, CA-3).
    pub fn clamp(&mut self) {
        self.text = clamp_chars(&self.text, SEND_TEXT_MAX);
        for image in &mut self.images {
            if let Some(alt) = &image.alt {
                image.alt = Some(clamp_chars(alt, IMAGE_ALT_MAX));
            }
        }
    }
}

impl Principals for SendToAgent {
    fn principals(&self) -> Vec<(&'static str, &PrincipalId)> {
        vec![("principal", &self.principal)]
    }
}
