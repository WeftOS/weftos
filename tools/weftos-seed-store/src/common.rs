//! Wire types, hashing, signing, and the tree model shared by client and server.
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha3::digest::{ExtendableOutput, Update, XofReader};
use sha3::Shake256;
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

pub type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn err<T>(m: impl Into<String>) -> Res<T> {
    Err(m.into().into())
}

/// A file or symlink. Directories are implied by paths (git has none either).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct Ent {
    pub mode: u32,
    pub size: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "op")]
pub enum OpW {
    Rm { path: String },
    Put { path: String, ent: Ent },
}

impl OpW {
    pub fn path(&self) -> &str {
        match self {
            OpW::Rm { path } | OpW::Put { path, .. } => path,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MetaW {
    pub author: String,
    pub email: String,
    pub time: i64,
    pub message: String,
    pub machine: String,
    pub role: String,
    pub wave: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct LayerW {
    pub name: String,
    pub parents: Vec<String>,
    pub meta: MetaW,
    pub ops: Vec<OpW>,
    pub signer: String,
    pub sig: String,
}

pub type Tree = BTreeMap<String, Ent>;

/// One indexed path of a drive: the entry it was last sealed or placed as, and the mtime (ns since the epoch) it had then.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct IdxEnt {
    pub ent: Ent,
    pub mtime_ns: i64,
}

/// Blobs of this size or more bypass a write-behind ring (the seed-store ring and the drive's own log share the threshold).
pub const RING_SMALL_MAX: u64 = 256 * 1024;

/// A fresh Ed25519 key from the OS random source (`getrandom`: `/dev/urandom` on unix, `BCryptGenRandom` on Windows).
pub fn new_signing_key() -> SigningKey {
    SigningKey::generate(&mut rand_core::OsRng)
}

/// Where a small blob lives inside a pack object.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Loc {
    pub pack: String,
    pub off: u64,
    pub len: u64,
}

/// Blobs under this size are packed together on upload.
pub const PACK_SMALL: u64 = 512 * 1024;
pub const PACK_TARGET: u64 = 8 * 1024 * 1024;

pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

pub fn shake_bytes(parts: &[&[u8]]) -> String {
    let mut h = Shake256::default();
    for p in parts {
        h.update(p);
    }
    let mut out = [0u8; 32];
    XofReader::read(&mut h.finalize_xof(), &mut out);
    hex(&out)
}

/// Streaming SHAKE-256 (32 bytes) of a file.
pub fn hash_file(p: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(p)?;
    let mut h = Shake256::default();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let mut out = [0u8; 32];
    XofReader::read(&mut h.finalize_xof(), &mut out);
    Ok(hex(&out))
}

fn lp(o: &mut Vec<u8>, b: &[u8]) {
    o.extend_from_slice(&(b.len() as u32).to_le_bytes());
    o.extend_from_slice(b);
}

/// Sort ops canonically: removes first, then puts, each by path.
pub fn sort_ops(ops: &mut [OpW]) {
    ops.sort_by(|a, b| {
        let ka = (matches!(a, OpW::Put { .. }), a.path());
        let kb = (matches!(b, OpW::Put { .. }), b.path());
        ka.cmp(&kb)
    });
}

pub fn canonical(parents: &[String], m: &MetaW, ops: &[OpW]) -> Vec<u8> {
    let mut o = b"weft-mesh-layer-v1\0".to_vec();
    o.extend_from_slice(&(parents.len() as u32).to_le_bytes());
    for p in parents {
        lp(&mut o, p.as_bytes());
    }
    for s in [&m.author, &m.email, &m.message, &m.machine, &m.role] {
        lp(&mut o, s.as_bytes());
    }
    o.extend_from_slice(&m.time.to_le_bytes());
    o.extend_from_slice(&m.wave.to_le_bytes());
    o.extend_from_slice(&(ops.len() as u32).to_le_bytes());
    for op in ops {
        match op {
            OpW::Rm { path } => {
                o.push(0);
                lp(&mut o, path.as_bytes());
            }
            OpW::Put { path, ent } => {
                o.push(1);
                lp(&mut o, path.as_bytes());
                o.extend_from_slice(&ent.mode.to_le_bytes());
                o.extend_from_slice(&ent.size.to_le_bytes());
                lp(&mut o, ent.hash.as_bytes());
                lp(&mut o, ent.link.as_deref().unwrap_or("").as_bytes());
                o.push(ent.link.is_some() as u8);
            }
        }
    }
    o
}

pub fn layer_name(parents: &[String], m: &MetaW, ops: &[OpW]) -> String {
    shake_bytes(&[&canonical(parents, m, ops)])
}

pub fn sign_layer(key: &SigningKey, machine: &str, parents: Vec<String>, meta: MetaW, mut ops: Vec<OpW>) -> LayerW {
    sort_ops(&mut ops);
    let name = layer_name(&parents, &meta, &ops);
    let sig = hex(&key.sign(name.as_bytes()).to_bytes());
    LayerW { name, parents, meta, ops, signer: machine.to_string(), sig }
}

pub fn verify_layer(l: &LayerW, pubkey_hex: &str) -> Res<()> {
    if layer_name(&l.parents, &l.meta, &l.ops) != l.name {
        return err("layer name does not match its content");
    }
    let pk: [u8; 32] = unhex(pubkey_hex).and_then(|v| v.try_into().ok()).ok_or("bad pubkey")?;
    let sg: [u8; 64] = unhex(&l.sig).and_then(|v| v.try_into().ok()).ok_or("bad signature encoding")?;
    VerifyingKey::from_bytes(&pk)?.verify(l.name.as_bytes(), &Signature::from_bytes(&sg))?;
    Ok(())
}

pub fn apply_ops(t: &mut Tree, ops: &[OpW]) {
    for op in ops {
        match op {
            OpW::Rm { path } => {
                t.remove(path);
            }
            OpW::Put { path, ent } => {
                t.insert(path.clone(), ent.clone());
            }
        }
    }
}

/// Ops that turn `from` into `to`.
pub fn diff_trees(from: &Tree, to: &Tree) -> Vec<OpW> {
    let mut ops = Vec::new();
    for (p, e) in from {
        match to.get(p) {
            None => ops.push(OpW::Rm { path: p.clone() }),
            Some(n) if n != e => ops.push(OpW::Put { path: p.clone(), ent: n.clone() }),
            _ => {}
        }
    }
    for (p, e) in to {
        if !from.contains_key(p) {
            ops.push(OpW::Put { path: p.clone(), ent: e.clone() });
        }
    }
    sort_ops(&mut ops);
    ops
}

/// Paths git would ignore: build output and dependency trees. The integrator skips them.
pub fn git_ignored(path: &str) -> bool {
    path.split('/').any(|c| matches!(c, "node_modules" | "target" | ".cargo-home" | ".mesh" | ".ci-results" | ".next"))
}

pub fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()
}

pub fn read_env_file(p: &Path) -> Res<BTreeMap<String, String>> {
    let s = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(s.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
        .collect())
}
