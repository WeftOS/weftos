//! Blob access to the project bucket in RustFS (presigned requests, blocking).
use crate::common::*;
use rusty_s3::actions::ListObjectsV2;
use rusty_s3::{Bucket, Credentials, S3Action, UrlStyle};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

pub static UP_BYTES: AtomicU64 = AtomicU64::new(0);
pub static DOWN_BYTES: AtomicU64 = AtomicU64::new(0);
pub static S3_CALLS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct S3 {
    agent: ureq::Agent,
    bucket: Bucket,
    creds: Credentials,
}

pub fn key_of(hash: &str) -> String {
    format!("b/{}/{}", &hash[..2], hash)
}

pub fn pack_key(h: &str) -> String {
    format!("p/{}/{}", &h[..2], h)
}

/// Write a verified blob into a content-addressed cache path (read-only, atomic).
pub fn cas_write(dest: &Path, data: &[u8]) -> Res<()> {
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    let tmp = dest.with_extension(format!("tmp{}_{}", std::process::id(), data.len()));
    std::fs::write(&tmp, data)?;
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, dest)?;
    Ok(())
}

impl S3 {
    /// Small named objects (layers, lineage, pack indexes).
    pub fn put_key(&self, key: &str, data: &[u8]) -> Res<()> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.put_object(Some(&self.creds), key).sign(Self::ttl());
        self.agent.put(url.as_str()).send_bytes(data).map_err(|e| format!("s3 put {key}: {e}"))?;
        UP_BYTES.fetch_add(data.len() as u64, Relaxed);
        Ok(())
    }

    pub fn get_key(&self, key: &str) -> Res<Option<Vec<u8>>> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.get_object(Some(&self.creds), key).sign(Self::ttl());
        match self.agent.get(url.as_str()).call() {
            Ok(r) => {
                let mut d = Vec::new();
                r.into_reader().read_to_end(&mut d)?;
                DOWN_BYTES.fetch_add(d.len() as u64, Relaxed);
                Ok(Some(d))
            }
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => err(format!("s3 get {key}: {e}")),
        }
    }

    pub fn delete_key(&self, key: &str) -> Res<()> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.delete_object(Some(&self.creds), key).sign(Self::ttl());
        self.agent.delete(url.as_str()).call().map_err(|e| format!("s3 delete {key}: {e}"))?;
        Ok(())
    }

    pub fn list_keys(&self, prefix: &str) -> Res<Vec<String>> {
        let mut out = Vec::new();
        let mut tok: Option<String> = None;
        loop {
            S3_CALLS.fetch_add(1, Relaxed);
            let mut a = self.bucket.list_objects_v2(Some(&self.creds));
            a.with_prefix(prefix);
            if let Some(t) = &tok {
                a.with_continuation_token(t.clone());
            }
            let url = a.sign(Self::ttl());
            let body = self.agent.get(url.as_str()).call().map_err(|e| format!("s3 list {prefix}: {e}"))?.into_string()?;
            let r = ListObjectsV2::parse_response(&body).map_err(|e| format!("s3 list parse: {e}"))?;
            out.extend(r.contents.into_iter().map(|c| c.key));
            match r.next_continuation_token {
                Some(t) => tok = Some(t),
                None => break,
            }
        }
        Ok(out)
    }

    pub fn put_pack(&self, hash: &str, data: &[u8]) -> Res<()> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.put_object(Some(&self.creds), &pack_key(hash)).sign(Self::ttl());
        self.agent.put(url.as_str()).send_bytes(data).map_err(|e| format!("s3 put pack {hash}: {e}"))?;
        UP_BYTES.fetch_add(data.len() as u64, Relaxed);
        Ok(())
    }

    /// Segment upload for the ring: `If-None-Match: *` makes a retry of the same (content-named)
    /// object a no-op; a 412 means it is already there.
    pub fn put_pack_once(&self, hash: &str, data: &[u8]) -> Res<()> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.put_object(Some(&self.creds), &pack_key(hash)).sign(Self::ttl());
        match self.agent.put(url.as_str()).set("If-None-Match", "*").send_bytes(data) {
            Ok(_) => {
                UP_BYTES.fetch_add(data.len() as u64, Relaxed);
                Ok(())
            }
            Err(ureq::Error::Status(412, _)) => Ok(()),
            Err(e) => err(format!("s3 put segment {hash}: {e}")),
        }
    }

    pub fn head_pack(&self, hash: &str) -> Res<bool> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.head_object(Some(&self.creds), &pack_key(hash)).sign(Self::ttl());
        match self.agent.head(url.as_str()).call() {
            Ok(_) => Ok(true),
            Err(ureq::Error::Status(404, _)) => Ok(false),
            Err(e) => err(format!("s3 head pack {hash}: {e}")),
        }
    }

    /// Whole pack (range None) or one byte range [start, end).
    pub fn get_pack(&self, hash: &str, range: Option<(u64, u64)>) -> Res<Vec<u8>> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.get_object(Some(&self.creds), &pack_key(hash)).sign(Self::ttl());
        let mut rq = self.agent.get(url.as_str());
        if let Some((a, b)) = range {
            rq = rq.set("Range", &format!("bytes={}-{}", a, b - 1));
        }
        let resp = rq.call().map_err(|e| format!("s3 get pack {hash}: {e}"))?;
        let mut data = Vec::new();
        resp.into_reader().read_to_end(&mut data)?;
        DOWN_BYTES.fetch_add(data.len() as u64, Relaxed);
        Ok(data)
    }

    /// A loose blob's bytes (not hash-checked here).
    pub fn get_blob(&self, hash: &str) -> Res<Vec<u8>> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.get_object(Some(&self.creds), &key_of(hash)).sign(Self::ttl());
        let resp = self.agent.get(url.as_str()).call().map_err(|e| format!("s3 get {hash}: {e}"))?;
        let mut d = Vec::new();
        resp.into_reader().read_to_end(&mut d)?;
        DOWN_BYTES.fetch_add(d.len() as u64, Relaxed);
        Ok(d)
    }

    pub fn from_env_file(p: &Path) -> Res<S3> {
        let e = read_env_file(p)?;
        let get = |k: &str| e.get(k).cloned().ok_or_else(|| format!("missing {k} in {}", p.display()));
        let bucket = Bucket::new(
            get("MESH_S3_ENDPOINT")?.parse()?,
            UrlStyle::Path,
            get("MESH_S3_BUCKET")?,
            get("MESH_S3_REGION")?,
        )?;
        let creds = Credentials::new(get("MESH_S3_ACCESS_KEY")?, get("MESH_S3_SECRET_KEY")?);
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10))
            .timeout(Duration::from_secs(600))
            .max_idle_connections_per_host(64)
            .build();
        Ok(S3 { agent, bucket, creds })
    }

    fn ttl() -> Duration {
        Duration::from_secs(3600)
    }

    pub fn head(&self, hash: &str) -> Res<bool> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.head_object(Some(&self.creds), &key_of(hash)).sign(Self::ttl());
        match self.agent.head(url.as_str()).call() {
            Ok(_) => Ok(true),
            Err(ureq::Error::Status(404, _)) => Ok(false),
            Err(e) => err(format!("s3 head {hash}: {e}")),
        }
    }

    pub fn put_file(&self, hash: &str, path: &Path) -> Res<u64> {
        S3_CALLS.fetch_add(1, Relaxed);
        let f = std::fs::File::open(path)?;
        let len = f.metadata()?.len();
        let url = self.bucket.put_object(Some(&self.creds), &key_of(hash)).sign(Self::ttl());
        self.agent.put(url.as_str()).set("Content-Length", &len.to_string()).send(f).map_err(|e| format!("s3 put {hash}: {e}"))?;
        UP_BYTES.fetch_add(len, Relaxed);
        Ok(len)
    }

    pub fn put_bytes(&self, hash: &str, data: &[u8]) -> Res<()> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.put_object(Some(&self.creds), &key_of(hash)).sign(Self::ttl());
        self.agent.put(url.as_str()).send_bytes(data).map_err(|e| format!("s3 put {hash}: {e}"))?;
        UP_BYTES.fetch_add(data.len() as u64, Relaxed);
        Ok(())
    }

    /// Download, verify the hash, write atomically to `dest`.
    pub fn get_to(&self, hash: &str, dest: &Path) -> Res<u64> {
        S3_CALLS.fetch_add(1, Relaxed);
        let url = self.bucket.get_object(Some(&self.creds), &key_of(hash)).sign(Self::ttl());
        let resp = self.agent.get(url.as_str()).call().map_err(|e| format!("s3 get {hash}: {e}"))?;
        let mut data = Vec::new();
        resp.into_reader().read_to_end(&mut data)?;
        DOWN_BYTES.fetch_add(data.len() as u64, Relaxed);
        if shake_bytes(&[&data]) != hash {
            return err(format!("blob {hash} fails its hash"));
        }
        if let Some(p) = dest.parent() {
            std::fs::create_dir_all(p)?;
        }
        let tmp = dest.with_extension(format!("tmp{}", std::process::id()));
        std::fs::write(&tmp, &data)?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
        std::fs::rename(&tmp, dest)?;
        Ok(data.len() as u64)
    }
}
