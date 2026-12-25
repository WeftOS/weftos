//! Whole-file transfers that hold one piece in memory: ranged GETs down, multipart up.
//!
//! Every request carries at most one piece, so each is bounded, retried and timed on its own.

use std::io::{Read, Write};
use std::time::Duration;

use super::{Ctx, RustfsBackend};
use crate::integrity::Running;
use crate::backend::{
    BackendError, DEFAULT_PART, MAX_PARTS, ObjectAttrs, ObjectBackend, ObjectMeta, Part, PutCond, PutOpts, check_bucket, check_key,
    read_exactly,
};

/// Records the part size of an object uploaded in parts, so a later download can check its ETag.
pub(super) const PART_HEADER: &str = "x-amz-meta-weft-part";
/// Bytes asked for by one ranged GET; an object up to this size is one plain GET.
const CHUNK: u64 = DEFAULT_PART as u64;
/// S3's largest part, and so (times [`MAX_PARTS`], capped by the store) its largest object.
const MAX_PART: u64 = 5 << 30;
/// S3's largest object.
const MAX_OBJECT: u64 = 5 << 40;
/// The slowest link a transfer is still given time for, per request.
const MIN_BYTES_PER_SEC: u64 = 64 * 1024;

/// The multipart part size for an object of `len` bytes: the default until that would need more
/// than [`MAX_PARTS`] parts, then the smallest whole MiB that does not.
fn part_size(len: u64) -> Result<u64, BackendError> {
    if len > MAX_OBJECT {
        return Err(BackendError::BadKey(format!("{len} bytes is over the object store's 5 TiB per-object limit")));
    }
    let needed = len.div_ceil(u64::from(MAX_PARTS)).next_multiple_of(1 << 20);
    Ok(needed.clamp(CHUNK, MAX_PART))
}

/// `be` with a request deadline long enough to move `bytes`. A caller's own shorter view is kept.
fn timed(be: &RustfsBackend, bytes: u64) -> RustfsBackend {
    let t = be.call_timeout.unwrap_or_else(|| be.cfg.timeout.max(Duration::from_secs(bytes / MIN_BYTES_PER_SEC)));
    be.with_timeout(t)
}

fn quoted(etag: &str) -> String {
    if etag.starts_with('"') { etag.to_owned() } else { format!("\"{etag}\"") }
}

/// Download `meta`, one piece at a time, only if the object is still that version, and compare
/// what arrived with the store's checksum or ETag.
pub(super) fn get_to(be: &RustfsBackend, bucket: &str, meta: &ObjectMeta, out: &mut dyn Write) -> Result<u64, BackendError> {
    check_bucket(bucket)?;
    let key = meta.key.as_str();
    check_key(key)?;
    let ranged = meta.size > CHUNK;
    let view = timed(be, meta.size.min(CHUNK));
    let path = format!("/{bucket}/{key}");
    let mut check: Option<Running> = None;
    let mut at = 0u64;
    loop {
        let end = (at + CHUNK).min(meta.size);
        let mut extra = vec![("x-amz-checksum-mode", "ENABLED".to_owned())];
        if !meta.etag.is_empty() {
            extra.push(("if-match", quoted(&meta.etag)));
        }
        if ranged {
            extra.push(("range", format!("bytes={at}-{}", end - 1)));
        }
        let r = view.send("GET", &path, &[], &[], &extra)?;
        if r.status == 412 {
            return Err(BackendError::Stale(key.to_owned()));
        }
        let r = view.check(r, Ctx::Object(bucket, key))?;
        if ranged && r.status != 206 {
            return Err(BackendError::Io(format!("GET {key}: the store ignored the Range header (status {})", r.status)));
        }
        // Checked per piece too, in case the store does not apply If-Match to a ranged GET.
        if !meta.etag.is_empty() && r.etag.as_deref().is_some_and(|e| e != meta.etag) {
            return Err(BackendError::Stale(key.to_owned()));
        }
        if r.body.len() as u64 != end - at {
            return Err(BackendError::Io(format!("GET {key}: asked for bytes {at}..{end}, got {}", r.body.len())));
        }
        // The checksum is of the whole object, so a ranged download cannot use it.
        check
            .get_or_insert_with(|| Running::new(r.sha256.as_deref().filter(|_| !ranged), r.etag.as_deref().unwrap_or(&meta.etag), r.part))
            .update(&r.body);
        out.write_all(&r.body).map_err(|e| BackendError::Io(format!("writing {key}: {e}")))?;
        at = end;
        if at >= meta.size {
            break;
        }
    }
    if let Some(check) = check {
        check.finish().map_err(|e| BackendError::Io(format!("GET {key}: {e}")))?;
    }
    Ok(at)
}

pub(super) fn put_file(
    be: &RustfsBackend,
    bucket: &str,
    key: &str,
    src: &mut dyn Read,
    len: u64,
    cond: PutCond<'_>,
    attrs: ObjectAttrs,
) -> Result<ObjectMeta, BackendError> {
    let part = part_size(len)?;
    if len <= part {
        let data = read_exactly(src, len)?;
        return timed(be, len).put_bytes(bucket, key, &data, cond, attrs);
    }
    let view = timed(be, part);
    let opts = PutOpts { attrs, ..PutOpts::default() };
    let id = view.create_with(bucket, key, &opts, &[(PART_HEADER, part.to_string())])?;
    let mut run = || -> Result<ObjectMeta, BackendError> {
        let mut parts = Vec::new();
        let mut left = len;
        let mut number = 1u32;
        while left > 0 {
            let data = read_exactly(src, left.min(part))?;
            left -= data.len() as u64;
            parts.push(Part { number, etag: view.upload_part(bucket, key, &id, number, &data)? });
            number += 1;
        }
        // Looked at again right before it lands: a store may ignore the header on Complete.
        check_cond(&view, bucket, key, cond)?;
        let headers: Vec<(&str, String)> = match cond {
            PutCond::Any => Vec::new(),
            PutCond::Absent => vec![("if-none-match", "*".to_owned())],
            PutCond::Match(etag) => vec![("if-match", quoted(etag))],
        };
        let done = view.complete_with(bucket, key, &id, &parts, &headers).map_err(|e| match (e, cond) {
            (BackendError::Exists(k), PutCond::Match(_)) => BackendError::Stale(k),
            (e, _) => e,
        })?;
        let etag = if done.meta.etag.is_empty() { view.head(bucket, key)?.etag } else { done.meta.etag };
        Ok(ObjectMeta { key: key.to_owned(), size: len, etag })
    };
    let out = run();
    if out.is_err() {
        // The first error is the one to report; an upload left behind expires by lifecycle rule.
        let _ = view.abort_multipart(bucket, key, &id);
    }
    out
}

fn check_cond(be: &RustfsBackend, bucket: &str, key: &str, cond: PutCond<'_>) -> Result<(), BackendError> {
    if cond == PutCond::Any {
        return Ok(());
    }
    match (be.head(bucket, key), cond) {
        (Ok(_), PutCond::Absent) => Err(BackendError::Exists(key.to_owned())),
        (Err(BackendError::NoObject(_)), PutCond::Absent) => Ok(()),
        (Ok(m), PutCond::Match(etag)) if m.etag != etag.trim_matches('"') => Err(BackendError::Stale(key.to_owned())),
        (Ok(_), _) => Ok(()),
        (Err(e), _) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_size_grows_only_when_the_part_count_would_not_fit() {
        assert_eq!(part_size(1).unwrap(), CHUNK);
        assert_eq!(part_size(CHUNK * u64::from(MAX_PARTS)).unwrap(), CHUNK);
        for len in [CHUNK * u64::from(MAX_PARTS) + 1, 1 << 40, MAX_OBJECT] {
            let p = part_size(len).unwrap();
            assert!((CHUNK..=MAX_PART).contains(&p));
            assert!(len.div_ceil(p) <= u64::from(MAX_PARTS), "{len} needs too many parts of {p}");
        }
        assert!(part_size(MAX_OBJECT + 1).is_err());
    }

    /// What the server itself does with the conditions, without the HEAD that `put_file` adds.
    #[test]
    #[ignore = "needs a throwaway RustFS: WEFTOS_STORE_TEST_RUSTFS_ENV"]
    fn live_conditions_on_multipart_complete_and_ranged_get() {
        use crate::backend::AdminBackend;
        let envf = std::env::var("WEFTOS_STORE_TEST_RUSTFS_ENV").expect("WEFTOS_STORE_TEST_RUSTFS_ENV");
        let scratch = tempfile::tempdir().unwrap();
        let cfg = crate::rustfs::RustfsConfig::from_env_file(std::path::Path::new(&envf), scratch.path().join("secrets")).unwrap();
        let be = RustfsBackend::new(cfg).unwrap();
        let bucket = format!("t-cond-{}", &ulid::Ulid::new().to_string().to_lowercase()[10..]);
        be.create_bucket(&bucket, &[]).unwrap();
        let data = vec![7u8; CHUNK as usize + 100];
        let first = be.put(&bucket, "k", &data, false).unwrap();

        for header in [("if-none-match", "*".to_owned()), ("if-match", quoted("00000000000000000000000000000000"))] {
            let id = be.create_multipart(&bucket, "k", &PutOpts::default()).unwrap();
            let parts = vec![Part { number: 1, etag: be.upload_part(&bucket, "k", &id, 1, b"other").unwrap() }];
            let done = be.complete_with(&bucket, "k", &id, &parts, std::slice::from_ref(&header));
            eprintln!("COND LIVE: Complete with {} -> {}", header.0, if done.is_ok() { "ACCEPTED" } else { "refused" });
            let _ = be.abort_multipart(&bucket, "k", &id);
            assert!(done.is_err(), "the store ignored {} on CompleteMultipartUpload", header.0);
            assert_eq!(be.head(&bucket, "k").unwrap().etag, first.etag);
        }

        let range = ("range", "bytes=0-9".to_owned());
        let stale = ("if-match", quoted("00000000000000000000000000000000"));
        let r = be.send("GET", &format!("/{bucket}/k"), &[], &[], &[range, stale]).unwrap();
        eprintln!("COND LIVE: ranged GET with a stale if-match -> {}", r.status);
        assert_eq!(r.status, 412);
    }
}
