//! Object Lock and lifecycle types of the backend interface.

use super::{BackendError, ObjectAttrs, ObjectMeta};

/// S3 Object Lock retention mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockMode {
    /// Cannot be shortened or removed before the date, except by a caller who asks to bypass it
    /// (`s3:BypassGovernanceRetention`).
    Governance,
    /// Cannot be shortened or removed by anyone, root included, until the date.
    Compliance,
}

impl LockMode {
    /// The header value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Governance => "GOVERNANCE",
            Self::Compliance => "COMPLIANCE",
        }
    }
}

/// Keep this version until `until_unix_s`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retention {
    pub mode: LockMode,
    /// Seconds since the Unix epoch; must be in the future when the object is put.
    pub until_unix_s: u64,
}

/// What a locked put asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PutOpts {
    /// Refuse an existing key (`If-None-Match: *`).
    pub if_none_match: bool,
    pub retention: Option<Retention>,
    /// Put a legal hold on the version (no end date; lifted by `put_legal_hold(false)`).
    pub legal_hold: bool,
    /// The attributes recorded with the object, as for [`ObjectBackend::put_attrs`]: on a locked
    /// put, and on a multipart upload (sent when the upload is created).
    pub attrs: ObjectAttrs,
}

/// A put into a versioned (locked) bucket: the object and the version that was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockedPut {
    pub meta: ObjectMeta,
    pub version_id: Option<String>,
}

/// A bucket's default retention (applied to a put that carries no retention headers).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DefaultRetention {
    pub mode: LockMode,
    /// Exactly one of `days` and `years` is set.
    pub days: Option<u32>,
    pub years: Option<u32>,
}

/// A bucket's Object Lock configuration, as read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockConfig {
    /// The bucket was made with Object Lock.
    pub enabled: bool,
    pub default: Option<DefaultRetention>,
}

/// One bucket lifecycle rule: what the backend does to objects by age, so nobody has to sweep.
/// At least one action is required. Object Lock still wins: an expiry never removes a version
/// whose retention or legal hold has not ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LifecycleRule {
    /// Unique within the bucket, 1..=255 characters.
    pub id: String,
    /// Keys starting with this (empty: the whole bucket).
    pub prefix: String,
    pub enabled: bool,
    /// Expire the current version this many days after it was written (in a versioned bucket this
    /// adds a delete marker).
    pub expire_days: Option<u32>,
    /// Remove a version this many days after a newer one replaced it.
    pub noncurrent_days: Option<u32>,
    /// Abort a multipart upload not completed this many days after it started.
    pub abort_multipart_days: Option<u32>,
}

impl LifecycleRule {
    /// Check the rule before it is sent.
    pub fn validate(&self) -> Result<(), BackendError> {
        let bad = |m: &str| Err(BackendError::BadKey(format!("lifecycle rule {:?}: {m}", self.id)));
        if self.id.is_empty() || self.id.len() > 255 {
            return bad("id must be 1..=255 characters");
        }
        if self.expire_days.is_none() && self.noncurrent_days.is_none() && self.abort_multipart_days.is_none() {
            return bad("needs at least one action");
        }
        if [self.expire_days, self.noncurrent_days, self.abort_multipart_days].into_iter().flatten().any(|d| d == 0) {
            return bad("days must be at least 1");
        }
        Ok(())
    }
}
