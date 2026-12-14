//! The delivery obligation (TR-1 to TR-5): v1 delivery validation on top of the bot-proto type
//! table, the per-turn delivery tracker, message addresses and the three reminders. Node N03
//! (lane A).

use std::collections::{BTreeSet, HashSet};

use bot_proto::delivery::{
    Delivery, DeliveryChannel, DeliveryError, DeliveryInput, scheme_allowed,
};
use bot_proto::ids::{MessageAddress, WorkloadId};
use bot_proto::turn::QUIET_TOOL_CALLS;

/// Delivery-text bound in Unicode scalar values after trimming (TR-4, tunable).
pub const TEXT_MAX: usize = 16_000;
/// Widget question bound (TR-4, tunable).
pub const QUESTION_MAX: usize = 500;
/// Widget option label bound (TR-4, tunable).
pub const OPTION_LABEL_MAX: usize = 80;
/// Widget option value bound (TR-4, tunable).
pub const OPTION_VALUE_MAX: usize = 200;
/// Widget help-text bound (TR-4, tunable).
pub const HELP_MAX: usize = 1_000;
/// Caption bound (TR-4, tunable).
pub const CAPTION_MAX: usize = 200;
/// Alt-text bound (TR-4, tunable).
pub const ALT_MAX: usize = 500;

/// The rule a delivery field broke (TR-4 reporting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Rule {
    /// A required field is absent.
    Missing,
    /// A field that does not belong to the chosen type.
    NotAllowed,
    /// An empty or whitespace-only string, or an empty array.
    Empty,
    /// Longer than its bound.
    TooLong {
        /// The bound in scalar values.
        bound: usize,
    },
    /// A widget option value repeats.
    DuplicateValue,
    /// Fewer than 1 or more than 6 options.
    OptionCount,
    /// A url scheme other than a local file or https, or a local file outside the readable
    /// tree.
    BadScheme,
    /// A reply target that is not a user message or accepted delivery of this conversation.
    UnresolvableTarget,
    /// The named channel is not connected.
    NotConnected,
    /// A delegated-agent reference to an id that does not exist or is not visible.
    NotVisible,
}

/// A rejected delivery: the first failing field in table order and the rule it broke. The
/// model is told this; nothing reaches the owner and the delivery count does not change.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("delivery field `{field}` rejected: {rule:?}")]
pub struct Rejection {
    /// The field.
    pub field: &'static str,
    /// The rule.
    pub rule: Rule,
}

const fn reject(field: &'static str, rule: Rule) -> Rejection {
    Rejection { field, rule }
}

impl From<DeliveryError> for Rejection {
    fn from(err: DeliveryError) -> Self {
        let rule = match err {
            DeliveryError::FieldNotAllowed { .. } => Rule::NotAllowed,
            DeliveryError::MissingField { .. } => Rule::Missing,
            DeliveryError::BadScheme { .. } => Rule::BadScheme,
            DeliveryError::WidgetOptionCount { .. } => Rule::OptionCount,
            // A newer proto's error is refused, not passed (fail closed).
            _ => Rule::NotAllowed,
        };
        Rejection {
            field: err.field(),
            rule,
        }
    }
}

/// What delivery validation needs from the host (routing, the readable tree, the directory).
pub trait DeliveryContext {
    /// Whether an outside chat channel is connected.
    fn channel_connected(&self) -> bool;
    /// Whether a `file:` url resolves inside the bot's readable tree (spec 14 UI-20).
    fn readable(&self, url: &str) -> bool;
    /// Whether a delegated-agent target exists and is visible to this bot (spec 10 CA-17).
    fn visible(&self, workload: &WorkloadId) -> bool;
}

/// The message addresses of one conversation that a reply may target (TR-4, TR-5): user
/// messages and accepted deliveries, never cards, notices, rejected deliveries or unwritten
/// messages.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Addresses(BTreeSet<MessageAddress>);

impl Addresses {
    /// An empty conversation.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a written address.
    pub fn insert(&mut self, address: MessageAddress) {
        self.0.insert(address);
    }

    /// Whether `address` may be a reply target.
    #[must_use]
    pub fn contains(&self, address: &MessageAddress) -> bool {
        self.0.contains(address)
    }
}

/// Counts Unicode scalar values after trimming (TR-4). NFC normalization is pending (spec
/// question SQ-A5 and a dependency request in the lane A progress file).
fn scalars(text: &str) -> usize {
    text.trim().chars().count()
}

fn check_text(field: &'static str, text: &str, bound: usize) -> Result<(), Rejection> {
    let n = scalars(text);
    if n == 0 {
        return Err(reject(field, Rule::Empty));
    }
    if n > bound {
        return Err(reject(field, Rule::TooLong { bound }));
    }
    Ok(())
}

fn check_url(field: &'static str, url: &str, ctx: &impl DeliveryContext) -> Result<(), Rejection> {
    if !scheme_allowed(url) || (url.starts_with("file:") && !ctx.readable(url)) {
        return Err(reject(field, Rule::BadScheme));
    }
    Ok(())
}

fn check_reply(reply: Option<MessageAddress>, known: &Addresses) -> Result<(), Rejection> {
    match reply {
        Some(target) if !known.contains(&target) => {
            Err(reject("reply_to", Rule::UnresolvableTarget))
        }
        _ => Ok(()),
    }
}

fn check_channel(
    channel: Option<DeliveryChannel>,
    ctx: &impl DeliveryContext,
) -> Result<(), Rejection> {
    if channel == Some(DeliveryChannel::Linked) && !ctx.channel_connected() {
        return Err(reject("channel", Rule::NotConnected));
    }
    Ok(())
}

/// Validates a delivery by the TR-4 table and the v1 field rules, naming the first failing
/// field in table order.
///
/// # Errors
///
/// The delivery is rejected.
pub fn validate(
    input: &DeliveryInput,
    ctx: &impl DeliveryContext,
    known: &Addresses,
) -> Result<Delivery, Rejection> {
    let delivery = input.validate()?;
    match &delivery {
        Delivery::Text {
            content,
            images,
            channel,
            reply_to,
        } => {
            check_text("content", content, TEXT_MAX)?;
            for image in images {
                check_url("images.url", &image.url, ctx)?;
                if let Some(alt) = &image.alt {
                    check_text("images.alt", alt, ALT_MAX)?;
                }
            }
            check_reply(*reply_to, known)?;
            check_channel(*channel, ctx)?;
        }
        Delivery::Attachment {
            url,
            alt,
            channel,
            reply_to,
        } => {
            check_url("url", url, ctx)?;
            if let Some(alt) = alt {
                check_text("alt", alt, ALT_MAX)?;
            }
            check_reply(*reply_to, known)?;
            check_channel(*channel, ctx)?;
        }
        Delivery::Widget { widget, reply_to } => {
            check_text("widget.question", &widget.prompt, QUESTION_MAX)?;
            let mut values = HashSet::new();
            for option in &widget.options {
                check_text("widget.options.label", &option.label, OPTION_LABEL_MAX)?;
                check_text("widget.options.value", &option.value, OPTION_VALUE_MAX)?;
                if !values.insert(option.value.trim()) {
                    return Err(reject("widget.options.value", Rule::DuplicateValue));
                }
            }
            if let Some(help) = &widget.help {
                check_text("widget.help", help, HELP_MAX)?;
            }
            check_reply(*reply_to, known)?;
        }
        Delivery::WorkloadRef { workload, reply_to } => {
            if !ctx.visible(workload) {
                return Err(reject("workload", Rule::NotVisible));
            }
            check_reply(*reply_to, known)?;
        }
        Delivery::SecretRequest { secret, reply_to } => {
            check_text("secret.label", &secret.label, usize::MAX)?;
            if secret.check().is_err() {
                return Err(reject(
                    "secret",
                    Rule::TooLong {
                        bound: bot_proto::secret::SECRET_LABEL_MAX,
                    },
                ));
            }
            check_reply(*reply_to, known)?;
        }
    }
    Ok(delivery)
}

/// The per-turn delivery tracker (TR-1, TR-5): collected private text, accepted deliveries,
/// text deliveries, rejections, the reaction flag and the addresses of this turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tracker {
    turn: u64,
    text: String,
    accepted: u32,
    text_deliveries: u32,
    rejected: u32,
    reacted: bool,
}

impl Tracker {
    /// The tracker of turn number `turn` (from 1). Its user message is
    /// `MessageAddress::user(turn)`.
    #[must_use]
    pub const fn new(turn: u64) -> Self {
        Self {
            turn,
            text: String::new(),
            accepted: 0,
            text_deliveries: 0,
            rejected: 0,
            reacted: false,
        }
    }

    /// The user message's address.
    #[must_use]
    pub const fn user_address(&self) -> MessageAddress {
        MessageAddress::user(self.turn)
    }

    /// Collects private model text.
    pub fn collect(&mut self, delta: &str) {
        self.text.push_str(delta);
    }

    /// Counts a delivery whose outcome record is persisted (TR-27) and gives its address.
    pub fn accepted(&mut self, delivery: &Delivery) -> MessageAddress {
        self.accepted = self.accepted.saturating_add(1);
        if matches!(delivery, Delivery::Text { .. }) {
            self.text_deliveries = self.text_deliveries.saturating_add(1);
        }
        MessageAddress {
            turn: self.turn,
            ordinal: self.accepted,
        }
    }

    /// Counts a rejected delivery; the delivery count does not change.
    pub fn rejected(&mut self) {
        self.rejected = self.rejected.saturating_add(1);
    }

    /// Records a reaction.
    pub fn reacted(&mut self) {
        self.reacted = true;
    }

    /// The collected private text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Accepted deliveries.
    #[must_use]
    pub const fn deliveries(&self) -> u32 {
        self.accepted
    }

    /// Accepted text deliveries.
    #[must_use]
    pub const fn text_deliveries(&self) -> u32 {
        self.text_deliveries
    }

    /// Rejected deliveries.
    #[must_use]
    pub const fn rejections(&self) -> u32 {
        self.rejected
    }

    /// Whether a reaction was made.
    #[must_use]
    pub const fn has_reacted(&self) -> bool {
        self.reacted
    }
}

/// A runner reminder (TR-3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reminder {
    /// One per disk-pressure episode.
    DiskPressure,
    /// Several tool calls since the last delivery; once per silent streak.
    SilentStreak,
    /// More than one tool call and no text delivery yet; once per turn.
    Acknowledge,
}

/// Disk-pressure reports from the box or host (spec 15 GW-12; faked until M7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pressure {
    /// Pressure reported.
    Reported,
    /// Pressure cleared.
    Cleared,
}

/// Reminder thresholds (TR-3, limits table; tunable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReminderConfig {
    /// Tool calls since the last delivery for the silent-streak reminder (6).
    pub silent_streak: u32,
    /// The acknowledgement reminder fires after more than this many tool calls (1).
    pub ack_after: u32,
}

impl Default for ReminderConfig {
    fn default() -> Self {
        Self {
            silent_streak: QUIET_TOOL_CALLS,
            ack_after: 1,
        }
    }
}

/// The reminder state of one turn (TR-3). Reminders are stacked around the model executor, so
/// [`Reminders::before_model_call`] yields them outermost last: disk pressure, silent streak,
/// acknowledgement.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reminders {
    config: ReminderConfig,
    tool_calls: u32,
    since_delivery: u32,
    text_delivered: bool,
    streak_reminded: bool,
    ack_reminded: bool,
    pressure: bool,
    episode_reminded: bool,
    last_injected: Vec<Reminder>,
}

impl Reminders {
    /// A turn's reminders with `config`.
    #[must_use]
    pub fn new(config: ReminderConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// A tool call finished.
    pub fn tool_call(&mut self) {
        self.tool_calls = self.tool_calls.saturating_add(1);
        self.since_delivery = self.since_delivery.saturating_add(1);
    }

    /// A delivery was accepted; a text delivery also satisfies the acknowledgement reminder.
    pub fn delivered(&mut self, delivery: &Delivery) {
        self.since_delivery = 0;
        self.streak_reminded = false;
        if matches!(delivery, Delivery::Text { .. }) {
            self.text_delivered = true;
        }
    }

    /// A disk-pressure report.
    pub fn pressure(&mut self, report: Pressure) {
        match report {
            Pressure::Reported if !self.pressure => {
                self.pressure = true;
                self.episode_reminded = false;
            }
            Pressure::Reported => {}
            Pressure::Cleared => self.pressure = false,
        }
    }

    /// The reminders to inject before the next model call. A reminder injected before the
    /// previous call is never injected again back to back.
    pub fn before_model_call(&mut self) -> Vec<Reminder> {
        let mut due = Vec::new();
        if self.pressure && !self.episode_reminded {
            self.episode_reminded = true;
            due.push(Reminder::DiskPressure);
        }
        if self.since_delivery >= self.config.silent_streak && !self.streak_reminded {
            self.streak_reminded = true;
            due.push(Reminder::SilentStreak);
        }
        if self.tool_calls > self.config.ack_after && !self.text_delivered && !self.ack_reminded {
            self.ack_reminded = true;
            due.push(Reminder::Acknowledge);
        }
        due.retain(|r| !self.last_injected.contains(r));
        self.last_injected.clone_from(&due);
        due
    }
}
