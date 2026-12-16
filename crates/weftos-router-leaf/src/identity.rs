//! Leaf identity files: a raw 32-byte Ed25519 seed and the parent-issued
//! CBOR `LeafCertificate` (`weaver leaf provision` writes `leaf.seed` and
//! `leaf.cbor`; on the router they are installed as `leaf.key`/`leaf.cert`).

use std::path::Path;

use ed25519_dalek::SigningKey;
use weftos_leaf_types::link::LeafCertificate;

/// Larger than any real certificate; refuses to slurp a wrong file.
const MAX_CERT_BYTES: u64 = 4096;

pub struct Identity {
    pub key: SigningKey,
    pub cert: LeafCertificate,
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > max {
        return Err(format!("{}: {} bytes exceeds {max}", path.display(), meta.len()));
    }
    std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

impl Identity {
    /// Load and check that the seed matches the certificate and the
    /// certificate is self-consistent (signed by its stated parent key) and
    /// not expired. A clock before `issued_at` (no NTP yet) is tolerated as
    /// on the ESP32 leaf; the parent re-checks time on every frame.
    pub fn load(key_path: &Path, cert_path: &Path) -> Result<Self, String> {
        let raw = read_bounded(key_path, 32)?;
        let seed: [u8; 32] = raw
            .as_slice()
            .try_into()
            .map_err(|_| format!("{}: leaf key must be a raw 32-byte seed", key_path.display()))?;
        let key = SigningKey::from_bytes(&seed);
        let bytes = read_bounded(cert_path, MAX_CERT_BYTES)?;
        let cert: LeafCertificate = weftos_leaf_types::decode(&bytes)
            .map_err(|e| format!("{}: decode leaf certificate: {e:?}", cert_path.display()))?;
        Self::from_parts(key, cert, unix_now())
    }

    pub fn from_parts(key: SigningKey, cert: LeafCertificate, now: u64) -> Result<Self, String> {
        cert.verify(&cert.parent_pubkey, now.max(cert.issued_at))
            .map_err(|e| format!("leaf certificate: {e:?}"))?;
        if cert.leaf_pubkey != key.verifying_key().to_bytes() {
            return Err("leaf key does not match the certificate".into());
        }
        Ok(Self { key, cert })
    }

    pub fn leaf_id(&self) -> String {
        self.cert.leaf_id()
    }

    pub fn can(&self, capability: &str) -> bool {
        self.cert.capabilities.iter().any(|c| c == capability)
    }
}
