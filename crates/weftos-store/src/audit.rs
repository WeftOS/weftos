//! What gets logged (ADR-126 section 6), and the parsers for the two RustFS sources.
//!
//! The daemon logs every governed request itself. RustFS has its own audit stream (successful
//! operations) and its own JSON log (`s3_authorization_denied` refusals); both are read here
//! into the same [`AuditEvent`]. **The field names the parsers accept are written from the S0
//! write-up, not from a captured RustFS line:** they look for several spellings and ignore the
//! rest, and need checking against a live RustFS before S1 is called done on PG.

use crate::lock_ext::LockExt;
use std::sync::Mutex;

use serde_json::Value;

/// How a request ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    /// The object asked for is not there (the client got a 404). Not a failure of the backend.
    NotFound,
    /// Exposure, grant or policy refused it.
    Refused(String),
    /// Allowed, but the backend failed it.
    Error(String),
}

impl Outcome {
    /// `ok`, `refused:<why>` or `error:<why>` (the activity log's spelling).
    pub fn text(&self) -> String {
        match self {
            Self::Ok => "ok".into(),
            Self::NotFound => "not_found".into(),
            Self::Refused(w) => format!("refused:{w}"),
            Self::Error(w) => format!("error:{w}"),
        }
    }
}

/// Where the event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The daemon's own governed path.
    Governed,
    /// RustFS's audit stream.
    RustfsAudit,
    /// RustFS's JSON log (refusals).
    RustfsLog,
    /// A bucket notification.
    Notification,
}

/// One store operation: who, which store, what, how big, how it ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEvent {
    pub ts_ms: u64,
    /// `cog:<id>` etc., or the raw access key if it maps to no principal.
    pub principal: String,
    /// The store's `weftos://` name, or the bucket if it maps to no store.
    pub store: String,
    pub bucket: String,
    /// S3 operation name (`PutObject`, `CreateBucket`, ...).
    pub op: String,
    pub key: Option<String>,
    pub bytes: u64,
    pub outcome: Outcome,
    pub source: Source,
}

/// Where events go. The daemon writes them to the activity log.
pub trait AuditSink: Send + Sync {
    fn record(&self, e: &AuditEvent);
}

/// Keeps events in memory (tests).
#[derive(Default)]
pub struct MemSink(pub Mutex<Vec<AuditEvent>>);

impl MemSink {
    pub fn events(&self) -> Vec<AuditEvent> {
        self.0.lock_or_die("audit log").clone()
    }
}

impl AuditSink for MemSink {
    fn record(&self, e: &AuditEvent) {
        self.0.lock_or_die("audit log").push(e.clone());
    }
}

/// A RustFS record before the principal and store are resolved.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Raw {
    pub access_key: String,
    pub bucket: String,
    pub object: Option<String>,
    pub op: String,
    pub status: Option<u16>,
    pub bytes: u64,
    pub reason: Option<String>,
    /// An audit entry RustFS (1.0.5 and later) wrote for an authorization denial: `tags.denialReason`
    /// is set. The same refusal is also an `s3_authorization_denied` line in RustFS's log, so the
    /// ingest must not count it a second time.
    pub audited_denial: bool,
}

fn find<'a>(v: &'a Value, names: &[&str]) -> Option<&'a Value> {
    match v {
        Value::Object(m) => {
            for n in names {
                if let Some(x) = m.get(*n).filter(|x| !x.is_null() && !x.is_object() && !x.is_array()) {
                    return Some(x);
                }
            }
            m.values().find_map(|x| find(x, names))
        }
        Value::Array(a) => a.iter().find_map(|x| find(x, names)),
        _ => None,
    }
}

fn text(v: &Value, names: &[&str]) -> Option<String> {
    find(v, names).and_then(|x| match x {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    })
}

fn num(v: &Value, names: &[&str]) -> Option<u64> {
    find(v, names).and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.parse().ok())))
}

/// What RustFS 1.0.5 writes in `error` when a HeadObject of a missing key ends without the handler
/// reporting an outcome. The client gets a 404; the audit entry says status 500.
pub const HEAD_MISSING_KEY_AUDIT_ERROR: &str = "Operation ended before reporting its outcome";

impl Raw {
    /// RustFS 1.0.5's audit entry for a HeadObject of a missing key: that operation, status 500 and
    /// exactly the reason above. Any other 500, or the same reason on another operation, is not it.
    ///
    /// This is a heuristic: the reason is RustFS's generic "handler ended without reporting" text, so a
    /// HeadObject of an existing key that ends the same way (a cancelled request, say) would read as
    /// not-found too. It was matched against 1.0.5's real output only; the entry stays in the activity
    /// log as not-found rather than vanishing.
    pub fn is_head_of_missing_key(&self) -> bool {
        self.op == "HeadObject" && self.status == Some(500) && self.reason.as_deref() == Some(HEAD_MISSING_KEY_AUDIT_ERROR)
    }
}

/// One line of RustFS's audit stream. RustFS 1.0.4 posts `{"EventName":..,"Key":..,"Records":[{..}]}`
/// with the operation in `Records[0].api` (`name` is `s3:PutObject`, `status_code` is the S3 result,
/// the object key is plain) and the caller in `Records[0].accessKey`. There is no size field, so
/// `bytes` is 0. A flat or differently nested record is still read by field name.
pub fn parse_audit(line: &str) -> Option<Raw> {
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let rec = v["Records"].as_array().and_then(|a| a.first()).unwrap_or(&v);
    let api = &rec["api"];
    if api.get("status_code").is_some()
        && let (Some(op), Some(bucket)) = (api["name"].as_str(), api["bucket"].as_str().filter(|b| !b.is_empty()))
    {
        let denial = rec["tags"]["denialReason"].as_str().filter(|r| !r.is_empty());
        return Some(Raw {
            access_key: rec["accessKey"].as_str().unwrap_or_default().to_owned(),
            bucket: bucket.to_owned(),
            object: api["object"].as_str().filter(|o| !o.is_empty()).map(str::to_owned),
            op: op.trim_start_matches("s3:").to_owned(),
            status: api["status_code"].as_u64().and_then(|n| u16::try_from(n).ok()),
            bytes: 0,
            reason: denial.or_else(|| rec["error"].as_str().filter(|e| !e.is_empty())).map(str::to_owned),
            // Only a refusal duplicates the log's `s3_authorization_denied` line; anything else is kept.
            audited_denial: denial.is_some() && api["status_code"].as_u64() == Some(403),
        });
    }
    let bucket = text(&v, &["bucket", "bucketName"])?;
    let op = text(&v, &["apiName", "api", "name", "operation", "event", "eventName"])?;
    Some(Raw {
        access_key: text(&v, &["accessKey", "access_key", "accesskey", "principalId"]).unwrap_or_default(),
        bucket,
        object: text(&v, &["object", "objectName", "key"]),
        op: op.trim_start_matches("s3:").to_owned(),
        status: num(&v, &["statusCode", "status_code", "status"]).and_then(|n| u16::try_from(n).ok()),
        bytes: num(&v, &["contentLength", "size", "rx", "bytes"]).unwrap_or(0),
        reason: None,
        audited_denial: false,
    })
}

/// Notification object keys are percent-encoded (`a%2Fb.txt`); undo that. Invalid escapes stay as written.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() && hex(b[i + 1]).is_some() && hex(b[i + 2]).is_some() {
            out.push((hex(b[i + 1]).unwrap_or(0) * 16 + hex(b[i + 2]).unwrap_or(0)) as u8);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// `S3Action(GetObjectAction)` (RustFS 1.0.4's log) or `s3:GetObject` to `GetObject`.
fn action_name(a: &str) -> String {
    let a = a.trim();
    match a.strip_prefix("S3Action(").and_then(|x| x.strip_suffix(')')) {
        Some(x) => x.strip_suffix("Action").unwrap_or(x).to_owned(),
        None => a.trim_start_matches("s3:").to_owned(),
    }
}

/// A request RustFS refused before it knew who sent it: a bad signature or an unknown access key.
/// RustFS 1.0.4 logs these as `{"level":"ERROR","error":"S3Error { code: SignatureDoesNotMatch,
/// message: ... }","target":"s3s::ops",...}` with **no account, bucket or operation**, so the
/// record is unattributed (`access_key` is empty) and `reason` is the S3 error code.
pub fn parse_auth_failure(line: &str) -> Option<Raw> {
    if !line.contains("SignatureDoesNotMatch") && !line.contains("InvalidAccessKeyId") {
        return None;
    }
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    let msg = ["error", "err", "message"].iter().find_map(|k| v[*k].as_str().filter(|m| m.contains("code: ")))?;
    let code = ["SignatureDoesNotMatch", "InvalidAccessKeyId"].into_iter().find(|c| msg.contains(&format!("code: {c}")))?;
    Some(Raw { access_key: String::new(), bucket: String::new(), object: None, op: String::new(), status: Some(403), bytes: 0, reason: Some(code.to_owned()), audited_denial: false })
}

/// One `s3_authorization_denied` line of RustFS's JSON log.
pub fn parse_denial(line: &str) -> Option<Raw> {
    if !line.contains("s3_authorization_denied") {
        return None;
    }
    let v: Value = serde_json::from_str(line.trim()).ok()?;
    Some(Raw {
        access_key: text(&v, &["account", "accessKey", "access_key"]).unwrap_or_default(),
        bucket: text(&v, &["bucket"]).unwrap_or_default(),
        object: text(&v, &["object", "key"]).filter(|o| o != "None" && !o.is_empty()),
        op: text(&v, &["action"]).map(|a| action_name(&a)).unwrap_or_default(),
        status: Some(403),
        bytes: 0,
        reason: text(&v, &["reason"]),
        audited_denial: false,
    })
}

/// The records of an S3 event notification (`{"Records": [...]}`, RustFS 1.0.4 adds `EventName` and `Key`
/// beside it): event name, bucket, percent-decoded key, size, identity.
pub fn parse_notification(body: &str) -> Vec<Raw> {
    let Ok(v) = serde_json::from_str::<Value>(body.trim()) else { return Vec::new() };
    let recs = v["Records"].as_array().cloned().unwrap_or_else(|| if v.is_object() { vec![v.clone()] } else { Vec::new() });
    recs.iter()
        .filter_map(|r| {
            let bucket = r["s3"]["bucket"]["name"].as_str()?.to_owned();
            let op = r["eventName"].as_str()?.trim_start_matches("s3:").to_owned();
            Some(Raw {
                access_key: r["userIdentity"]["principalId"].as_str().unwrap_or_default().to_owned(),
                bucket,
                object: r["s3"]["object"]["key"].as_str().map(percent_decode),
                op,
                status: Some(200),
                bytes: r["s3"]["object"]["size"].as_u64().unwrap_or(0),
                reason: None,
                audited_denial: false,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_line_is_read_whatever_the_nesting() {
        let r = parse_audit(r#"{"time":"t","api":{"name":"PutObject","bucket":"node-one","object":"a/b","statusCode":200,"rx":42},"accessKey":"AK1"}"#).unwrap();
        assert_eq!((r.op.as_str(), r.bucket.as_str(), r.object.as_deref(), r.status, r.bytes, r.access_key.as_str()), ("PutObject", "node-one", Some("a/b"), Some(200), 42, "AK1"));
        assert!(parse_audit("not json").is_none());
        assert!(parse_audit(r#"{"api":"PutObject"}"#).is_none(), "no bucket, nothing to attribute");
    }

    #[test]
    fn denial_line_needs_the_marker_and_gives_a_403() {
        let r = parse_denial(r#"{"message":"s3_authorization_denied","account":"AK1","bucket":"p-x","object":"o","action":"s3:PutObject","reason":"no policy"}"#).unwrap();
        assert_eq!((r.op.as_str(), r.status, r.reason.as_deref()), ("PutObject", Some(403), Some("no policy")));
        assert!(parse_denial(r#"{"message":"something else"}"#).is_none());
        assert!(parse_denial("s3_authorization_denied but not json").is_none());
    }

    #[test]
    fn a_denial_line_captured_from_rustfs_1_0_4_is_read() {
        let line = r#"{"timestamp":"2026-11-07T06:36:23.965138209-05:00","level":"WARN","message":"request denied by authorization layer","event":"s3_authorization_denied","reason":"no_policy_allows_action","action":"S3Action(GetObjectAction)","bucket":"denybkt","object":"x","version_id":"None","account":"wk-denytest","is_owner":false,"target":"rustfs::storage::access"}"#;
        let r = parse_denial(line).unwrap();
        assert_eq!((r.access_key.as_str(), r.bucket.as_str(), r.object.as_deref(), r.op.as_str()), ("wk-denytest", "denybkt", Some("x"), "GetObject"));
        assert_eq!(r.reason.as_deref(), Some("no_policy_allows_action"));
        assert_eq!(parse_denial(&line.replace("\"object\":\"x\"", "\"object\":\"None\"")).unwrap().object, None);
    }

    #[test]
    fn notification_records_are_standard_s3_events() {
        let b = r#"{"Records":[{"eventName":"s3:ObjectCreated:Put","userIdentity":{"principalId":"AK1"},"s3":{"bucket":{"name":"node-one"},"object":{"key":"k","size":7}}},{"eventName":"s3:ObjectRemoved:Delete","s3":{"bucket":{"name":"node-one"},"object":{"key":"j"}}}]}"#;
        let v = parse_notification(b);
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].op.as_str(), v[0].bytes, v[0].object.as_deref()), ("ObjectCreated:Put", 7, Some("k")));
        assert!(parse_notification("garbage").is_empty());
    }

    #[test]
    fn audit_records_captured_from_rustfs_1_0_4_are_read() {
        let put = r#"{"EventName":"s3:ObjectCreated:Put","Key":"auditbkt/s3:PutObject","Records":[{"version":"1.0","time":1794117164509,"event":"s3:ObjectCreated:Put","trigger":"s3:PutObject","api":{"name":"s3:PutObject","bucket":"auditbkt","object":"k/obj.txt","status":"success","status_code":200,"time_to_response":"93.66ms","timeToResponseInNS":"93659887"},"remotehost":"127.0.0.1","requestID":"r1","userAgent":"curl/8.18.0","requestPath":"/auditbkt/k/obj.txt","requestHost":"127.0.0.1:19400","requestQuery":{"authorization":"***redacted***"},"responseHeader":{},"accessKey":"AK1"}]}"#;
        let r = parse_audit(put).unwrap();
        assert_eq!((r.op.as_str(), r.bucket.as_str(), r.object.as_deref(), r.status, r.access_key.as_str()), ("PutObject", "auditbkt", Some("k/obj.txt"), Some(200), "AK1"));
        let mk = r#"{"EventName":"s3:BucketCreated:*","Key":"auditbkt/s3:CreateBucket","Records":[{"event":"s3:BucketCreated:*","trigger":"s3:CreateBucket","api":{"name":"s3:CreateBucket","bucket":"auditbkt","status":"success","status_code":200},"accessKey":"AK1"}]}"#;
        let r = parse_audit(mk).unwrap();
        assert_eq!((r.op.as_str(), r.object, r.status), ("CreateBucket", None, Some(200)));
    }

    #[test]
    fn a_notification_captured_from_rustfs_1_0_4_is_read_and_its_key_decoded() {
        let b = r#"{"EventName":"s3:ObjectCreated:Put","Key":"auditbkt/c/obj.txt","Records":[{"eventVersion":"2.1","eventSource":"rustfs:s3","eventTime":"2026-11-08T05:48:46.452Z","eventName":"s3:ObjectCreated:Put","userIdentity":{"principalId":"AK1"},"s3":{"s3SchemaVersion":"1.0","configurationId":"Config","bucket":{"name":"auditbkt","ownerIdentity":{"principalId":"AK1"},"arn":"arn:aws:s3:::auditbkt"},"object":{"key":"c%2Fobj%20x.txt","size":6,"eTag":"b1946ac92492d2347c6235b4d2611184","sequencer":"18E5FBD6C446E271"}}}]}"#;
        let v = parse_notification(b);
        assert_eq!(v.len(), 1);
        assert_eq!((v[0].op.as_str(), v[0].bucket.as_str(), v[0].object.as_deref(), v[0].bytes, v[0].access_key.as_str()), ("ObjectCreated:Put", "auditbkt", Some("c/obj x.txt"), 6, "AK1"));
        assert_eq!(percent_decode("100%"), "100%", "a bare percent stays");
    }
    /// Two records exactly as a throwaway RustFS 1.0.4 container posted them to the audit webhook
    /// (2026-11-10: CreateBucket, then PutObject of `k/obj.txt`, root credential). The access key is
    /// the throwaway's; the request headers arrive redacted. See `testdata/`.
    #[test]
    fn a_fixture_of_real_rustfs_1_0_4_audit_records_is_read() {
        let lines: Vec<&str> = include_str!("../testdata/rustfs-1.0.4-audit.ndjson").lines().collect();
        assert_eq!(lines.len(), 2);
        let mk = parse_audit(lines[0]).unwrap();
        assert_eq!((mk.op.as_str(), mk.bucket.as_str(), mk.object.as_deref(), mk.status), ("CreateBucket", "auditbkt", None, Some(200)));
        let put = parse_audit(lines[1]).unwrap();
        assert_eq!((put.op.as_str(), put.bucket.as_str(), put.object.as_deref(), put.status), ("PutObject", "auditbkt", Some("k/obj.txt"), Some(200)));
        assert!(put.access_key.starts_with("w2proot"), "the record names the caller's key: {}", put.access_key);
        for l in &lines {
            assert!(!l.contains("Credential=") && !l.contains("Signature="), "no signed header text in the fixture");
        }
    }

    /// Only a refused request is dropped as a duplicate of the log's denial line: a record that carries
    /// `tags.denialReason` with any other status is still an audit entry of its own and is recorded.
    #[test]
    fn a_denial_tag_on_a_record_that_was_not_refused_is_not_an_audited_denial() {
        let rec = |status: u16| {
            format!(
                r#"{{"Records":[{{"api":{{"name":"s3:GetObject","bucket":"b","object":"k","status_code":{status}}},"tags":{{"denialReason":"no_policy_allows_action"}},"accessKey":"AK1"}}]}}"#
            )
        };
        assert!(parse_audit(&rec(403)).unwrap().audited_denial, "a refused request is the log's denial");
        for status in [200, 404, 500] {
            assert!(!parse_audit(&rec(status)).unwrap().audited_denial, "status {status} is not a refusal");
        }
    }

    /// Nine records exactly as a throwaway RustFS 1.0.5 container (sha256:b81d16a9...) posted them to the
    /// audit webhook (2026-11-13): the entries 1.0.5 added (UploadPart, a bucket policy write, authorization
    /// denials with `tags.denialReason`, the anonymous one with an empty `accessKey`), the multipart events
    /// 1.0.4 lost, and a HeadObject of a deleted key that 1.0.5 reports as status 500. See `testdata/`.
    #[test]
    fn a_fixture_of_real_rustfs_1_0_5_audit_records_is_read() {
        let lines: Vec<&str> = include_str!("../testdata/rustfs-1.0.5-audit.ndjson").lines().collect();
        assert_eq!(lines.len(), 9);
        let p = |i: usize| parse_audit(lines[i]).unwrap_or_else(|| panic!("line {i} not read"));
        let up = p(0);
        assert_eq!((up.op.as_str(), up.bucket.as_str(), up.object.as_deref(), up.status, up.reason.as_deref()), ("UploadPart", "s0-w2w", Some("mp/big"), Some(200), None));
        assert_eq!(p(1).op, "CreateMultipartUpload");
        assert_eq!(p(2).op, "AbortMultipartUpload");
        let pol = p(3);
        assert_eq!((pol.op.as_str(), pol.bucket.as_str(), pol.status), ("PutBucketPolicy", "audbkt", Some(200)));
        assert_eq!(pol.object, None);
        let head = p(4);
        assert_eq!((head.op.as_str(), head.status), ("HeadObject", Some(500)));
        assert_eq!(head.reason.as_deref(), Some("Operation ended before reporting its outcome"));
        let get = p(5);
        assert_eq!((get.op.as_str(), get.bucket.as_str(), get.object.as_deref(), get.status, get.access_key.as_str()), ("GetObject", "audbkt", Some("k/obj.txt"), Some(403), "denyuser1"));
        assert_eq!(get.reason.as_deref(), Some("no_policy_allows_action"), "the denial reason is in tags.denialReason");
        assert_eq!((p(6).op.as_str(), p(6).status, p(6).reason.as_deref()), ("PutObject", Some(403), Some("no_policy_allows_action")));
        let list = p(7);
        assert_eq!((list.op.as_str(), list.object, list.reason.as_deref()), ("ListBucket", None, Some("no_policy_allows_action")));
        let anon = p(8);
        assert_eq!((anon.access_key.as_str(), anon.status, anon.reason.as_deref()), ("", Some(403), Some("no_policy_allows_action")));
        for l in &lines {
            assert!(!l.contains("Credential=") && !l.contains("Signature="), "no signed header text in the fixture");
        }
    }
}
