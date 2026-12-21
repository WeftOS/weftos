//! `weaver bot`: mesh bots, Phase A (`docs/grok-build-fork/phase-a-design.md`).
//!
//! - `start <uri> --definition D [--node N] [--grant cap[=auto|go]]...` (Admin)
//! - `stop <uri> [--node N]` (Admin)
//! - `list [--node N | --mesh] [--json]`
//! - `lookup <uri> [--json]`
//! - `owner-key <path> [--install]`: create (0600) or load an owner approver key
//!   and print its public half as an `approvers.json` entry, or with
//!   `--install` add it to the owner-only approvers directory (0700, file
//!   0600, outside the runtime dir). The seed is never printed.
//! - `defer-decide --conv C --defer D --decision allow|deny|cancel
//!   [--tool T --args A --approver-key PATH]`: answer a governance Defer,
//!   signing an `allow` with the owner key when one is given.

use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use crate::protocol;

/// Mesh bot subcommand.
#[derive(Parser)]
#[command(about = "Mesh bots: start, stop and list bots across the mesh; owner approvals")]
pub struct BotArgs {
    #[command(subcommand)]
    pub action: BotAction,
}

/// Mesh bot subcommands.
#[derive(Subcommand)]
pub enum BotAction {
    /// Start a bot (here, or on `--node`) with a grant set.
    Start {
        /// Bot URI, `weftos://mesh.bot.<name>`.
        uri: String,
        /// Agent definition id.
        #[arg(long)]
        definition: String,
        /// Start it on this peer (mesh node id).
        #[arg(long)]
        node: Option<String>,
        /// A grant, `capability` or `capability=go` (repeatable).
        #[arg(long = "grant")]
        grants: Vec<String>,
    },
    /// Stop a bot.
    Stop {
        /// Bot URI.
        uri: String,
        /// The peer it runs on (mesh node id).
        #[arg(long)]
        node: Option<String>,
    },
    /// List bots on this node, one peer, or the whole mesh.
    List {
        /// Ask this peer.
        #[arg(long, conflicts_with = "mesh")]
        node: Option<String>,
        /// Ask this node and every known peer.
        #[arg(long)]
        mesh: bool,
        /// Print the raw JSON.
        #[arg(long)]
        json: bool,
    },
    /// One bot on this node.
    Lookup {
        /// Bot URI.
        uri: String,
    },
    /// Create or load an owner approver key (0600); print its approvers.json entry or install it.
    OwnerKey {
        /// Key file path (created if absent).
        path: PathBuf,
        /// Label for the entry.
        #[arg(long, default_value = "owner")]
        label: String,
        /// Add the entry to the owner-only approvers directory
        /// (`$WEFTOS_APPROVERS_DIR`, else `~/.weftos/approvers`) instead of printing it.
        #[arg(long)]
        install: bool,
    },
    /// Answer a governance Defer; an `allow` is signed with `--approver-key`.
    DeferDecide {
        /// Conversation id.
        #[arg(long)]
        conv: String,
        /// Defer id.
        #[arg(long)]
        defer: String,
        /// allow | deny | cancel.
        #[arg(long)]
        decision: String,
        /// Tool the gate deferred (part of the signed object).
        #[arg(long, default_value = "")]
        tool: String,
        /// Argument preview the gate deferred (part of the signed object).
        #[arg(long, default_value = "")]
        args: String,
        /// Owner key file to sign an `allow` with.
        #[arg(long)]
        approver_key: Option<PathBuf>,
    },
}

/// Parse `cap` or `cap=auto|go`.
pub fn parse_grant(s: &str) -> anyhow::Result<Value> {
    let (cap, class) = match s.split_once('=') {
        Some((c, k)) => (c, k),
        None => (s, "auto"),
    };
    if !matches!(class, "auto" | "go") {
        anyhow::bail!("grant class must be auto or go, not {class:?}");
    }
    clawft_types::mesh_bot::validate_capability(cap)?;
    Ok(json!({ "capability": cap, "class": class }))
}

fn load_owner_key(path: &Path) -> anyhow::Result<ed25519_dalek::SigningKey> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let file = path
        .file_name()
        .and_then(|f| f.to_str())
        .ok_or_else(|| anyhow::anyhow!("bad key path"))?;
    Ok(clawft_kernel::load_or_generate_key_file(dir, file)?)
}

/// The `approvers.json` entry for a public key (no secret).
pub fn approver_entry(pk: &[u8; 32], label: &str) -> Value {
    let set = clawft_types::mesh_bot::ApproverSet::from_keys(&[(*pk, label)]);
    serde_json::to_value(set).unwrap_or_default()
}

/// Add the owner key `pk` to the approvers file in `dir` (created 0700, file
/// 0600), keeping any keys already there.
pub fn install_owner_entry(dir: &Path, pk: &[u8; 32], label: &str) -> anyhow::Result<PathBuf> {
    let set = clawft_types::mesh_bot::ApproverSet::from_keys(&[(*pk, label)]);
    Ok(clawft_kernel::mesh_bot::install_approvers(dir, &set)?)
}

fn nonce() -> String {
    use rand::RngCore;
    let mut b = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut b);
    clawft_types::project::canon::hex_encode(&b)
}

async fn call(method: &str, params: Value) -> anyhow::Result<Value> {
    let mut client = clawft_rpc::connect_or_bail().await?;
    let resp = client
        .call(protocol::Request::with_params(method, params))
        .await?;
    if !resp.ok {
        anyhow::bail!(resp.error.unwrap_or_else(|| "unknown error".into()));
    }
    Ok(resp.result.unwrap_or_default())
}

fn with_node(mut v: Value, node: &Option<String>) -> Value {
    if let Some(n) = node {
        v["node"] = json!(n);
    }
    v
}

/// The listing as lines.
pub fn render_list(v: &Value) -> String {
    let mut out = String::new();
    if let Some(nodes) = v["nodes"].as_array() {
        for n in nodes {
            let state = if n["reachable"] == true {
                "reachable".to_string()
            } else {
                format!("UNREACHABLE: {}", n["error"].as_str().unwrap_or("?"))
            };
            out += &format!(
                "node {}  {}  (as of {})\n",
                n["node_id"].as_str().unwrap_or("?"),
                state,
                n["fetched_at"].as_str().unwrap_or("?")
            );
        }
    }
    let bots = v["bots"].as_array().cloned().unwrap_or_default();
    if bots.is_empty() {
        out += "no bots\n";
    }
    for b in bots {
        let s = |k: &str| b[k].as_str().unwrap_or("-").to_owned();
        out += &format!(
            "{}  {}  node={} def={} pid={} key={} grants={}\n",
            s("uri"),
            s("state"),
            s("node_id"),
            s("definition"),
            b["pid"],
            s("key_id"),
            b["grants"].as_array().map_or(0, Vec::len),
        );
    }
    if let Some(c) = v["conflicts"].as_array().filter(|c| !c.is_empty()) {
        out += &format!("CONFLICT: claimed by more than one node: {c:?}\n");
    }
    out
}

/// Run the bot subcommand.
pub async fn run(args: BotArgs) -> anyhow::Result<()> {
    match args.action {
        BotAction::Start {
            uri,
            definition,
            node,
            grants,
        } => {
            let grants = grants
                .iter()
                .map(|g| parse_grant(g))
                .collect::<anyhow::Result<Vec<_>>>()?;
            let order = json!({ "uri": uri, "definition": definition, "engine": "native", "grants": grants });
            let v = call(
                "mesh.bot.start",
                with_node(json!({ "order": order }), &node),
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        BotAction::Stop { uri, node } => {
            let v = call("mesh.bot.stop", with_node(json!({ "uri": uri }), &node)).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        BotAction::List { node, mesh, json } => {
            let params = if mesh {
                json!({ "mesh": true })
            } else {
                with_node(json!({}), &node)
            };
            let v = call("mesh.bot.list", params).await?;
            if json {
                println!("{}", serde_json::to_string_pretty(&v)?);
            } else {
                print!("{}", render_list(&v));
            }
        }
        BotAction::Lookup { uri } => {
            let v = call("mesh.bot.lookup", json!({ "uri": uri })).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        BotAction::OwnerKey { path, label, install } => {
            let key = load_owner_key(&path)?;
            let pk = key.verifying_key().to_bytes();
            if install {
                let dir = clawft_kernel::mesh_bot::process_approvers_dir().ok_or_else(|| {
                    anyhow::anyhow!("no home directory; set WEFTOS_APPROVERS_DIR")
                })?;
                let file = install_owner_entry(&dir, &pk, &label)?;
                println!("installed approver key into {}", file.display());
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&approver_entry(&pk, &label))?
                );
            }
        }
        BotAction::DeferDecide {
            conv,
            defer,
            decision,
            tool,
            args,
            approver_key,
        } => {
            let mut params = json!({ "conv_id": conv, "defer_id": defer, "decision": decision });
            if decision == "allow"
                && let Some(p) = approver_key
            {
                let key = load_owner_key(&p)?;
                let object = clawft_service_agent::defer_object(&conv, &tool, &args);
                let a = clawft_types::mesh_bot::SignedApproval::sign(
                    &key,
                    &clawft_service_agent::defer_subject(&defer),
                    &object,
                    clawft_types::mesh_bot::ApprovalDecision::Allow,
                    chrono::Utc::now(),
                    chrono::Duration::minutes(10),
                    &nonce(),
                );
                params["approval"] = serde_json::to_value(a)?;
            }
            let v = call("agent.chat.defer_decide", params).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
            if v["accepted"] != true {
                anyhow::bail!("not accepted: {}", v["error"].as_str().unwrap_or("?"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grants_parse_with_default_auto_and_refuse_bad_classes() {
        assert_eq!(
            parse_grant("tool.exec").unwrap(),
            json!({"capability":"tool.exec","class":"auto"})
        );
        assert_eq!(parse_grant("release.cut=go").unwrap()["class"], "go");
        assert!(parse_grant("tool.exec=never").is_err());
        assert!(parse_grant("Bad").is_err());
    }

    #[test]
    fn owner_key_entry_carries_only_public_material() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("owner.key");
        let k = load_owner_key(&p).unwrap();
        let entry = approver_entry(&k.verifying_key().to_bytes(), "mac");
        let text = entry.to_string();
        let seed = clawft_types::project::canon::hex_encode(&std::fs::read(&p).unwrap());
        assert!(!text.contains(&seed));
        assert!(text.contains("\"label\":\"mac\""));
        // Stable on reload.
        assert_eq!(
            load_owner_key(&p).unwrap().verifying_key(),
            k.verifying_key()
        );
    }

    #[cfg(unix)]
    #[test]
    fn owner_key_install_lands_in_a_private_dir_and_keeps_earlier_keys() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("approvers");
        let first = load_owner_key(&d.path().join("a.key")).unwrap().verifying_key().to_bytes();
        let second = load_owner_key(&d.path().join("b.key")).unwrap().verifying_key().to_bytes();
        let file = install_owner_entry(&dir, &first, "mac").unwrap();
        install_owner_entry(&dir, &second, "phone").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&file), mode(&dir)), (0o600, 0o700));
        let set: clawft_types::mesh_bot::ApproverSet =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(set.contains(&first) && set.contains(&second), "{set:?}");
    }

    #[test]
    fn render_names_unreachable_nodes() {
        let v = json!({"nodes":[{"node_id":"pg","reachable":true,"fetched_at":"t"},
                                {"node_id":"mac","reachable":false,"error":"refused","fetched_at":"t"}],
                       "bots":[], "conflicts":[]});
        let s = render_list(&v);
        assert!(s.contains("UNREACHABLE: refused"), "{s}");
    }
}
