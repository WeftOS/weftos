//! `mesh.bot.*` RPC (mesh bots Phase A): the local entry, the mesh entry for
//! a remote controller, and the mesh-wide listing.
//!
//! | Method | Class | Params |
//! |---|---|---|
//! | `mesh.bot.start` | Admin | `node?`, `order` ([`BotStartOrder`]) |
//! | `mesh.bot.stop` | Admin | `node?`, `uri` |
//! | `mesh.bot.list` | Read (Admin with `node` or `mesh`) | `node?`, `mesh?` |
//! | `mesh.bot.lookup` | Read | `uri` |
//!
//! With `node` (another node's mesh id) the call goes to that peer on the
//! signed `workload.ctl` wire as a node-admin method, which the peer answers
//! only when it lists this node's key as a controller; `start` and `stop`
//! also need the peer at tier `pinned` here (the node-admin rule for
//! mutating methods). Both ends chain the call. With `mesh: true`, `list`
//! asks this node and every known peer and merges the answers; a peer that
//! does not answer is named with its error and its bots are not shown.

use clawft_rpc::Response;
use serde_json::{Value, json};

use crate::rpc_ext::{ExtCall, ExtFuture, KernelRef};

/// Start a bot.
pub const START: &str = "mesh.bot.start";
/// Stop a bot.
pub const STOP: &str = "mesh.bot.stop";
/// List bots.
pub const LIST: &str = "mesh.bot.list";
/// One bot.
pub const LOOKUP: &str = "mesh.bot.lookup";

#[cfg(all(feature = "placement", unix))]
fn parse_uri(params: &Value) -> Result<clawft_types::mesh_bot::BotUri, String> {
    let s = params
        .get("uri")
        .and_then(Value::as_str)
        .ok_or("`uri` (weftos://mesh.bot.*) is required")?;
    clawft_types::mesh_bot::BotUri::parse(s).map_err(|e| e.to_string())
}

fn parse_node(params: &Value) -> Result<Option<String>, String> {
    match params.get("node") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(n)) if !n.is_empty() && n.len() <= 128 => Ok(Some(n.clone())),
        Some(_) => Err("`node` must be a non-empty node id string".into()),
    }
}

/// Run `method` on this node's bot host for `requester` (this node's id for a
/// local call, the verified controller node id for a mesh call).
#[cfg(all(feature = "placement", unix))]
pub async fn run_local(method: &str, requester: &str, body: &Value) -> Result<Value, String> {
    let host =
        crate::native_bot_host::global().ok_or("the bot host is not running on this node")?;
    match method {
        START => {
            let order: clawft_types::mesh_bot::BotStartOrder =
                serde_json::from_value(body.get("order").cloned().ok_or("`order` is required")?)
                    .map_err(|e| format!("invalid order: {e}"))?;
            let rec = host.start(&order, requester).await?;
            Ok(json!({ "bot": rec }))
        }
        STOP => {
            let rec = host.stop(&parse_uri(body)?, requester).await?;
            Ok(json!({ "bot": rec }))
        }
        LIST => Ok(
            json!({ "node_id": host.node_id(), "fetched_at": chrono::Utc::now(), "bots": host.list() }),
        ),
        LOOKUP => Ok(json!({ "bot": host.lookup(&parse_uri(body)?) })),
        other => Err(format!("{other} is not a mesh.bot method")),
    }
}

#[cfg(not(all(feature = "placement", unix)))]
pub async fn run_local(_method: &str, _requester: &str, _body: &Value) -> Result<Value, String> {
    Err("mesh bots need a unix build with mesh placement".into())
}

#[cfg(all(feature = "placement", unix))]
fn local_id() -> Option<String> {
    crate::workload_place_rpc::local_mesh_node_id()
}

#[cfg(not(all(feature = "placement", unix)))]
fn local_id() -> Option<String> {
    None
}

#[cfg(all(feature = "placement", unix))]
async fn remote(
    kernel: &KernelRef,
    node: &str,
    method: &str,
    body: Value,
) -> Result<Value, String> {
    crate::workload_place_rpc::node_admin(kernel, node, method, body).await
}

#[cfg(not(all(feature = "placement", unix)))]
async fn remote(_k: &KernelRef, _n: &str, _m: &str, _b: Value) -> Result<Value, String> {
    Err("sending a mesh.bot request to another node needs a unix build with mesh placement".into())
}

#[cfg(all(feature = "placement", unix))]
async fn peers(kernel: &KernelRef) -> Result<Vec<String>, String> {
    crate::workload_place_rpc::directory_peer_ids(kernel).await
}

#[cfg(not(all(feature = "placement", unix)))]
async fn peers(_k: &KernelRef) -> Result<Vec<String>, String> {
    Ok(Vec::new())
}

/// This node plus every known peer, merged (MB-1).
async fn mesh_list(kernel: &KernelRef) -> Result<Value, String> {
    use clawft_kernel::mesh_bot::{NodeListing, merge_mesh};
    let me = local_id().unwrap_or_else(|| "local".into());
    let mut listings = Vec::new();
    let now = chrono::Utc::now();
    match run_local(LIST, &me, &json!({})).await {
        Ok(v) => listings.push(NodeListing::answered(&me, bots_of(&v), now)),
        Err(e) => listings.push(NodeListing::unreachable(&me, &e, now)),
    }
    let others = peers(kernel).await.unwrap_or_default();
    for node in others.iter().filter(|n| **n != me) {
        let out = remote(kernel, node, LIST, json!({})).await;
        let now = chrono::Utc::now();
        listings.push(match out {
            Ok(v) => NodeListing::answered(node, bots_of(&v), now),
            Err(e) => NodeListing::unreachable(node, &e, now),
        });
    }
    serde_json::to_value(merge_mesh(listings)).map_err(|e| e.to_string())
}

fn bots_of(v: &Value) -> Vec<clawft_types::mesh_bot::BotRecord> {
    v.get("bots")
        .cloned()
        .and_then(|b| serde_json::from_value(b).ok())
        .unwrap_or_default()
}

async fn handle_inner(
    method: &str,
    params: Value,
    kernel: &KernelRef,
    is_admin: bool,
) -> Result<Value, String> {
    let node = parse_node(&params)?;
    let me = local_id();
    let is_local = |n: &str| me.as_deref() == Some(n);
    if method == LIST && params.get("mesh").and_then(Value::as_bool) == Some(true) {
        if !is_admin {
            return Err("a mesh-wide listing contacts peers and needs Admin".into());
        }
        return mesh_list(kernel).await;
    }
    match node {
        Some(n) if !is_local(&n) => {
            if !is_admin {
                return Err("sending a mesh.bot request to another node needs Admin".into());
            }
            let mut body = params.clone();
            if let Some(o) = body.as_object_mut() {
                o.remove("node");
            }
            remote(kernel, &n, method, body).await
        }
        _ => {
            let requester = me.unwrap_or_else(|| "local".into());
            run_local(method, &requester, &params).await
        }
    }
}

/// Route handler for `mesh.bot.*`.
pub fn handle(call: ExtCall) -> ExtFuture {
    Box::pin(async move {
        let admin = call.ctx.caps.allows(crate::capability::Capability::Admin);
        match handle_inner(&call.method, call.params, &call.ctx.kernel, admin).await {
            Ok(v) => Response::success(v),
            Err(e) => Response::error(e),
        }
    })
}
