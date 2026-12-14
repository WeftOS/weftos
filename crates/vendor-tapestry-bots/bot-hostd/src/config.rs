//! The host configuration file (TOML): data directory, listen port, owner, bots, turn timing
//! and the model source with its role table.
//!
//! The file names ports only, never addresses: the transport binds the IPv4 loopback address
//! and the gateway client dials it, so no configuration can make the host open a socket off
//! the machine (exit criterion 6, GW-1).

use std::fs;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use bot_host::ledger::{DEFAULT_CLOCK_SKEW_MS, MAX_CLOCK_SKEW_MS};
use bot_proto::ids::{AgentId, DurationMs, IdError, PrincipalId};
use bot_proto::turn::STALL_BASE;
use bot_router::roles::{ConfigError, RawConfig, RoleTable};
use serde::Deserialize;

/// Where turns get their model.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModelConfig {
    /// The deterministic script model: each attempt's behavior comes from directives in the
    /// input text and the attempt number (see [`crate::model`]). For harnesses only.
    Script,
    /// The model gateway on loopback, reached through the role table (IR-1, IR-9).
    Gateway {
        /// The gateway's loopback port.
        port: u16,
        /// The role table as the owner writes it.
        roles: RawConfig,
    },
}

/// Turn timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TurnConfig {
    /// The first-token inactivity deadline base, in milliseconds (TR-8a; spec default 150 s).
    #[serde(default = "default_stall_base_ms")]
    pub stall_base_ms: u64,
    /// How often a streaming attempt is polled, in milliseconds.
    #[serde(default = "default_poll_ms")]
    pub poll_ms: u64,
}

const fn default_stall_base_ms() -> u64 {
    STALL_BASE.0
}

const fn default_poll_ms() -> u64 {
    5
}

impl Default for TurnConfig {
    fn default() -> Self {
        Self {
            stall_base_ms: default_stall_base_ms(),
            poll_ms: default_poll_ms(),
        }
    }
}

impl TurnConfig {
    /// The stall deadline base.
    #[must_use]
    pub const fn stall_base(&self) -> DurationMs {
        DurationMs(self.stall_base_ms)
    }
}

/// The event stream's bounds (the pushed `mesh.bot.subscribe`).
///
/// Every value has a default; the bounds exist so tests and unusual hosts can tighten them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventsConfig {
    /// Lines queued per pushed connection before the writer is considered behind.
    #[serde(default = "default_events_queue")]
    pub queue: usize,
    /// Quiet time between heartbeat lines, in milliseconds.
    #[serde(default = "default_heartbeat_ms")]
    pub heartbeat_ms: u64,
    /// How long a full queue may make no progress before the connection is dropped as a slow
    /// consumer, in milliseconds.
    #[serde(default = "default_stall_ms")]
    pub stall_ms: u64,
    /// The most events one pump hands one connection before it looks at the next.
    #[serde(default = "default_batch")]
    pub batch: usize,
}

const fn default_events_queue() -> usize {
    1_024
}

const fn default_heartbeat_ms() -> u64 {
    5_000
}

const fn default_stall_ms() -> u64 {
    5_000
}

const fn default_batch() -> usize {
    256
}

impl Default for EventsConfig {
    fn default() -> Self {
        Self {
            queue: default_events_queue(),
            heartbeat_ms: default_heartbeat_ms(),
            stall_ms: default_stall_ms(),
            batch: default_batch(),
        }
    }
}

impl EventsConfig {
    fn check(&self) -> Result<(), ConfigLoadError> {
        let ok = (1..=65_536).contains(&self.queue)
            && (10..=3_600_000).contains(&self.heartbeat_ms)
            && (10..=3_600_000).contains(&self.stall_ms)
            && (1..=65_536).contains(&self.batch);
        if ok {
            Ok(())
        } else {
            Err(ConfigLoadError::Events)
        }
    }
}

/// The acceptance ledger's tunables.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerOptions {
    /// The clock-skew allowance in milliseconds (GW-5): how much a degraded window is widened,
    /// at both ends, when a nonce's first-send time on the client's clock is compared with it.
    /// Range `0..=600000` (0 to 10 minutes); default 60000 (60 s).
    #[serde(default = "default_clock_skew_ms")]
    pub clock_skew_ms: u64,
}

const fn default_clock_skew_ms() -> u64 {
    DEFAULT_CLOCK_SKEW_MS
}

impl Default for LedgerOptions {
    fn default() -> Self {
        Self {
            clock_skew_ms: default_clock_skew_ms(),
        }
    }
}

impl LedgerOptions {
    fn check(&self) -> Result<(), ConfigLoadError> {
        if self.clock_skew_ms <= MAX_CLOCK_SKEW_MS {
            Ok(())
        } else {
            Err(ConfigLoadError::Ledger)
        }
    }
}

/// The file as written.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    data_dir: PathBuf,
    #[serde(default)]
    key_file: Option<PathBuf>,
    #[serde(default)]
    port: u16,
    owner: String,
    cos: String,
    bots: Vec<String>,
    #[serde(default)]
    turn: TurnConfig,
    #[serde(default)]
    events: EventsConfig,
    #[serde(default)]
    ledger: LedgerOptions,
    model: ModelConfig,
}

/// The loopback address on `port`.
#[must_use]
pub fn loopback(port: u16) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, port))
}

/// A validated host configuration.
#[derive(Debug, Clone)]
pub struct Config {
    /// Where the journals, the lock, the outbox, the ledger state and the token live.
    pub data_dir: PathBuf,
    /// Where the owner and host signing keys live (mode 0600, created on first start). When
    /// absent, `host.keys` in the data directory.
    pub key_file: Option<PathBuf>,
    /// The loopback address the transport binds (port 0 picks a free port).
    pub listen: SocketAddr,
    /// The owner principal.
    pub owner: PrincipalId,
    /// The owner's CoS: the default target of a send.
    pub cos: AgentId,
    /// Every bot this host runs, the CoS included.
    pub bots: Vec<AgentId>,
    /// Turn timing.
    pub turn: TurnConfig,
    /// The event stream's bounds.
    pub events: EventsConfig,
    /// The acceptance ledger's tunables.
    pub ledger: LedgerOptions,
    /// The model source.
    pub model: ModelConfig,
    /// The validated role table, for a gateway model.
    pub roles: Option<RoleTable>,
}

/// Why a configuration was refused.
#[derive(Debug, thiserror::Error)]
pub enum ConfigLoadError {
    /// The file could not be read.
    #[error("cannot read the configuration: {0}")]
    Read(#[from] std::io::Error),
    /// The file is not valid TOML for this schema.
    #[error("invalid configuration: {0}")]
    Parse(#[from] toml::de::Error),
    /// An id is not valid.
    #[error("invalid id: {0}")]
    Id(#[from] IdError),
    /// The CoS is not among the bots, or the bot list is empty or repeats a bot.
    #[error("bad bot list: {0}")]
    Bots(&'static str),
    /// An `[events]` value is outside its range.
    #[error(
        "[events] value out of range: queue 1..=65536, heartbeat_ms and stall_ms 10..=3600000, batch 1..=65536"
    )]
    Events,
    /// A `[ledger]` value is outside its range.
    #[error("[ledger] value out of range: clock_skew_ms 0..=600000")]
    Ledger,
    /// The role table was refused (IR-9, IR-10).
    #[error("role table refused: {0}")]
    Roles(#[from] ConfigError),
}

impl Config {
    /// Reads and validates the file at `path`.
    ///
    /// # Errors
    ///
    /// The [`ConfigLoadError`] that refused it.
    pub fn load(path: &Path) -> Result<Self, ConfigLoadError> {
        Self::parse(&fs::read_to_string(path)?)
    }

    /// Validates configuration text.
    ///
    /// # Errors
    ///
    /// The [`ConfigLoadError`] that refused it.
    pub fn parse(text: &str) -> Result<Self, ConfigLoadError> {
        let raw: RawFile = toml::from_str(text)?;
        let bots = raw
            .bots
            .iter()
            .map(|b| AgentId::new(b.as_str()))
            .collect::<Result<Vec<_>, _>>()?;
        let cos = AgentId::new(raw.cos)?;
        if bots.is_empty() {
            return Err(ConfigLoadError::Bots("no bots"));
        }
        if !bots.contains(&cos) {
            return Err(ConfigLoadError::Bots("the cos is not among the bots"));
        }
        let mut sorted = bots.clone();
        sorted.sort();
        sorted.dedup();
        if sorted.len() != bots.len() {
            return Err(ConfigLoadError::Bots("a bot is listed twice"));
        }
        raw.events.check()?;
        raw.ledger.check()?;
        let roles = match &raw.model {
            ModelConfig::Script => None,
            ModelConfig::Gateway { roles, .. } => Some(RoleTable::try_from(roles)?),
        };
        Ok(Self {
            data_dir: raw.data_dir,
            key_file: raw.key_file,
            listen: loopback(raw.port),
            owner: PrincipalId::new(raw.owner)?,
            cos,
            bots,
            turn: raw.turn,
            events: raw.events,
            ledger: raw.ledger,
            model: raw.model,
            roles,
        })
    }

    /// The gateway's loopback address, for a gateway model.
    #[must_use]
    pub fn gateway(&self) -> Option<SocketAddr> {
        match &self.model {
            ModelConfig::Gateway { port, .. } => Some(loopback(*port)),
            ModelConfig::Script => None,
        }
    }

    /// The single-host lock file (GW-10).
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.data_dir.join("host.lock")
    }

    /// The key file: the configured path, else `host.keys` in the data directory.
    #[must_use]
    pub fn key_path(&self) -> PathBuf {
        self.key_file
            .clone()
            .unwrap_or_else(|| self.data_dir.join("host.keys"))
    }

    /// The writer fence file (the persisted monotonic fence token).
    #[must_use]
    pub fn fence_path(&self) -> PathBuf {
        self.data_dir.join("host.fence")
    }

    /// The journals' host directory.
    #[must_use]
    pub fn journal_dir(&self) -> PathBuf {
        self.data_dir.join("journal")
    }

    /// The delivery outbox directory.
    #[must_use]
    pub fn outbox_dir(&self) -> PathBuf {
        self.data_dir.join("outbox")
    }

    /// The persisted ledger gap state (GW-5).
    #[must_use]
    pub fn ledger_state_path(&self) -> PathBuf {
        self.data_dir.join("ledger-state.json")
    }

    /// The owner's capability token file, written at start (mode 0600).
    #[must_use]
    pub fn token_path(&self) -> PathBuf {
        self.data_dir.join("owner.token")
    }

    /// The signed roster of bots (TS-11).
    #[must_use]
    pub fn roster_path(&self) -> PathBuf {
        self.data_dir.join(bot_host::roster::ROSTER_FILE)
    }

    /// The optional restart-cause marker: `upgrade` or `quiesce` written here before the host
    /// stops makes the next start recover by that cause instead of as a crash (TR-29). The
    /// start consumes it.
    #[must_use]
    pub fn restart_cause_path(&self) -> PathBuf {
        self.data_dir.join("restart-cause")
    }

    /// The file holding the bound transport address, written once listening.
    #[must_use]
    pub fn addr_path(&self) -> PathBuf {
        self.data_dir.join("listen.addr")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"
data_dir = "data"
owner = "owner"
cos = "bot-a"
bots = ["bot-a", "bot-b"]
[model]
kind = "script"
"#;

    #[test]
    fn script_config_loads_and_binds_loopback() {
        let cfg = Config::parse(BASE).expect("loads");
        assert_eq!(cfg.bots.len(), 2);
        assert!(cfg.roles.is_none());
        assert!(cfg.listen.ip().is_loopback());
        assert_eq!(cfg.turn.stall_base(), STALL_BASE);
    }

    #[test]
    fn key_file_defaults_to_the_data_dir_and_can_be_set() {
        let cfg = Config::parse(BASE).expect("loads");
        assert_eq!(cfg.key_path(), PathBuf::from("data").join("host.keys"));
        let text = BASE.replace("owner = ", "key_file = \"keys/h.keys\"\nowner = ");
        let cfg = Config::parse(&text).expect("loads");
        assert_eq!(cfg.key_path(), PathBuf::from("keys/h.keys"));
    }

    #[test]
    fn an_address_field_is_refused() {
        let text = BASE.replace("owner = ", "listen = \"[::]:0\"\nowner = ");
        assert!(matches!(
            Config::parse(&text),
            Err(ConfigLoadError::Parse(_))
        ));
    }

    #[test]
    fn events_bounds_default_and_are_checked() {
        let cfg = Config::parse(BASE).expect("loads");
        assert_eq!(cfg.events, EventsConfig::default());
        let tight = format!("{BASE}\n[events]\nqueue = 4\nheartbeat_ms = 50\n");
        assert_eq!(Config::parse(&tight).expect("loads").events.queue, 4);
        let bad = format!("{BASE}\n[events]\nqueue = 0\n");
        assert!(matches!(Config::parse(&bad), Err(ConfigLoadError::Events)));
    }

    #[test]
    fn clock_skew_defaults_to_60_s_and_is_range_checked() {
        let cfg = Config::parse(BASE).expect("loads");
        assert_eq!(cfg.ledger.clock_skew_ms, 60_000);
        for ok in [0_u64, 1, 600_000] {
            let text = format!("{BASE}\n[ledger]\nclock_skew_ms = {ok}\n");
            assert_eq!(
                Config::parse(&text).expect("loads").ledger.clock_skew_ms,
                ok
            );
        }
        let bad = format!("{BASE}\n[ledger]\nclock_skew_ms = 600001\n");
        assert!(matches!(Config::parse(&bad), Err(ConfigLoadError::Ledger)));
        let unknown = format!("{BASE}\n[ledger]\nskew = 5\n");
        assert!(matches!(
            Config::parse(&unknown),
            Err(ConfigLoadError::Parse(_))
        ));
    }

    #[test]
    fn cos_must_be_a_bot() {
        let text = BASE.replace("cos = \"bot-a\"", "cos = \"bot-z\"");
        assert!(matches!(
            Config::parse(&text),
            Err(ConfigLoadError::Bots(_))
        ));
    }
}
