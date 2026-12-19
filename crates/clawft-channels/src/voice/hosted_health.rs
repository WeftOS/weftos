//! hosted voice health probe stub (ADR-074 V2 / WEFT-691).
//!
//! Pre-dial gate for [`super::hosted_realtime`] and transport selection.
//! The default path is a **pure stub** (no network) so unit tests and offline
//! builds stay deterministic. A live optional probe can be enabled later
//! without changing the selection rule surface.
//!
//! # Integration
//!
//! ```ignore
//! use clawft_channels::voice::hosted_health::{probe_hosted_voice_health, HostedHealthProbeMode};
//! use clawft_types::config::{resolve_voice_transport_with_health, VoiceMode};
//!
//! let health = probe_hosted_voice_health(HostedHealthProbeMode::Stub { healthy: true });
//! let decision = resolve_voice_transport_with_health(VoiceMode::HostedHybrid, true, &health);
//! ```

use clawft_types::config::{
    record_runtime_fallback, resolve_voice_transport_with_health, resolve_voice_transport_with_metrics,
    VoiceMode, VoiceTransportDecision, VoiceTransportMetrics, HostedHealthProbeResult,
};

/// How the V2 health probe should behave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostedHealthProbeMode {
    /// Pure stub — inject healthy/unhealthy without I/O (default for tests + CI).
    Stub { healthy: bool },
    /// Treat as healthy when an API key is present (skip network). Useful at
    /// session start before a real dial; connect failure still uses runtime fallback.
    AssumeHealthyIfKey { api_key_present: bool },
}

impl Default for HostedHealthProbeMode {
    fn default() -> Self {
        Self::Stub { healthy: true }
    }
}

/// Run the health probe (V2: stub modes only — no network I/O).
///
/// Returns [`HostedHealthProbeResult`] suitable for
/// [`resolve_voice_transport_with_health`].
pub fn probe_hosted_voice_health(mode: HostedHealthProbeMode) -> HostedHealthProbeResult {
    match mode {
        HostedHealthProbeMode::Stub { healthy } => {
            if healthy {
                HostedHealthProbeResult {
                    healthy: true,
                    detail: "stub: healthy (no network probe)",
                }
            } else {
                HostedHealthProbeResult {
                    healthy: false,
                    detail: "stub: unhealthy (injected)",
                }
            }
        }
        HostedHealthProbeMode::AssumeHealthyIfKey { api_key_present } => {
            if api_key_present {
                HostedHealthProbeResult {
                    healthy: true,
                    detail: "assume-healthy: api key present (pre-dial)",
                }
            } else {
                // Without a key the selection rule will fail on key first;
                // still report unhealthy so callers that only check health degrade.
                HostedHealthProbeResult {
                    healthy: false,
                    detail: "assume-healthy: api key missing",
                }
            }
        }
    }
}

/// Select transport for Talk-Mode using key + health probe + optional metrics.
///
/// Pure w.r.t. network: `probe_mode` must be a stub / assume-key mode.
pub fn select_voice_transport(
    mode: VoiceMode,
    api_key_present: bool,
    probe_mode: HostedHealthProbeMode,
    metrics: Option<&VoiceTransportMetrics>,
) -> VoiceTransportDecision {
    let health = probe_hosted_voice_health(probe_mode);
    if let Some(m) = metrics {
        resolve_voice_transport_with_metrics(mode, api_key_present, health.healthy, m)
    } else {
        resolve_voice_transport_with_health(mode, api_key_present, &health)
    }
}

/// After a connect/session error: record failure metrics and fail open to local.
pub fn graceful_local_fallback_after_failure(
    preferred_mode: VoiceMode,
    metrics: Option<&VoiceTransportMetrics>,
) -> VoiceTransportDecision {
    if let Some(m) = metrics {
        m.record_connect_fail();
        record_runtime_fallback(preferred_mode, m)
    } else {
        clawft_types::config::resolve_voice_transport_runtime_fallback(preferred_mode)
    }
}

/// Safe-to-log endpoint label for diagnostics (no credentials, no URL: the
/// endpoint is operator configuration under `[voice.hosted]`).
pub fn health_probe_endpoint_label() -> &'static str {
    "hosted-voice-endpoint (from [voice.hosted])"
}

#[cfg(test)]
mod tests {
    use super::*;
    use clawft_types::config::{
        HybridVoiceComposition, HybridVoiceLeg, ResolvedVoiceTransport, VoiceFallbackReason,
        VOICE_NOTICE_HOSTED_RUNTIME_FALLBACK, VOICE_NOTICE_HOSTED_UNHEALTHY,
    };

    #[test]
    fn stub_unhealthy_forces_local_for_hybrid() {
        let d = select_voice_transport(
            VoiceMode::HostedHybrid,
            true,
            HostedHealthProbeMode::Stub { healthy: false },
            None,
        );
        assert_eq!(d.transport, ResolvedVoiceTransport::Local);
        assert_eq!(d.notice, Some(VOICE_NOTICE_HOSTED_UNHEALTHY));
        assert_eq!(d.fallback_reason, Some(VoiceFallbackReason::HealthFailed));
        assert_eq!(d.hybrid, HybridVoiceComposition::LOCAL_ALL);
        assert!(!d.hybrid.uses_hosted());
    }

    #[test]
    fn stub_healthy_keeps_hybrid_composition() {
        let d = select_voice_transport(
            VoiceMode::HostedHybrid,
            true,
            HostedHealthProbeMode::Stub { healthy: true },
            None,
        );
        assert_eq!(d.transport, ResolvedVoiceTransport::HostedHybrid);
        assert_eq!(d.hybrid.stt, HybridVoiceLeg::Local);
        assert_eq!(d.hybrid.tts, HybridVoiceLeg::Hosted);
        assert!(d.notice.is_none());
    }

    #[test]
    fn assume_healthy_if_key_gates_on_key() {
        let no_key = probe_hosted_voice_health(HostedHealthProbeMode::AssumeHealthyIfKey {
            api_key_present: false,
        });
        assert!(!no_key.healthy);

        let with_key = probe_hosted_voice_health(HostedHealthProbeMode::AssumeHealthyIfKey {
            api_key_present: true,
        });
        assert!(with_key.healthy);
    }

    #[test]
    fn graceful_fallback_records_metrics() {
        let metrics = VoiceTransportMetrics::new();
        let d = graceful_local_fallback_after_failure(VoiceMode::HostedS2s, Some(&metrics));
        assert_eq!(d.transport, ResolvedVoiceTransport::Local);
        assert_eq!(d.notice, Some(VOICE_NOTICE_HOSTED_RUNTIME_FALLBACK));
        assert_eq!(d.fallback_reason, Some(VoiceFallbackReason::RuntimeFailure));

        let snap = metrics.snapshot();
        assert_eq!(snap.connect_fail, 1);
        assert_eq!(snap.fallback_runtime, 1);
        assert_eq!(snap.select_local, 1);
    }

    #[test]
    fn select_with_metrics_counts_hybrid_and_fallback() {
        let metrics = VoiceTransportMetrics::new();
        let _ = select_voice_transport(
            VoiceMode::HostedHybrid,
            true,
            HostedHealthProbeMode::Stub { healthy: true },
            Some(&metrics),
        );
        let _ = select_voice_transport(
            VoiceMode::HostedHybrid,
            true,
            HostedHealthProbeMode::Stub { healthy: false },
            Some(&metrics),
        );
        let snap = metrics.snapshot();
        assert_eq!(snap.select_hosted_hybrid, 1);
        assert_eq!(snap.select_local, 1);
        assert_eq!(snap.fallback_unhealthy, 1);
    }

    #[test]
    fn endpoint_label_is_safe() {
        let e = health_probe_endpoint_label();
        assert!(e.contains("voice.hosted"));
        assert!(!e.contains("Bearer"));
    }
}
