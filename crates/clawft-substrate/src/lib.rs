//! WeftOS substrate state tree + `OntologyAdapter` contract.
//!
//! Implements [ADR-017](../../.planning/symposiums/compositional-ui/adrs/adr-017-ontology-adapter-contract.md).
//!
//! An **ontology adapter** is a stream *producer* that owns a data source
//! (the kernel daemon, `git`, GitHub, an LSP, …) and publishes its state
//! onto declared **topics** as a sequence of structured
//! [`StateDelta`]s. The [`Substrate`] state tree aggregates deltas from
//! every subscribed adapter into a flat `BTreeMap<path, Value>` that
//! surface composers read via [`OntologySnapshot`].
//!
//! M1.5 ships the `kernel` reference adapter (see [`kernel`]). Additional
//! adapters (`git`, `gh`, `workspace`, `fs`, `lsp`, `deployment`) are
//! scheduled for M1.6–M1.9 per Session 10 §7.
//!
//! # Governance (ADR-012 / WEFT-429)
//!
//! [`Substrate::subscribe_adapter`] consults an optional
//! [`clawft_app::Gate`] before calling [`OntologyAdapter::open`]. When a
//! [`clawft_app::CapturePrivacyGate`] is installed, capture-channel
//! permissions that are not covered by the session grant set fail
//! closed with [`AdapterError::PermissionDenied`]. With no gate installed
//! the path stays open (legacy / test mode) — production hosts must call
//! [`Substrate::set_gate`].
//!
//! # What this crate does NOT do (yet)
//! - No dynamic-lib adapter registration (ADR-017 §3 path 2 — deferred).
//! - [`PermissionReq`] is a re-export of
//!   [`clawft_app::manifest::Permission`] (unified in M1.5-D).
//!
//! # Adapter-health topic
//!
//! Each subscription emits lifecycle events on
//! `substrate/meta/adapter/<id>/health` (see [`health`]) — `subscription-opened`
//! immediately after a successful [`OntologyAdapter::open`], and
//! `subscription-closed` when the drain task exits (graceful close or
//! abort). Adapters that emit their own per-payload health snapshots
//! (per [`healthcheck`]) write to `substrate/meta/adapter/<id>/healthcheck`
//! independently. ADR-017 §7 obligation satisfied for in-tree adapters.

#![deny(rust_2018_idioms)]
#![warn(missing_docs)]

pub mod acl;
pub mod adapter;
/// Compatibility re-export: the Goertzel bank moved to the `weftos-dsp`
/// crate, and this keeps the old `clawft_substrate::goertzel::*` path
/// working.
pub use weftos_dsp as goertzel;

/// Active long-running agent session inventory (WEFT-685 / ADR-073 Phase A).
pub mod agents_inventory;
pub mod delta;
pub mod health;
pub mod healthcheck;
pub mod projection;
/// ADR-063 signed writes ([`Substrate::apply_signed`]). Native-only: the
/// envelope crate's ML-DSA-65 dependency does not build for wasm32.
#[cfg(not(target_arch = "wasm32"))]
pub mod signed;
pub mod snapshot;

// Kernel adapter requires a real daemon RPC client and tokio's full
// runtime (time + net). WASM targets proxy RPC through postMessage
// and wire their substrate bindings through the webview host, so the
// kernel module is native-only.
#[cfg(not(target_arch = "wasm32"))]
pub mod kernel;

/// Shared Linux-sysfs platform probe (WEFT-420). Network / bluetooth
/// adapters use this to document and surface the Linux-only constraint.
#[cfg(not(target_arch = "wasm32"))]
pub mod sysfs;

/// Host-local WiFi / ethernet / battery adapter. Reads `/sys/class/*`
/// directly — no daemon round-trip, no NetworkManager dependency.
///
/// **Linux-only probe** (WEFT-420): real sampling requires Linux sysfs.
/// On macOS / Windows / other hosts the adapter still opens and emits
/// `absent` placeholders with `cause: "sysfs-unavailable"`, and writes
/// an adapter-health `error` event. See [`sysfs`].
///
/// Native-only compile gate (`not(wasm32)`); the wasm path is covered
/// by the legacy-Snapshot fallback in `clawft_gui_egui::live`
/// (M1.6+ migrates this to a real substrate-over-postMessage bridge).
#[cfg(not(target_arch = "wasm32"))]
pub mod network;

/// Host-local bluetooth adapter. Reads `/sys/class/bluetooth` +
/// `/sys/class/rfkill` directly — no bluez / bluetoothctl dependency.
///
/// **Linux-only probe** (WEFT-420): same constraint and non-Linux
/// fallback as [`network`]. See [`sysfs`].
#[cfg(not(target_arch = "wasm32"))]
pub mod bluetooth;

/// Mesh adapter — polls the daemon's `cluster.*` RPC verbs. Replaces
/// the tray's `service_present(snap, ["mesh"])` heuristic with real
/// peer/shard counts. Native-only; M1.6+ bridges to wasm.
#[cfg(not(target_arch = "wasm32"))]
pub mod mesh;

/// ExoChain adapter — polls `chain.status`. Emits `available: false`
/// when the daemon lacks the `exochain` feature, so the tray can show
/// a grey chip instead of pretending the chain is up.
#[cfg(not(target_arch = "wasm32"))]
pub mod chain;

/// Physical-sensor extension trait for [`adapter::OntologyAdapter`].
/// Every hardware adapter (mic, camera, radar, speaker, geiger tube,
/// load cell, …) implements both traits so the substrate sees one
/// pluggable surface while the tray / admin UI can interrogate the
/// physical interface and — critically — the
/// [`physical::Characterization`] level (spectrometer principle).
/// Platform-neutral: the trait works on native and wasm; individual
/// sensor implementations gate themselves on what their backing
/// source needs.
pub mod physical;

/// Sensor path naming — canonical node-scoped layout + legacy flat
/// migration helpers (WEFT-438). See [`sensor_paths`].
pub mod sensor_paths;

/// Microphone reference sensor adapter. File-backed preview stub —
/// reads signed-16-bit LE PCM from a configurable path and emits
/// levels + PCM windows on the WEFT-418/438 node-scoped paths
/// (`substrate/<node>/sensor/mic/{summary,rms,pcm_chunk}`) plus
/// legacy flat dual-emit during the migration window. Host-audio
/// (CPAL / ALSA / CoreAudio / WASAPI) backing lands in a follow-up.
#[cfg(not(target_arch = "wasm32"))]
pub mod mic;

/// Goertzel band analyser behind the microphone adapter's spectral mode.
#[cfg(not(target_arch = "wasm32"))]
pub mod mic_spectral;

/// Rfkill enumerated-state sensor adapter. Reads `/sys/class/rfkill/*`
/// and emits one of `unblocked | soft-blocked | hard-blocked | absent`
/// per radio class (wifi, bluetooth, wwan). Native-only — sysfs is
/// Linux-specific. The second [`physical::Characterization`] exemplar
/// (after [`mic`]'s `Rate`) — exercises the `Enumerated` arm of the
/// spectrometer-principle framework. WEFT-419 (M7b-1).
#[cfg(not(target_arch = "wasm32"))]
pub mod rfkill;

/// Presence reference sensor adapter — exemplar for the
/// `Characterization::Presence` tier. Companion to [`mic`] (which
/// exemplifies `Rate`). File-backed preview stub: reads one byte
/// (0 / non-zero) from a configurable path and emits
/// `{ present: bool, transitions: u64 }` on
/// `substrate/sensor/presence`. Real GPIO / sysfs backing lands in
/// a follow-up. WEFT-436 (M7b-4).
#[cfg(not(target_arch = "wasm32"))]
pub mod presence;

pub use agents_inventory::{
    AgentSessionRow, SESSIONS_BY_ID, SESSIONS_ROOT, SESSIONS_SHAPE, agent_session_row_id,
    explode_sessions_by_id, inventory_from_agent_list, parse_agent_list_row,
    project_agent_session_rows, sanitize_session_id, session_id_from_agent_list_row,
};
pub use acl::{
    AclDenied, AclRule, AclTable, CallerIdentity, PublishPublicPlan, READ_DENIED_EVENT,
    plan_publish_public,
};
pub use adapter::{
    AdapterError, BufferPolicy, OntologyAdapter, PermissionReq, RefreshHint, Sensitivity, SubId,
    Subscription, TopicDecl,
};
// Re-export ADR-012 gate surface so embedders need one crate for
// subscribe-time governance wiring.
pub use clawft_app::{
    AdapterOpenResult, CapturePrivacyGate, Gate, NoopGate, Permission, StrictGate,
    infer_capture_permission, is_capture, permission_covered,
};
pub use delta::StateDelta;
pub use health::{AdapterHealthEvent, health_topic_path};
// M7b-1 (WEFT-415/417/432): per-adapter healthcheck wire format used by
// snapshot.rs + mic.rs. Topic path is `substrate/meta/adapter/<id>/healthcheck`.
pub use healthcheck::{SensorHealthReport, SensorStatus, healthcheck_topic_path};
// M7b-4 (WEFT-437): full HEALTHCHECK-CONTRACT.md typed shapes + classifier
// + path helpers for the daemon-side aggregator at
// `substrate/<node-id>/health/{sensor/<name> | node}`.
pub use healthcheck::{
    HealthGranularity, NodeHealth, RebootReason, SensorHealth, Status as HealthStatus,
    classify_value as classify_health_value, node_health_derived_path, node_health_path,
    node_health_raw_path, sensor_health_derived_path, sensor_health_path, sensor_health_raw_path,
};
pub use sensor_paths::{
    DEFAULT_DUAL_EMIT_LEGACY, HOST_LOCAL_MIC_PCM_CHUNK, HOST_LOCAL_MIC_RMS, HOST_LOCAL_MIC_SUMMARY,
    HOST_LOCAL_NODE_ID, LEAF_PCM_CHUNK, LEAF_RMS, LEAF_STATE, LEAF_SUMMARY, LEGACY_FLAT_REMOVAL_DATE,
    LEGACY_FLAT_REMOVAL_VERSION, LEGACY_MIC_PATH, LEGACY_MIC_PCM_PATH, LEGACY_PRESENCE_PATH,
    LEGACY_RFKILL_PATH, MESH_OWNED_SEGMENTS, MIC_PCM_WINDOW_MAX_LEN, SENSOR_MIC, SENSOR_PRESENCE,
    SENSOR_RFKILL, SensorPathKind, classify_sensor_path, is_legacy_flat_sensor_path,
    is_mic_level_open_topic, is_mic_open_topic, is_mic_pcm_open_topic, is_node_scoped_sensor_path,
    legacy_sensor_leaf_path, legacy_sensor_path, legacy_to_canonical, mic_level_emit_plan,
    mic_pcm_chunk_path, mic_pcm_emit_plan, mic_rms_path, mic_summary_path, sensor_leaf_path,
    sensor_pcm_chunk_path, sensor_rms_path, sensor_state_path, sensor_summary_path, MicLevelEmitPlan,
    MicPcmEmitPlan,
};
#[cfg(not(target_arch = "wasm32"))]
pub use signed::{
    Admitted, ApplyOutcome, DenialReason, DenialSink, InvalidWritePolicy, NoopDenialSink,
    RecordingDenialSink, ReplayConfig, SignedApplyContext, SignedEnvelope, SignedWriteGate,
    WRITE_DENIED_EVENT, WriteDenied, WritePolicy,
};
pub use snapshot::{OntologySnapshot, Substrate};
