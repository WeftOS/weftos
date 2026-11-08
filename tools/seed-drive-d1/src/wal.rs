//! Write-ahead ring for the drive: small blobs are appended to one log file and acknowledged after a
//! group commit. On macOS the commit is `F_FULLFSYNC` (plain `fsync` does not flush the drive cache).
//!
//! Record: magic u32, hash (64 ASCII hex), len u32, data, zero pad to 8. A record is valid only when its
//! data hashes to its hash, so a torn tail is ignored on replay.
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use weftos_mesh_mock::common::{shake_bytes, Res};

const MAGIC: u32 = 0x5744_4c31; // "WDL1"

/// Flush to stable storage. On macOS `File::sync_all` already issues `fcntl(F_FULLFSYNC)` (std does this on every
/// Apple target), so the default build needs no unsafe code. `full == false` asks for a plain `fsync(2)` (no drive
/// cache flush) and exists only to measure what F_FULLFSYNC costs: it needs the `devtools` feature (libc).
pub fn sync_file(f: &File, full: bool) -> std::io::Result<()> {
    if full {
        return f.sync_all();
    }
    plain_fsync(f)
}

fn plain_fsync(f: &File) -> std::io::Result<()> {
    crate::devtools::plain_fsync(f)
}

pub struct Wal {
    path: PathBuf,
    file: File,
    pub full: bool,
    pub appended: u64,
    pub commits: u64,
    pub commit_ms: Vec<f64>,
}

impl Wal {
    pub fn open(path: &Path, full: bool) -> Res<Wal> {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        let file = OpenOptions::new().create(true).append(true).read(true).open(path)?;
        Ok(Wal { path: path.to_path_buf(), file, full, appended: 0, commits: 0, commit_ms: vec![] })
    }

    pub fn append(&mut self, hash: &str, data: &[u8]) -> Res<()> {
        let mut rec = Vec::with_capacity(80 + data.len());
        rec.extend_from_slice(&MAGIC.to_le_bytes());
        rec.extend_from_slice(hash.as_bytes());
        rec.extend_from_slice(&(data.len() as u32).to_le_bytes());
        rec.extend_from_slice(data);
        while rec.len() % 8 != 0 {
            rec.push(0);
        }
        self.file.write_all(&rec)?;
        self.appended += 1;
        Ok(())
    }

    /// Group commit: everything appended so far is durable when this returns.
    pub fn commit(&mut self) -> Res<f64> {
        let t = Instant::now();
        sync_file(&self.file, self.full)?;
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        self.commits += 1;
        self.commit_ms.push(ms);
        Ok(ms)
    }

    /// Every valid record, in order. A torn or stale tail ends the scan.
    pub fn replay(path: &Path) -> Res<Vec<(String, Vec<u8>)>> {
        let mut b = Vec::new();
        match File::open(path) {
            Ok(mut f) => {
                f.read_to_end(&mut b)?;
            }
            Err(_) => return Ok(vec![]),
        }
        let (mut o, mut out) = (0usize, vec![]);
        while o + 72 <= b.len() {
            if u32::from_le_bytes(b[o..o + 4].try_into().unwrap()) != MAGIC {
                break;
            }
            let hash = String::from_utf8_lossy(&b[o + 4..o + 68]).to_string();
            let len = u32::from_le_bytes(b[o + 68..o + 72].try_into().unwrap()) as usize;
            let Some(data) = b.get(o + 72..o + 72 + len) else { break };
            if shake_bytes(&[data]) != hash {
                break;
            }
            out.push((hash, data.to_vec()));
            o += (72 + len + 7) & !7;
        }
        Ok(out)
    }

    /// Drop the log once its blobs are in the cache and the layer that uses them is saved.
    pub fn reset(&mut self) -> Res<()> {
        self.file.set_len(0)?;
        sync_file(&self.file, self.full)?;
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn pct(v: &mut Vec<f64>, p: f64) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

/// Cost of one durable append at `size` bytes: plain fsync against F_FULLFSYNC.
pub fn fsbench(dir: &Path, n: usize, size: usize) -> Res<serde_json::Value> {
    std::fs::create_dir_all(dir)?;
    let mut out = serde_json::Map::new();
    for (name, full) in [("fsync", false), ("f_fullfsync", true)] {
        let p = dir.join(format!("bench-{name}.log"));
        let _ = std::fs::remove_file(&p);
        let mut w = Wal::open(&p, full)?;
        let data = vec![0xa5u8; size];
        let mut lat = vec![];
        for i in 0..n {
            let mut d = data.clone();
            d[..8].copy_from_slice(&(i as u64).to_le_bytes());
            w.append(&shake_bytes(&[&d]), &d)?;
            lat.push(w.commit()?);
        }
        let _ = std::fs::remove_file(&p);
        let mean = lat.iter().sum::<f64>() / lat.len() as f64;
        out.insert(
            name.into(),
            serde_json::json!({"n": n, "size": size, "mean_ms": mean, "p50_ms": pct(&mut lat.clone(), 0.5), "p95_ms": pct(&mut lat.clone(), 0.95), "max_ms": pct(&mut lat, 1.0)}),
        );
    }
    Ok(serde_json::Value::Object(out))
}
