//! `mesh.bot.call`: the one extension route of the embedded bot host.
//!
//! The route sits at `Write`; what a caller may do beyond that (admin commands, the
//! owner session) is decided from its resolved capabilities in [`crate::mesh_bot_host`].

use clawft_rpc::Response;
use serde_json::Value;

use crate::capability::Capability;
use crate::mesh_bot_host::{BotHost, Caller, global};
use crate::rpc_ext::{ExtCall, ExtFuture};

/// Extension-route entry. The capability gate has already run.
pub fn handle(call: ExtCall) -> ExtFuture {
    Box::pin(async move {
        let caller = Caller {
            admin: call.ctx.caps.allows(Capability::Admin),
            project_scoped: call.ctx.verified_project.is_some(),
        };
        respond(global().as_deref(), &caller, call.params).await
    })
}

/// Answers one call, or says the feature is off.
pub async fn respond(host: Option<&BotHost>, caller: &Caller, params: Value) -> Response {
    let Some(host) = host else {
        return Response::error_with_kind(
            "mesh_bot_disabled",
            "mesh.bot.call: no tapestry-bot-host.json on this node",
        );
    };
    match host.call(caller, params).await {
        Ok(answer) => Response::success(answer),
        Err(e) => Response::error_with_kind(e.kind, format!("mesh.bot.call: {}", e.message)),
    }
}
