//! REST + WebSocket API for the ClawFT web dashboard.
//!
//! Provides HTTP endpoints for agent management, session browsing,
//! tool inspection, and real-time WebSocket events.

pub mod auth;
pub mod bridge;
pub mod broadcaster;
pub mod channels_api;
pub mod chat;
pub mod config_api;
pub mod console;
pub mod cron_api;
pub mod daemon_facade;
pub mod delegation;
pub mod handlers;
pub mod health;
pub mod http_facade_api;
pub mod mcp_mount;
pub mod openapi;
pub mod memory_api;
pub mod middleware;
pub mod monitoring;
pub mod playground;
pub mod projects_api;
pub mod skills;
pub mod voice_api;
pub mod voice_status;
pub mod ws;

use std::sync::Arc;

use axum::Router;
use tower_http::trace::TraceLayer;

pub use daemon_facade::DaemonKernelFacade;
pub use http_facade_api::{InMemoryKernelFacade, KernelFacadeBackend};
pub use voice_status::{
    VoicePipelineUpdate, VoiceStatusEvent, VoiceStatusHub, VOICE_STATUS_TOPIC,
};

/// Shared state accessible by all API handlers.
#[derive(Clone)]
pub struct ApiState {
    /// Tool registry access.
    pub tools: Arc<dyn ToolRegistryAccess>,
    /// Session manager access.
    pub sessions: Arc<dyn SessionAccess>,
    /// Agent registry access.
    pub agents: Arc<dyn AgentAccess>,
    /// Message bus for WebSocket broadcasting.
    pub bus: Arc<dyn BusAccess>,
    /// Bearer-token validator (the daemon in production; see [`auth`]).
    pub auth: Arc<dyn auth::TokenValidator>,
    /// Skills access.
    pub skills: Arc<dyn SkillAccess>,
    /// Memory access.
    pub memory: Arc<dyn MemoryAccess>,
    /// Config access.
    pub config: Arc<dyn ConfigAccess>,
    /// Channel status access.
    pub channels: Arc<dyn ChannelAccess>,
    /// Voice configuration access.
    pub voice: Arc<dyn VoiceAccess>,
    /// Topic-based broadcaster for real-time WebSocket events.
    pub broadcaster: Arc<broadcaster::TopicBroadcaster>,
    /// WeftOS kernel HTTP facade backend (WEFT-122).
    ///
    /// Drives the chain/vectors/ecc RPC routes, `/events` SSE
    /// (`poll_events`), and `/custody/witness`.
    pub kernel_facade: Arc<dyn KernelFacadeBackend>,
    /// WEFT-40: shared last-N pipeline routing decision history.
    ///
    /// Same `Arc` as `PipelineRegistry::decision_history` so
    /// `GET /api/admin/routing/decisions` reflects live traffic.
    /// Empty ring when the API runs without a pipeline (tests/stubs).
    pub routing_history: Arc<clawft_core::pipeline::decision_history::RoutingDecisionHistory>,
    /// WEFT-48/49: pipeline sliding-window rate limiter for admin metrics
    /// and LRU flush (`GET|POST /api/admin/rate-limiter`).
    ///
    /// Prefer the same `Arc` used by `TieredRouter` when tiered routing is
    /// active so admin metrics reflect live traffic. Fresh instance when
    /// the API runs without a shared limiter (tests/stubs/static mode).
    pub rate_limiter: Arc<clawft_core::pipeline::rate_limiter::RateLimiter>,
    /// Cache for the expensive parts of the tokened `/api/health` view.
    pub health_cache: Arc<health::HealthCache>,
    /// MCP shell served at `POST /mcp`; `None` leaves the route unmounted.
    pub mcp: Option<Arc<mcp_mount::McpMount>>,
}

/// Trait for tool registry access (decouples API from Platform generics).
pub trait ToolRegistryAccess: Send + Sync {
    /// List all registered tools.
    fn list_tools(&self) -> Vec<ToolInfo>;
    /// Get the JSON schema for a named tool.
    fn tool_schema(&self, name: &str) -> Option<serde_json::Value>;
}

/// Summary info for a registered tool.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub description: String,
}

/// Trait for session access.
pub trait SessionAccess: Send + Sync {
    /// List all active sessions.
    fn list_sessions(&self) -> Vec<SessionInfo>;
    /// Get details of a specific session.
    fn get_session(&self, key: &str) -> Option<SessionDetail>;
    /// Delete a session by key. Returns true if it existed.
    fn delete_session(&self, key: &str) -> bool;
}

/// Summary info for a session.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionInfo {
    pub key: String,
    pub message_count: usize,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

/// Full detail for a session, including message history.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SessionDetail {
    pub key: String,
    pub messages: Vec<serde_json::Value>,
}

/// Trait for agent registry access.
pub trait AgentAccess: Send + Sync {
    /// List all registered agents.
    fn list_agents(&self) -> Vec<AgentInfo>;
    /// Get details for a specific agent by name.
    fn get_agent(&self, name: &str) -> Option<AgentInfo>;
}

/// Summary info for a registered agent.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AgentInfo {
    pub name: String,
    pub description: String,
    pub model: String,
    pub skills: Vec<String>,
}

/// Trait for message bus access (used by WebSocket broadcasting).
pub trait BusAccess: Send + Sync {
    /// Send a message to a specific channel and chat.
    fn send_message(&self, channel: &str, chat_id: &str, content: &str);
}

/// Trait for skills access.
pub trait SkillAccess: Send + Sync {
    /// List all installed skills.
    fn list_skills(&self) -> Vec<SkillInfo>;
    /// Install a skill by registry ID.
    fn install_skill(&self, id: &str) -> Result<(), String>;
    /// Uninstall a skill by name.
    fn uninstall_skill(&self, name: &str) -> Result<(), String>;
}

/// Summary info for an installed skill.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub description: String,
    pub version: String,
    pub user_invocable: bool,
}

/// Trait for memory access.
pub trait MemoryAccess: Send + Sync {
    /// List all memory entries.
    fn list_entries(&self) -> Vec<MemoryEntryInfo>;
    /// Search memory entries by query.
    fn search(&self, query: &str, max_results: usize) -> Vec<MemoryEntryInfo>;
    /// Store a new memory entry.
    fn store(
        &self,
        key: &str,
        value: &str,
        namespace: &str,
        tags: &[String],
    ) -> Result<MemoryEntryInfo, String>;
    /// Delete a memory entry by key.
    fn delete(&self, key: &str) -> bool;
}

/// Info for a memory entry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MemoryEntryInfo {
    pub key: String,
    pub value: String,
    pub namespace: String,
    pub tags: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub similarity: Option<f64>,
}

/// Trait for config access.
pub trait ConfigAccess: Send + Sync {
    /// Get the current configuration as a JSON value.
    fn get_config(&self) -> serde_json::Value;
    /// Save a new configuration.
    fn save_config(&self, config: serde_json::Value) -> Result<(), String>;
}

/// Trait for channel status access.
pub trait ChannelAccess: Send + Sync {
    /// List all channel statuses.
    fn list_channels(&self) -> Vec<ChannelStatusInfo>;
}

/// Status info for a channel.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChannelStatusInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub channel_type: String,
    pub status: String,
    pub message_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_activity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub routes_to: Option<String>,
}

/// Trait for voice pipeline access.
pub trait VoiceAccess: Send + Sync {
    /// Get the current voice pipeline status.
    fn get_status(&self) -> VoiceStatusInfo;
    /// Get the current voice settings.
    fn get_settings(&self) -> VoiceSettingsInfo;
    /// Update voice settings (partial merge).
    fn update_settings(&self, update: VoiceSettingsUpdate) -> Result<(), String>;
    /// Get TTS configuration for the cloud TTS proxy.
    fn get_tts_config(&self) -> TtsProviderInfo;
    /// Update runtime pipeline state and publish on [`VOICE_STATUS_TOPIC`] (WEFT-218).
    ///
    /// Default is a no-op that returns the current status — stubs/tests that
    /// do not wire a broadcaster can leave this unimplemented.
    fn update_pipeline_state(
        &self,
        update: VoicePipelineUpdate,
    ) -> Result<VoiceStatusInfo, String> {
        let _ = update;
        Ok(self.get_status())
    }
}

/// TTS provider configuration exposed to the API layer.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct TtsProviderInfo {
    /// Provider name: `"local"` (default), `"local-stub"`, `"browser"`,
    /// `"openai"`, or `"elevenlabs"` (WEFT-238).
    pub provider: String,
    /// Model identifier (e.g. "tts-1", "tts-1-hd").
    pub model: String,
    /// Voice ID (e.g. "alloy", "nova", "shimmer").
    pub voice: String,
    /// Speaking speed (0.25 - 4.0).
    pub speed: f32,
    /// API key for the TTS provider (empty for local / browser).
    #[serde(skip_serializing)]
    pub api_key: String,
    /// Optional base URL override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub api_base: Option<String>,
}

impl std::fmt::Debug for TtsProviderInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsProviderInfo")
            .field("provider", &self.provider)
            .field("model", &self.model)
            .field("voice", &self.voice)
            .field("speed", &self.speed)
            .field("api_key", &"[REDACTED]")
            .field("api_base", &self.api_base)
            .finish()
    }
}

/// Voice pipeline status info.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VoiceStatusInfo {
    pub state: String,
    #[serde(rename = "talkModeActive")]
    pub talk_mode_active: bool,
    #[serde(rename = "wakeWordEnabled")]
    pub wake_word_enabled: bool,
}

/// Voice settings matching the UI's VoiceSettingsData.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VoiceSettingsInfo {
    pub enabled: bool,
    #[serde(rename = "wakeWordEnabled")]
    pub wake_word_enabled: bool,
    pub language: String,
    #[serde(rename = "echoCancel")]
    pub echo_cancel: bool,
    #[serde(rename = "noiseSuppression")]
    pub noise_suppression: bool,
    #[serde(rename = "pushToTalk")]
    pub push_to_talk: bool,
}

/// Partial update for voice settings.
#[derive(Debug, Clone, serde::Deserialize)]
pub struct VoiceSettingsUpdate {
    pub enabled: Option<bool>,
    #[serde(rename = "wakeWordEnabled")]
    pub wake_word_enabled: Option<bool>,
    pub language: Option<String>,
    #[serde(rename = "echoCancel")]
    pub echo_cancel: Option<bool>,
    #[serde(rename = "noiseSuppression")]
    pub noise_suppression: Option<bool>,
    #[serde(rename = "pushToTalk")]
    pub push_to_talk: Option<bool>,
}

/// Start the API server on the given listener with graceful shutdown.
///
/// This is a convenience wrapper around `axum::serve` that keeps the
/// axum dependency confined to clawft-services.
///
/// When `static_dir` is `Some`, the built frontend in that directory will
/// be served as an SPA fallback (any path not matched by `/api` or `/ws`
/// returns the static file or `index.html`).
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: ApiState,
    cors_origins: &[String],
    static_dir: Option<&str>,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_with(listener, state, cors_origins, static_dir, console::ConsoleOptions::default(), shutdown)
        .await
}

/// [`serve`] plus the project console options (`/console/` static files and
/// the tailnet-identity token route).
pub async fn serve_with(
    listener: tokio::net::TcpListener,
    state: ApiState,
    cors_origins: &[String],
    static_dir: Option<&str>,
    console: console::ConsoleOptions,
    shutdown: impl std::future::Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    let mut router = build_router_with(state, cors_origins, static_dir, console)
        .map_err(std::io::Error::other)?;
    // Loopback binds are exposed to DNS rebinding; pin the Host header.
    if listener.local_addr().is_ok_and(|a| a.ip().is_loopback()) {
        router = router.layer(axum::middleware::from_fn(middleware::host_guard_middleware));
    }
    // `into_make_service_with_connect_info::<SocketAddr>()` makes
    // `ConnectInfo<SocketAddr>` available to handlers and middleware
    // (used by the per-IP rate limiter in `middleware::rate_limit_middleware`).
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown)
    .await
}

/// Build the API router with all routes.
///
/// Layered, in outermost-to-innermost order:
///   1. CSP headers on every response.
///   2. CORS (deny-by-default).
///   3. Trace.
///   4. Per-IP per-endpoint rate limit.
///   5. Bearer-token auth gate (route-scoped on `/api/*` and `/ws`).
///
/// When `static_dir` is provided, a [`tower_http::services::ServeDir`]
/// fallback is added so that the built frontend is served for any path
/// not matched by the API or WebSocket routes.
pub fn build_router(state: ApiState, cors_origins: &[String], static_dir: Option<&str>) -> Router {
    build_router_with(state, cors_origins, static_dir, console::ConsoleOptions::default())
        .expect("default console options are valid")
}

/// [`build_router`] with the project console options. Errors only on an
/// invalid `consoleConnectSrc` origin or an unusable console CSP.
pub fn build_router_with(
    state: ApiState,
    cors_origins: &[String],
    static_dir: Option<&str>,
    console: console::ConsoleOptions,
) -> Result<Router, String> {
    health::mark_start();
    let cors = middleware::build_cors_layer(cors_origins);
    let rate_limit_state = Arc::new(middleware::RateLimitState::new());

    // Auth-gated `/api/*` nest.
    let api_router = handlers::api_routes().route_layer(axum::middleware::from_fn_with_state(
        state.clone(),
        auth::auth_middleware,
    ));

    // Auth-gated `/ws` route (Bearer header OR `?token=` query param).
    let ws_router = Router::new()
        .route("/ws", axum::routing::get(ws::ws_handler))
        .route_layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::ws_auth_middleware,
        ));

    // WEFT-122: top-level kernel facade routes (SSE `/events`, witness).
    // Auth-gated with the same Bearer middleware as `/api/*`.
    let facade_top = http_facade_api::kernel_facade_top_routes().route_layer(
        axum::middleware::from_fn_with_state(state.clone(), auth::auth_middleware),
    );

    let mut router = Router::new()
        .nest("/api", api_router)
        .merge(ws_router)
        .merge(facade_top);

    // ADR-102 D2: MCP at `/mcp`, same daemon-token auth as `/api/*`.
    if state.mcp.is_some() {
        router = router.merge(mcp_mount::mcp_routes().route_layer(
            axum::middleware::from_fn_with_state(state.clone(), auth::auth_middleware),
        ));
    }

    // The project console: static files under `/console/` and, when
    // tailnet identity is on, the unauthenticated-by-bearer token mint.
    if let Some(dir) = console.static_dir.as_deref() {
        let csp = console::console_csp(&console.connect_src)?;
        router = router.merge(console::console_static_router(dir, &csp)?);
    }
    if let Some(mint) = console.tailnet {
        router = router.merge(console::token_route(mint));
    }

    // Serve built UI as SPA fallback when a static directory is provided.
    if let Some(dir) = static_dir {
        use tower_http::services::ServeDir;
        // ADR-102 D2: the playground page; public HTML, token-gated data calls.
        router = router.merge(playground::playground_routes(dir));
        router = router.fallback_service(ServeDir::new(dir).append_index_html_on_directories(true));
    }

    Ok(router
        // Rate limit before auth so 429 doesn't expose token validity.
        .layer(axum::middleware::from_fn_with_state(
            rate_limit_state,
            middleware::rate_limit_middleware,
        ))
        .layer(TraceLayer::new_for_http().make_span_with(request_span))
        .layer(cors)
        // CSP outermost so every response (including 401/429/static)
        // carries the header.
        .layer(axum::middleware::from_fn(middleware::csp_middleware))
        .with_state(state))
}

/// Span for one request. It records the method and the path only: the full
/// URI can carry `?token=` on `/ws`, and a secret must not reach the logs.
fn request_span(req: &axum::http::Request<axum::body::Body>) -> tracing::Span {
    tracing::info_span!("request", method = %req.method(), path = %req.uri().path())
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn debug_redacts_secret() {
        let t = TtsProviderInfo {
            provider: "openai".into(),
            model: "m".into(),
            voice: "v".into(),
            speed: 1.0,
            api_key: "SECRET-VALUE".into(),
            api_base: None,
        };
        let out = format!("{t:?}");
        assert!(!out.contains("SECRET-VALUE"), "leaked: {out}");
        assert!(out.contains("[REDACTED]"), "no marker: {out}");
    }
}

#[cfg(test)]
mod span_tests {
    use super::request_span;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing::span::{Attributes, Id, Record};
    use tracing::{Event, Metadata, Subscriber};

    /// Collects every recorded field value of every span it sees.
    struct Capture(Arc<Mutex<String>>);

    struct Out<'a>(&'a mut String);
    impl Visit for Out<'_> {
        fn record_debug(&mut self, f: &Field, v: &dyn std::fmt::Debug) {
            self.0.push_str(&format!("{}={v:?};", f.name()));
        }
    }

    impl Subscriber for Capture {
        fn enabled(&self, _: &Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, a: &Attributes<'_>) -> Id {
            a.record(&mut Out(&mut self.0.lock().unwrap()));
            Id::from_u64(1)
        }
        fn record(&self, _: &Id, _: &Record<'_>) {}
        fn record_follows_from(&self, _: &Id, _: &Id) {}
        fn event(&self, _: &Event<'_>) {}
        fn enter(&self, _: &Id) {}
        fn exit(&self, _: &Id) {}
    }

    #[test]
    fn request_span_has_the_path_but_never_the_query() {
        let seen = Arc::new(Mutex::new(String::new()));
        let req = axum::http::Request::builder()
            .method("GET")
            .uri("/ws?token=wft_supersecret&x=1")
            .body(axum::body::Body::empty())
            .unwrap();
        tracing::subscriber::with_default(Capture(seen.clone()), || {
            let _ = request_span(&req);
        });
        let out = seen.lock().unwrap().clone();
        assert!(out.contains("/ws"), "{out}");
        assert!(!out.contains("wft_supersecret") && !out.contains("token"), "{out}");
    }
}
