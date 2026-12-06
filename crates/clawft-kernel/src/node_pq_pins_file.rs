//! On-disk form of the post-quantum pin store ([`super::PqPins`]).
//!
//! One JSON document, rewritten whole through a temporary file on every
//! change. The temporary file is created exclusively (`create_new`, so a
//! planted symlink is never followed) with owner-only permissions, synced,
//! renamed over the store, and the directory is synced after the rename.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use super::{MAX_PINS, PinSource, PinStoreError, PqPin};
use crate::node_id::node_id_from_pubkey;
use crate::node_pq::MlDsa65VerifyingKey;

/// Version of the pin file format.
const FILE_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinFile {
    version: u32,
    pins: BTreeMap<String, PinRecord>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PinRecord {
    /// 64 lowercase hex.
    ed25519: String,
    /// Standard base64.
    ml_dsa65: String,
    pinned_at_ms: u64,
    /// Absent in files written before rotation epochs: such a pin is epoch 0.
    #[serde(default)]
    epoch: u64,
    source: PinSource,
}

fn to_record(p: &PqPin) -> PinRecord {
    PinRecord {
        ed25519: hex::encode(p.ed25519),
        ml_dsa65: BASE64.encode(p.ml_dsa65.as_bytes()),
        pinned_at_ms: p.pinned_at_ms,
        epoch: p.epoch,
        source: p.source,
    }
}

/// Serialize `pins` (never a [`PinSource::Local`] pin) as the file body.
pub(super) fn encode<'a>(pins: impl Iterator<Item = (&'a String, &'a PqPin)>) -> serde_json::Result<Vec<u8>> {
    let file = PinFile {
        version: FILE_VERSION,
        pins: pins
            .filter(|(_, p)| p.source != PinSource::Local)
            .map(|(id, p)| (id.clone(), to_record(p)))
            .collect(),
    };
    serde_json::to_vec_pretty(&file)
}

/// Parse a pin file. Refuses more than [`MAX_PINS`] entries, an unknown
/// version, a local pin, and any entry whose id is not the id of its
/// Ed25519 key.
pub(super) fn parse(path: &Path, bytes: &[u8]) -> Result<BTreeMap<String, PqPin>, PinStoreError> {
    let bad = |reason: String| PinStoreError::Malformed { path: path.to_path_buf(), reason };
    let file: PinFile = serde_json::from_slice(bytes).map_err(|e| bad(e.to_string()))?;
    if file.version != FILE_VERSION {
        return Err(bad(format!("unknown version {}", file.version)));
    }
    if file.pins.len() > MAX_PINS {
        return Err(bad(format!("{} pins, more than the {MAX_PINS} the store holds", file.pins.len())));
    }
    let mut pins = BTreeMap::new();
    for (node_id, rec) in file.pins {
        let ed25519: [u8; 32] = hex::decode(&rec.ed25519)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| bad(format!("{node_id}: ed25519 is not 64 hex characters")))?;
        if node_id_from_pubkey(&ed25519) != node_id {
            return Err(bad(format!("{node_id}: id is not the id of its ed25519 key")));
        }
        let ml_dsa65 = BASE64
            .decode(&rec.ml_dsa65)
            .ok()
            .and_then(|b| MlDsa65VerifyingKey::from_bytes(&b).ok())
            .ok_or_else(|| bad(format!("{node_id}: ml_dsa65 is not a base64 ML-DSA-65 key")))?;
        if rec.source == PinSource::Local {
            return Err(bad(format!("{node_id}: a local pin is never persisted")));
        }
        pins.insert(
            node_id,
            PqPin {
                ed25519,
                ml_dsa65,
                pinned_at_ms: rec.pinned_at_ms,
                epoch: rec.epoch,
                source: rec.source,
            },
        );
    }
    Ok(pins)
}

/// Write `body` to `path` through `<path>.tmp`: created exclusively with
/// mode 0600 (a leftover or planted temporary file is removed first, and
/// `create_new` never follows a symlink), synced, renamed over `path`, then
/// the directory is synced so the rename itself is durable.
pub(super) fn write_atomic(path: &Path, body: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    if let Some(dir) = dir {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    let written = f.write_all(body).and_then(|()| f.sync_all());
    drop(f);
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    #[cfg(unix)]
    if let Some(dir) = dir {
        std::fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
