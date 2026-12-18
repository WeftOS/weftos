//! Guest-owned persistent state within the runner's single WASI preopen.
use crate::{Result, chain::ChainManager, chain_pq};
use ed25519_dalek::{SigningKey, VerifyingKey};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};
use weftos_pq_sign::{PqStatus, Verdict, mldsa65};

pub const CHAIN: &str = "/project/chain/chain.rvf";

pub fn atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    // The runner holds the OS chain lock; one guest may write this state.
    let next = path.with_extension("wasm-next");
    let mut f = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&next)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(next, path)?;
    Ok(())
}

pub fn key() -> Result<SigningKey> {
    let path = Path::new("/project/project.key");
    match fs::read(path) {
        Ok(seed) => Ok(SigningKey::from_bytes(
            &seed
                .try_into()
                .map_err(|_| "project key must be 32 bytes")?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // WASI random_get: host entropy only, key generation/signing in guest.
            let key = SigningKey::generate(&mut rand::rngs::OsRng);
            let mut f = OpenOptions::new().create_new(true).write(true).open(path)?;
            f.write_all(&key.to_bytes())?;
            f.sync_all()?;
            Ok(key)
        }
        Err(e) => Err(e.into()),
    }
}

/// The project's ML-DSA-65 key (ADR-129), generated in the guest from WASI
/// entropy on first use and kept beside the Ed25519 project key.
pub fn pq_key() -> Result<mldsa65::SigningKey> {
    let (key, _created) =
        weftos_pq_sign::keyfile::load_or_create(Path::new("/project/project.mldsa65"))?;
    Ok(key)
}

/// The guest's own copy of the ADR-129 cutover record. It lives outside
/// `/project/chain/`, so a chain directory replaced or rewritten as a whole
/// (with the kernel-style record beside the file gone) still cannot hide
/// that this project cut over to ML-DSA-65.
pub const CUTOVER_RECORD: &str = "/project/state/chain.pq-cutover";

/// Where the project chain and its out-of-file cutover record live.
#[derive(Clone, Copy, Debug)]
pub struct ChainPaths<'p> {
    /// The RVF chain file; the kernel-style record sits beside it.
    pub chain: &'p Path,
    /// The guest's cutover record, outside the chain directory.
    pub record: &'p Path,
}

impl ChainPaths<'static> {
    /// The paths inside the project preopen.
    pub fn project() -> Self {
        Self {
            chain: Path::new(CHAIN),
            record: Path::new(CUTOVER_RECORD),
        }
    }
}

pub fn load_chain(key: &SigningKey, pq: mldsa65::SigningKey) -> Result<ChainManager> {
    load_chain_at(ChainPaths::project(), key, pq)
}

/// Restore the chain at `paths.chain`, refusing it unless its checkpoint
/// verifies under the project's keys and, past the ML-DSA-65 cutover, is
/// post-quantum verified. A missing chain file after the cutover is refused
/// too: it would otherwise restart the project from an empty history.
fn load_chain_at(
    paths: ChainPaths<'_>,
    key: &SigningKey,
    pq: mldsa65::SigningKey,
) -> Result<ChainManager> {
    let mut chain = match fs::read(paths.chain) {
        Ok(bytes) => {
            // `bytes` is the copy that is authenticated; `verify_restored`
            // binds the parsed chain to it, so a file swapped between the two
            // reads cannot be restored.
            let restored = ChainManager::load_from_rvf(paths.chain, 100)?;
            verify_restored(&bytes, paths, key, pq.verifying_key(), &restored)?;
            restored.with_signing_key(key.clone())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if past_cutover(None, paths)? {
                return Err(
                    "project chain file is missing after the ML-DSA-65 cutover (ADR-129)".into(),
                );
            }
            ChainManager::new(0, 100).with_signing_key(key.clone())
        }
        Err(e) => return Err(e.into()),
    };
    chain.set_ml_dsa_key(pq);
    Ok(chain)
}

pub fn save_chain(chain: &ChainManager) -> Result<()> {
    save_chain_at(ChainPaths::project(), chain)
}

fn save_chain_at(paths: ChainPaths<'_>, chain: &ChainManager) -> Result<()> {
    let next = paths.chain.with_extension("wasm-next");
    chain.save_to_rvf(&next)?;
    OpenOptions::new().read(true).open(&next)?.sync_all()?;
    fs::rename(&next, paths.chain)?;
    chain.record_cutover(paths.chain)?;
    // Mirror the record just written beside the chain into the guest's own.
    if let Some(cutover) = chain_pq::read_cutover_record(paths.chain)? {
        match read_guest_record(paths.record)? {
            Some(held) if held == cutover => {}
            // The cutover of a chain never moves; a different one is tampering.
            Some(_) => {
                return Err("guest cutover record names a different cutover (ADR-129)".into());
            }
            None => {
                if let Some(dir) = paths.record.parent() {
                    fs::create_dir_all(dir)?;
                }
                atomic(paths.record, &serde_json::to_vec(&cutover)?)?;
            }
        }
    }
    Ok(())
}

/// Read the guest's cutover record. A record that exists but cannot be
/// read or parsed is an error, never "no record".
fn read_guest_record(path: &Path) -> Result<Option<chain_pq::Cutover>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(
            serde_json::from_slice(&bytes).map_err(|e| format!("guest cutover record: {e}"))?,
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Whether this project is past its ML-DSA-65 cutover: the chain bytes
/// carry the cutover event, or either record outside the file exists.
fn past_cutover(in_file: Option<&chain_pq::Cutover>, paths: ChainPaths<'_>) -> Result<bool> {
    Ok(in_file.is_some()
        || chain_pq::read_cutover_record(paths.chain)?.is_some()
        || read_guest_record(paths.record)?.is_some())
}

/// ADR-129 gate on the exact chain bytes read. Before the cutover a legacy
/// (Ed25519-only) checkpoint loads, so genuine pre-cutover projects keep
/// working. Past it, the checkpoint must be dual-signed with a real
/// ML-DSA-65 signature under the project's pinned key, and the file must
/// carry exactly the cutover each record names. No fallback.
fn check_pq_checkpoint(
    bytes: &[u8],
    paths: ChainPaths<'_>,
    ed: &VerifyingKey,
    pq: &mldsa65::VerifyingKey,
) -> Result<()> {
    let verdict = chain_pq::verify_checkpoint(bytes, ed, pq)?;
    let in_file = chain_pq::cutover_in_file(bytes)?;
    if !past_cutover(in_file.as_ref(), paths)? {
        return if verdict.is_valid() {
            Ok(())
        } else {
            Err(format!("project chain checkpoint rejected: {verdict:?}").into())
        };
    }
    if verdict != Verdict::Valid(PqStatus::Verified) {
        return Err(format!("project chain is past the ML-DSA-65 cutover and its checkpoint is not post-quantum verified: {verdict:?}").into());
    }
    // `check_cutover` compares the record beside the chain file.
    chain_pq::check_cutover(Some(paths.chain), bytes, true)?;
    if let Some(held) = read_guest_record(paths.record)?
        && in_file.as_ref() != Some(&held)
    {
        return Err(format!(
            "downgrade refused: the guest recorded the ML-DSA-65 cutover of chain {} at sequence {}, and the chain file does not contain it (ADR-129)",
            held.chain_id, held.sequence
        )
        .into());
    }
    Ok(())
}

/// Persistence failure is fatal: never serve from an uncommitted new policy
/// or acknowledge an in-memory-only audit event.
pub fn durable(chain: &ChainManager) -> Result<()> {
    if save_chain(chain).is_err() {
        std::process::exit(2);
    }
    Ok(())
}

/// Authenticate the exact checkpoint being compared, not a separate reread.
/// Loading may race a file replacement: the restored chain must still match
/// this authenticated commitment, including each event's chain ID/sequence.
fn verify_restored(
    bytes: &[u8],
    paths: ChainPaths<'_>,
    key: &SigningKey,
    pq: &mldsa65::VerifyingKey,
    chain: &ChainManager,
) -> Result<()> {
    use rvf_crypto::{decode_signature_footer, verify_segment};
    use rvf_wire::{read_segment, validate_segment, writer::calculate_padded_size};
    let mut offset = 0usize;
    let mut last = None;
    while let Ok((header, payload)) = read_segment(&bytes[offset..]) {
        validate_segment(&header, payload).map_err(|e| format!("segment: {e}"))?;
        let size = calculate_padded_size(
            rvf_types::SEGMENT_HEADER_SIZE,
            header.payload_length as usize,
        );
        let next = offset
            .checked_add(size)
            .filter(|n| *n <= bytes.len())
            .ok_or("truncated segment")?;
        last = Some((header, payload));
        offset = next;
    }
    let (header, payload) = last.ok_or("missing checkpoint")?;
    let footer = decode_signature_footer(&bytes[offset..]).map_err(|e| format!("footer: {e}"))?;
    if !verify_segment(&header, payload, &footer, &key.verifying_key()) {
        return Err("project chain signature failed".into());
    }
    check_pq_checkpoint(bytes, paths, &key.verifying_key(), pq)?;
    // ExoChainHeader v1 is 64 bytes; see the shared chain writer.
    if payload.len() < 64
        || payload[..4] != 0x4558_4f43u32.to_le_bytes()
        || payload[4] != 1
        || payload[5] != 0x41
    {
        return Err("signed segment is not a checkpoint".into());
    }
    let id = u32::from_le_bytes(payload[8..12].try_into()?);
    let sequence = u64::from_le_bytes(payload[16..24].try_into()?);
    let cp: serde_json::Value = ciborium::from_reader(&payload[64..])?;
    let status = chain.status();
    let events = chain.tail(0);
    if !chain.verify_integrity().valid
        || id != status.chain_id
        || sequence != status.sequence.saturating_sub(1)
        || payload[32..64] != status.last_hash
        || cp["last_hash"].as_str()
            != Some(&clawft_types::project::canon::hex_encode(&status.last_hash))
        || cp["event_count"].as_u64() != Some(status.event_count as u64)
        || events
            .iter()
            .enumerate()
            .any(|(i, e)| e.chain_id != id || e.sequence != i as u64)
    {
        return Err("signed checkpoint does not commit to restored chain".into());
    }
    Ok(())
}

// ADR-129 load/save tests, kept in their own file for length.
#[cfg(test)]
#[path = "storage_tests.rs"]
mod tests;
