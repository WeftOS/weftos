//! Role table and resolution (IR-1 to IR-4, IR-8 to IR-10, IR-13, IR-15). Node N08.
//!
//! Model choice is a pure function of the request source, the role table and the owner's
//! per-bot settings (IR-2): there is no experiment input and no labeling call (IR-3). A call
//! resolves to a role (IR-9 step 1), the role to an ordered entry list through its inheritance
//! chain (step 2), and the list is walked by [`Candidates`] with the capability (IR-10),
//! locality (IR-13) and affordability (IR-14) checks (step 6).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use bot_core::ports::Locality;
use bot_proto::ids::AgentId;
use serde::{Deserialize, Serialize};

use crate::ceiling::{Ceiling, Price};

/// A router role (IR-9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Role {
    /// Owner 1:1, background, revival, agent-message wake and room-member turns.
    Chat,
    /// Executors and subagents.
    Agent,
    /// Routine turns.
    Routine,
    /// Titles, and the fallback link of memory and compaction.
    Light,
    /// Memory extraction and synthesis; on-mesh by default (IR-13).
    Memory,
    /// Compaction summaries.
    Compaction,
    /// The shadow reviewer; no chain (IR-12).
    Review,
    /// The image-reading step; no chain (IR-10).
    Vision,
    /// Embedding calls of the paging index; on-mesh by default and no chain (round 11b).
    Embedding,
}

impl Role {
    /// Every role, in declaration order.
    pub const ALL: [Role; 9] = [
        Role::Chat,
        Role::Agent,
        Role::Routine,
        Role::Light,
        Role::Memory,
        Role::Compaction,
        Role::Review,
        Role::Vision,
        Role::Embedding,
    ];

    /// The configuration name of the role.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Role::Chat => "chat",
            Role::Agent => "agent",
            Role::Routine => "routine",
            Role::Light => "light",
            Role::Memory => "memory",
            Role::Compaction => "compaction",
            Role::Review => "review",
            Role::Vision => "vision",
            Role::Embedding => "embedding",
        }
    }

    /// The inheritance chain after the role itself (IR-9 step 2).
    #[must_use]
    pub const fn chain(self) -> &'static [Role] {
        match self {
            Role::Memory | Role::Compaction => &[Role::Light, Role::Chat],
            Role::Routine | Role::Agent | Role::Light => &[Role::Chat],
            Role::Chat | Role::Review | Role::Vision | Role::Embedding => &[],
        }
    }

    /// Whether the role's callers need tool calling (IR-10).
    #[must_use]
    pub const fn needs_tools(self) -> bool {
        matches!(self, Role::Chat | Role::Agent | Role::Routine)
    }

    /// Whether the role carries the on-mesh requirement unless the owner clears it (IR-13).
    #[must_use]
    pub const fn on_mesh_by_default(self) -> bool {
        matches!(self, Role::Memory | Role::Embedding)
    }
}

impl fmt::Display for Role {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A role name that is not one of the nine roles (IR-9 step 4).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown role `{0}`")]
pub struct UnknownRoleError(pub String);

impl FromStr for Role {
    type Err = UnknownRoleError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Role::ALL
            .into_iter()
            .find(|r| r.as_str() == s)
            .ok_or_else(|| UnknownRoleError(s.to_owned()))
    }
}

/// Where a model call comes from (IR-1, IR-4, IR-9 step 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// The owner's 1:1 turn.
    OwnerDirect,
    /// A background turn.
    Background,
    /// A revival turn.
    Revival,
    /// A turn woken by another agent's message.
    AgentMessageWake,
    /// A room-member (group member) turn.
    RoomMember,
    /// An executor.
    Executor,
    /// A subagent.
    Subagent,
    /// A routine turn.
    Routine,
    /// Memory extraction.
    MemoryExtraction,
    /// Memory synthesis.
    MemorySynthesis,
    /// A compaction summary.
    CompactionSummary,
    /// A title.
    Title,
    /// The shadow reviewer.
    ShadowReview,
    /// The image-reading step of a call whose provider lacks vision.
    ImageReading,
    /// An embedding call of the paging index (amendment 01).
    Embedding,
}

impl Source {
    /// Every source.
    pub const ALL: [Source; 15] = [
        Source::OwnerDirect,
        Source::Background,
        Source::Revival,
        Source::AgentMessageWake,
        Source::RoomMember,
        Source::Executor,
        Source::Subagent,
        Source::Routine,
        Source::MemoryExtraction,
        Source::MemorySynthesis,
        Source::CompactionSummary,
        Source::Title,
        Source::ShadowReview,
        Source::ImageReading,
        Source::Embedding,
    ];

    /// The role for the call: the source-to-role table (IR-9 step 1).
    #[must_use]
    pub const fn role(self) -> Role {
        match self {
            Source::OwnerDirect
            | Source::Background
            | Source::Revival
            | Source::AgentMessageWake
            | Source::RoomMember => Role::Chat,
            Source::Executor | Source::Subagent => Role::Agent,
            Source::Routine => Role::Routine,
            Source::MemoryExtraction | Source::MemorySynthesis => Role::Memory,
            Source::CompactionSummary => Role::Compaction,
            Source::Title => Role::Light,
            Source::ShadowReview => Role::Review,
            Source::ImageReading => Role::Vision,
            Source::Embedding => Role::Embedding,
        }
    }
}

/// What a provider declares (IR-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declared {
    /// It streams.
    pub streaming: bool,
    /// It calls tools natively.
    pub tool_calls: bool,
    /// It reads images.
    pub vision: bool,
    /// It streams reasoning output.
    pub reasoning: bool,
    /// Its maximum context, in tokens.
    pub max_context: u64,
}

/// The serde form of [`Locality`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum LocalityName {
    OnMesh,
    Hosted,
}

mod locality_serde {
    use super::{Locality, LocalityName};
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    #[expect(
        clippy::ref_option,
        reason = "serde `with` passes the field by reference"
    )]
    pub fn serialize<S: Serializer>(v: &Option<Locality>, s: S) -> Result<S::Ok, S::Error> {
        v.map(|l| match l {
            Locality::OnMesh => LocalityName::OnMesh,
            Locality::Hosted => LocalityName::Hosted,
        })
        .serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Locality>, D::Error> {
        Ok(Option::<LocalityName>::deserialize(d)?.map(|l| match l {
            LocalityName::OnMesh => Locality::OnMesh,
            LocalityName::Hosted => Locality::Hosted,
        }))
    }
}

/// One (provider, model) entry of a role's list (IR-9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The provider name.
    pub provider: String,
    /// The model name.
    pub model: String,
    /// Declared locality; undeclared counts as hosted (IR-13).
    #[serde(default, with = "locality_serde")]
    pub locality: Option<Locality>,
    /// Declared capabilities (IR-10).
    pub declared: Declared,
    /// The reduced shim is enabled for this mapping (IR-10, IR-15).
    #[serde(default)]
    pub reduced: bool,
    /// The provider takes a maximum-output parameter (IR-14).
    #[serde(default)]
    pub max_output_param: bool,
    /// The owner's price per token class (IR-14).
    #[serde(default)]
    pub price: Option<Price>,
}

impl Entry {
    /// The locality the router acts on: undeclared is hosted (IR-13).
    #[must_use]
    pub fn effective_locality(&self) -> Locality {
        self.locality.unwrap_or(Locality::Hosted)
    }

    /// Whether the entry runs on the mesh.
    #[must_use]
    pub fn on_mesh(&self) -> bool {
        self.effective_locality() == Locality::OnMesh
    }
}

/// A role's mapping: the ordered list (primary first) and an optional ceiling (IR-9, IR-14).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Mapping {
    /// Primary first, then fallbacks.
    pub entries: Vec<Entry>,
    /// The role's cost ceiling.
    #[serde(default)]
    pub ceiling: Option<Ceiling>,
}

/// The routing configuration as the owner writes it, with role names as text (IR-9 step 4).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RawConfig {
    /// The global mapping by role name.
    #[serde(default)]
    pub global: BTreeMap<String, Mapping>,
    /// Per-bot overrides by bot id, then role name.
    #[serde(default)]
    pub bots: BTreeMap<String, BTreeMap<String, Mapping>>,
}

/// Why a configuration was rejected at load (IR-9 step 4, IR-10, IR-14).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// A role name is not one of the nine roles.
    #[error(transparent)]
    UnknownRole(#[from] UnknownRoleError),
    /// A bot id is not a valid id.
    #[error("invalid bot id `{0}`")]
    BadBot(String),
    /// Chat is not mapped globally.
    #[error("chat must be mapped globally")]
    ChatUnmapped,
    /// A mapped list is empty.
    #[error("role `{role}` has an empty list")]
    EmptyList {
        /// The role.
        role: Role,
    },
    /// A provider declares no streaming.
    #[error("role `{role}`: {provider}/{model} does not stream")]
    NoStreaming {
        /// The role.
        role: Role,
        /// The provider.
        provider: String,
        /// The model.
        model: String,
    },
    /// A tool-calling role maps to a provider without tools and without the reduced shim.
    #[error("role `{role}`: {provider}/{model} has no tool calling and reduced mode is off")]
    NoToolCalling {
        /// The role.
        role: Role,
        /// The provider.
        provider: String,
        /// The model.
        model: String,
    },
    /// A role with a ceiling has an unpriced entry.
    #[error("role `{role}` has a ceiling and {provider}/{model} has no price")]
    Unpriced {
        /// The role.
        role: Role,
        /// The provider.
        provider: String,
        /// The model.
        model: String,
    },
    /// A role with a ceiling has an entry without a maximum-output parameter.
    #[error("role `{role}` has a ceiling and {provider}/{model} takes no maximum-output parameter")]
    NoMaxOutput {
        /// The role.
        role: Role,
        /// The provider.
        provider: String,
        /// The model.
        model: String,
    },
}

type RoleMap = BTreeMap<Role, Mapping>;

/// A validated role table (IR-9, IR-13). Cheap to clone: a running turn keeps its own copy
/// (IR-9 step 5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleTable {
    global: RoleMap,
    bots: BTreeMap<AgentId, RoleMap>,
    cleared: BTreeSet<Role>,
    embedding_cleared: BTreeSet<AgentId>,
}

fn check_mapping(role: Role, m: &Mapping) -> Result<(), ConfigError> {
    if m.entries.is_empty() {
        return Err(ConfigError::EmptyList { role });
    }
    for e in &m.entries {
        let names = || (role, e.provider.clone(), e.model.clone());
        if !e.declared.streaming {
            let (role, provider, model) = names();
            return Err(ConfigError::NoStreaming {
                role,
                provider,
                model,
            });
        }
        if role.needs_tools() && !e.declared.tool_calls && !e.reduced {
            let (role, provider, model) = names();
            return Err(ConfigError::NoToolCalling {
                role,
                provider,
                model,
            });
        }
        if m.ceiling.is_some() {
            if e.price.is_none() {
                let (role, provider, model) = names();
                return Err(ConfigError::Unpriced {
                    role,
                    provider,
                    model,
                });
            }
            if !e.max_output_param {
                let (role, provider, model) = names();
                return Err(ConfigError::NoMaxOutput {
                    role,
                    provider,
                    model,
                });
            }
        }
    }
    Ok(())
}

fn parse_map(raw: &BTreeMap<String, Mapping>) -> Result<RoleMap, ConfigError> {
    let mut out = RoleMap::new();
    for (name, m) in raw {
        let role: Role = name.parse()?;
        check_mapping(role, m)?;
        out.insert(role, m.clone());
    }
    Ok(out)
}

impl TryFrom<&RawConfig> for RoleTable {
    type Error = ConfigError;

    fn try_from(raw: &RawConfig) -> Result<Self, ConfigError> {
        let global = parse_map(&raw.global)?;
        if !global.contains_key(&Role::Chat) {
            return Err(ConfigError::ChatUnmapped);
        }
        let mut bots = BTreeMap::new();
        for (bot, map) in &raw.bots {
            let id = AgentId::new(bot.clone()).map_err(|_| ConfigError::BadBot(bot.clone()))?;
            bots.insert(id, parse_map(map)?);
        }
        Ok(Self {
            global,
            bots,
            cleared: BTreeSet::new(),
            embedding_cleared: BTreeSet::new(),
        })
    }
}

/// A resolution that ends before any provider is tried (IR-9 step 3, IR-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Unresolved {
    /// Review is unmapped: the shadow review is skipped and the skip is recorded (step 3).
    #[error("review role unmapped: shadow review skipped")]
    ReviewSkipped,
    /// Vision is unmapped: the image step is refused (step 3).
    #[error("no vision provider: the image could not be read")]
    NoVision,
    /// No on-mesh entry can serve a role with the on-mesh requirement (IR-13).
    #[error("no on-mesh entry can serve role `{0}`")]
    LocalityUnavailable(Role),
    /// No link of the chain is mapped (cannot happen for a valid table: chat is mapped).
    #[error("role `{0}` resolves to no mapping")]
    Unmapped(Role),
}

/// A role resolved to its entry list (IR-9 step 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// The role of the call.
    pub role: Role,
    /// The chain link whose mapping won.
    pub mapped_by: Role,
    /// The on-mesh requirement holds for the whole resolution (IR-13).
    pub on_mesh_required: bool,
    /// The candidate list, primary first; hosted entries already removed when the
    /// requirement holds.
    pub entries: Vec<Entry>,
    /// The ceiling of the mapping that won (IR-14).
    pub ceiling: Option<Ceiling>,
}

impl RoleTable {
    /// Whether the on-mesh requirement holds for `role` on `bot` (IR-13).
    #[must_use]
    pub fn on_mesh_required(&self, bot: &AgentId, role: Role) -> bool {
        if !role.on_mesh_by_default() || self.cleared.contains(&role) {
            return false;
        }
        !(role == Role::Embedding && self.embedding_cleared.contains(bot))
    }

    fn mapping(&self, bot: &AgentId, role: Role) -> Option<&Mapping> {
        self.bots
            .get(bot)
            .and_then(|m| m.get(&role))
            .or_else(|| self.global.get(&role))
    }

    /// Resolves the role of `source` for `bot` (IR-9 steps 1 to 3, IR-13).
    ///
    /// # Errors
    ///
    /// [`Unresolved`] when review or vision is unmapped or no on-mesh entry exists for a role
    /// with the requirement.
    pub fn resolve(&self, bot: &AgentId, source: Source) -> Result<Resolved, Unresolved> {
        let role = source.role();
        let on_mesh = self.on_mesh_required(bot, role);
        let links = std::iter::once(role).chain(role.chain().iter().copied());
        for link in links {
            let Some(m) = self.mapping(bot, link) else {
                continue;
            };
            let entries: Vec<Entry> = m
                .entries
                .iter()
                .filter(|e| !on_mesh || e.on_mesh())
                .cloned()
                .collect();
            if entries.is_empty() {
                continue;
            }
            return Ok(Resolved {
                role,
                mapped_by: link,
                on_mesh_required: on_mesh,
                entries,
                ceiling: m.ceiling,
            });
        }
        Err(match role {
            Role::Review => Unresolved::ReviewSkipped,
            Role::Vision => Unresolved::NoVision,
            _ if on_mesh => Unresolved::LocalityUnavailable(role),
            _ => Unresolved::Unmapped(role),
        })
    }

    fn clear(&mut self, scope: Clearing) {
        match scope {
            Clearing::Role(r) => {
                self.cleared.insert(r);
            }
            Clearing::BotEmbedding(b) => {
                self.embedding_cleared.insert(b);
            }
        }
    }

    fn restore(&mut self, scope: Clearing) {
        match scope {
            Clearing::Role(r) => {
                self.cleared.remove(&r);
            }
            Clearing::BotEmbedding(b) => {
                self.embedding_cleared.remove(&b);
            }
        }
    }
}

/// The scope of an on-mesh clearing (IR-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Clearing {
    /// The requirement of a role, for every bot.
    Role(Role),
    /// The embedding requirement of one bot only (round 11b).
    BotEmbedding(AgentId),
}

/// An authenticated session asking for a routing change (IR-12, IR-13).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    /// The session's principal.
    pub principal: bot_proto::ids::PrincipalId,
    /// The session passed authentication.
    pub authenticated: bool,
}

/// A routing change (IR-12, IR-13). Each accepted change is recorded on the chain journal by
/// the caller (see `crate::usage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// Replace the whole configuration; takes effect at the next turn (IR-9 step 5).
    Load(RawConfig),
    /// Clear an on-mesh requirement.
    Clear(Clearing),
    /// Restore an on-mesh requirement.
    Restore(Clearing),
}

/// Why a routing change was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChangeError {
    /// Only the owner, through an authenticated session, can change routing (IR-12).
    #[error("only the owner, through an authenticated session, can change routing")]
    NotOwner,
    /// The configuration was invalid; the previous one stays in force (IR-9 step 4).
    #[error("configuration rejected: {0}")]
    Invalid(#[from] ConfigError),
    /// A per-bot clearing of a role other than embedding (round 11b).
    #[error("only the embedding requirement can be cleared for one bot")]
    NotEmbedding,
}

/// The router's current role table, owned by the host (IR-9 steps 4 and 5, IR-12).
#[derive(Debug, Clone)]
pub struct Routing {
    owner: bot_proto::ids::PrincipalId,
    current: RoleTable,
}

impl Routing {
    /// A router owned by `owner`, starting from `config`.
    ///
    /// # Errors
    ///
    /// The initial configuration is invalid.
    pub fn new(
        owner: bot_proto::ids::PrincipalId,
        config: &RawConfig,
    ) -> Result<Self, ConfigError> {
        Ok(Self {
            owner,
            current: RoleTable::try_from(config)?,
        })
    }

    /// The table a new turn starts with: the turn keeps this copy, so a later change only
    /// takes effect at the next turn (IR-9 step 5).
    #[must_use]
    pub fn snapshot(&self) -> RoleTable {
        self.current.clone()
    }

    /// Applies a routing change from `session`.
    ///
    /// # Errors
    ///
    /// [`ChangeError::NotOwner`] for any session that is not the owner's authenticated one;
    /// [`ChangeError::Invalid`] for an invalid configuration, which leaves the previous one in
    /// force.
    pub fn apply(&mut self, session: &Session, change: &Change) -> Result<(), ChangeError> {
        if !session.authenticated || session.principal != self.owner {
            return Err(ChangeError::NotOwner);
        }
        match change {
            Change::Load(raw) => {
                let mut table = RoleTable::try_from(raw)?;
                table.cleared = self.current.cleared.clone();
                table.embedding_cleared = self.current.embedding_cleared.clone();
                self.current = table;
            }
            Change::Clear(c) | Change::Restore(c) => {
                if let Clearing::Role(r) = c
                    && !r.on_mesh_by_default()
                {
                    return Err(ChangeError::NotEmbedding);
                }
                if matches!(change, Change::Clear(_)) {
                    self.current.clear(c.clone());
                } else {
                    self.current.restore(c.clone());
                }
            }
        }
        Ok(())
    }
}

/// What a call needs from a provider (IR-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Needs {
    /// The call offers tools.
    pub tools: bool,
    /// The call carries an image.
    pub image: bool,
    /// The estimated input, in tokens.
    pub input_tokens: u64,
}

/// The affordability of one candidate (IR-14), answered by the budget (`crate::ceiling`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Afford {
    /// The reservation fits.
    Fits,
    /// It does not fit while some budget remains: skip to the next entry.
    Unaffordable,
    /// Remaining budget is zero: refuse with no fallback.
    Exhausted,
}

/// Why an entry was passed over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// It lacks a capability the call needs (IR-10).
    Incapable,
    /// The request exceeds its maximum context (IR-10).
    ContextTooLarge,
    /// It is hosted and the role requires on-mesh (IR-13).
    Hosted,
    /// Its reservation does not fit (IR-14).
    Unaffordable,
    /// It was tried and failed as unavailable or exhausted its retries (spec 01 TR-8).
    Failed,
}

/// A call that ended without a provider (IR-9 step 6, IR-10, IR-13, IR-14).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Exhausted {
    /// Every entry was tried or skipped.
    #[error("no provider available")]
    NoProviderAvailable,
    /// No on-mesh entry could serve the call (IR-13).
    #[error("no on-mesh provider available")]
    LocalityUnavailable,
    /// An entry could serve the call but its reservation does not fit (IR-14).
    #[error("budget insufficient")]
    BudgetInsufficient,
    /// The remaining budget is zero (IR-14).
    #[error("budget exhausted")]
    BudgetExhausted,
    /// The request exceeds every capable entry's maximum context (IR-10).
    #[error("context too large")]
    ContextTooLarge,
    /// The call needs a capability no entry has (IR-10).
    #[error("no entry has the needed capability")]
    Incapable,
}

/// A candidate to try (IR-9 step 6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Its position in the list: 0 is the primary (the IR-11 fallback position).
    pub position: usize,
    /// The entry.
    pub entry: Entry,
    /// The turn runs in reduced mode on this entry and is flagged reduced (IR-10).
    pub reduced: bool,
}

/// The walk over a resolved list (IR-9 step 6): next capable, local-enough, affordable entry.
#[derive(Debug, Clone)]
pub struct Candidates {
    resolved: Resolved,
    needs: Needs,
    next: usize,
    skipped: Vec<(usize, Skip)>,
}

impl Candidates {
    /// Starts the walk for one call.
    #[must_use]
    pub fn new(resolved: Resolved, needs: Needs) -> Self {
        Self {
            resolved,
            needs,
            next: 0,
            skipped: Vec::new(),
        }
    }

    /// Why each passed-over entry was skipped, by position.
    #[must_use]
    pub fn skipped(&self) -> &[(usize, Skip)] {
        &self.skipped
    }

    fn check(&self, e: &Entry) -> Option<Skip> {
        if self.resolved.on_mesh_required && !e.on_mesh() {
            return Some(Skip::Hosted);
        }
        if self.needs.tools && !e.declared.tool_calls && !e.reduced {
            return Some(Skip::Incapable);
        }
        if self.needs.input_tokens > e.declared.max_context {
            return Some(Skip::ContextTooLarge);
        }
        None
    }

    /// Marks the candidate at `position` as failed (unavailable or retries exhausted).
    pub fn failed(&mut self, position: usize) {
        self.skipped.push((position, Skip::Failed));
    }

    /// The next candidate, or how the call ends.
    ///
    /// `afford` answers the budget for an entry; the image need is handled by
    /// [`plan_image`] before the walk.
    ///
    /// # Errors
    ///
    /// [`Exhausted`] when no candidate is left, with the precedence of IR-9 step 6.
    pub fn next(
        &mut self,
        mut afford: impl FnMut(&Entry) -> Afford,
    ) -> Result<Candidate, Exhausted> {
        while let Some(entry) = self.resolved.entries.get(self.next).cloned() {
            let position = self.next;
            self.next += 1;
            if let Some(skip) = self.check(&entry) {
                self.skipped.push((position, skip));
                continue;
            }
            match afford(&entry) {
                Afford::Fits => {
                    let reduced = entry.reduced && !entry.declared.tool_calls;
                    return Ok(Candidate {
                        position,
                        entry,
                        reduced,
                    });
                }
                Afford::Unaffordable => self.skipped.push((position, Skip::Unaffordable)),
                Afford::Exhausted => return Err(Exhausted::BudgetExhausted),
            }
        }
        Err(self.end())
    }

    /// The exhausted-list outcome (IR-9 step 6, round 6 and round 7 precedence).
    fn end(&self) -> Exhausted {
        let has = |s: Skip| self.skipped.iter().any(|(_, k)| *k == s);
        if has(Skip::Unaffordable) {
            return Exhausted::BudgetInsufficient;
        }
        if self.resolved.on_mesh_required {
            return Exhausted::LocalityUnavailable;
        }
        if has(Skip::Failed) {
            return Exhausted::NoProviderAvailable;
        }
        if has(Skip::ContextTooLarge) {
            return Exhausted::ContextTooLarge;
        }
        if has(Skip::Incapable) {
            return Exhausted::Incapable;
        }
        Exhausted::NoProviderAvailable
    }
}

/// Where the image of a call goes (IR-10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImagePlan {
    /// The resolved provider has vision: the image goes to it.
    Direct,
    /// Only the image-reading step goes to the vision role; its text replaces the image.
    ViaVision(Resolved),
}

/// Plans an image call for `entry` (IR-10, IR-9 step 3).
///
/// # Errors
///
/// [`Unresolved::NoVision`] when the entry lacks vision and no capable vision role is mapped:
/// the call is rejected before execution.
pub fn plan_image(
    table: &RoleTable,
    bot: &AgentId,
    entry: &Entry,
) -> Result<ImagePlan, Unresolved> {
    if entry.declared.vision {
        return Ok(ImagePlan::Direct);
    }
    let mut vision = table.resolve(bot, Source::ImageReading)?;
    vision.entries.retain(|e| e.declared.vision);
    if vision.entries.is_empty() {
        return Err(Unresolved::NoVision);
    }
    Ok(ImagePlan::ViaVision(vision))
}

/// One active turn per bot (IR-8 replaced by spec 01 and GW-6): a second turn for the same bot
/// waits until the first ends; a failed turn frees the slot like any other end.
#[derive(Debug, Clone, Default)]
pub struct ActiveTurns {
    busy: BTreeSet<AgentId>,
}

/// The bot already has an active turn.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("bot `{0}` already has an active turn")]
pub struct Busy(pub AgentId);

impl ActiveTurns {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `bot` active.
    ///
    /// # Errors
    ///
    /// [`Busy`] when `bot` already has an active turn.
    pub fn begin(&mut self, bot: &AgentId) -> Result<(), Busy> {
        if self.busy.insert(bot.clone()) {
            Ok(())
        } else {
            Err(Busy(bot.clone()))
        }
    }

    /// Ends `bot`'s active turn, whatever its outcome.
    pub fn end(&mut self, bot: &AgentId) {
        self.busy.remove(bot);
    }

    /// Whether `bot` has an active turn.
    #[must_use]
    pub fn is_active(&self, bot: &AgentId) -> bool {
        self.busy.contains(bot)
    }
}
