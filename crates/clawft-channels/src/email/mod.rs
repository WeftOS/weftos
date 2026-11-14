//! Email channel adapter (IMAP + SMTP).
//!
//! Implements [`ChannelAdapter`](clawft_plugin::traits::ChannelAdapter) for
//! email: IMAP polling inbound, SMTP outbound. Feature-gated behind the
//! `email` feature flag.
//!
//! # Architecture
//!
//! - Polls an IMAP mailbox for new (UNSEEN) messages at a configurable
//!   interval via the `imap` crate (sync client under `spawn_blocking`)
//! - Parses RFC822 with `mailparse` and delivers to the agent pipeline
//!   via `ChannelAdapterHost`
//! - Sends outbound replies via `lettre` (async SMTP, STARTTLS or
//!   implicit TLS)
//! - Only password / `password_env` authentication works. The
//!   `EmailAuth::OAuth2` variant exists in config, but resolving it returns
//!   an error ("OAuth2/XOAUTH2 is not yet implemented"); there is no SASL
//!   XOAUTH2 path in the IMAP or SMTP client
//! - All credentials use [`SecretString`](clawft_types::secret::SecretString)
//!
//! # Modules
//!
//! - [`types`] -- Configuration and message types
//! - [`transport`] -- `ImapBackend` / `SmtpBackend` traits + mocks
//! - [`imap_client`] -- Real IMAP backend
//! - [`smtp_client`] -- Real SMTP backend
//! - [`channel`] -- `ChannelAdapter` trait implementation
//! - [`factory`] -- Factory for creating adapters from JSON config
//!
//! # Status: EXPERIMENTAL, not registered by `weft gateway`
//!
//! This adapter implements the plugin-trait `ChannelAdapter`
//! (`clawft_plugin::traits::ChannelAdapter`), not the `Channel` /
//! `ChannelFactory` pair that `PluginHost` and the gateway use. `weft gateway`
//! (`clawft-cli/src/commands/gateway.rs`) registers only the Telegram, Slack,
//! Discord and web channels, and no crate in the workspace enables this
//! adapter's Cargo feature or constructs it outside its own tests. Wiring it
//! needs a deliberate product decision (config gate, credential handling, a
//! bridge to `Channel`, diff-gate rows). See [`EXPERIMENTAL`].

/// Marks this adapter as experimental: it compiles and is unit-tested against
/// mocks or local sockets, but nothing in the gateway or any other crate
/// registers it.
pub const EXPERIMENTAL: bool = true;

pub mod channel;
pub mod factory;
pub mod imap_client;
pub mod smtp_client;
pub mod transport;
pub mod types;

pub use channel::EmailChannelAdapter;
pub use factory::EmailChannelAdapterFactory;
pub use imap_client::RealImapBackend;
pub use smtp_client::RealSmtpBackend;
pub use transport::{ImapBackend, MockImapBackend, MockSmtpBackend, SmtpBackend};
pub use types::{EmailAdapterConfig, EmailAuth, ParsedEmail, ResolvedCredentials};
