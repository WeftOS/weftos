//! Admission policy for a cross-node `svc.*` call (Vision 4, ADR-122 section 14).
//!
//! A service call is a request and a reply, not a subscription. Before a node
//! serves one for a peer it asks the same four questions the inference proxy
//! asks of an `InferRequest` (ADR-101): is the peer an admitted full node, is
//! the service exposed to it, did the call come straight from the peer (never
//! onward), and is it inside the caps. This module is that decision as a pure
//! function so every refusal is testable without a socket. The frames that
//! carry a call, the blob upload slices and the activity-log write are the next
//! slices and are not part of it.

use super::{ExposureView, PeerInfo};

/// Longest a caller may wait for a reply.
pub const MAX_DEADLINE_MS: u64 = 120_000;
/// Largest request body (the blob upload path carries anything larger).
pub const MAX_BODY: u64 = 1024 * 1024;
/// Calls one caller node may have open at once.
pub const MAX_IN_FLIGHT: u32 = 8;

/// One call as the provider node received it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvcCall {
    /// Caller-chosen id, unique per caller node.
    pub req: u64,
    /// The service kind, such as `svc.vision.ocr`.
    pub kind: String,
    /// The provider cog instance, or empty for any.
    pub source_id: String,
    /// How long the caller will wait, in milliseconds.
    pub deadline_ms: u64,
    /// Bytes of request body.
    pub body_len: u64,
    /// The caller is relaying for another node (never allowed).
    pub onward: bool,
}

/// Per-node call limits; an operator may only lower them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SvcCaps {
    /// Longest deadline.
    pub max_deadline_ms: u64,
    /// Largest request body.
    pub max_body: u64,
    /// Open calls per caller node.
    pub max_in_flight: u32,
}

impl Default for SvcCaps {
    fn default() -> Self {
        Self {
            max_deadline_ms: MAX_DEADLINE_MS,
            max_body: MAX_BODY,
            max_in_flight: MAX_IN_FLIGHT,
        }
    }
}

/// Why a call was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SvcRefusal {
    /// The kind is not an `svc.` kind.
    NotAService,
    /// The peer is not an enforced-admission full node.
    Unadmitted,
    /// The service is not exposed to this peer; carries the registry's reason.
    Unexposed(String),
    /// The caller is relaying a call it received from another node.
    Onward,
    /// The deadline is zero or past the cap.
    Deadline,
    /// The body is past the cap.
    TooLarge,
    /// The caller already has the most calls open.
    TooManyInFlight,
}

impl SvcRefusal {
    /// Snake-case code for the reply frame and the activity log.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotAService => "not_a_service",
            Self::Unadmitted => "unadmitted_peer",
            Self::Unexposed(_) => "not_exposed",
            Self::Onward => "onward_refused",
            Self::Deadline => "bad_deadline",
            Self::TooLarge => "body_too_large",
            Self::TooManyInFlight => "too_many_in_flight",
        }
    }
}

/// Decide whether `peer` may make `call` now.
///
/// `exposure` is the registry's answer for this peer (`Err` carries the
/// reason it is not served). `in_flight` is how many calls the peer has open.
/// Checks run cheapest and most fundamental first, so an unadmitted peer
/// learns nothing about what is exposed.
///
/// # Errors
///
/// The first failed check, as a [`SvcRefusal`].
pub fn admit(
    peer: &PeerInfo,
    call: &SvcCall,
    exposure: Result<ExposureView, String>,
    caps: &SvcCaps,
    in_flight: u32,
) -> Result<ExposureView, SvcRefusal> {
    if !peer.admitted {
        return Err(SvcRefusal::Unadmitted);
    }
    if !call.kind.starts_with("svc.") {
        return Err(SvcRefusal::NotAService);
    }
    if call.onward {
        return Err(SvcRefusal::Onward);
    }
    let view = exposure.map_err(SvcRefusal::Unexposed)?;
    if call.deadline_ms == 0 || call.deadline_ms > caps.max_deadline_ms {
        return Err(SvcRefusal::Deadline);
    }
    if call.body_len > caps.max_body {
        return Err(SvcRefusal::TooLarge);
    }
    if in_flight >= caps.max_in_flight {
        return Err(SvcRefusal::TooManyInFlight);
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::super::MeshAudience;
    use super::*;

    fn peer(admitted: bool) -> PeerInfo {
        PeerInfo { node_id: "node-b".into(), admitted }
    }

    fn call() -> SvcCall {
        SvcCall {
            req: 1,
            kind: "svc.vision.ocr".into(),
            source_id: "ocr-0".into(),
            deadline_ms: 5_000,
            body_len: 4_096,
            onward: false,
        }
    }

    fn view() -> Result<ExposureView, String> {
        Ok(ExposureView {
            audience: MeshAudience::Paired,
            raw: false,
            rate_per_min: None,
            bytes_per_sec: None,
        })
    }

    fn refused(r: Result<ExposureView, SvcRefusal>) -> SvcRefusal {
        r.expect_err("the call should have been refused")
    }

    #[test]
    fn an_admitted_peer_with_an_exposure_inside_the_caps_is_served() {
        let served = admit(&peer(true), &call(), view(), &SvcCaps::default(), 0);
        assert!(served.is_ok(), "{served:?}");
    }

    #[test]
    fn an_unadmitted_peer_is_refused_before_the_exposure_is_consulted() {
        let r = admit(&peer(false), &call(), Err("not exposed".into()), &SvcCaps::default(), 0);
        assert_eq!(refused(r), SvcRefusal::Unadmitted);
    }

    #[test]
    fn an_unexposed_service_is_refused_with_the_registrys_reason() {
        let r = admit(&peer(true), &call(), Err("no such exposure".into()), &SvcCaps::default(), 0);
        let why = refused(r);
        assert_eq!(why, SvcRefusal::Unexposed("no such exposure".into()));
        assert_eq!(why.code(), "not_exposed");
    }

    #[test]
    fn a_relayed_call_is_never_served() {
        let c = SvcCall { onward: true, ..call() };
        assert_eq!(refused(admit(&peer(true), &c, view(), &SvcCaps::default(), 0)), SvcRefusal::Onward);
    }

    #[test]
    fn a_topic_kind_is_not_a_service() {
        let c = SvcCall { kind: "sensors.temp".into(), ..call() };
        assert_eq!(refused(admit(&peer(true), &c, view(), &SvcCaps::default(), 0)), SvcRefusal::NotAService);
    }

    #[test]
    fn a_zero_or_overlong_deadline_is_refused() {
        for ms in [0, MAX_DEADLINE_MS + 1] {
            let c = SvcCall { deadline_ms: ms, ..call() };
            assert_eq!(
                refused(admit(&peer(true), &c, view(), &SvcCaps::default(), 0)),
                SvcRefusal::Deadline,
                "deadline {ms}"
            );
        }
    }

    #[test]
    fn a_body_over_the_cap_is_refused_and_the_cap_itself_is_allowed() {
        let caps = SvcCaps::default();
        let over = SvcCall { body_len: caps.max_body + 1, ..call() };
        assert_eq!(refused(admit(&peer(true), &over, view(), &caps, 0)), SvcRefusal::TooLarge);
        let at = SvcCall { body_len: caps.max_body, ..call() };
        assert!(admit(&peer(true), &at, view(), &caps, 0).is_ok());
    }

    #[test]
    fn a_caller_at_its_open_call_limit_is_refused() {
        let caps = SvcCaps { max_in_flight: 2, ..SvcCaps::default() };
        assert!(admit(&peer(true), &call(), view(), &caps, 1).is_ok());
        assert_eq!(refused(admit(&peer(true), &call(), view(), &caps, 2)), SvcRefusal::TooManyInFlight);
    }
}
