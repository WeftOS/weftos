//! Deliveries: the only way a bot's words reach the owner (TR-1, TR-4, UI-11).
//!
//! A delivery has exactly one of five types. The wire input is [`DeliveryInput`], a flat
//! record so that a misplaced field can be reported; [`DeliveryInput::validate`] turns it into
//! the strict [`Delivery`] or a [`DeliveryError`] that names the field and the allowed types.

use serde::{Deserialize, Serialize};

use crate::ids::{MessageAddress, WorkloadId};
use crate::secret::SecretRequestData;
use crate::wire_enum;

wire_enum! {
    /// The five delivery types (UI-11).
    pub enum DeliveryKind {
        /// Plain or rich text.
        Text = "text",
        /// A file or link.
        Attachment = "attachment",
        /// A question with 1 to 6 options.
        Widget = "widget",
        /// A reference to delegated work (a workload of kind `agent`), rendered as a card.
        WorkloadRef = "workload_ref",
        /// A request for a secret; the value goes to its destination only (SE-9).
        SecretRequest = "secret_request",
    }
}

wire_enum! {
    /// Where a text or attachment delivery is shown (TR-4). Only those two types may pick a channel.
    pub enum DeliveryChannel {
        /// The app's own chat (the default).
        App = "app",
        /// A connected outside chat channel.
        Linked = "linked",
    }
}

/// Fewest options a widget question may have.
pub const WIDGET_MIN_OPTIONS: usize = 1;
/// Most options a widget question may have.
pub const WIDGET_MAX_OPTIONS: usize = 6;
/// The URL schemes an attachment may use: a local file or https (TR-4, UI-11).
pub const ATTACHMENT_SCHEMES: &[&str] = &["file:", "https:"];

wire_enum! {
    /// Visual emphasis of a widget option.
    pub enum OptionStyle {
        /// The default look.
        Plain = "plain",
        /// The suggested choice.
        Primary = "primary",
        /// A destructive or risky choice.
        Danger = "danger",
    }
}

/// One option of a widget question. The answer carries `value`; the transcript shows `label`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetOption {
    /// Shown to the owner and recorded in the transcript.
    pub label: String,
    /// Returned to the bot when chosen.
    pub value: String,
    /// Optional emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<OptionStyle>,
}

/// A question asked through a widget (spec 14 card table, "widget").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WidgetQuestion {
    /// The question.
    pub prompt: String,
    /// Optional help text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// 1 to 6 options.
    pub options: Vec<WidgetOption>,
    /// Whether a free-text answer is accepted besides the options.
    #[serde(default, skip_serializing_if = "crate::wire::is_false")]
    pub allow_custom: bool,
    /// If set, the card becomes inert and shows as dismissed when the owner sends a newer
    /// message without answering.
    #[serde(default, skip_serializing_if = "crate::wire::is_false")]
    pub dismiss_on_move_on: bool,
}

/// An image reference attached to a text delivery or a bot-to-bot message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageRef {
    /// `file:` or `https:` link.
    pub url: String,
    /// Alt text (clamped to 200 characters for bot-to-bot messages, CA-3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
}

/// The flat wire input of a delivery, as a bot's delivery tool call produces it.
///
/// Exactly one type; every other field must be absent unless its type allows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryInput {
    /// The chosen type.
    #[serde(rename = "type")]
    pub kind: DeliveryKind,
    /// Text only: the words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    /// Text only: images shown with the words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ImageRef>,
    /// Attachment only: the link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Attachment only: alt text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Widget only: the question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub widget: Option<WidgetQuestion>,
    /// Workload reference only: the delegated workload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload: Option<WorkloadId>,
    /// Secret request only: what is asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<SecretRequestData>,
    /// Text and attachment only: where to show it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<DeliveryChannel>,
    /// Any type: the message this replies to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<MessageAddress>,
}

/// A delivery that failed validation. Every variant names the field.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DeliveryError {
    /// A field was set that the chosen type does not allow.
    #[error(
        "field `{field}` is not allowed for type `{given}`; allowed for: {}",
        list(allowed)
    )]
    FieldNotAllowed {
        /// The field.
        field: &'static str,
        /// The chosen type.
        given: DeliveryKind,
        /// The types that allow this field.
        allowed: &'static [DeliveryKind],
    },
    /// A field the chosen type requires was missing or empty.
    #[error("field `{field}` is required for type `{given}`")]
    MissingField {
        /// The field.
        field: &'static str,
        /// The chosen type.
        given: DeliveryKind,
    },
    /// An attachment or image link used a scheme other than `file:` or `https:`.
    #[error("field `{field}` must be a file: or https: link")]
    BadScheme {
        /// The field.
        field: &'static str,
    },
    /// A widget had fewer than 1 or more than 6 options.
    #[error("field `widget.options` has {count} options; allowed 1 to 6")]
    WidgetOptionCount {
        /// How many options were given.
        count: usize,
    },
}

impl DeliveryError {
    /// The field this error is about.
    #[must_use]
    pub const fn field(&self) -> &'static str {
        match self {
            DeliveryError::FieldNotAllowed { field, .. }
            | DeliveryError::MissingField { field, .. }
            | DeliveryError::BadScheme { field } => field,
            DeliveryError::WidgetOptionCount { .. } => "widget.options",
        }
    }
}

fn list(kinds: &[DeliveryKind]) -> String {
    kinds
        .iter()
        .map(|k| k.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which types allow each optional field. `reply_to` is allowed for all types.
pub const FIELD_RULES: &[(&str, &[DeliveryKind])] = &[
    ("content", &[DeliveryKind::Text]),
    ("images", &[DeliveryKind::Text]),
    ("url", &[DeliveryKind::Attachment]),
    ("alt", &[DeliveryKind::Attachment]),
    ("widget", &[DeliveryKind::Widget]),
    ("workload", &[DeliveryKind::WorkloadRef]),
    ("secret", &[DeliveryKind::SecretRequest]),
    ("channel", &[DeliveryKind::Text, DeliveryKind::Attachment]),
];

/// Whether `url` uses an allowed attachment scheme.
#[must_use]
pub fn scheme_allowed(url: &str) -> bool {
    ATTACHMENT_SCHEMES.iter().any(|s| url.starts_with(s))
}

impl DeliveryInput {
    fn present(&self, field: &str) -> bool {
        match field {
            "content" => self.content.is_some(),
            "images" => !self.images.is_empty(),
            "url" => self.url.is_some(),
            "alt" => self.alt.is_some(),
            "widget" => self.widget.is_some(),
            "workload" => self.workload.is_some(),
            "secret" => self.secret.is_some(),
            "channel" => self.channel.is_some(),
            _ => false,
        }
    }

    /// Checks the field rules and builds the strict delivery.
    ///
    /// # Errors
    ///
    /// Returns a [`DeliveryError`] naming the first offending field (in [`FIELD_RULES`] order).
    pub fn validate(&self) -> Result<Delivery, DeliveryError> {
        let given = self.kind;
        for (field, allowed) in FIELD_RULES {
            if self.present(field) && !allowed.contains(&given) {
                return Err(DeliveryError::FieldNotAllowed {
                    field,
                    given,
                    allowed,
                });
            }
        }
        let missing = |field| DeliveryError::MissingField { field, given };
        let reply_to = self.reply_to;
        let delivery = match given {
            DeliveryKind::Text => {
                let content = self
                    .content
                    .clone()
                    .filter(|c| !c.trim().is_empty())
                    .ok_or_else(|| missing("content"))?;
                if self.images.iter().any(|i| !scheme_allowed(&i.url)) {
                    return Err(DeliveryError::BadScheme {
                        field: "images.url",
                    });
                }
                Delivery::Text {
                    content,
                    images: self.images.clone(),
                    channel: self.channel,
                    reply_to,
                }
            }
            DeliveryKind::Attachment => {
                let url = self.url.clone().ok_or_else(|| missing("url"))?;
                if !scheme_allowed(&url) {
                    return Err(DeliveryError::BadScheme { field: "url" });
                }
                Delivery::Attachment {
                    url,
                    alt: self.alt.clone(),
                    channel: self.channel,
                    reply_to,
                }
            }
            DeliveryKind::Widget => {
                let widget = self.widget.clone().ok_or_else(|| missing("widget"))?;
                let count = widget.options.len();
                if !(WIDGET_MIN_OPTIONS..=WIDGET_MAX_OPTIONS).contains(&count) {
                    return Err(DeliveryError::WidgetOptionCount { count });
                }
                Delivery::Widget { widget, reply_to }
            }
            DeliveryKind::WorkloadRef => Delivery::WorkloadRef {
                workload: self.workload.clone().ok_or_else(|| missing("workload"))?,
                reply_to,
            },
            DeliveryKind::SecretRequest => Delivery::SecretRequest {
                secret: self.secret.clone().ok_or_else(|| missing("secret"))?,
                reply_to,
            },
        };
        Ok(delivery)
    }
}

/// A validated delivery: exactly one of the five types with only its own fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Delivery {
    /// Text, optionally with images and routed to a linked channel.
    Text {
        /// The words; never empty.
        content: String,
        /// Images shown with the words.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImageRef>,
        /// Where to show it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<DeliveryChannel>,
        /// The message this replies to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageAddress>,
    },
    /// A file or link.
    Attachment {
        /// `file:` or `https:` link.
        url: String,
        /// Alt text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alt: Option<String>,
        /// Where to show it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<DeliveryChannel>,
        /// The message this replies to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageAddress>,
    },
    /// A question card.
    Widget {
        /// The question.
        widget: WidgetQuestion,
        /// The message this replies to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageAddress>,
    },
    /// A reference to delegated work, rendered as the workload card.
    WorkloadRef {
        /// The workload.
        workload: WorkloadId,
        /// The message this replies to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageAddress>,
    },
    /// A secret request card.
    SecretRequest {
        /// What is asked for; never a value.
        secret: SecretRequestData,
        /// The message this replies to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<MessageAddress>,
    },
}

impl Delivery {
    /// The type of this delivery.
    #[must_use]
    pub const fn kind(&self) -> DeliveryKind {
        match self {
            Delivery::Text { .. } => DeliveryKind::Text,
            Delivery::Attachment { .. } => DeliveryKind::Attachment,
            Delivery::Widget { .. } => DeliveryKind::Widget,
            Delivery::WorkloadRef { .. } => DeliveryKind::WorkloadRef,
            Delivery::SecretRequest { .. } => DeliveryKind::SecretRequest,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(content: &str) -> DeliveryInput {
        DeliveryInput {
            kind: DeliveryKind::Text,
            content: Some(content.to_owned()),
            images: Vec::new(),
            url: None,
            alt: None,
            widget: None,
            workload: None,
            secret: None,
            channel: None,
            reply_to: None,
        }
    }

    #[test]
    fn misplaced_field_names_field_and_allowed_types() {
        let mut d = text("hi");
        d.url = Some("https://example.invalid/a".to_owned());
        let err = d.validate().expect_err("url on text");
        assert_eq!(err.field(), "url");
        assert!(err.to_string().contains("allowed for: attachment"), "{err}");
    }

    #[test]
    fn channel_is_only_for_text_and_attachment() {
        let mut d = text("hi");
        d.channel = Some(DeliveryChannel::Linked);
        assert!(d.validate().is_ok());
        let mut w = text("x");
        w.kind = DeliveryKind::WorkloadRef;
        w.content = None;
        w.workload = Some(WorkloadId::new("wl-1").expect("id"));
        w.channel = Some(DeliveryChannel::App);
        assert_eq!(w.validate().expect_err("channel").field(), "channel");
    }

    #[test]
    fn empty_text_is_missing_content() {
        assert_eq!(text("  ").validate().expect_err("empty").field(), "content");
    }
}
