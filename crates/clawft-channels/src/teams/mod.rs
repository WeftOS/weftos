//! Microsoft Teams channel adapter.
//!
//! Feature-gated behind the `teams` feature flag. Bot Framework client
//! credentials OAuth2 against Azure AD, outbound activity POSTs, and an
//! `axum` webhook listener that verifies the inbound RS256 JWT against the
//! Bot Framework JWKS (see [`jwt`]).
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
pub mod jwt;
#[cfg(test)]
pub(crate) mod jwt_tests;
pub mod types;

pub use channel::TeamsChannelAdapter;
