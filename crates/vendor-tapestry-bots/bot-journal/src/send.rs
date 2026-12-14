//! The normalised owner send the journal accepts (spec 15 GW-13 Digest).

use bot_proto::ids::MessageAddress;
use bot_proto::send::ForkPoint;

/// An owner send as the journal takes it: every owner-written part except attachments, which
/// arrive with the composer (M3). The acceptance digest covers all of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SendBody {
    /// The text.
    pub text: String,
    /// The rich body, as Markdown. Normalised and redacted like the text.
    pub rich_text: Option<String>,
    /// The message replied to.
    pub reply_to: Option<MessageAddress>,
    /// Where the send forks the conversation.
    pub fork: Option<ForkPoint>,
}

impl SendBody {
    /// A send of plain text.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }
}

impl From<&str> for SendBody {
    fn from(text: &str) -> Self {
        Self::text(text)
    }
}

impl From<&String> for SendBody {
    fn from(text: &String) -> Self {
        Self::text(text.as_str())
    }
}

impl From<String> for SendBody {
    fn from(text: String) -> Self {
        Self::text(text)
    }
}
