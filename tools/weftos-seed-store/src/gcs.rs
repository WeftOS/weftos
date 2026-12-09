//! ADR-130 gate 3: a GCS seed bucket as the store behind a mesh head.
//! Objects: `packs/<hash>`, `layers/<id>`, `manifest/<id>` (immutable, written with
//! `x-goog-if-generation-match: 0`) and `head/master` (moved only by generation compare-and-swap).
//! Auth is one of: the metadata server's token (on the VM), a bearer token from the environment,
//! or a map of pre-signed V4 URLs minted elsewhere.
use crate::common::*;
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub static CALLS: AtomicU64 = AtomicU64::new(0);
pub static GETS: AtomicU64 = AtomicU64::new(0);
pub static PUTS: AtomicU64 = AtomicU64::new(0);
pub static UP: AtomicU64 = AtomicU64::new(0);
pub static DOWN: AtomicU64 = AtomicU64::new(0);
pub static RETRIES: AtomicU64 = AtomicU64::new(0);
pub static PRECOND: AtomicU64 = AtomicU64::new(0);

pub const HOST: &str = "storage.googleapis.com";
/// The JSON/XML API base every object and list request goes to. Defaults to `https://storage.googleapis.com`;
/// set `WEFT_GCS_BASE` (e.g. `http://127.0.0.1:19480` for a loopback fake or an S3/GCS-compatible test endpoint)
/// to point the store elsewhere. A trailing `/` is ignored. Pre-signed V4 URLs (`sign_get`/`sign_put`) are
/// always minted for the real GCS host, since only GCS accepts those signatures.
pub const DEFAULT_BASE: &str = "https://storage.googleapis.com";

/// Read on every request (not cached), so a process or test can repoint it; the cost is one env lookup.
pub fn base() -> String {
    base_from(std::env::var("WEFT_GCS_BASE").ok().as_deref())
}

fn base_from(v: Option<&str>) -> String {
    match v.map(str::trim) {
        Some(b) if !b.is_empty() => b.trim_end_matches('/').to_string(),
        _ => DEFAULT_BASE.to_string(),
    }
}
pub const HEAD_KEY: &str = "head/master";

pub enum Auth {
    Metadata(Mutex<(String, Instant)>),
    Token(String),
    Urls(HashMap<String, String>),
}

pub struct Gcs {
    pub agent: ureq::Agent,
    pub bucket: String,
    /// Every key is read and written under this prefix (e.g. `spike/g8/c01/`), so a test chain is a complete,
    /// separate store; empty for the real one. Callers always use unprefixed keys.
    pub prefix: String,
    auth: Auth,
}

pub enum Put {
    Ok(i64),
    Precondition,
}

pub fn new_agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(10)).timeout(Duration::from_secs(600)).max_idle_connections_per_host(64).build()
}

pub fn metadata(path: &str) -> Res<String> {
    let r = ureq::get(&format!("http://metadata.google.internal/computeMetadata/v1/{path}")).set("Metadata-Flavor", "Google").timeout(Duration::from_secs(5)).call()?;
    Ok(r.into_string()?)
}

impl Gcs {
    /// `auth`: `metadata`, `env` (bearer token in $GCS_TOKEN) or `urls:<file>` (JSON map key -> signed URL).
    pub fn new(bucket: &str, auth: &str) -> Res<Gcs> {
        let auth = match auth {
            "metadata" => Auth::Metadata(Mutex::new((String::new(), Instant::now()))),
            "env" => Auth::Token(std::env::var("GCS_TOKEN").map_err(|_| "GCS_TOKEN not set")?),
            u if u.starts_with("urls:") => Auth::Urls(serde_json::from_slice(&std::fs::read(&u[5..])?)?),
            _ => return err("auth: metadata | env | urls:<file>"),
        };
        Ok(Gcs { agent: new_agent(), bucket: bucket.to_string(), prefix: String::new(), auth })
    }

    pub fn with_prefix(mut self, prefix: &str) -> Gcs {
        self.prefix = prefix.to_string();
        self
    }

    /// The object name in the bucket for an unprefixed key.
    pub fn full(&self, key: &str) -> String {
        format!("{}{key}", self.prefix)
    }

    /// A second handle with the same credentials (for a renewal thread).
    pub fn clone_auth(g: &Gcs, bucket: &str) -> Res<Gcs> {
        let auth = match &g.auth {
            Auth::Metadata(_) => Auth::Metadata(Mutex::new((String::new(), Instant::now()))),
            Auth::Token(t) => Auth::Token(t.clone()),
            Auth::Urls(u) => Auth::Urls(u.clone()),
        };
        Ok(Gcs { agent: new_agent(), bucket: bucket.to_string(), prefix: g.prefix.clone(), auth })
    }

    fn bearer(&self) -> Res<Option<String>> {
        match &self.auth {
            Auth::Token(t) => Ok(Some(t.clone())),
            Auth::Urls(_) => Ok(None),
            Auth::Metadata(m) => {
                let mut g = m.lock().unwrap();
                if g.0.is_empty() || Instant::now() >= g.1 {
                    let v: serde_json::Value = serde_json::from_str(&metadata("instance/service-accounts/default/token")?)?;
                    let ttl = v["expires_in"].as_u64().unwrap_or(300).saturating_sub(60);
                    *g = (v["access_token"].as_str().ok_or("no access_token")?.to_string(), Instant::now() + Duration::from_secs(ttl));
                }
                Ok(Some(g.0.clone()))
            }
        }
    }

    pub fn token(&self) -> Res<String> {
        self.bearer()?.ok_or_else(|| "no bearer token in this auth mode".into())
    }

    fn url(&self, key: &str) -> Res<String> {
        if let Auth::Urls(m) = &self.auth {
            let k = self.full(key);
            return m.get(&k).cloned().ok_or_else(|| format!("no signed URL for {k}").into());
        }
        Ok(format!("{}/{}/{}", base(), self.bucket, self.full(key)))
    }

    fn call(&self, method: &str, key: &str, range: Option<(u64, u64)>, if_gen: Option<i64>, body: Option<&[u8]>) -> Res<(u16, ureq::Response)> {
        let mut last = String::new();
        for attempt in 0..5u32 {
            let mut rq = self.agent.request(method, &self.url(key)?);
            if let Some(t) = self.bearer()? {
                rq = rq.set("Authorization", &format!("Bearer {t}"));
            }
            if let Some((a, b)) = range {
                rq = rq.set("Range", &format!("bytes={}-{}", a, b - 1));
            }
            if let Some(g) = if_gen {
                rq = rq.set("x-goog-if-generation-match", &g.to_string());
            }
            CALLS.fetch_add(1, Relaxed);
            let r = match body {
                Some(b) => rq.set("Content-Type", "application/octet-stream").send_bytes(b),
                None => rq.call(),
            };
            match r {
                Ok(resp) => return Ok((resp.status(), resp)),
                Err(ureq::Error::Status(c, resp)) if c != 429 && c < 500 => return Ok((c, resp)),
                Err(ureq::Error::Status(c, _)) => last = format!("status {c}"),
                Err(ureq::Error::Transport(t)) => last = format!("transport: {:?}", t.kind()),
            }
            RETRIES.fetch_add(1, Relaxed);
            std::thread::sleep(Duration::from_millis(150 << attempt));
        }
        err(format!("gcs {method} {key}: {last}"))
    }

    /// Whole object (or a byte range [a, b)); also the object's generation. None on 404.
    pub fn get(&self, key: &str, range: Option<(u64, u64)>) -> Res<Option<(Vec<u8>, i64)>> {
        GETS.fetch_add(1, Relaxed);
        let (c, resp) = self.call("GET", key, range, None, None)?;
        match c {
            200 | 206 => {
                let g = resp.header("x-goog-generation").and_then(|x| x.parse().ok()).unwrap_or(0);
                let mut d = Vec::new();
                resp.into_reader().read_to_end(&mut d)?;
                DOWN.fetch_add(d.len() as u64, Relaxed);
                Ok(Some((d, g)))
            }
            404 => Ok(None),
            c => err(format!("gcs GET {key}: status {c}")),
        }
    }

    /// (size, generation) of an object, None on 404.
    pub fn head(&self, key: &str) -> Res<Option<(u64, i64)>> {
        let (c, resp) = self.call("HEAD", key, None, None, None)?;
        match c {
            200 => Ok(Some((resp.header("content-length").and_then(|x| x.parse().ok()).unwrap_or(0), resp.header("x-goog-generation").and_then(|x| x.parse().ok()).unwrap_or(0)))),
            404 => Ok(None),
            c => err(format!("gcs HEAD {key}: status {c}")),
        }
    }

    /// Objects under `prefix`: (name, size, generation, timeCreated as RFC 3339). Needs a bearer token (JSON API).
    pub fn list(&self, prefix: &str) -> Res<Vec<(String, u64, i64, String)>> {
        let mut out = Vec::new();
        let mut page = String::new();
        loop {
            GETS.fetch_add(1, Relaxed);
            CALLS.fetch_add(1, Relaxed);
            let url = format!(
                "{}/storage/v1/b/{}/o?prefix={}&fields=items(name,size,generation,timeCreated),nextPageToken{}",
                base(),
                self.bucket,
                enc(&self.full(prefix)),
                if page.is_empty() { String::new() } else { format!("&pageToken={}", enc(&page)) }
            );
            let r = self.agent.get(&url).set("Authorization", &format!("Bearer {}", self.token()?)).call().map_err(|e| format!("gcs list {prefix}: {e}"))?;
            let v: serde_json::Value = r.into_json()?;
            for i in v["items"].as_array().cloned().unwrap_or_default() {
                let name = i["name"].as_str().unwrap_or("");
                out.push((
                    name.strip_prefix(self.prefix.as_str()).unwrap_or(name).to_string(),
                    i["size"].as_str().and_then(|x| x.parse().ok()).unwrap_or(0),
                    i["generation"].as_str().and_then(|x| x.parse().ok()).unwrap_or(0),
                    i["timeCreated"].as_str().unwrap_or("").to_string(),
                ));
            }
            match v["nextPageToken"].as_str() {
                Some(t) => page = t.to_string(),
                None => return Ok(out),
            }
        }
    }

    /// Delete an object (404 counts as deleted).
    pub fn delete(&self, key: &str) -> Res<()> {
        let (c, _) = self.call("DELETE", key, None, None, None)?;
        match c {
            200 | 204 | 404 => Ok(()),
            c => err(format!("gcs DELETE {key}: status {c}")),
        }
    }

    /// Write with a generation precondition (0 = only if absent).
    pub fn put(&self, key: &str, data: &[u8], if_gen: Option<i64>) -> Res<Put> {
        PUTS.fetch_add(1, Relaxed);
        let (c, resp) = self.call("PUT", key, None, if_gen, Some(data))?;
        match c {
            200 | 201 => {
                UP.fetch_add(data.len() as u64, Relaxed);
                Ok(Put::Ok(resp.header("x-goog-generation").and_then(|x| x.parse().ok()).unwrap_or(0)))
            }
            412 => {
                PRECOND.fetch_add(1, Relaxed);
                Ok(Put::Precondition)
            }
            c => err(format!("gcs PUT {key}: status {c}")),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Manifest {
    pub v: u32,
    pub id: String,
    /// "full" (whole tree) or "delta" (ops over `parent`).
    pub kind: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default)]
    pub tree: Tree,
    #[serde(default)]
    pub ops: Vec<OpW>,
    /// Where each blob lives: a slice of a `packs/<pack>` object (a lone big blob is its own pack).
    pub locs: BTreeMap<String, Loc>,
    /// Size of each pack object named in `locs`.
    #[serde(default)]
    pub psize: BTreeMap<String, u64>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct HeadDoc {
    pub v: u32,
    pub head: String,
    pub manifest: String,
    pub manifest_sha: String,
    pub manifest_bytes: u64,
    pub seq: u64,
    pub published_ms: u64,
    #[serde(default)]
    pub note: String,
    /// Signed head (ADR-130 gate 7 spike): the manifest the head replaced, the signer's key id (SHA-256 of the
    /// public key), the issue time in ms, and a detached Ed25519 signature over the fields above (see `head.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_manifest_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sig: Option<String>,
    /// v2 (ADR-130 dual signing): the logical chain this head moves (`master`; a test chain has its own name, so
    /// its heads can never be accepted as master), the suite name, the ML-DSA-65 key id, and the Ed25519 +
    /// ML-DSA-65 dual signature (base64 of the weftos-pq-sign binary form, suite tag inside). `sig` is unused in v2.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suite: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mldsa_key_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dsig: Option<String>,
}

pub fn gz(data: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

pub fn gunzip(data: &[u8]) -> Res<Vec<u8>> {
    let mut d = Vec::new();
    flate2::read::GzDecoder::new(data).read_to_end(&mut d)?;
    Ok(d)
}

// ---- V4 signed URLs, signed through the IAM Credentials API (signBlob) ----

fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub fn utc_stamp() -> (String, String) {
    let s = (now_ms() / 1000) as i64;
    let (y, mo, d) = civil(s.div_euclid(86400));
    let r = s.rem_euclid(86400);
    let date = format!("{y:04}{mo:02}{d:02}");
    (date.clone(), format!("{date}T{:02}{:02}{:02}Z", r / 3600, r % 3600 / 60, r % 60))
}

fn enc(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// A V4 GET URL for `key`, valid `ttl` seconds, signed as `email` via IAM `signBlob` (the caller's token must be allowed to).
pub fn sign_get(g: &Gcs, email: &str, key: &str, ttl: u64) -> Res<String> {
    sign_url(g, email, "GET", key, ttl, false)
}

/// A V4 PUT URL for `key`. The `x-goog-if-generation-match: 0` header is a signed header, so the holder can
/// create the object but never overwrite it, and must send that header.
pub fn sign_put(g: &Gcs, email: &str, key: &str, ttl: u64) -> Res<String> {
    sign_url(g, email, "PUT", key, ttl, true)
}

fn sign_url(g: &Gcs, email: &str, method: &str, key: &str, ttl: u64, create_only: bool) -> Res<String> {
    let (date, stamp) = utc_stamp();
    let scope = format!("{date}/auto/storage/goog4_request");
    let (shdr, chdr) = if create_only { ("host;x-goog-if-generation-match", format!("host:{HOST}\nx-goog-if-generation-match:0\n")) } else { ("host", format!("host:{HOST}\n")) };
    let q = format!(
        "X-Goog-Algorithm=GOOG4-RSA-SHA256&X-Goog-Credential={}&X-Goog-Date={stamp}&X-Goog-Expires={ttl}&X-Goog-SignedHeaders={}",
        enc(&format!("{email}/{scope}")),
        enc(shdr)
    );
    let uri = format!("/{}/{}", g.bucket, g.full(key));
    let canon = format!("{method}\n{uri}\n{q}\n{chdr}\n{shdr}\nUNSIGNED-PAYLOAD");
    let sts = format!("GOOG4-RSA-SHA256\n{stamp}\n{scope}\n{}", hex(&Sha256::digest(canon.as_bytes())));
    let b64 = base64::engine::general_purpose::STANDARD;
    let body = serde_json::json!({"payload": b64.encode(sts.as_bytes())});
    let url = format!("https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/{email}:signBlob");
    let r = g.agent.post(&url).set("Authorization", &format!("Bearer {}", g.token()?)).send_json(body).map_err(|e| match e {
        ureq::Error::Status(c, r) => format!("signBlob {c}: {}", r.into_string().unwrap_or_default().chars().take(300).collect::<String>()),
        e => format!("signBlob: {e}"),
    })?;
    let v: serde_json::Value = r.into_json()?;
    let sig = b64.decode(v["signedBlob"].as_str().ok_or("no signedBlob")?)?;
    Ok(format!("https://{HOST}{uri}?{q}&X-Goog-Signature={}", hex(&sig)))
}

#[cfg(test)]
mod base_tests {
    use super::*;

    #[test]
    fn default_base_is_real_gcs() {
        assert_eq!(base_from(None), "https://storage.googleapis.com");
        assert_eq!(base_from(Some("")), DEFAULT_BASE);
        assert_eq!(base_from(Some("   ")), DEFAULT_BASE);
        assert_eq!(format!("https://{HOST}"), DEFAULT_BASE);
    }

    #[test]
    fn override_base_trims_trailing_slash() {
        assert_eq!(base_from(Some("http://127.0.0.1:19480/")), "http://127.0.0.1:19480");
        assert_eq!(base_from(Some("http://127.0.0.1:19480")), "http://127.0.0.1:19480");
    }
}
