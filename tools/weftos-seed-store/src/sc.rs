//! Manifest signing and the reader-side verifier (ADR-130 gate 5, ADR-131 policy A). The seed cone (SC) signs each
//! manifest with Ed25519 (detached, `manifest/<id>.sig`) or dual-signs it (`.sig2`); readers verify with `Ver`.
//! (The SC write path itself is not part of this crate.)
//!
//! Original note: clients seal a layer against
//! `head/master` and upload it through create-only signed PUT URLs under `incoming/`; the SC merges in
//! flat `(depth, name)` lineage order with `git merge-tree`, records conflicts as data, seals a new master
//! layer, signs its manifest with Ed25519 (detached, `manifest/<id>.sig`), repacks small blobs, publishes
//! create-only and moves `head/master` by generation compare-and-swap. Readers verify the signature.
use crate::common::*;
use crate::gcs::*;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};
use std::collections::BTreeMap;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub const PUB_KEY: &str = "keys/sc-ed25519.pub";

// ---- keys and manifest signatures ----

/// SHA-256 of the raw public key, hex: the key id readers pin.
pub fn fingerprint(pk: &[u8; 32]) -> String {
    hex(&Sha256::digest(pk))
}

/// Write a fresh Ed25519 key: the 32-byte seed as hex in `secret` (0600, never overwritten), the public key as hex in `public`.
pub fn keygen(secret: &Path, public: &Path) -> Res<Value> {
    let key = SigningKey::generate(&mut rand_core::OsRng);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(secret)?;
        std::io::Write::write_all(&mut f, format!("{}\n", hex(&key.to_bytes())).as_bytes())?;
    }
    let pk = key.verifying_key().to_bytes();
    std::fs::write(public, format!("{}\n", hex(&pk)))?;
    Ok(json!({"public": hex(&pk), "fingerprint": fingerprint(&pk)}))
}

pub fn load_key(secret: &Path) -> Res<SigningKey> {
    let s = std::fs::read_to_string(secret).map_err(|e| format!("{}: {e}", secret.display()))?;
    let seed: [u8; 32] = unhex(s.trim()).and_then(|v| v.try_into().ok()).ok_or("bad key file")?;
    Ok(SigningKey::from_bytes(&seed))
}

fn sign_msg(id: &str, mf: &[u8]) -> Vec<u8> {
    let mut m = b"weft-seed-manifest-v1\0".to_vec();
    m.extend_from_slice(id.as_bytes());
    m.push(0);
    m.extend_from_slice(shake_bytes(&[mf]).as_bytes());
    m
}

/// The detached signature document stored next to a manifest as `manifest/<id>.sig`.
pub fn sign_manifest(key: &SigningKey, id: &str, mf: &[u8]) -> Vec<u8> {
    let pk = key.verifying_key().to_bytes();
    let sig = key.sign(&sign_msg(id, mf));
    serde_json::to_vec(&json!({"v": 1, "alg": "ed25519", "key_id": fingerprint(&pk), "manifest": id, "manifest_sha": shake_bytes(&[mf]), "sig": hex(&sig.to_bytes())})).unwrap()
}

/// v2 manifest signature message: the suite, the manifest id, the SHAKE-256 of the stored bytes, both key ids.
fn sign_msg_v2(id: &str, sha: &str, kid: &str, mkid: &str) -> Vec<u8> {
    let mut m = b"weft-seed-manifest-v2\0".to_vec();
    m.extend_from_slice([crate::pq::SUITE.as_str(), id, sha, kid, mkid].join("\0").as_bytes());
    m
}

/// The v2 detached signature document, stored as `manifest/<id>.sig2` (the v1 `.sig` is create-only and stays).
pub fn sign_manifest_v2(k: &crate::pq::Signer, id: &str, mf: &[u8]) -> Res<Vec<u8>> {
    let (kid, mkid) = (k.ed_id(), k.ml_id().ok_or("no ML-DSA-65 key")?);
    let sha = shake_bytes(&[mf]);
    let dsig = k.dual(&sign_msg_v2(id, &sha, &kid, &mkid), crate::pq::CTX_MANIFEST)?;
    Ok(serde_json::to_vec(&json!({"v": 2, "suite": crate::pq::SUITE.as_str(), "key_id": kid, "mldsa_key_id": mkid, "manifest": id, "manifest_sha": sha, "dsig": dsig}))?)
}

/// The reader's trust: public keys by key id (Ed25519 and ML-DSA-65), only those whose fingerprint the reader pinned
/// locally; optionally a state file holding the last head the reader accepted and whether it cut over to v2 (see
/// `head.rs`); the chain it follows; and whether to check each manifest's lineage layer.
pub struct Ver {
    pub keys: BTreeMap<String, [u8; 32]>,
    pub ml: BTreeMap<String, weftos_pq_sign::MlDsa65VerifyingKey>,
    pub state: Option<PathBuf>,
    pub chain: String,
    /// Cut over out of band: refuse Ed25519-only heads and manifest signatures even before seeing a v2 head.
    pub require_pq: bool,
    /// Check `layers/<id>` against each manifest: name = hash of content, same parent and ops, pinned signer.
    pub lineage: bool,
    pub(crate) pq_now: std::sync::atomic::AtomicBool,
    pub(crate) pending: std::sync::Mutex<Option<crate::head::ReaderState>>,
}

impl Ver {
    pub fn new(keys: BTreeMap<String, [u8; 32]>) -> Ver {
        Ver { keys, ml: BTreeMap::new(), state: None, chain: crate::head::chain().to_string(), require_pq: false, lineage: false, pq_now: Default::default(), pending: Default::default() }
    }

    pub fn from_hex(h: &str) -> Res<Ver> {
        let pk: [u8; 32] = unhex(h.trim()).and_then(|v| v.try_into().ok()).ok_or("bad public key")?;
        Ok(Ver::new(BTreeMap::from([(fingerprint(&pk), pk)])))
    }

    /// Fetch the public keys under `keys/` (or the two SC key names when the bucket can't be listed) and keep those
    /// whose fingerprint is among the comma-separated `pin`s. A pinned fingerprint that is absent is an error; keys in
    /// the bucket that are not pinned are ignored.
    pub fn from_bucket(g: &Gcs, pin: &str) -> Res<Ver> {
        let pins: Vec<&str> = pin.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
        let names: Vec<String> = match g.list("keys/") {
            Ok(l) => l.into_iter().map(|x| x.0).filter(|n| n.ends_with(".pub")).collect(),
            Err(_) => vec![crate::pq::ED_PUB_KEY.to_string(), crate::pq::ML_PUB_KEY.to_string()],
        };
        let mut v = Ver::new(BTreeMap::new());
        for n in names {
            let Ok(Some((d, _))) = g.get(&n, None) else { continue };
            let text = String::from_utf8_lossy(&d);
            if let Ok(e) = Ver::from_hex(&text) {
                for (fp, pk) in e.keys {
                    if pins.contains(&fp.as_str()) {
                        v.keys.insert(fp, pk);
                    }
                }
            } else if let Ok(mk) = crate::pq::parse_ml_pub(&text) {
                let fp = crate::pq::fingerprint(mk.as_bytes());
                if pins.contains(&fp.as_str()) {
                    v.ml.insert(fp, mk);
                }
            }
        }
        if let Some(m) = pins.iter().find(|p| !v.keys.contains_key(**p) && !v.ml.contains_key(**p)) {
            return err(format!("pinned key {m} not found under keys/"));
        }
        Ok(v)
    }

    pub fn with_state(mut self, p: PathBuf) -> Ver {
        self.state = Some(p);
        self
    }

    /// Verify a detached manifest signature document (v1 Ed25519, or v2 dual). With `require_v2`, a v1 document is
    /// refused as a downgrade.
    pub fn verify_manifest_v(&self, id: &str, mf: &[u8], sigdoc: &[u8], require_v2: bool) -> Res<()> {
        let d: Value = serde_json::from_slice(sigdoc).map_err(|e| format!("bad signature document: {e}"))?;
        if d["v"] == 2 {
            if d["suite"].as_str() != Some(crate::pq::SUITE.as_str()) {
                return err(format!("manifest signature suite {} is not {}", d["suite"], crate::pq::SUITE.as_str()));
            }
            let (Some(kid), Some(mkid)) = (d["key_id"].as_str(), d["mldsa_key_id"].as_str()) else { return err("manifest signature without key ids") };
            let Some(pk) = self.keys.get(kid) else { return err("signature is by a different key than the pinned ones") };
            let Some(mk) = self.ml.get(mkid) else { return err("signature is by an ML-DSA-65 key that is not pinned") };
            if d["manifest"].as_str() != Some(id) {
                return err("signature names a different manifest");
            }
            let sha = d["manifest_sha"].as_str().unwrap_or("");
            if sha != shake_bytes(&[mf]) {
                return err("manifest bytes do not match the signed hash");
            }
            let dsig = d["dsig"].as_str().ok_or("manifest signature has no dual signature")?;
            return crate::pq::verify_dual(dsig, &sign_msg_v2(id, sha, kid, mkid), crate::pq::CTX_MANIFEST, pk, mk).map_err(|e| format!("dual signature: {e}").into());
        }
        if require_v2 {
            return err("downgrade: Ed25519-only manifest signature after the cutover to ed25519+ml-dsa-65/v2");
        }
        self.verify_manifest(id, mf, sigdoc)
    }

    /// The lineage layer of manifest `id` must be the layer the signed manifest names: its name is the hash of its
    /// content and equals `id`, its parent and ops are the manifest's, and a pinned Ed25519 key signed it.
    pub fn check_lineage(&self, g: &Gcs, id: &str, m: &Manifest) -> Res<()> {
        let (b, _) = g.get(&format!("layers/{id}"), None)?.ok_or_else(|| format!("layer {} not found", &id[..12]))?;
        let l: LayerW = serde_json::from_slice(&b).map_err(|_| format!("layer {}: malformed", &id[..12]))?;
        if l.name != id {
            return err(format!("layer object layers/{} names a different layer {} (swapped)", &id[..12], &l.name[..l.name.len().min(12)]));
        }
        if layer_name(&l.parents, &l.meta, &l.ops) != id {
            return err(format!("layer {}: content does not match its name (altered)", &id[..12]));
        }
        let parents: Vec<String> = m.parent.iter().cloned().collect();
        let same_ops = if m.kind == "full" {
            let mut t = Tree::new();
            apply_ops(&mut t, &l.ops);
            t == m.tree
        } else {
            l.ops == m.ops
        };
        if l.parents != parents || !same_ops {
            return err(format!("layer {}: parent or ops differ from the manifest", &id[..12]));
        }
        if !self.keys.values().any(|pk| verify_layer(&l, &hex(pk)).is_ok()) {
            return err(format!("layer {}: not signed by a pinned key", &id[..12]));
        }
        Ok(())
    }

    pub fn verify_manifest(&self, id: &str, mf: &[u8], sigdoc: &[u8]) -> Res<()> {
        let d: Value = serde_json::from_slice(sigdoc).map_err(|e| format!("bad signature document: {e}"))?;
        if d["alg"] != "ed25519" || d["v"] != 1 {
            return err("unsupported signature algorithm");
        }
        let Some(pubkey) = d["key_id"].as_str().and_then(|k| self.keys.get(k)) else {
            return err("signature is by a different key than the pinned ones");
        };
        if d["manifest"].as_str() != Some(id) {
            return err("signature names a different manifest");
        }
        if d["manifest_sha"].as_str() != Some(&shake_bytes(&[mf])) {
            return err("manifest bytes do not match the signed hash");
        }
        let sg: [u8; 64] = d["sig"].as_str().and_then(unhex).and_then(|v| v.try_into().ok()).ok_or("bad signature encoding")?;
        VerifyingKey::from_bytes(pubkey)?.verify(&sign_msg(id, mf), &Signature::from_bytes(&sg)).map_err(|_| "Ed25519 signature does not verify")?;
        Ok(())
    }
}

/// Negative tests on a real (manifest, signature) pair: every tampering must be rejected.
pub fn negative_suite(ver: &Ver, id: &str, mf: &[u8], sigdoc: &[u8]) -> Value {
    let mut cases = Vec::new();
    let mut run = |name: &str, m: &[u8], s: &[u8], v: &Ver| {
        let r = v.verify_manifest(id, m, s);
        cases.push(json!({"case": name, "rejected": r.is_err(), "reason": r.err().map(|e| e.to_string())}));
    };
    run("untouched", mf, sigdoc, ver);
    let mut flipped = mf.to_vec();
    let at = flipped.len() / 2;
    flipped[at] ^= 1;
    run("one byte flipped in the manifest", &flipped, sigdoc, ver);
    // a forger who also rewrites the signed hash still cannot produce the signature
    let mut forged: Value = serde_json::from_slice(sigdoc).unwrap_or_default();
    forged["manifest_sha"] = json!(shake_bytes(&[&flipped]));
    run("flipped manifest, hash field rewritten to match", &flipped, &serde_json::to_vec(&forged).unwrap(), ver);
    let mut bad = serde_json::from_slice::<Value>(sigdoc).unwrap_or_default();
    let s = bad["sig"].as_str().unwrap_or("").to_string();
    let mut sb = s.into_bytes();
    if !sb.is_empty() {
        sb[10] = if sb[10] == b'0' { b'1' } else { b'0' };
    }
    bad["sig"] = json!(String::from_utf8_lossy(&sb));
    run("one byte flipped in the signature", mf, &serde_json::to_vec(&bad).unwrap(), ver);
    let other = SigningKey::generate(&mut rand_core::OsRng);
    run("signed by another key", mf, &sign_manifest(&other, id, mf), ver);
    let expect_pass = cases[0]["rejected"] == false;
    let all_rejected = cases[1..].iter().all(|c| c["rejected"] == true);
    json!({"untouched_verifies": expect_pass, "all_tampered_rejected": all_rejected, "cases": cases})
}

// ---- tree helpers ----
