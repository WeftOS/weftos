//! Write-ahead ring for the drive: small blobs are appended to one log file and acknowledged after a
//! group commit. On macOS the commit is `F_FULLFSYNC` (plain `fsync` does not flush the drive cache).
//!
//! Record: magic u32, hash (64 ASCII hex), len u32, data, zero pad to 8. A record is valid only when its
//! data hashes to its hash, so a torn tail is ignored on replay.
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;
use weftos_seed_store::common::{shake_bytes, Res};

const MAGIC: u32 = 0x5744_4c31; // "WDL1"

/// Flush to stable storage. On macOS `File::sync_all` already issues `fcntl(F_FULLFSYNC)` (std does this on every
/// Apple target), so the default build needs no raw libc call. `full == false` asks for a plain `fsync(2)` (no drive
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
        // Not O_APPEND: on Windows an append-only handle has no FILE_WRITE_DATA, so `set_len` (the reset) is refused. The write
        // position is kept at the end by hand instead (here, and back at 0 after a reset).
        let mut file = OpenOptions::new().create(true).write(true).read(true).truncate(false).open(path)?;
        file.seek(SeekFrom::End(0))?;
        Ok(Wal { path: path.to_path_buf(), file, full, appended: 0, commits: 0, commit_ms: vec![] })
    }

    pub fn append(&mut self, hash: &str, data: &[u8]) -> Res<()> {
        // the record format has a fixed 64-byte hash field and a u32 length: anything else would corrupt the framing
        if hash.len() != 64 || data.len() > u32::MAX as usize {
            return Err("wal: bad record (hash must be 64 bytes, data under 4 GiB)".into());
        }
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
        self.file.seek(SeekFrom::Start(0))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use weftos_seed_store::common::RING_SMALL_MAX;

    fn dir(name: &str) -> PathBuf {
        let p = std::env::var_os("SEEDDRIVE_TEST_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("seeddrive-d1tests"))
            .join(format!("wal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }
    fn h(d: &[u8]) -> String {
        shake_bytes(&[d])
    }
    fn raw_record(hash: &str, data: &[u8]) -> Vec<u8> {
        let mut r = MAGIC.to_le_bytes().to_vec();
        r.extend_from_slice(hash.as_bytes());
        r.extend_from_slice(&(data.len() as u32).to_le_bytes());
        r.extend_from_slice(data);
        while r.len() % 8 != 0 {
            r.push(0);
        }
        r
    }
    fn three(p: &Path) -> Vec<Vec<u8>> {
        let mut w = Wal::open(p, true).unwrap();
        let recs: Vec<Vec<u8>> = vec![b"alpha".to_vec(), vec![7u8; 100], b"gamma-gamma".to_vec()];
        for r in &recs {
            w.append(&h(r), r).unwrap();
        }
        w.commit().unwrap();
        recs
    }

    #[test]
    fn empty_and_missing_file_replay_to_nothing() {
        let d = dir("empty");
        assert!(Wal::replay(&d.join("nope.log")).unwrap().is_empty());
        std::fs::write(d.join("e.log"), b"").unwrap();
        assert!(Wal::replay(&d.join("e.log")).unwrap().is_empty());
        std::fs::write(d.join("short.log"), [0u8; 71]).unwrap();
        assert!(Wal::replay(&d.join("short.log")).unwrap().is_empty());
    }

    #[test]
    fn group_commit_many_appends_one_commit() {
        let d = dir("group");
        let p = d.join("r.log");
        let mut w = Wal::open(&p, true).unwrap();
        let blobs: Vec<Vec<u8>> = (0..50u8).map(|i| vec![i; i as usize * 3]).collect();
        for b in &blobs {
            w.append(&h(b), b).unwrap();
        }
        w.commit().unwrap();
        assert_eq!((w.appended, w.commits), (50, 1));
        assert_eq!(std::fs::metadata(&p).unwrap().len() % 8, 0);
        let r = Wal::replay(&p).unwrap();
        assert_eq!(r.len(), 50);
        for (i, (hh, dd)) in r.iter().enumerate() {
            assert_eq!(dd, &blobs[i]);
            assert_eq!(hh, &h(&blobs[i]));
        }
    }

    #[test]
    fn sizes_around_padding_and_ring_small_max_round_trip() {
        let d = dir("sizes");
        let p = d.join("r.log");
        let mut w = Wal::open(&p, true).unwrap();
        let m = RING_SMALL_MAX as usize;
        let sizes = [0usize, 1, 7, 8, 9, 63, 64, m - 1, m, m + 1];
        for (i, n) in sizes.iter().enumerate() {
            let b = vec![i as u8 + 1; *n];
            w.append(&h(&b), &b).unwrap();
        }
        w.commit().unwrap();
        let r = Wal::replay(&p).unwrap();
        assert_eq!(r.len(), sizes.len());
        for (i, n) in sizes.iter().enumerate() {
            assert_eq!(r[i].1.len(), *n);
            assert_eq!(r[i].0, h(&r[i].1));
        }
    }

    #[test]
    fn torn_tail_at_every_cut_point_keeps_the_complete_prefix() {
        let d = dir("torn");
        let p = d.join("r.log");
        let recs = three(&p);
        let full = std::fs::metadata(&p).unwrap().len();
        let third = ((72 + recs[0].len() + 7) & !7) + ((72 + recs[1].len() + 7) & !7);
        // cutting inside the third record (including its padding) never loses the first two and never yields the third
        // (the third record's last data byte is at 72+len; a cut in the pad only still holds the whole data)
        let end_of_third_data = third + 72 + recs[2].len();
        for cut in third as u64..full {
            let c = d.join("cut.log");
            std::fs::copy(&p, &c).unwrap();
            std::fs::OpenOptions::new().write(true).open(&c).unwrap().set_len(cut).unwrap();
            let r = Wal::replay(&c).unwrap();
            let want = if cut as usize >= end_of_third_data { 3 } else { 2 };
            assert_eq!(r.len(), want, "cut at {cut}");
            assert_eq!(r[0].1, recs[0]);
            assert_eq!(r[1].1, recs[1]);
        }
        // cut in the second record
        let c = d.join("cut2.log");
        std::fs::copy(&p, &c).unwrap();
        std::fs::OpenOptions::new().write(true).open(&c).unwrap().set_len(((72 + recs[0].len() + 7) & !7) as u64 + 40).unwrap();
        assert_eq!(Wal::replay(&c).unwrap().len(), 1);
    }

    #[test]
    fn corrupt_magic_in_the_middle_ends_the_scan() {
        let d = dir("magic");
        let p = d.join("r.log");
        let recs = three(&p);
        let mut b = std::fs::read(&p).unwrap();
        let second = (72 + recs[0].len() + 7) & !7;
        b[second] ^= 0xff;
        std::fs::write(&p, &b).unwrap();
        let r = Wal::replay(&p).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1, recs[0]);
    }

    #[test]
    fn data_hash_mismatch_is_refused_not_returned() {
        let d = dir("mismatch");
        let p = d.join("r.log");
        let recs = three(&p);
        // flip one data byte of the middle record
        let mut b = std::fs::read(&p).unwrap();
        let second = (72 + recs[0].len() + 7) & !7;
        b[second + 72 + 3] ^= 1;
        std::fs::write(&p, &b).unwrap();
        let r = Wal::replay(&p).unwrap();
        assert_eq!(r.len(), 1);
        // a record whose recorded hash belongs to other data
        let mut raw = raw_record(&h(b"other data"), b"the data");
        std::fs::write(d.join("m.log"), &raw).unwrap();
        assert!(Wal::replay(&d.join("m.log")).unwrap().is_empty());
        // a non-hex 64 byte hash field
        raw = raw_record(&"z".repeat(64), b"the data");
        std::fs::write(d.join("z.log"), &raw).unwrap();
        assert!(Wal::replay(&d.join("z.log")).unwrap().is_empty());
        // an absurd length is a torn record, not a panic or an allocation
        let mut big = MAGIC.to_le_bytes().to_vec();
        big.extend_from_slice(h(b"x").as_bytes());
        big.extend_from_slice(&u32::MAX.to_le_bytes());
        big.extend_from_slice(b"short");
        std::fs::write(d.join("big.log"), &big).unwrap();
        assert!(Wal::replay(&d.join("big.log")).unwrap().is_empty());
    }

    #[test]
    fn replay_twice_is_the_same_and_reset_empties_the_ring() {
        let d = dir("twice");
        let p = d.join("r.log");
        let recs = three(&p);
        let a = Wal::replay(&p).unwrap();
        let b = Wal::replay(&p).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), recs.len());
        let mut w = Wal::open(&p, true).unwrap();
        w.reset().unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        assert!(Wal::replay(&p).unwrap().is_empty());
        // usable after a reset, from offset zero
        w.append(&h(b"after"), b"after").unwrap();
        w.commit().unwrap();
        let r = Wal::replay(&p).unwrap();
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].1, b"after");
    }

    #[test]
    fn append_refuses_a_hash_that_would_break_the_framing() {
        let d = dir("badhash");
        let p = d.join("r.log");
        let mut w = Wal::open(&p, true).unwrap();
        assert!(w.append("short", b"x").is_err());
        assert!(w.append(&"a".repeat(65), b"x").is_err());
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
        assert_eq!(w.appended, 0);
    }
}
