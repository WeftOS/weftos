//! ADR-130 gate 7 spike: a signed `head/master`. The head document carries `{manifest_id (= head), manifest_sha, seq,
//! prev_manifest_id, signer_key_id, issued_at}` and a detached Ed25519 signature over those fields, written in the same
//! compare-and-swap as the head itself. A reader accepts a head only if (1) it is signed by a key the reader pinned and
//! (2) its `seq` is not lower than the last `seq` the reader accepted (persisted per reader), which closes the rollback
//! gap that signing the manifest alone leaves open.
use crate::common::*;
use crate::gcs::*;
use crate::pq::{verify_dual, Signer, CTX_HEAD, SUITE};
use crate::sc::{fingerprint, Ver};
use ed25519_dalek::{Signature, Signer as _, SigningKey, Verifier, VerifyingKey};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static SIGNER: OnceLock<Signer> = OnceLock::new();
static CHAIN: OnceLock<String> = OnceLock::new();

/// Sign every head this process writes (set once, from the CLI). With an ML-DSA-65 key the heads are v2.
pub fn set_signer(k: Signer) {
    let _ = SIGNER.set(k);
}

pub fn signer() -> Option<&'static Signer> {
    SIGNER.get()
}

/// The logical chain a v2 head is bound to (default `master`).
pub fn set_chain(c: &str) {
    let _ = CHAIN.set(c.to_string());
}

pub fn chain() -> &'static str {
    CHAIN.get().map(|s| s.as_str()).unwrap_or("master")
}

/// The v1 signed message: a domain tag and the head's fields, NUL-separated.
fn head_msg(d: &HeadDoc) -> Vec<u8> {
    let f = [
        d.head.clone(),
        d.manifest_sha.clone(),
        d.seq.to_string(),
        d.prev_manifest_id.clone().unwrap_or_default(),
        d.signer_key_id.clone().unwrap_or_default(),
        d.issued_at.map(|t| t.to_string()).unwrap_or_default(),
    ];
    let mut m = b"weft-seed-head-v1\0".to_vec();
    m.extend_from_slice(f.join("\0").as_bytes());
    m
}

/// The v2 signed message: the suite name and the chain first, then the v1 fields and both key ids.
pub(crate) fn head_msg_v2(d: &HeadDoc) -> Vec<u8> {
    let f = [
        d.suite.clone().unwrap_or_default(),
        d.chain.clone().unwrap_or_default(),
        d.head.clone(),
        d.manifest_sha.clone(),
        d.seq.to_string(),
        d.prev_manifest_id.clone().unwrap_or_default(),
        d.signer_key_id.clone().unwrap_or_default(),
        d.mldsa_key_id.clone().unwrap_or_default(),
        d.issued_at.map(|t| t.to_string()).unwrap_or_default(),
    ];
    let mut m = b"weft-seed-head-v2\0".to_vec();
    m.extend_from_slice(f.join("\0").as_bytes());
    m
}

/// v1: fill in `signer_key_id`, `issued_at` and `sig` (hex Ed25519).
pub fn sign_head_v1(d: &mut HeadDoc, key: &SigningKey) {
    d.v = 1;
    d.signer_key_id = Some(fingerprint(&key.verifying_key().to_bytes()));
    d.issued_at = Some(d.published_ms);
    d.sig = Some(hex(&key.sign(&head_msg(d)).to_bytes()));
}

/// v2 when the signer has an ML-DSA-65 key (chain, suite, both key ids, dual signature), else v1.
pub fn sign_head(d: &mut HeadDoc, k: &Signer) {
    if k.ml.is_none() {
        return sign_head_v1(d, &k.ed);
    }
    sign_head_v2(d, k, chain()).expect("dual sign");
}

pub fn sign_head_v2(d: &mut HeadDoc, k: &Signer, chain: &str) -> Res<()> {
    d.v = 2;
    d.sig = None;
    d.chain = Some(chain.to_string());
    d.suite = Some(SUITE.as_str().to_string());
    d.signer_key_id = Some(k.ed_id());
    d.mldsa_key_id = k.ml_id();
    d.issued_at = Some(d.published_ms);
    d.dsig = Some(k.dual(&head_msg_v2(d), CTX_HEAD)?);
    Ok(())
}

/// The reader's persisted view: the last accepted seq and manifest, and whether it has cut over to v2.
#[derive(Clone, Debug, Default)]
pub struct ReaderState {
    pub last_seq: u64,
    pub last_manifest: String,
    pub pq_cutover: bool,
}

fn read_state(p: &Path) -> Res<ReaderState> {
    match std::fs::read(p) {
        Ok(b) => {
            let v: Value = serde_json::from_slice(&b).map_err(|e| format!("reader state {}: {e}", p.display()))?;
            Ok(ReaderState { last_seq: v["last_seq"].as_u64().unwrap_or(0), last_manifest: v["last_manifest"].as_str().unwrap_or("").to_string(), pq_cutover: v["pq_cutover"].as_bool().unwrap_or(false) })
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(ReaderState::default()),
        Err(e) => err(format!("reader state {}: {e}", p.display())),
    }
}

fn write_state(p: &Path, s: &ReaderState) -> Res<()> {
    let tmp: PathBuf = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec(&json!({"last_seq": s.last_seq, "last_manifest": s.last_manifest, "pq_cutover": s.pq_cutover}))?)?;
    std::fs::rename(&tmp, p)?;
    Ok(())
}

impl Ver {
    /// Accept or refuse a head. Nothing is written: an accepted head becomes pending and is recorded by `commit`,
    /// which a join calls only after every object the head names has verified (so a refused head never advances).
    pub fn check_head(&self, d: &HeadDoc) -> Res<()> {
        let st = match &self.state { Some(p) => read_state(p)?, None => ReaderState::default() };
        let cut = st.pq_cutover || self.require_pq;
        let pq = match d.v {
            2 => {
                if d.suite.as_deref() != Some(SUITE.as_str()) {
                    return err(format!("head refused: suite {:?} is not {}", d.suite.as_deref().unwrap_or(""), SUITE.as_str()));
                }
                if d.chain.as_deref() != Some(self.chain.as_str()) {
                    return err(format!("head refused: chain {:?}, this reader follows {:?}", d.chain.as_deref().unwrap_or(""), self.chain));
                }
                let (Some(kid), Some(mkid), Some(dsig)) = (d.signer_key_id.as_deref(), d.mldsa_key_id.as_deref(), d.dsig.as_deref()) else {
                    return err("head refused: unsigned (v2 head without its dual signature or key ids)");
                };
                let Some(pk) = self.keys.get(kid) else {
                    return err(format!("head refused: signed by unknown key {}", &kid[..kid.len().min(12)]));
                };
                let Some(mk) = self.ml.get(mkid) else {
                    return err(format!("head refused: signed by unknown ML-DSA-65 key {}", &mkid[..mkid.len().min(12)]));
                };
                verify_dual(dsig, &head_msg_v2(d), CTX_HEAD, pk, mk).map_err(|e| format!("head refused: {e}"))?;
                true
            }
            1 => {
                let (Some(kid), Some(sig)) = (d.signer_key_id.as_deref(), d.sig.as_deref()) else {
                    return err("head refused: unsigned");
                };
                if cut {
                    return err("head refused: downgrade, an Ed25519-only (v1) head after this reader cut over to ed25519+ml-dsa-65/v2");
                }
                let Some(pk) = self.keys.get(kid) else {
                    return err(format!("head refused: signed by unknown key {}", &kid[..kid.len().min(12)]));
                };
                let sg: [u8; 64] = unhex(sig).and_then(|v| v.try_into().ok()).ok_or("head refused: bad signature encoding")?;
                VerifyingKey::from_bytes(pk)?.verify(&head_msg(d), &Signature::from_bytes(&sg)).map_err(|_| "head refused: Ed25519 signature does not verify")?;
                false
            }
            v => return err(format!("head refused: unknown head version {v}")),
        };
        if self.state.is_some() {
            if d.seq < st.last_seq {
                return err(format!("head refused: rollback, seq {} is lower than the last accepted {}", d.seq, st.last_seq));
            }
            if d.seq == st.last_seq && d.head != st.last_manifest && !st.last_manifest.is_empty() {
                return err(format!("head refused: seq {} was already accepted for a different manifest", d.seq));
            }
        }
        self.pq_now.store(cut || pq, std::sync::atomic::Ordering::SeqCst);
        *self.pending.lock().unwrap() = Some(ReaderState { last_seq: d.seq, last_manifest: d.head.clone(), pq_cutover: cut || pq });
        Ok(())
    }

    /// Record the pending head (after everything it names has verified).
    pub fn commit(&self) -> Res<()> {
        if let (Some(p), Some(s)) = (&self.state, self.pending.lock().unwrap().take()) {
            write_state(p, &s)?;
        }
        Ok(())
    }

    /// Manifests must carry a v2 dual signature: the reader has cut over (or this head is v2).
    pub fn pq_required(&self) -> bool {
        self.require_pq || self.pq_now.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Where the self-test publishes its heads: a prefix in the bucket (CAS on `<prefix>/master`) or a local directory.
pub enum Backing<'a> {
    Bucket(&'a Gcs, String),
    Dir(PathBuf),
}

impl Backing<'_> {
    fn key(&self) -> String {
        match self {
            Backing::Bucket(_, p) => format!("{p}/master"),
            Backing::Dir(d) => d.join("master").display().to_string(),
        }
    }

    /// Current (bytes, generation); generation 0 when absent.
    fn get(&self) -> Res<(Vec<u8>, i64)> {
        match self {
            Backing::Bucket(g, _) => Ok(g.get(&self.key(), None)?.unwrap_or((Vec::new(), 0))),
            Backing::Dir(d) => Ok(match std::fs::read(d.join("master")) {
                Ok(b) => (b, std::fs::read_to_string(d.join("master.gen"))?.trim().parse()?),
                Err(_) => (Vec::new(), 0),
            }),
        }
    }

    /// Compare-and-swap write; false on a precondition failure.
    fn put(&self, data: &[u8], if_gen: i64) -> Res<bool> {
        match self {
            Backing::Bucket(g, _) => Ok(matches!(g.put(&self.key(), data, Some(if_gen))?, Put::Ok(_))),
            Backing::Dir(d) => {
                std::fs::create_dir_all(d)?;
                let (_, cur) = self.get()?;
                if cur != if_gen {
                    return Ok(false);
                }
                std::fs::write(d.join("master"), data)?;
                std::fs::write(d.join("master.gen"), (cur + 1).to_string())?;
                Ok(true)
            }
        }
    }

    fn delete(&self) -> Res<()> {
        match self {
            Backing::Bucket(g, _) => g.delete(&self.key()),
            Backing::Dir(d) => {
                let _ = std::fs::remove_dir_all(d);
                Ok(())
            }
        }
    }
}

fn mk_head(manifest: &str, seq: u64, prev: Option<&str>, key: &SigningKey) -> HeadDoc {
    let mut d = HeadDoc {
        v: 1,
        head: manifest.to_string(),
        manifest: format!("manifest/{manifest}"),
        manifest_sha: shake_bytes(&[manifest.as_bytes()]),
        manifest_bytes: 0,
        seq,
        published_ms: now_ms() as u64,
        note: "head self-test".into(),
        prev_manifest_id: prev.map(String::from),
        ..Default::default()
    };
    sign_head_v1(&mut d, key);
    d
}

/// A reader's view: fetch the head from the backing store, parse it, and run the check.
fn read_and_check(b: &Backing, ver: &Ver) -> Res<Result<HeadDoc, String>> {
    let (bytes, _) = b.get()?;
    let d: HeadDoc = serde_json::from_slice(&bytes)?;
    Ok(ver.check_head(&d).and_then(|_| ver.commit()).map(|_| d).map_err(|e| e.to_string()))
}

/// The four required cases plus the neighbours that make them meaningful. Every `expect` is stated up front; the run
/// fails (returns `all_as_expected: false`) if any case does otherwise.
pub fn selftest(b: &Backing, state: &Path) -> Res<Value> {
    let _ = std::fs::remove_file(state);
    let (ka, kb) = (SigningKey::generate(&mut rand_core::OsRng), SigningKey::generate(&mut rand_core::OsRng));
    let mut trusted = std::collections::BTreeMap::new();
    trusted.insert(fingerprint(&ka.verifying_key().to_bytes()), ka.verifying_key().to_bytes());
    let reader = || Ver::new(trusted.clone()).with_state(state.to_path_buf());
    let mut cases: Vec<Value> = Vec::new();
    let mut ok = true;
    let mut rec = |name: &str, expect_accept: bool, r: Result<HeadDoc, String>| {
        let accepted = r.is_ok();
        ok &= accepted == expect_accept;
        cases.push(json!({"case": name, "expect": if expect_accept { "accepted" } else { "refused" }, "got": if accepted { "accepted" } else { "refused" }, "reason": r.err(), "as_expected": accepted == expect_accept}));
    };
    let publish = |d: &HeadDoc| -> Res<()> {
        let (_, gen) = b.get()?;
        if !b.put(&serde_json::to_vec(d)?, gen)? {
            return err("self-test CAS lost");
        }
        Ok(())
    };
    let (m1, m2, m3) = ("m1".repeat(32), "m2".repeat(32), "m3".repeat(32));
    // 1. a valid head
    let h1 = mk_head(&m1, 1, None, &ka);
    publish(&h1)?;
    rec("valid head, seq 1", true, read_and_check(b, &reader())?);
    let h2 = mk_head(&m2, 2, Some(&m1), &ka);
    publish(&h2)?;
    rec("valid head, seq 2 (prev = seq 1's manifest)", true, read_and_check(b, &reader())?);
    // 2. rollback: the older, validly signed head is published again; the reader (new process, state from disk) refuses it
    publish(&h1)?;
    rec("rollback: re-published seq 1, validly signed", false, read_and_check(b, &reader())?);
    // same seq, different manifest, validly signed (a fork)
    publish(&mk_head(&m3, 2, Some(&m1), &ka))?;
    rec("fork: seq 2 again but a different manifest, validly signed", false, read_and_check(b, &reader())?);
    // 3. tampered heads (each field changed after signing)
    let h3 = mk_head(&m3, 3, Some(&m2), &ka);
    for (name, f) in [
        ("tampered: manifest id swapped", Box::new(|d: &mut HeadDoc| d.head = m1.clone()) as Box<dyn Fn(&mut HeadDoc)>),
        ("tampered: seq raised", Box::new(|d: &mut HeadDoc| d.seq = 99)),
        ("tampered: prev manifest changed", Box::new(|d: &mut HeadDoc| d.prev_manifest_id = Some(m1.clone()))),
        ("tampered: issued_at changed", Box::new(|d: &mut HeadDoc| d.issued_at = d.issued_at.map(|t| t + 1))),
        ("tampered: manifest_sha changed", Box::new(|d: &mut HeadDoc| d.manifest_sha = "00".repeat(32))),
        ("tampered: signature byte flipped", Box::new(|d: &mut HeadDoc| {
            let mut s = d.sig.clone().unwrap().into_bytes();
            s[7] = if s[7] == b'0' { b'1' } else { b'0' };
            d.sig = Some(String::from_utf8(s).unwrap());
        })),
    ] {
        let mut t = h3.clone();
        f(&mut t);
        publish(&t)?;
        rec(name, false, read_and_check(b, &reader())?);
    }
    // 4. unknown key: validly signed, but by a key the reader did not pin; and the same key claiming to be the pinned one
    publish(&mk_head(&m3, 3, Some(&m2), &kb))?;
    rec("unknown key: signed by a key outside the trusted list", false, read_and_check(b, &reader())?);
    let mut imp = mk_head(&m3, 3, Some(&m2), &kb);
    imp.signer_key_id = Some(fingerprint(&ka.verifying_key().to_bytes()));
    publish(&imp)?;
    rec("unknown key: signed by B but naming the trusted key's id", false, read_and_check(b, &reader())?);
    let mut unsigned = h3.clone();
    unsigned.signer_key_id = None;
    unsigned.sig = None;
    publish(&unsigned)?;
    rec("unsigned head (the pre-signing format)", false, read_and_check(b, &reader())?);
    // refusals must not have moved the reader's state: the next valid head is accepted
    publish(&h3)?;
    rec("valid head, seq 3, after all the refusals", true, read_and_check(b, &reader())?);
    publish(&h3)?;
    rec("same head read again (same seq, same manifest)", true, read_and_check(b, &reader())?);
    let st = std::fs::read_to_string(state)?;
    b.delete()?;
    Ok(json!({"all_as_expected": ok, "reader_state_at_end": serde_json::from_str::<Value>(&st)?, "cases": cases}))
}
