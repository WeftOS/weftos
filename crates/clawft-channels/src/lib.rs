//! Channel plugin system for clawft.
//!
//! Provides the trait-based plugin architecture for chat channels.
//! Each channel (Telegram, Slack, Discord, etc.) implements the [`Channel`]
//! trait and is registered via a [`ChannelFactory`]. The [`PluginHost`]
//! manages channel lifecycle (registration, start, stop) and routes
//! outbound messages to the appropriate channel.
//!
//! # Architecture
//!
//! ```text
//! ChannelFactory ──build()──> Arc<dyn Channel>
//!                                 │
//!                     PluginHost.init_channel()
//!                                 │
//!                     PluginHost.start_channel()
//!                           │           │
//!                   CancellationToken   Arc<dyn ChannelHost>
//!                           │           │
//!                     Channel::start(host, cancel)
//! ```
//!
//! # Supported vs experimental channels
//!
//! `weft gateway` registers Telegram, Slack, Discord and the in-process
//! web channel. The `email`, `whatsapp`, `signal`, `matrix`, `irc`,
//! `google_chat` and `teams` modules are **experimental** adapters: each
//! sits behind its own Cargo feature, implements the plugin-trait
//! `clawft_plugin::traits::ChannelAdapter` (not [`Channel`]), exports
//! `EXPERIMENTAL: bool = true`, and has no caller outside its own tests.
//!
//! # Error handling
//!
//! Channel operations return [`ChannelError`](clawft_types::error::ChannelError)
//! from the `clawft-types` crate. This crate re-exports it for convenience.

pub mod discord;
#[cfg(feature = "email")]
pub mod email;
#[cfg(feature = "google-chat")]
pub mod google_chat;
pub mod host;
#[cfg(feature = "irc")]
pub mod irc;
#[cfg(feature = "matrix")]
pub mod matrix;
pub mod plugin_host;
#[cfg(feature = "signal")]
pub mod signal;
pub mod slack;
#[cfg(feature = "teams")]
pub mod teams;
pub mod telegram;
pub mod traits;
#[cfg(feature = "voice")]
pub mod voice;
pub mod web;
#[cfg(feature = "whatsapp")]
pub mod whatsapp;

pub use host::PluginHost;
pub use traits::*;

// Re-export the canonical error type so callers do not need to depend
// on clawft-types directly for channel errors.
pub use clawft_types::error::ChannelError;

#[cfg(test)]
mod experimental_tests {
    /// Every experimental adapter that is compiled in must say so. Run with
    /// `--features email,whatsapp,signal,matrix,google-chat,irc,teams` to
    /// cover all seven; each is skipped when its feature is off.
    #[test]
    fn unwired_adapters_are_marked_experimental() {
        #[allow(unused_mut)]
        let mut marked: Vec<(&str, bool)> = Vec::new();
        #[cfg(feature = "email")]
        marked.push(("email", crate::email::EXPERIMENTAL));
        #[cfg(feature = "whatsapp")]
        marked.push(("whatsapp", crate::whatsapp::EXPERIMENTAL));
        #[cfg(feature = "signal")]
        marked.push(("signal", crate::signal::EXPERIMENTAL));
        #[cfg(feature = "matrix")]
        marked.push(("matrix", crate::matrix::EXPERIMENTAL));
        #[cfg(feature = "google-chat")]
        marked.push(("google_chat", crate::google_chat::EXPERIMENTAL));
        #[cfg(feature = "irc")]
        marked.push(("irc", crate::irc::EXPERIMENTAL));
        #[cfg(feature = "teams")]
        marked.push(("teams", crate::teams::EXPERIMENTAL));
        for (name, flag) in marked {
            assert!(flag, "{name} adapter must stay marked EXPERIMENTAL until it is wired");
        }
    }
}
