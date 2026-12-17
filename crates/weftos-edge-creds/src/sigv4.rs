//! AWS Signature V4 for S3: header signing, query presigning, and the
//! recompute used by the verifier in [`crate::mock`]. Pure functions over
//! `hmac` and `sha2`; no I/O, no clock.

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

type HmacSha256 = Hmac<Sha256>;

/// SigV4 signing algorithm identifier.
pub const ALGORITHM: &str = "AWS4-HMAC-SHA256";
/// Service name used when signing S3 requests.
pub const SERVICE: &str = "s3";
/// Payload hash placeholder for requests whose body is not signed.
pub const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";

/// Lowercase hex encoding of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

/// Lowercase hex SHA-256 digest of `data`.
pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// HMAC-SHA256. The output can be a key for the next link of the SigV4
/// derivation chain, so the returned heap buffer is wiped on drop.
///
/// Residual: the `hmac` and `sha2` crates' `zeroize` features are not enabled
/// in this workspace (enabling them is a dependency change), so the hasher's
/// key and pad state and the `finalize()` stack array are not wiped.
fn hmac(key: &[u8], data: &[u8]) -> Zeroizing<Vec<u8>> {
    let mut m = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    m.update(data);
    Zeroizing::new(m.finalize().into_bytes().to_vec())
}

/// Equality that does not stop at the first differing byte. A length mismatch
/// returns early, so lengths are treated as public: that holds for signatures
/// (fixed size) but a session token's length can leak. Best effort only
/// (`black_box`); it is not an audited constant-time primitive.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

/// Constant-time equality for signatures.
pub fn sig_eq(a: &str, b: &str) -> bool {
    ct_eq(a.as_bytes(), b.as_bytes())
}

/// RFC 3986 percent-encoding as S3 wants it. `keep_slash` for paths.
pub fn uri_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `(YYYYMMDD, YYYYMMDDTHHMMSSZ)` for unix seconds (proleptic Gregorian).
pub fn amz_dates(unix: u64) -> (String, String) {
    let days = (unix / 86_400) as i64;
    let rem = unix % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let date = format!("{y:04}{m:02}{d:02}");
    let stamp = format!("{date}T{:02}{:02}{:02}Z", rem / 3600, (rem % 3600) / 60, rem % 60);
    (date, stamp)
}

/// Inverse of [`amz_dates`]' stamp: `YYYYMMDDTHHMMSSZ` to unix seconds.
pub fn parse_stamp(s: &str) -> Option<u64> {
    if s.len() != 16 || s.as_bytes()[8] != b'T' || !s.ends_with('Z') {
        return None;
    }
    let n = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, m, d) = (n(0..4)?, n(4..6)?, n(6..8)?);
    let (hh, mm, ss) = (n(9..11)?, n(11..13)?, n(13..15)?);
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// The derived SigV4 signing key. The returned buffer and the `AWS4` seed are
/// wiped on drop; it derefs to `Vec<u8>`. Keep to `&*key`: a `.to_vec()` or
/// `.clone()` of the deref is an unwiped copy. See `hmac` for the residual.
pub fn signing_key(secret: &str, date: &str, region: &str, service: &str) -> Zeroizing<Vec<u8>> {
    // Pre-sized so the push never reallocates and leaves an unwiped old buffer.
    let mut seed = String::with_capacity(4 + secret.len());
    seed.push_str("AWS4");
    seed.push_str(secret);
    let seed = Zeroizing::new(seed);
    let k = hmac(seed.as_bytes(), date.as_bytes());
    let k = hmac(&k, region.as_bytes());
    let k = hmac(&k, service.as_bytes());
    hmac(&k, b"aws4_request")
}

/// Credential scope `date/region/service/aws4_request`.
pub fn scope(date: &str, region: &str, service: &str) -> String {
    format!("{date}/{region}/{service}/aws4_request")
}

/// Everything the canonical request covers.
pub struct Canonical<'a> {
    /// HTTP method.
    pub method: &'a str,
    /// Absolute path, already the raw (unencoded) key path, e.g. `/node-abc/a b`.
    pub path: &'a str,
    /// Query pairs, raw (unencoded); sorted and encoded here.
    pub query: &'a [(String, String)],
    /// Headers to sign; names are lowercased and sorted here.
    pub headers: &'a [(String, String)],
    /// Hex SHA-256 of the payload, or the unsigned-payload marker.
    pub payload_hash: &'a str,
}

/// Returns `(canonical_request, signed_headers)`.
pub fn canonical_request(c: &Canonical<'_>) -> (String, String) {
    let mut q: Vec<(String, String)> =
        c.query.iter().map(|(k, v)| (uri_encode(k, false), uri_encode(v, false))).collect();
    q.sort();
    let query = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
    let mut h: Vec<(String, String)> = c
        .headers
        .iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.split_whitespace().collect::<Vec<_>>().join(" ")))
        .collect();
    h.sort();
    let canon_headers: String = h.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let signed = h.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(";");
    let req = format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        c.method,
        uri_encode(c.path, true),
        query,
        canon_headers,
        signed,
        c.payload_hash
    );
    (req, signed)
}

/// Signature over `canonical` for the S3 service.
pub fn sign(secret: &str, stamp: &str, region: &str, canonical: &str) -> String {
    sign_for(secret, stamp, region, SERVICE, canonical)
}

/// Signature over `canonical` for any service (`s3`, `sts`).
pub fn sign_for(secret: &str, stamp: &str, region: &str, service: &str, canonical: &str) -> String {
    let date = &stamp[..8];
    let sts = format!("{ALGORITHM}\n{stamp}\n{}\n{}", scope(date, region, service), sha256_hex(canonical.as_bytes()));
    hex(&hmac(&signing_key(secret, date, region, service), sts.as_bytes()))
}

/// The inputs to sign a request with header auth.
pub struct HeaderSigner<'a> {
    /// Access key id placed in the credential.
    pub access_key: &'a str,
    /// Secret key used to derive the signing key.
    pub secret_key: &'a str,
    /// Session token to sign with, if any.
    pub session_token: Option<&'a str>,
    /// Region to sign for.
    pub region: &'a str,
    /// Signing time, unix seconds.
    pub now: u64,
}

impl HeaderSigner<'_> {
    /// Returns the headers to add (`x-amz-date`, `x-amz-content-sha256`,
    /// `x-amz-security-token`, `authorization`). `host` and any extra headers
    /// in `base_headers` are signed too.
    pub fn sign(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        base_headers: &[(String, String)],
        body: &[u8],
    ) -> Vec<(String, String)> {
        self.sign_service(SERVICE, method, path, query, base_headers, body)
    }

    /// As [`Self::sign`] for another service, e.g. `sts` for AssumeRole.
    pub fn sign_service(
        &self,
        service: &str,
        method: &str,
        path: &str,
        query: &[(String, String)],
        base_headers: &[(String, String)],
        body: &[u8],
    ) -> Vec<(String, String)> {
        let (date, stamp) = amz_dates(self.now);
        let payload = sha256_hex(body);
        let mut headers: Vec<(String, String)> = base_headers.to_vec();
        headers.push(("x-amz-date".into(), stamp.clone()));
        headers.push(("x-amz-content-sha256".into(), payload.clone()));
        if let Some(t) = self.session_token {
            headers.push(("x-amz-security-token".into(), t.into()));
        }
        let (canon, signed) = canonical_request(&Canonical { method, path, query, headers: &headers, payload_hash: &payload });
        let sig = sign_for(self.secret_key, &stamp, self.region, service, &canon);
        headers.push((
            "authorization".into(),
            format!(
                "{ALGORITHM} Credential={}/{}, SignedHeaders={signed}, Signature={sig}",
                self.access_key,
                scope(&date, self.region, service)
            ),
        ));
        headers
    }
}

/// A query-presigned URL's parts.
pub struct Presigned {
    /// Request path, unencoded.
    pub path: String,
    /// Final query pairs including `X-Amz-Signature`.
    pub query: Vec<(String, String)>,
}

/// Presign `method path` for `expires` seconds. Only `host` is signed, so the
/// URL is bound to method, bucket, key, credential and expiry.
pub fn presign(
    c: &HeaderSigner<'_>,
    host: &str,
    method: &str,
    path: &str,
    expires: u64,
) -> Presigned {
    let (date, stamp) = amz_dates(c.now);
    let mut query = vec![
        ("X-Amz-Algorithm".to_string(), ALGORITHM.to_string()),
        ("X-Amz-Credential".into(), format!("{}/{}", c.access_key, scope(&date, c.region, SERVICE))),
        ("X-Amz-Date".into(), stamp.clone()),
        ("X-Amz-Expires".into(), expires.to_string()),
        ("X-Amz-SignedHeaders".into(), "host".into()),
    ];
    if let Some(t) = c.session_token {
        query.push(("X-Amz-Security-Token".into(), t.into()));
    }
    let headers = [("host".to_string(), host.to_string())];
    let (canon, _) = canonical_request(&Canonical { method, path, query: &query, headers: &headers, payload_hash: UNSIGNED_PAYLOAD });
    query.push(("X-Amz-Signature".into(), sign(c.secret_key, &stamp, c.region, &canon)));
    Presigned { path: path.to_string(), query }
}

/// Render a presigned URL.
pub fn render_url(scheme: &str, host: &str, p: &Presigned) -> String {
    let q = p.query.iter().map(|(k, v)| format!("{}={}", uri_encode(k, false), uri_encode(v, false))).collect::<Vec<_>>().join("&");
    format!("{scheme}://{host}{}?{q}", uri_encode(&p.path, true))
}

/// RFC 3339 UTC timestamp (`2026-11-07T11:00:00Z`, optional fraction) to unix seconds.
pub fn parse_rfc3339(s: &str) -> Option<u64> {
    let s = s.trim();
    let (main, _frac) = s.strip_suffix('Z')?.split_once('.').unwrap_or((s.strip_suffix('Z')?, ""));
    let b = main.as_bytes();
    if b.len() != 19 || b[4] != b'-' || b[7] != b'-' || b[10] != b'T' || b[13] != b':' || b[16] != b':' {
        return None;
    }
    parse_stamp(&format!("{}{}{}T{}{}{}Z", &main[0..4], &main[5..7], &main[8..10], &main[11..13], &main[14..16], &main[17..19]))
}
