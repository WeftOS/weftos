//! ADR-130: Ed25519 + ML-DSA-65 dual signing of the seed store's heads and manifest signatures, through
//! weftos-pq-sign (ADR-129, suite `ed25519+ml-dsa-65/v2`). The suite name is inside every signed message and the
//! suite tag is inside the binary signature, so neither can be swapped without breaking a signature. Also the SC's
//! key bundle: the one Secret Manager payload that carries both private keys.
use crate::common::*;
use base64::Engine;
use ed25519_dalek::SigningKey;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use weftos_pq_sign::dual::DualSignature;
use weftos_pq_sign::{keyfile, MlDsa65SigningKey, MlDsa65VerifyingKey, PqStatus, RejectReason, SigSuite, Verdict};

pub const ED_PUB_KEY: &str = "keys/sc-ed25519.pub";
pub const ML_PUB_KEY: &str = "keys/sc-mldsa65.pub";
/// FIPS 204 context strings: one per object kind, so a head signature can never pass as a manifest signature.
pub const CTX_HEAD: &[u8] = b"weftos/seed-head/v2";
pub const CTX_MANIFEST: &[u8] = b"weftos/seed-manifest/v2";
pub const SUITE: SigSuite = SigSuite::Ed25519MlDsa65V2;
const BUNDLE_MAGIC: &str = "weft-sc-keys/v1";

/// SHA-256 of a raw public key (32 bytes for Ed25519, 1,952 for ML-DSA-65), hex: the id readers pin.
pub fn fingerprint(pk: &[u8]) -> String {
    hex(&Sha256::digest(pk))
}

pub fn b64e(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

pub fn b64d(s: &str) -> Res<Vec<u8>> {
    Ok(base64::engine::general_purpose::STANDARD.decode(s.trim())?)
}

/// The writer's keys. Without an ML-DSA key it signs the Ed25519-only (v1) formats.
pub struct Signer {
    pub ed: SigningKey,
    pub ml: Option<MlDsa65SigningKey>,
}

impl Signer {
    pub fn ed_id(&self) -> String {
        fingerprint(&self.ed.verifying_key().to_bytes())
    }

    pub fn ml_id(&self) -> Option<String> {
        self.ml.as_ref().map(|k| fingerprint(k.verifying_key().as_bytes()))
    }

    /// Dual-sign `msg` under the FIPS 204 context `ctx`; the binary signature (suite tag inside), base64.
    pub fn dual(&self, msg: &[u8], ctx: &[u8]) -> Res<String> {
        let ml = self.ml.as_ref().ok_or("no ML-DSA-65 key: cannot dual-sign")?;
        Ok(b64e(&DualSignature::sign(msg, ctx, &self.ed, Some(ml))?.to_bytes()))
    }

    pub fn load(ed: &Path, ml: Option<&Path>) -> Res<Signer> {
        Ok(Signer { ed: crate::sc::load_key(ed)?, ml: ml.map(load_ml).transpose()? })
    }
}

pub fn load_ml(p: &Path) -> Res<MlDsa65SigningKey> {
    keyfile::load(p).map_err(|e| format!("ML-DSA-65 key: {e}").into())
}

pub fn parse_ml_pub(hexs: &str) -> Res<MlDsa65VerifyingKey> {
    let b = unhex(hexs.trim()).ok_or("bad ML-DSA-65 public key encoding")?;
    Ok(MlDsa65VerifyingKey::from_bytes(&b)?)
}

/// Verify a dual signature: the suite tag must be v2, both halves present, and both must verify.
pub fn verify_dual(dsig_b64: &str, msg: &[u8], ctx: &[u8], ed: &[u8; 32], ml: &MlDsa65VerifyingKey) -> Result<(), String> {
    let raw = b64d(dsig_b64).map_err(|_| "dual signature is not base64".to_string())?;
    let ds = DualSignature::from_bytes(&raw).map_err(|e| format!("dual signature: {e}"))?;
    if ds.suite != SUITE {
        return Err(format!("suite tag downgraded to {} inside the signature", ds.suite.as_str()));
    }
    if ds.ml_dsa65.is_none() {
        return Err("ML-DSA-65 half missing".into());
    }
    let edvk = ed25519_dalek::VerifyingKey::from_bytes(ed).map_err(|_| "bad Ed25519 public key".to_string())?;
    match ds.verify(msg, ctx, &edvk, Some(ml)) {
        Verdict::Valid(PqStatus::Verified) => Ok(()),
        Verdict::Rejected(RejectReason::Ed25519) => Err("Ed25519 half does not verify".into()),
        Verdict::Rejected(RejectReason::MlDsa65) => Err("ML-DSA-65 half does not verify".into()),
        v => Err(format!("not post-quantum verified ({v:?})")),
    }
}

/// New ML-DSA-65 key: a WPQK v2 file at `secret` (0600, never overwritten), the public key as hex at `public`.
pub fn keygen(secret: &Path, public: &Path) -> Res<Value> {
    let k = MlDsa65SigningKey::try_generate()?;
    keyfile::save_new(secret, &k)?;
    let pk = k.verifying_key().as_bytes();
    std::fs::write(public, format!("{}\n", hex(pk)))?;
    Ok(json!({"public_bytes": pk.len(), "fingerprint": fingerprint(pk)}))
}

fn write_new_0600(p: &Path, data: &[u8]) -> Res<()> {
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p).map_err(|e| format!("{}: {e}", p.display()))?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

/// The SC key bundle (the Secret Manager payload), three LF-terminated lines:
/// `weft-sc-keys/v1`, `ed25519 <the 32-byte seed, hex>`, `ml-dsa-65 <the WPQK v2 key file, base64>`.
/// Written 0600 and never over an existing file.
pub fn bundle(ed: &Path, ml: &Path, out: &Path) -> Res<Value> {
    let edk = crate::sc::load_key(ed)?;
    let mlk = load_ml(ml)?; // checks the file and the key pair
    let wpqk = std::fs::read(ml)?;
    let body = format!("{BUNDLE_MAGIC}\ned25519 {}\nml-dsa-65 {}\n", hex(&edk.to_bytes()), b64e(&wpqk));
    write_new_0600(out, body.as_bytes())?;
    Ok(json!({"bundle_bytes": body.len(), "ed25519": fingerprint(&edk.verifying_key().to_bytes()), "ml_dsa_65": fingerprint(mlk.verifying_key().as_bytes())}))
}

/// Split a bundle into `<dir>/sc-ed25519.key` (hex seed, the gate 5 format) and `<dir>/sc-mldsa65.wpqk`.
/// A payload that is a bare hex seed (the gate 7 secret version) yields the Ed25519 key only.
pub fn unbundle(input: &Path, dir: &Path) -> Res<Value> {
    let s = std::fs::read_to_string(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let ed_out = dir.join("sc-ed25519.key");
    let ml_out = dir.join("sc-mldsa65.wpqk");
    let mut lines = s.lines();
    let first = lines.next().unwrap_or("").trim();
    if first != BUNDLE_MAGIC {
        let seed: [u8; 32] = unhex(first).and_then(|v| v.try_into().ok()).ok_or("not a key bundle and not a bare Ed25519 seed")?;
        write_new_0600(&ed_out, format!("{}\n", hex(&seed)).as_bytes())?;
        return Ok(json!({"format": "ed25519-seed", "ed25519": fingerprint(&SigningKey::from_bytes(&seed).verifying_key().to_bytes()), "ml_dsa_65": null}));
    }
    let (mut ed, mut ml) = (None, None);
    for l in lines {
        match l.split_once(' ') {
            Some(("ed25519", v)) => ed = Some(v.trim().to_string()),
            Some(("ml-dsa-65", v)) => ml = Some(b64d(v)?),
            _ => return err("key bundle: unknown line"),
        }
    }
    let seed: [u8; 32] = ed.as_deref().and_then(unhex).and_then(|v| v.try_into().ok()).ok_or("key bundle: bad ed25519 line")?;
    write_new_0600(&ed_out, format!("{}\n", hex(&seed)).as_bytes())?;
    let mut out = json!({"format": BUNDLE_MAGIC, "ed25519": fingerprint(&SigningKey::from_bytes(&seed).verifying_key().to_bytes()), "ml_dsa_65": null});
    if let Some(w) = ml {
        write_new_0600(&ml_out, &w)?;
        out["ml_dsa_65"] = json!(fingerprint(load_ml(&ml_out)?.verifying_key().as_bytes()));
    }
    Ok(out)
}
