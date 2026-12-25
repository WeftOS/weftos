//! Full verification of a live world, shared by the server and the offline CLI.
//!
//! [`live_store::load`](crate::live_store) has already checked the digest, the
//! chain links, the root and the signature. This module binds the *contents* to
//! the chain: every event, stream chunk, stream close and branch record must
//! hash to exactly one witness entry, and no entry may be left over.
//!
//! Without a signature this detects damage and partial edits, not a rewrite of
//! the whole file by someone who recomputes every hash. Pass an expected public
//! key to rule that out.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ed25519_dalek::VerifyingKey;
use rvf_crypto::{shake256_256, verify_witness_chain};
use rvf_runtime::RvfStore;
use serde_json::{json, Value};

use crate::embedder::{LocalHashEmbedder, TextEmbedder};
use crate::error::{BridgeError, Result};
use crate::live_store::{self, Loaded};
use crate::live_types::{LiveStream, LiveStreamChunk, LiveVerifyReport, LiveWorldState};

pub(crate) const WITNESS_TYPE_LIVE_EVENT: u8 = 0x10;
pub(crate) const WITNESS_TYPE_COW_BRANCH: u8 = 0x11;
pub(crate) const WITNESS_TYPE_STREAM_WRITE: u8 = 0x12;
pub(crate) const WITNESS_TYPE_STREAM_CLOSE: u8 = 0x13;

/// Largest per-component difference tolerated between a stored embedding and
/// the one recomputed from its text.
const VECTOR_TOLERANCE: f32 = 1e-6;

/// Bytes witnessed for one stream chunk.
pub(crate) fn stream_write_payload(
    stream: &LiveStream,
    chunk: &LiveStreamChunk,
) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&json!({
        "type": "stream_write",
        "runId": stream.run_id,
        "name": stream.name,
        "chunk": chunk,
    }))
}

/// Bytes witnessed when a stream is closed.
pub(crate) fn stream_close_payload(stream: &LiveStream) -> serde_json::Result<Vec<u8>> {
    serde_json::to_vec(&json!({
        "type": "stream_close",
        "runId": stream.run_id,
        "name": stream.name,
    }))
}

fn failed(reason: impl Into<String>) -> BridgeError {
    BridgeError::VerificationFailed(reason.into())
}

/// Witness entries not yet claimed by an item of the state.
struct Unclaimed(HashMap<([u8; 32], u8), Vec<usize>>);

impl Unclaimed {
    fn from_chain(chain: &[u8]) -> Result<(Self, usize)> {
        let entries = if chain.is_empty() {
            Vec::new()
        } else {
            verify_witness_chain(chain)
                .map_err(|e| failed(format!("SHAKE-256 witness chain is broken: {e:?}")))?
        };
        let mut map: HashMap<([u8; 32], u8), Vec<usize>> = HashMap::new();
        // Reverse order so that `pop` hands out the earliest entry first.
        for (position, entry) in entries.iter().enumerate().rev() {
            map.entry((entry.action_hash, entry.witness_type))
                .or_default()
                .push(position);
        }
        Ok((Self(map), entries.len()))
    }

    /// Claims the entry for `payload`, returning its position in the chain.
    fn claim(&mut self, payload: &[u8], witness_type: u8, what: &str) -> Result<usize> {
        let key = (shake256_256(payload), witness_type);
        self.0
            .get_mut(&key)
            .and_then(Vec::pop)
            .ok_or_else(|| failed(format!("{what} has no matching witness entry (edited?)")))
    }

    fn remaining(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }
}

fn verify_contents(state: &LiveWorldState, chain: &[u8]) -> Result<usize> {
    let (mut unclaimed, entry_count) = Unclaimed::from_chain(chain)?;

    for (run_id, events) in &state.events_by_run {
        let mut previous = None;
        for event in events {
            let what = format!("event {run_id}/{}", event.event_id);
            if &event.run_id != run_id {
                return Err(failed(format!("{what} is filed under the wrong run")));
            }
            let position =
                unclaimed.claim(&serde_json::to_vec(event)?, WITNESS_TYPE_LIVE_EVENT, &what)?;
            if previous.is_some_and(|p| p >= position) {
                return Err(failed(format!("{what} is out of witnessed order")));
            }
            previous = Some(position);
        }
    }

    for (key, stream) in &state.streams {
        if key != &format!("{}::{}", stream.run_id, stream.name) {
            return Err(failed(format!("stream {key} is filed under the wrong key")));
        }
        if stream.chunks.is_empty() && !stream.closed {
            return Err(failed(format!("stream {key} was never written or closed")));
        }
        for (index, chunk) in stream.chunks.iter().enumerate() {
            let what = format!("stream {key} chunk {index}");
            if chunk.index != index {
                return Err(failed(format!("{what} is out of order")));
            }
            unclaimed.claim(
                &stream_write_payload(stream, chunk)?,
                WITNESS_TYPE_STREAM_WRITE,
                &what,
            )?;
        }
        if stream.closed {
            unclaimed.claim(
                &stream_close_payload(stream)?,
                WITNESS_TYPE_STREAM_CLOSE,
                &format!("close of stream {key}"),
            )?;
        }
    }

    for branch in &state.branches {
        unclaimed.claim(
            &serde_json::to_vec::<Value>(branch)?,
            WITNESS_TYPE_COW_BRANCH,
            "branch record",
        )?;
    }

    match unclaimed.remaining() {
        0 => Ok(entry_count),
        missing => Err(failed(format!(
            "{missing} witness entries have no matching record (removed?)"
        ))),
    }
}

/// Checks every tracked vector against its text. Returns the number of stored
/// vectors the state does not track (left behind by a commit that failed).
fn verify_vectors(store: &RvfStore, state: &LiveWorldState) -> Result<usize> {
    let embedder = LocalHashEmbedder::default();
    let mut seen = HashSet::new();
    let mut untracked = 0usize;
    for (id, stored) in store.read_all_vectors() {
        let Some(meta) = state.vector_meta.get(&id) else {
            untracked += 1;
            continue;
        };
        let expected = embedder.embed(&meta.content_text);
        let matches = stored.len() == expected.len()
            && stored
                .iter()
                .zip(&expected)
                .all(|(a, b)| (a - b).abs() <= VECTOR_TOLERANCE);
        if !matches {
            return Err(failed(format!("vector {id} does not match its trace text")));
        }
        seen.insert(id);
    }

    if store.is_cow_child() {
        // A child holds only its own vectors; the rest live in the parent base.
        if store.cow_stats().is_none() {
            return Err(failed("COW child store is missing CowMap metadata"));
        }
    } else if seen.len() != state.vector_meta.len() {
        return Err(failed(format!(
            "vector count mismatch: store holds {} of {} tracked vectors",
            seen.len(),
            state.vector_meta.len()
        )));
    }
    Ok(untracked)
}

/// Verifies the world committed in `store`.
pub(crate) fn verify_store(
    store: &RvfStore,
    path: &Path,
    expected_signer: Option<&VerifyingKey>,
) -> Result<LiveVerifyReport> {
    let Loaded {
        state,
        witness_chain,
        witness_root,
        signer,
        ..
    } = live_store::load(store)?;

    if let Some(expected) = expected_signer {
        if signer != Some(expected.to_bytes()) {
            return Err(failed("live world is not signed by the expected key"));
        }
    }
    let witness_entries = verify_contents(&state, &witness_chain)?;
    let untracked_vector_count = verify_vectors(store, &state)?;

    Ok(LiveVerifyReport {
        verified: true,
        signed: signer.is_some(),
        rvf_path: path.display().to_string(),
        file_id_hex: hex::encode(store.file_id()),
        witness_entries,
        witness_root_hex: hex::encode(witness_root),
        vector_count: state.vector_meta.len(),
        untracked_vector_count,
        run_count: state.runs.len(),
        event_count: state.events_by_run.values().map(Vec::len).sum(),
    })
}

/// Verifies a live `.rvf` file offline, without taking the writer lock.
///
/// # Errors
///
/// Returns [`BridgeError::VerificationFailed`] if any metadata is missing, the
/// digest, chain, root or signature is wrong, a record does not match the
/// chain, or `expected_signer` did not sign the head.
pub fn verify_live_rvf_file(
    path: &Path,
    expected_signer: Option<&VerifyingKey>,
) -> Result<LiveVerifyReport> {
    let store = RvfStore::open_readonly(path)?;
    verify_store(&store, path, expected_signer)
}
