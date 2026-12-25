//! Object integrity checks for the RustFS backend, with no new dependency.
//!
//! What the backend promises (ADR-126 S1, "integrity"):
//! - **PUT**: the SigV4 payload hash (`x-amz-content-sha256`) is signed, so RustFS rejects a body
//!   that was changed in flight, and the put also sends `x-amz-checksum-sha256`, so the object is
//!   *stored with* its SHA-256 and can be checked on every later read.
//! - **GET**: the request asks for the checksum (`x-amz-checksum-mode: ENABLED`). The body must
//!   match `Content-Length` when the response has one, and then, in this order: the SHA-256 the
//!   store returned, else (for an object stored without a checksum) the single-part ETag, which
//!   is the MD5 of the content. An object with neither (a multipart ETag `<hex>-<n>` is not a
//!   hash of the content) is checked for length only; that is reported as [`Check::Unverified`],
//!   never as verified.
//! - **COPY**: a `200` whose body is an `<Error>` is an error; the body must be a
//!   `CopyObjectResult`.

use sha2::{Digest, Sha256};

use crate::sigv4::{hex, sha256_hex};

/// What a read was checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The store's SHA-256 matched.
    Sha256,
    /// The ETag (the MD5 of the content, or of its parts' MD5s) matched.
    Md5Etag,
    /// Nothing to compare the content with beyond its length.
    Unverified,
}

/// Standard base64 with padding (RFC 4648).
pub fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut o = String::with_capacity(b.len().div_ceil(3) * 4);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        o.push(T[(n >> 18) as usize & 63] as char);
        o.push(T[(n >> 12) as usize & 63] as char);
        o.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        o.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    o
}

/// The value of `x-amz-checksum-sha256` for `data`: base64 of the raw digest.
pub fn checksum_sha256(data: &[u8]) -> String {
    let hexed = sha256_hex(data);
    let raw: Vec<u8> = (0..hexed.len()).step_by(2).filter_map(|i| u8::from_str_radix(&hexed[i..i + 2], 16).ok()).collect();
    base64(&raw)
}

/// MD5 (RFC 1321), fed in pieces. Only for comparing an ETag; never for anything secret or signed.
struct Md5 {
    state: [u32; 4],
    block: [u8; 64],
    fill: usize,
    bytes: u64,
}

impl Md5 {
    fn new() -> Self {
        Self { state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476], block: [0; 64], fill: 0, bytes: 0 }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.bytes = self.bytes.wrapping_add(data.len() as u64);
        if self.fill > 0 {
            let n = data.len().min(64 - self.fill);
            self.block[self.fill..self.fill + n].copy_from_slice(&data[..n]);
            self.fill += n;
            data = &data[n..];
            if self.fill < 64 {
                return;
            }
            let block = self.block;
            self.compress(&block);
        }
        let mut blocks = data.chunks_exact(64);
        for block in &mut blocks {
            self.compress(block);
        }
        let rest = blocks.remainder();
        self.block[..rest.len()].copy_from_slice(rest);
        self.fill = rest.len();
    }

    fn finish(mut self) -> [u8; 16] {
        let bits = self.bytes.wrapping_mul(8);
        // One 0x80, zeros up to 56 mod 64, then the length in bits.
        let mut pad = [0u8; 72];
        pad[0] = 0x80;
        let n = 1 + (119 - self.fill) % 64;
        pad[n..n + 8].copy_from_slice(&bits.to_le_bytes());
        self.update(&pad[..n + 8]);
        let mut out = [0u8; 16];
        for (chunk, v) in out.chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8]) {
        const S: [u32; 64] = [7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21];
        static K: std::sync::LazyLock<[u32; 64]> = std::sync::LazyLock::new(|| std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32));
        let m: [u32; 16] = std::array::from_fn(|i| u32::from_le_bytes([block[4 * i], block[4 * i + 1], block[4 * i + 2], block[4 * i + 3]]));
        let [mut a, mut b, mut c, mut d] = self.state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        for (s, v) in self.state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
}

/// The MD5 of `data` as lowercase hex.
pub fn md5_hex(data: &[u8]) -> String {
    let mut m = Md5::new();
    m.update(data);
    hex(&m.finish())
}

/// The streaming form of [`verify_body`]: a download is fed to it piece by piece and compared at
/// the end.
pub(crate) struct Running {
    want: String,
    how: How,
}

enum How {
    Sha256(Sha256),
    Md5(Md5),
    /// A multipart ETag: the MD5 of the parts' MD5s, for parts of `part` bytes.
    Parts { part: u64, left: u64, one: Md5, all: Md5, count: u64 },
    Length,
}

impl Running {
    /// `checksum` is the store's SHA-256 of the whole object, `part` the part size this code
    /// recorded when it uploaded the object in parts. A multipart object without that record was
    /// cut up by someone else, and its ETag cannot be recomputed: only its length is checked.
    pub(crate) fn new(checksum: Option<&str>, etag: &str, part: Option<u64>) -> Self {
        // A checksum ending in `-<n>` is of the parts, not of the content.
        if let Some(want) = checksum.filter(|c| !c.contains('-')) {
            return Self { want: want.to_owned(), how: How::Sha256(Sha256::new()) };
        }
        let want = etag.trim_matches('"').to_ascii_lowercase();
        let is_md5 = |h: &str| h.len() == 32 && h.bytes().all(|c| c.is_ascii_hexdigit());
        let how = match (want.split_once('-'), part) {
            (None, _) if is_md5(&want) => How::Md5(Md5::new()),
            (Some((h, n)), Some(part)) if is_md5(h) && n.parse::<u64>().is_ok() && part > 0 => {
                How::Parts { part, left: part, one: Md5::new(), all: Md5::new(), count: 0 }
            }
            _ => How::Length,
        };
        Self { want, how }
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        match &mut self.how {
            How::Sha256(h) => h.update(data),
            How::Md5(m) => m.update(data),
            How::Parts { part, left, one, all, count } => {
                while !data.is_empty() {
                    let n = data.len().min(usize::try_from(*left).unwrap_or(usize::MAX));
                    one.update(&data[..n]);
                    data = &data[n..];
                    *left -= n as u64;
                    if *left == 0 {
                        all.update(&std::mem::replace(one, Md5::new()).finish());
                        (*count, *left) = (*count + 1, *part);
                    }
                }
            }
            How::Length => {}
        }
    }

    pub(crate) fn finish(self) -> Result<Check, String> {
        let (got, ok) = match self.how {
            How::Sha256(h) => (base64(&h.finalize()), Check::Sha256),
            How::Md5(m) => (hex(&m.finish()), Check::Md5Etag),
            How::Parts { part, left, one, mut all, mut count } => {
                if left < part {
                    all.update(&one.finish());
                    count += 1;
                }
                (format!("{}-{count}", hex(&all.finish())), Check::Md5Etag)
            }
            How::Length => return Ok(Check::Unverified),
        };
        if got == self.want { Ok(ok) } else { Err(format!("integrity: the store said {} but the download hashes to {got}", self.want)) }
    }
}

/// Check a GET body: against `content_length` (when the response had one), then against the
/// store's SHA-256 (`checksum`, base64) or the single-part `etag`. `Err` says what did not match.
pub fn verify_body(body: &[u8], content_length: Option<u64>, checksum: Option<&str>, etag: Option<&str>) -> Result<Check, String> {
    if let Some(n) = content_length
        && n != body.len() as u64
    {
        return Err(format!("integrity: Content-Length {n} but {} bytes were read", body.len()));
    }
    if let Some(want) = checksum {
        let got = checksum_sha256(body);
        return if got == want { Ok(Check::Sha256) } else { Err(format!("integrity: x-amz-checksum-sha256 {want} but the body hashes to {got}")) };
    }
    if let Some(e) = etag.map(|e| e.trim_matches('"').to_ascii_lowercase())
        && e.len() == 32
        && e.bytes().all(|c| c.is_ascii_hexdigit())
    {
        let got = md5_hex(body);
        return if got == e { Ok(Check::Md5Etag) } else { Err(format!("integrity: ETag {e} but the body's MD5 is {got}")) };
    }
    Ok(Check::Unverified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_rfc_4648_vectors() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn md5_matches_the_rfc_1321_vectors_and_a_long_input() {
        for (i, o) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            ("abcdefghijklmnopqrstuvwxyz", "c3fcd3d76192e4007dfb496cca67e13b"),
            ("12345678901234567890123456789012345678901234567890123456789012345678901234567890", "57edf4a22be3c955ac49da2e2107b67a"),
        ] {
            assert_eq!(md5_hex(i.as_bytes()), o, "{i:?}");
        }
        assert_eq!(md5_hex(b"hello"), "5d41402abc4b2a76b9719d911017c592", "the ETag RustFS 1.0.4 gives for these five bytes");
    }

    #[test]
    fn a_download_fed_in_any_pieces_is_checked_like_a_whole_body() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7 % 251) as u8).collect();
        let whole = md5_hex(&data);
        // Three parts of 400: the ETag a multipart upload of these bytes gets.
        let digests: Vec<u8> = data.chunks(400).flat_map(|c| {
            let mut m = Md5::new();
            m.update(c);
            m.finish()
        }).collect();
        let parts = format!("{}-3", md5_hex(&digests));
        let sha = checksum_sha256(&data);
        for piece in [1, 63, 64, 65, 399, 400, 401, 1000] {
            let run = |checksum: Option<&str>, etag: &str, part: Option<u64>, data: &[u8]| {
                let mut r = Running::new(checksum, etag, part);
                data.chunks(piece).for_each(|c| r.update(c));
                r.finish()
            };
            assert_eq!(run(Some(&sha), "x", None, &data), Ok(Check::Sha256), "{piece}");
            assert_eq!(run(None, &whole, None, &data), Ok(Check::Md5Etag), "{piece}");
            assert_eq!(run(None, &parts, Some(400), &data), Ok(Check::Md5Etag), "{piece}");
            assert_eq!(run(None, &parts, None, &data), Ok(Check::Unverified), "parts cut by someone else");
            let mut bad = data.clone();
            bad[500] ^= 1;
            assert!(run(None, &whole, None, &bad).is_err());
            assert!(run(None, &parts, Some(400), &bad).is_err());
            assert!(run(Some(&sha), "x", None, &bad).is_err());
        }
    }

    #[test]
    fn the_sha256_checksum_is_base64_of_the_digest() {
        // SHA-256("") = e3b0c442...b855 -> base64 47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=
        assert_eq!(checksum_sha256(b""), "47DEQpj8HBSa+/TImW+5JCeuQeRkm5NMpJWZG3hSuFU=");
    }

    #[test]
    fn a_body_is_checked_by_length_then_checksum_then_etag_and_otherwise_reported_unverified() {
        let b = b"hello";
        let ck = checksum_sha256(b);
        assert_eq!(verify_body(b, Some(5), Some(&ck), Some("\"deadbeef\"")), Ok(Check::Sha256), "the checksum decides when there is one");
        assert_eq!(verify_body(b, Some(5), None, Some("\"5d41402abc4b2a76b9719d911017c592\"")), Ok(Check::Md5Etag));
        assert_eq!(verify_body(b, None, None, Some("5d41402abc4b2a76b9719d911017c592-3")), Ok(Check::Unverified), "a multipart ETag proves nothing about the content");
        assert_eq!(verify_body(b, None, None, None), Ok(Check::Unverified));
        assert!(verify_body(b"hellp", Some(5), Some(&ck), None).unwrap_err().contains("checksum"));
        assert!(verify_body(b"hellp", None, None, Some("5d41402abc4b2a76b9719d911017c592")).unwrap_err().contains("MD5"));
        assert!(verify_body(b"hell", Some(5), None, None).unwrap_err().contains("Content-Length"));
    }
}
