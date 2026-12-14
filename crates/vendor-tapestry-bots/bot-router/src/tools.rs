//! Tool bridge and vault-injected credentials that never enter the context (IR-7, IR-12,
//! IR-14). Node N09; the execution modes and authorized sets serve IR-15 (N08).

use std::collections::BTreeSet;

use bot_proto::delivery::DeliveryKind;

/// The execution mode of a request: one column of the spec 01 TR-22 matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    /// The owner's 1:1 turn on the user lane.
    OwnerDirect,
    /// A background or revival turn.
    Background,
    /// A turn woken by another bot's message.
    AgentMessageWake,
    /// A routine turn.
    Routine,
    /// A room-member turn in an own-bot room.
    RoomMember,
    /// An executor or subagent (a child).
    Child,
}

impl Mode {
    /// Every mode.
    pub const ALL: [Mode; 6] = [
        Mode::OwnerDirect,
        Mode::Background,
        Mode::AgentMessageWake,
        Mode::Routine,
        Mode::RoomMember,
        Mode::Child,
    ];

    /// The delivery types the mode has (TR-22 rows "tool: delivery", "tool: widget question",
    /// "tool: secret request"): a child has none; a room member posts text only.
    #[must_use]
    pub fn deliveries(self) -> BTreeSet<DeliveryKind> {
        match self {
            Mode::Child => BTreeSet::new(),
            Mode::RoomMember => [DeliveryKind::Text].into(),
            Mode::OwnerDirect | Mode::Background | Mode::AgentMessageWake | Mode::Routine => {
                DeliveryKind::ALL.iter().copied().collect()
            }
        }
    }

    /// Whether the mode may carry provider-side tools at all (TR-22 last row).
    #[must_use]
    pub const fn provider_side_tools(self) -> bool {
        true
    }
}

/// The authorized tool set of one request's execution mode (IR-7): the host tools the matrix
/// lists for the mode and the delivery types the mode has.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Authorized {
    /// Host tool names.
    pub tools: BTreeSet<String>,
    /// Delivery types.
    pub deliveries: BTreeSet<DeliveryKind>,
}

impl Authorized {
    /// The set for `mode` with the given host tools.
    #[must_use]
    pub fn for_mode(mode: Mode, tools: impl IntoIterator<Item = String>) -> Self {
        Self {
            tools: tools.into_iter().collect(),
            deliveries: mode.deliveries(),
        }
    }

    /// Whether `name` is an authorized host tool.
    #[must_use]
    pub fn has_tool(&self, name: &str) -> bool {
        self.tools.contains(name)
    }
}

/// Who declared a provider-side tool read-only (IR-7). Only the signed registry or the owner
/// counts; the provider's own description never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadOnly {
    /// Declared read-only in the signed tool registry.
    Registry,
    /// Declared read-only by the owner.
    Owner,
    /// Only the provider says so: not trusted.
    ProviderClaim,
    /// Not declared read-only.
    No,
}

/// Where a provider-side tool's action falls (IR-7 round 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// No external effect.
    None,
    /// The action falls on a gate surface (spec 03 Surfaces table).
    GateSurface,
    /// It writes outside the provider's own request.
    ExternalWrite,
}

/// A tool the provider runs itself, which the host cannot gate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderTool {
    /// Tool name.
    pub name: String,
    /// Its TR-22 tool class.
    pub class: String,
    /// Who declared it read-only.
    pub read_only: ReadOnly,
    /// Where its action falls.
    pub effect: Effect,
}

/// Why a provider-side tool was removed from a request (IR-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    /// TR-22 does not list its class for the mode.
    ClassNotInMode,
    /// Not declared read-only by the registry or the owner.
    NotReadOnly,
    /// Its action falls on a gate surface or writes externally: host tool only.
    HostOnly,
}

/// The provider-side tool filter, the one place it is defined (IR-7): a tool is sent only if
/// TR-22 lists its class for the mode (`classes`), it is declared read-only by the registry
/// or the owner, and its action neither falls on a gate surface nor writes externally.
#[must_use]
pub fn provider_side(
    mode: Mode,
    classes: &BTreeSet<String>,
    tools: Vec<ProviderTool>,
) -> (Vec<ProviderTool>, Vec<(ProviderTool, Removed)>) {
    let mut kept = Vec::new();
    let mut removed = Vec::new();
    for t in tools {
        let why = if t.effect != Effect::None {
            Some(Removed::HostOnly)
        } else if !matches!(t.read_only, ReadOnly::Registry | ReadOnly::Owner) {
            Some(Removed::NotReadOnly)
        } else if !mode.provider_side_tools() || !classes.contains(&t.class) {
            Some(Removed::ClassNotInMode)
        } else {
            None
        };
        match why {
            Some(w) => removed.push((t, w)),
            None => kept.push(t),
        }
    }
    (kept, removed)
}

/// The standing policy's answer for one tool call (spec 03 AR-16).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Runs now.
    Run,
    /// Must wait behind a pending approval (AR-23).
    Hold,
    /// Refused by the policy.
    Refuse,
}

/// What the router does with one returned tool call (IR-7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOutcome {
    /// Not in the authorized set: rejected, never executed, policy never asked.
    Unlisted,
    /// Passed the policy: runs on the host.
    Run,
    /// Held open behind a pending approval; the model is told it is queued.
    Queued,
    /// Refused by the policy.
    Refused,
}

impl CallOutcome {
    /// Whether the router counts it as a failure, a retry or a fallback trigger. A queued call
    /// never does (IR-7, D4).
    #[must_use]
    pub const fn triggers_fallback(self) -> bool {
        false
    }

    /// Whether anything runs now.
    #[must_use]
    pub const fn runs(self) -> bool {
        matches!(self, Self::Run)
    }
}

/// Routes one returned tool call: the authorized set first, then the standing policy (every
/// call passes it; there is no path around it).
pub fn route_call(
    authorized: &Authorized,
    name: &str,
    policy: impl FnOnce(&str) -> Verdict,
) -> CallOutcome {
    if !authorized.has_tool(name) {
        return CallOutcome::Unlisted;
    }
    match policy(name) {
        Verdict::Run => CallOutcome::Run,
        Verdict::Hold => CallOutcome::Queued,
        Verdict::Refuse => CallOutcome::Refused,
    }
}

/// Bytes of a provider error scanned (IR-12, CN-8).
pub const ERROR_SCAN_BYTES: usize = 16 * 1024;
/// Unicode scalar values kept of a provider error (IR-12, CN-8).
pub const ERROR_KEEP_SCALARS: usize = 300;

/// The secret redactor failed; only the error class may be emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("redaction failed")]
pub struct RedactionFailedError;

fn strip_markup(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if in_tag => {}
            _ => out.push(c),
        }
    }
    out
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The bounded form of an untrusted provider error (IR-12 with spec 07 CN-8): at most
/// [`ERROR_SCAN_BYTES`] scanned, markup stripped, whitespace collapsed, at most
/// [`ERROR_KEEP_SCALARS`] scalars kept, framed as untrusted data with its class, and the
/// secret redactor as the last transform (SE-23). The redactor also runs on the scanned text
/// first, so truncation cannot split a secret past it. If redaction fails, only the class.
pub fn bounded_error(
    raw: &[u8],
    class: &str,
    redact: impl Fn(&str) -> Result<String, RedactionFailedError>,
) -> String {
    let only_class = format!("[untrusted provider error; class {class}]");
    let scanned = String::from_utf8_lossy(&raw[..raw.len().min(ERROR_SCAN_BYTES)]).into_owned();
    let Ok(pre) = redact(&scanned) else {
        return only_class;
    };
    let text = collapse_whitespace(&strip_markup(&pre));
    let kept: String = text.chars().take(ERROR_KEEP_SCALARS).collect();
    match redact(&kept) {
        Ok(clean) => format!("[untrusted provider error; class {class}] {clean}"),
        Err(RedactionFailedError) => only_class,
    }
}
