//! Local files read and fetched in pieces: nothing here holds a whole file in memory.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use super::tmp::Live;
use super::{DriveError, Result, TMP_PREFIX};
use crate::backend::{ObjectBackend, ObjectMeta};
use crate::share::{Skip, check_open_regular};

/// Bytes read at a time.
const BUF: usize = 1 << 20;
/// A file holding this is a private key and is not uploaded (as `share::looks_like_private_key`).
const NEEDLE: &[u8] = b"PRIVATE KEY-----";

/// What one pass over a local file learns.
pub(crate) struct Digest {
    pub hash: String,
    pub len: u64,
    pub private_key: bool,
}

/// Open `path` if it is a regular file of at most `max` bytes and not a symlink; with its length.
pub(crate) fn open_regular(path: &Path, max: u64) -> std::result::Result<(std::fs::File, u64), Option<Skip>> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(Some(Skip::Missing)),
        Err(_) => return Err(None),
    };
    let len = check_open_regular(&file, path, max)?;
    Ok((file, len))
}

/// Hash the regular file at `path`. `Err(None)` is a real I/O error, as for `read_regular`.
pub(crate) fn digest(path: &Path, max: u64) -> std::result::Result<Digest, Option<Skip>> {
    let (file, _) = open_regular(path, max)?;
    let mut src = file.take(max.saturating_add(1));
    let mut hasher = blake3::Hasher::new();
    let mut scan = KeyScan::default();
    let mut buf = vec![0u8; BUF];
    let mut len = 0u64;
    loop {
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                hasher.update(&buf[..n]);
                scan.feed(&buf[..n]);
                len += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return Err(None),
        }
    }
    if len > max {
        return Err(Some(Skip::TooLarge));
    }
    Ok(Digest { hash: hasher.finalize().to_hex().to_string(), len, private_key: scan.found })
}

/// The private-key marker looked for across reads.
#[derive(Default)]
struct KeyScan {
    /// The last `NEEDLE.len() - 1` bytes seen, so a marker split between two reads is found.
    tail: Vec<u8>,
    found: bool,
}

impl KeyScan {
    fn feed(&mut self, data: &[u8]) {
        if self.found {
            return;
        }
        let keep = NEEDLE.len() - 1;
        self.tail.extend_from_slice(&data[..data.len().min(keep)]);
        self.found = contains(&self.tail, NEEDLE) || contains(data, NEEDLE);
        if data.len() >= keep {
            self.tail.clear();
            self.tail.extend_from_slice(&data[data.len() - keep..]);
        } else {
            let extra = self.tail.len().saturating_sub(keep);
            self.tail.drain(..extra);
        }
    }
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// The bytes of one local file on their way to the store: exactly `len` of them, hashed as they
/// go. If the file's size or modification time moved while it was read, the last piece is withheld
/// with an error, so a torn upload is never completed.
pub(crate) struct Upload {
    file: std::fs::File,
    len: u64,
    left: u64,
    modified: Option<std::time::SystemTime>,
    hasher: blake3::Hasher,
    /// Set by [`Upload::refuse_keys`]. The bytes on their way out are checked too, since the file
    /// may have changed since it was examined.
    scan: Option<KeyScan>,
    changed: bool,
}

impl Upload {
    pub(crate) fn new(file: std::fs::File, len: u64) -> std::io::Result<Self> {
        let modified = file.metadata()?.modified().ok();
        Ok(Self { file, len, left: len, modified, hasher: blake3::Hasher::new(), scan: None, changed: false })
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    /// The file moved under the reader.
    pub(crate) fn changed(&self) -> bool {
        self.changed
    }

    /// Fail the read, withholding the piece, if a private key turns up.
    pub(crate) fn refuse_keys(&mut self) {
        self.scan = Some(KeyScan::default());
    }

    /// A private key turned up in the bytes being sent.
    pub(crate) fn secret(&self) -> bool {
        self.scan.as_ref().is_some_and(|s| s.found)
    }

    /// The BLAKE3 of what was read.
    pub(crate) fn hash(&self) -> String {
        self.hasher.finalize().to_hex().to_string()
    }

    fn moved(&self) -> bool {
        !self.file.metadata().is_ok_and(|m| m.len() == self.len && m.modified().ok() == self.modified)
    }
}

impl Read for Upload {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = usize::try_from(self.left).map_or(buf.len(), |l| l.min(buf.len()));
        if want == 0 {
            return Ok(0);
        }
        let n = self.file.read(&mut buf[..want])?;
        self.left -= n as u64;
        if n == 0 || (self.left == 0 && self.moved()) {
            self.changed = true;
            return Err(std::io::Error::other("the file changed while it was being read"));
        }
        if let Some(scan) = &mut self.scan {
            scan.feed(&buf[..n]);
        }
        if self.secret() {
            return Err(std::io::Error::other("the file holds a private key"));
        }
        self.hasher.update(&buf[..n]);
        Ok(n)
    }
}

/// A download sitting in a temp file. Dropping it removes it unless [`Temp::keep`] moved it.
pub(crate) struct Temp {
    pub path: PathBuf,
    pub hash: String,
    pub len: u64,
    _live: Live,
}

impl Temp {
    /// Move it to `to`. A concurrent writer of the same content at `to` is left in place.
    pub(crate) fn keep(self, to: &Path) -> Result<()> {
        if let Err(e) = std::fs::rename(&self.path, to)
            && !to.is_file()
        {
            return Err(e.into());
        }
        Ok(())
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // Gone already after `keep`.
        let _ = std::fs::remove_file(&self.path);
    }
}

struct Hashing<'a> {
    out: &'a mut std::fs::File,
    hasher: blake3::Hasher,
    len: u64,
}

impl Write for Hashing<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.out.write(buf)?;
        self.hasher.update(&buf[..n]);
        self.len += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

/// Fetch `meta` into a temp file under `dir`, hashing on the way, and check the byte count.
pub(crate) fn download<B: ObjectBackend + ?Sized>(b: &B, bucket: &str, meta: &ObjectMeta, dir: &Path) -> Result<Temp> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(format!("{TMP_PREFIX}{}", ulid::Ulid::new()));
    let live = Live::new(&path);
    let mut file = std::fs::File::create(&path)?;
    // Built before the fetch so a failed one (a full disk, say) removes what it wrote.
    let mut temp = Temp { path, hash: String::new(), len: 0, _live: live };
    let mut out = Hashing { out: &mut file, hasher: blake3::Hasher::new(), len: 0 };
    b.get_to(bucket, meta, &mut out)?;
    if out.len != meta.size {
        return Err(DriveError::Io(format!("{}: listing said {} bytes, got {}", meta.key, meta.size, out.len)));
    }
    (temp.hash, temp.len) = (out.hasher.finalize().to_hex().to_string(), out.len);
    Ok(temp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_marker_is_found_wherever_the_reads_split_it() {
        let data = [b"xxxxxxxxxxxxxxxxxxxx-----BEGIN ".as_slice(), NEEDLE, b"yyyyyyyyyyyyyyyyyyyy"].concat();
        for piece in [1, 3, 7, 15, 16, 17, 40, data.len()] {
            let mut s = KeyScan::default();
            data.chunks(piece).for_each(|c| s.feed(c));
            assert!(s.found, "missed with pieces of {piece}");
        }
        let mut s = KeyScan::default();
        b"PRIVATE KEY----".chunks(2).for_each(|c| s.feed(c));
        assert!(!s.found);
    }

    #[test]
    fn a_file_that_changes_mid_upload_is_never_delivered_whole() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, vec![7u8; 100]).unwrap();
        let (file, len) = open_regular(&p, u64::MAX).unwrap();
        let mut up = Upload::new(file, len).unwrap();
        let mut buf = [0u8; 60];
        up.read_exact(&mut buf).unwrap();
        std::fs::write(&p, vec![8u8; 120]).unwrap();
        let mut rest = Vec::new();
        assert!(up.read_to_end(&mut rest).is_err());
        assert!(up.changed());
    }

    #[test]
    fn an_unchanged_upload_hashes_what_the_file_holds() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"hello").unwrap();
        let (file, len) = open_regular(&p, u64::MAX).unwrap();
        let mut up = Upload::new(file, len).unwrap();
        let mut got = Vec::new();
        up.read_to_end(&mut got).unwrap();
        assert_eq!(got, b"hello");
        assert_eq!(up.hash(), digest(&p, u64::MAX).unwrap().hash);
    }
}
