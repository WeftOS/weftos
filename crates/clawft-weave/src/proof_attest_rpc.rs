//! `chain.attest`: record a Lean proof attestation on the chain (ADR-136).
//!
//! | method | capability | params -> result |
//! |---|---|---|
//! | `chain.attest` | Admin | a [`ProofAttestation`] -> `{sequence, hash}` |
//!
//! The record is evidence: the daemon checks its shape, not the proof, and
//! nothing reads it to decide anything. The reply goes out only once the event
//! is on disk. Refusals carry an `error_kind`: `attest_invalid`,
//! `attest_no_chain`, `attest_not_durable` (the event is in the chain but not
//! confirmed on disk).
//!
//! [`ProofAttestation`]: clawft_kernel::formal_attestation::ProofAttestation

use std::sync::Arc;
use std::time::Duration;

use clawft_kernel::formal_attestation::ProofAttestation;
use serde_json::json;

use crate::protocol::Response;
use crate::rpc_ext::{ExtCall, ExtFuture};

/// Stays under the 3 s read timeout clients use.
const DURABLE_WAIT: Duration = Duration::from_millis(2500);

pub fn handle(call: ExtCall) -> ExtFuture {
    Box::pin(async move {
        match call.method.as_str() {
            "chain.attest" => attest(call).await,
            other => Response::error(format!("unknown attestation method {other}")),
        }
    })
}

async fn attest(call: ExtCall) -> Response {
    let attestation: ProofAttestation = match serde_json::from_value(call.params) {
        Ok(a) => a,
        Err(e) => {
            return Response::error_with_kind("attest_invalid", format!("invalid attestation: {e}"));
        }
    };
    let Some(chain) = call.ctx.kernel.read().await.chain_manager().cloned() else {
        return Response::error_with_kind("attest_no_chain", "no chain is running");
    };
    let event = match attestation.record(&chain) {
        Ok(event) => event,
        Err(e) => return Response::error_with_kind("attest_invalid", e.to_string()),
    };
    let (sequence, waiter) = (event.sequence, Arc::clone(&chain));
    let waited =
        tokio::task::spawn_blocking(move || waiter.wait_durable(sequence, DURABLE_WAIT)).await;
    let failed = match waited {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(e.to_string()),
        Err(e) => Some(e.to_string()),
    };
    if let Some(e) = failed {
        return Response::error_with_kind(
            "attest_not_durable",
            format!("event {sequence} is in the chain but not confirmed on disk: {e}"),
        );
    }
    let hash: String = event.hash.iter().map(|b| format!("{b:02x}")).collect();
    Response::success(json!({ "sequence": sequence, "hash": hash }))
}

#[cfg(test)]
#[path = "proof_attest_rpc_tests.rs"]
mod tests;
