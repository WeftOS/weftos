//! Google Chat channel adapter.
//!
//! Feature-gated behind the `google-chat` feature flag. Real network code:
//! inbound is a Cloud Pub/Sub `:pull` / `:acknowledge` loop, outbound is a
//! `chat.googleapis.com` `spaces/*/messages` POST. Authentication is a
//! pre-issued OAuth2 bearer token read from the environment variable named
//! by `bearer_token_env` on every call. There is no OAuth2 token acquisition
//! or refresh in this crate, and `service_account_key_path` (JWT-signed
//! service-account flow) is accepted in config but ignored.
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
pub mod types;

pub use channel::GoogleChatChannelAdapter;
