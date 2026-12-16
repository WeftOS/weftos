//! Command line.

use std::path::PathBuf;

use clap::Parser;

use crate::topics;

/// VENTUNO Q XENSIV bridge: MCU (arduino-router) to WeftOS mesh and MQTT.
#[derive(Debug, Parser)]
#[command(name = "weftos-venq-xensiv", version, about)]
pub struct Args {
    /// arduino-router Unix socket.
    #[arg(long, default_value = "/run/arduino-router.sock")]
    pub router_socket: PathBuf,

    /// Kernel daemon socket (default: clawft-rpc's resolution).
    #[arg(long)]
    pub kernel_socket: Option<PathBuf>,

    /// Kernel topic the stamped SenML pack is published to.
    #[arg(long, default_value = topics::DEFAULT_MESH_TOPIC)]
    pub mesh_topic: String,

    /// MQTT broker HOST:PORT (open/anonymous; no credentials are sent).
    #[arg(long, default_value = "192.168.10.2:1883")]
    pub mqtt: String,

    /// Disable the MQTT mirror.
    #[arg(long)]
    pub no_mqtt: bool,

    /// Do not publish to the kernel mesh.
    #[arg(long)]
    pub no_mesh: bool,

    /// Project ULID stamped on every kernel RPC (needed when the daemon is not
    /// bound to a project: ADR-103 D12 scope gate).
    #[arg(long)]
    pub project: Option<String>,

    /// Node name used in MQTT topics and the client id.
    #[arg(long, default_value = "venq")]
    pub node: String,

    /// Router leaf id to mirror (repeatable or comma separated).
    #[arg(long, value_delimiter = ',')]
    pub leaf_id: Vec<String>,

    /// Do not follow any router leaf.
    #[arg(long)]
    pub no_leaf: bool,

    /// Print what would be published as JSON lines; publish nothing.
    #[arg(long)]
    pub dry_run: bool,

    /// Exit after the first valid xensiv pack is handled.
    #[arg(long)]
    pub once: bool,

    /// Seconds between counter log lines (0 disables).
    #[arg(long, default_value_t = 60)]
    pub stats_interval: u64,
}

/// A project id is a 26-character Crockford-base32 ULID (same rule as
/// `clawft_types::project::validate_id`; mirrored here to keep the crate's
/// dependency list unchanged).
pub fn valid_project_id(id: &str) -> bool {
    const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let b = id.as_bytes();
    b.len() == 26 && b[0] <= b'7' && b.iter().all(|c| CROCKFORD.contains(c))
}

/// `--node` is interpolated into MQTT topics and the client id.
pub fn valid_node(n: &str) -> bool {
    !n.is_empty() && n.len() <= 32 && n.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
}

/// Kernel topics: non-empty dot-separated `[a-z0-9_-]` segments, at most 128 bytes.
pub fn valid_mesh_topic(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 128
        && t.split('.').all(|seg| {
            !seg.is_empty() && seg.bytes().all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-'))
        })
}

impl Args {
    /// Leaf ids to follow (default id when none given; none under `--no-leaf`).
    pub fn leaves(&self) -> Vec<String> {
        if self.no_leaf {
            return Vec::new();
        }
        if self.leaf_id.is_empty() {
            return vec![topics::DEFAULT_LEAF_ID.to_string()];
        }
        self.leaf_id.clone()
    }

    /// Check values that are interpolated into topics.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(p) = &self.project
            && !valid_project_id(p)
        {
            return Err(format!("--project `{p}` must be a 26-character ULID (see `weft project list`)"));
        }
        if !valid_node(&self.node) {
            return Err(format!("--node `{}` must be 1-32 characters of [a-z0-9_-]", self.node));
        }
        if !valid_mesh_topic(&self.mesh_topic) {
            return Err(format!(
                "--mesh-topic `{}` must be dot-separated [a-z0-9_-] segments, at most 128 characters",
                self.mesh_topic
            ));
        }
        for id in self.leaves() {
            if !topics::valid_leaf_id(&id) {
                return Err(format!("--leaf-id `{id}` must be [A-Za-z0-9_-]{{1,64}}"));
            }
        }
        if !self.no_mqtt && !self.mqtt.contains(':') {
            return Err(format!("--mqtt `{}` must be HOST:PORT", self.mqtt));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(a: &[&str]) -> Args {
        Args::parse_from(std::iter::once("weftos-venq-xensiv").chain(a.iter().copied()))
    }

    #[test]
    fn defaults() {
        let a = parse(&[]);
        assert_eq!(a.router_socket, PathBuf::from("/run/arduino-router.sock"));
        assert_eq!(a.mesh_topic, "sensor.xensiv.venq");
        assert_eq!(a.mqtt, "192.168.10.2:1883");
        assert_eq!(a.leaves(), vec![topics::DEFAULT_LEAF_ID.to_string()]);
        assert!(a.validate().is_ok());
    }

    #[test]
    fn leaf_ids_repeat_and_comma() {
        let a = parse(&["--leaf-id", "a,b", "--leaf-id", "c"]);
        assert_eq!(a.leaves(), ["a", "b", "c"]);
        assert!(parse(&["--no-leaf"]).leaves().is_empty());
    }

    #[test]
    fn rejects_unsafe_topic_parts() {
        assert!(parse(&["--node", "a/b"]).validate().is_err());
        assert!(parse(&["--leaf-id", "a/#"]).validate().is_err());
        assert!(parse(&["--mqtt", "nohost"]).validate().is_err());
        assert!(parse(&["--mqtt", "nohost", "--no-mqtt"]).validate().is_ok());
    }

    #[test]
    fn project_id_is_a_ulid() {
        assert!(valid_project_id("01J0000000000000000000000A"));
        assert!(!valid_project_id("01J0000000000000000000000"), "25 chars");
        assert!(!valid_project_id("81J0000000000000000000000A"), "first char carries 3 bits");
        assert!(!valid_project_id("01J000000000000000000000IA"), "I is not Crockford");
        assert!(!valid_project_id("01j0000000000000000000000a"), "uppercase only");
        assert!(!valid_project_id("../../../../etc/passwd01"));
        assert!(parse(&["--project", "nope"]).validate().is_err());
        assert!(parse(&["--project", "01J0000000000000000000000A"]).validate().is_ok());
    }

    #[test]
    fn node_is_capped_and_lowercase() {
        assert!(valid_node("venq"));
        assert!(valid_node(&"a".repeat(32)));
        assert!(!valid_node(&"a".repeat(33)));
        assert!(!valid_node("Venq"));
        assert!(!valid_node(""));
        assert!(!valid_node("a.b"));
        assert!(parse(&["--node", &"a".repeat(33)]).validate().is_err());
    }

    #[test]
    fn mesh_topic_is_validated() {
        assert!(valid_mesh_topic("sensor.xensiv.venq"));
        assert!(valid_mesh_topic("a"));
        assert!(valid_mesh_topic(&"a".repeat(128)));
        assert!(!valid_mesh_topic(&"a".repeat(129)));
        for bad in ["", ".a", "a.", "a..b", "a b", "a/b", "A.b", "a.#", "a.é"] {
            assert!(!valid_mesh_topic(bad), "{bad}");
        }
        assert!(parse(&["--mesh-topic", "bad topic"]).validate().is_err());
        assert!(parse(&["--mesh-topic", "ok.topic-1"]).validate().is_ok());
    }
}
