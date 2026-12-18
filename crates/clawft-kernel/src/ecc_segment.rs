//! ECC RVF segment type definitions (WEFT-508).
//!
//! Upstream `rvf-types::SegmentType` covers vector/index/federation codes
//! (`0x00`–`0x36`). WeftOS ECC structures need **domain-local** discriminants
//! that do not collide with:
//!
//! - rvf-types (`≤ 0x36`)
//! - context-router research reservations (`0x40`–`0x42`)
//!
//! We allocate the **`0x50`–`0x5F`** block for ECC persistence payloads.
//! Each variant wraps a CBOR (preferred) or JSON body; this module defines
//! the type table + encode/decode helpers. Migration of the on-disk chain
//! blobs onto these segments is follow-up work (see migration notes); the
//! causal-graph snapshot file ([`save_causal_graph_rvf`] /
//! [`load_causal_graph_rvf`]) is the first persisted use (migration step 2).
//!
//! # Segment table
//!
//! | Code   | Name                 | Payload                                      |
//! |--------|----------------------|----------------------------------------------|
//! | `0x50` | `CausalEdge`         | [`CausalEdge`](crate::causal::CausalEdge)    |
//! | `0x51` | `CausalNode`         | [`CausalNode`](crate::causal::CausalNode)    |
//! | `0x52` | `Impulse`            | [`Impulse`](crate::impulse::Impulse)         |
//! | `0x53` | `CalibrationProfile` | JSON profile blob (calibration / democritus) |
//! | `0x54` | `CrossRef`           | [`CrossRef`](crate::crossref::CrossRef)      |
//! | `0x55` | `SpectralCheckpoint` | λ₂ / eigenvalue snapshot                     |
//! | `0x56` | `CausalGraphSnap`    | Whole-graph snapshot envelope                |
//!
//! # Migration plan
//!
//! 1. **Before**: ad-hoc JSON / ExoChain CBOR events were authoritative.
//! 2. **Writers** may dual-write ECC segments alongside the legacy form
//!    (shipped for the causal-graph snapshot, opt-in; see
//!    [`crate::persistence::CausalGraphWrite`]).
//! 3. **Readers** prefer ECC segments when present; fall back to legacy.
//! 4. After one release cycle, stop writing legacy-only forms for new events.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::causal::CausalGraph;

/// WeftOS ECC segment discriminants (RVF `type` byte, domain `0x50`–`0x5F`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EccSegmentType {
    /// Directed causal edge record.
    CausalEdge = 0x50,
    /// Causal graph node record.
    CausalNode = 0x51,
    /// Ephemeral impulse / causal event.
    Impulse = 0x52,
    /// Calibration or Democritus profile blob.
    CalibrationProfile = 0x53,
    /// Cross-tree reference.
    CrossRef = 0x54,
    /// Spectral analysis checkpoint (λ₂, eigenvalues).
    SpectralCheckpoint = 0x55,
    /// Full causal-graph snapshot envelope.
    CausalGraphSnap = 0x56,
}

impl EccSegmentType {
    /// Stable name for logs / docs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CausalEdge => "ecc.causal_edge",
            Self::CausalNode => "ecc.causal_node",
            Self::Impulse => "ecc.impulse",
            Self::CalibrationProfile => "ecc.calibration_profile",
            Self::CrossRef => "ecc.cross_ref",
            Self::SpectralCheckpoint => "ecc.spectral_checkpoint",
            Self::CausalGraphSnap => "ecc.causal_graph_snap",
        }
    }

    /// All defined ECC segment types (for tests / docs generation).
    pub const ALL: &'static [EccSegmentType] = &[
        Self::CausalEdge,
        Self::CausalNode,
        Self::Impulse,
        Self::CalibrationProfile,
        Self::CrossRef,
        Self::SpectralCheckpoint,
        Self::CausalGraphSnap,
    ];
}

impl TryFrom<u8> for EccSegmentType {
    type Error = u8;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x50 => Ok(Self::CausalEdge),
            0x51 => Ok(Self::CausalNode),
            0x52 => Ok(Self::Impulse),
            0x53 => Ok(Self::CalibrationProfile),
            0x54 => Ok(Self::CrossRef),
            0x55 => Ok(Self::SpectralCheckpoint),
            0x56 => Ok(Self::CausalGraphSnap),
            other => Err(other),
        }
    }
}

/// Codec for ECC segment payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EccSegmentCodec {
    /// JSON (`serde_json`) — default for interoperability / tests.
    #[default]
    Json,
}

/// Framed ECC segment: type byte + codec + payload bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EccSegment {
    pub kind: EccSegmentType,
    pub codec: EccSegmentCodec,
    pub payload: Vec<u8>,
}

/// Encode a serializable payload as an [`EccSegment`].
pub fn encode_ecc_segment<T: Serialize>(
    kind: EccSegmentType,
    value: &T,
) -> Result<EccSegment, EccSegmentError> {
    let payload =
        serde_json::to_vec(value).map_err(|e| EccSegmentError::Encode(e.to_string()))?;
    Ok(EccSegment {
        kind,
        codec: EccSegmentCodec::Json,
        payload,
    })
}

/// Decode payload bytes into `T`.
pub fn decode_ecc_segment<T: for<'de> Deserialize<'de>>(
    segment: &EccSegment,
) -> Result<T, EccSegmentError> {
    match segment.codec {
        EccSegmentCodec::Json => serde_json::from_slice(&segment.payload)
            .map_err(|e| EccSegmentError::Decode(e.to_string())),
    }
}

/// Wire bytes: `[type:u8][codec:u8][payload...]`.
pub fn segment_to_wire(segment: &EccSegment) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 + segment.payload.len());
    out.push(segment.kind as u8);
    out.push(match segment.codec {
        EccSegmentCodec::Json => 0x01,
    });
    out.extend_from_slice(&segment.payload);
    out
}

/// Parse wire bytes produced by [`segment_to_wire`].
pub fn segment_from_wire(bytes: &[u8]) -> Result<EccSegment, EccSegmentError> {
    if bytes.len() < 2 {
        return Err(EccSegmentError::Truncated);
    }
    let kind = EccSegmentType::try_from(bytes[0]).map_err(EccSegmentError::UnknownType)?;
    let codec = match bytes[1] {
        0x01 => EccSegmentCodec::Json,
        other => return Err(EccSegmentError::UnknownCodec(other)),
    };
    Ok(EccSegment {
        kind,
        codec,
        payload: bytes[2..].to_vec(),
    })
}

/// Errors for ECC segment codec.
#[non_exhaustive]
#[derive(Debug, thiserror::Error, Clone, PartialEq, Eq)]
pub enum EccSegmentError {
    #[error("encode failed: {0}")]
    Encode(String),
    #[error("decode failed: {0}")]
    Decode(String),
    #[error("truncated segment")]
    Truncated,
    #[error("unknown ECC segment type byte: 0x{0:02x}")]
    UnknownType(u8),
    #[error("unknown codec byte: 0x{0:02x}")]
    UnknownCodec(u8),
    /// The snapshot file envelope is malformed (bad magic, wrong length or
    /// wrong segment kind).
    #[error("bad snapshot envelope: {0}")]
    Envelope(&'static str),
    /// The snapshot file's checksum does not match its contents.
    #[error("snapshot checksum mismatch")]
    ChecksumMismatch,
}

// ---------------------------------------------------------------------------
// Causal-graph snapshot file (migration step 2)
// ---------------------------------------------------------------------------

/// Magic bytes at the start of a causal-graph snapshot file.
const GRAPH_FILE_MAGIC: [u8; 8] = *b"WEFTECC1";

/// Envelope header: magic, wire length (`u64` LE), checksum (`u64` LE).
const GRAPH_FILE_HEADER_LEN: usize = 8 + 8 + 8;

/// FNV-1a 64-bit checksum. Detects corruption, not tampering; the file is a
/// local cache of state that also lives in the legacy JSON file.
fn fnv1a64(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, &b| {
        (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Serialize a causal graph as a [`EccSegmentType::CausalGraphSnap`] segment
/// inside the snapshot-file envelope
/// (`magic | wire_len:u64 | fnv1a64(wire):u64 | wire`).
///
/// The payload is the same JSON the legacy `causal_graph.json` holds, so the
/// two forms always describe the same snapshot.
///
/// # Errors
///
/// Returns [`EccSegmentError::Encode`] if serialization fails or the segment
/// is too large to describe.
pub fn causal_graph_to_rvf_bytes(graph: &CausalGraph) -> Result<Vec<u8>, EccSegmentError> {
    let mut payload = Vec::new();
    graph
        .save_to_writer(&mut payload)
        .map_err(|e| EccSegmentError::Encode(e.to_string()))?;
    let wire = segment_to_wire(&EccSegment {
        kind: EccSegmentType::CausalGraphSnap,
        codec: EccSegmentCodec::Json,
        payload,
    });
    let wire_len = u64::try_from(wire.len())
        .map_err(|_| EccSegmentError::Encode("segment too large".into()))?;
    let mut out = Vec::with_capacity(GRAPH_FILE_HEADER_LEN.saturating_add(wire.len()));
    out.extend_from_slice(&GRAPH_FILE_MAGIC);
    out.extend_from_slice(&wire_len.to_le_bytes());
    out.extend_from_slice(&fnv1a64(&wire).to_le_bytes());
    out.extend_from_slice(&wire);
    Ok(out)
}

/// Parse bytes produced by [`causal_graph_to_rvf_bytes`].
///
/// Every failure is an error value; hostile or truncated input never panics.
///
/// # Errors
///
/// Returns an [`EccSegmentError`] if the envelope, checksum, segment framing
/// or JSON payload is invalid.
pub fn causal_graph_from_rvf_bytes(bytes: &[u8]) -> Result<CausalGraph, EccSegmentError> {
    let (head, body) = bytes
        .split_first_chunk::<GRAPH_FILE_HEADER_LEN>()
        .ok_or(EccSegmentError::Truncated)?;
    if head[..8] != GRAPH_FILE_MAGIC {
        return Err(EccSegmentError::Envelope("bad magic"));
    }
    let wire_len = u64::from_le_bytes(
        head[8..16]
            .try_into()
            .map_err(|_| EccSegmentError::Truncated)?,
    );
    let checksum = u64::from_le_bytes(
        head[16..24]
            .try_into()
            .map_err(|_| EccSegmentError::Truncated)?,
    );
    // A declared length past `usize::MAX` (any value over `u32::MAX` on a
    // 32-bit target) cannot describe the buffer: reject, never truncate.
    let wire_len = usize::try_from(wire_len).map_err(|_| EccSegmentError::Truncated)?;
    if body.len() < wire_len {
        return Err(EccSegmentError::Truncated);
    }
    if body.len() > wire_len {
        return Err(EccSegmentError::Envelope("trailing bytes"));
    }
    if fnv1a64(body) != checksum {
        return Err(EccSegmentError::ChecksumMismatch);
    }
    let segment = segment_from_wire(body)?;
    if segment.kind != EccSegmentType::CausalGraphSnap {
        return Err(EccSegmentError::Envelope("not a causal graph snapshot"));
    }
    CausalGraph::load_from_reader(segment.payload.as_slice())
        .map_err(|e| EccSegmentError::Decode(e.to_string()))
}

fn invalid_data(e: EccSegmentError) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string())
}

/// Sibling path used to stage a write; unique per process and call so
/// concurrent saves never share a temp file.
fn staging_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    path.with_file_name(name)
}

fn stage_and_rename(tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = std::fs::File::create(tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(tmp, path)
}

/// Write the causal graph to `path` as an ECC snapshot segment.
///
/// The bytes are staged in a sibling temp file, synced, and renamed over
/// `path`, so a failed or interrupted save leaves any previous snapshot
/// intact and never leaves a partial file at `path`.
///
/// # Errors
///
/// Returns the I/O error if the parent directory cannot be created or the
/// file cannot be written, synced or renamed.
pub fn save_causal_graph_rvf(graph: &CausalGraph, path: &Path) -> std::io::Result<()> {
    let bytes = causal_graph_to_rvf_bytes(graph).map_err(invalid_data)?;
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = staging_path(path);
    let result = stage_and_rename(&tmp, path, &bytes);
    if result.is_err() {
        // Best effort: the staging file is garbage once the write failed.
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Read a causal graph from an ECC snapshot segment file.
///
/// Returns `Ok(None)` when `path` does not exist.
///
/// # Errors
///
/// Returns an [`std::io::ErrorKind::InvalidData`] error if the file exists but
/// is corrupt (bad envelope, checksum or payload), or the underlying I/O error
/// if it cannot be read.
pub fn load_causal_graph_rvf(path: &Path) -> std::io::Result<Option<CausalGraph>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    causal_graph_from_rvf_bytes(&bytes)
        .map(Some)
        .map_err(invalid_data)
}

/// Spectral checkpoint payload (λ₂ snapshot).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpectralCheckpoint {
    pub lambda_2: f64,
    pub node_count: u64,
    pub edge_count: u64,
    pub timestamp: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Calibration profile payload (opaque JSON-friendly map for now).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalibrationProfileSegment {
    pub profile_id: String,
    pub version: u32,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::causal::{CausalEdge, CausalEdgeType};

    #[test]
    fn discriminants_stable() {
        assert_eq!(EccSegmentType::CausalEdge as u8, 0x50);
        assert_eq!(EccSegmentType::CausalGraphSnap as u8, 0x56);
        for &t in EccSegmentType::ALL {
            assert_eq!(EccSegmentType::try_from(t as u8), Ok(t));
        }
    }

    #[test]
    fn unknown_type_err() {
        assert_eq!(EccSegmentType::try_from(0x12), Err(0x12));
        assert_eq!(EccSegmentType::try_from(0x40), Err(0x40));
    }

    #[test]
    fn causal_edge_roundtrip() {
        let edge = CausalEdge {
            source: 1,
            target: 2,
            edge_type: CausalEdgeType::Causes,
            weight: 0.9,
            timestamp: 10,
            chain_seq: 3,
            source_universal_id: [1u8; 32],
            target_universal_id: [2u8; 32],
        };
        let seg = encode_ecc_segment(EccSegmentType::CausalEdge, &edge).unwrap();
        assert_eq!(seg.kind, EccSegmentType::CausalEdge);
        let wire = segment_to_wire(&seg);
        let restored_seg = segment_from_wire(&wire).unwrap();
        let restored: CausalEdge = decode_ecc_segment(&restored_seg).unwrap();
        assert_eq!(restored.source, 1);
        assert_eq!(restored.target, 2);
        assert_eq!(restored.edge_type, CausalEdgeType::Causes);
        assert!((restored.weight - 0.9).abs() < f32::EPSILON);
    }

    #[test]
    fn spectral_checkpoint_roundtrip() {
        let cp = SpectralCheckpoint {
            lambda_2: 0.42,
            node_count: 10,
            edge_count: 20,
            timestamp: 99,
            notes: Some("tick".into()),
        };
        let seg = encode_ecc_segment(EccSegmentType::SpectralCheckpoint, &cp).unwrap();
        let cp2: SpectralCheckpoint = decode_ecc_segment(&seg).unwrap();
        assert_eq!(cp2, cp);
    }

    #[test]
    fn calibration_profile_roundtrip() {
        let p = CalibrationProfileSegment {
            profile_id: "democritus-default".into(),
            version: 1,
            params: serde_json::json!({"tick_us": 1000}),
        };
        let seg = encode_ecc_segment(EccSegmentType::CalibrationProfile, &p).unwrap();
        let p2: CalibrationProfileSegment = decode_ecc_segment(&seg).unwrap();
        assert_eq!(p2.profile_id, "democritus-default");
        assert_eq!(p2.version, 1);
    }

    #[test]
    fn wire_truncated() {
        assert_eq!(segment_from_wire(&[0x50]), Err(EccSegmentError::Truncated));
    }

    // ---- causal-graph snapshot file ------------------------------------------------------

    fn sample_graph() -> CausalGraph {
        let graph = CausalGraph::new();
        let a = graph.add_node("A".into(), serde_json::json!({"x": 1}));
        let b = graph.add_node("B".into(), serde_json::json!({"nested": [1, 2, 3]}));
        let c = graph.add_node("C".into(), serde_json::json!({}));
        graph.link(a, b, CausalEdgeType::Causes, 0.9, 100, 1);
        graph.link(b, c, CausalEdgeType::Follows, 0.5, 101, 2);
        graph
    }

    fn assert_same_graph(got: &CausalGraph, want: &CausalGraph) {
        assert_eq!(got.node_count(), want.node_count());
        assert_eq!(got.edge_count(), want.edge_count());
        for id in 0..=want.node_count() {
            let (g, w) = (got.get_node(id), want.get_node(id));
            assert_eq!(g.map(|n| n.label), w.map(|n| n.label), "node {id}");
        }
    }

    #[test]
    fn graph_bytes_roundtrip() {
        let graph = sample_graph();
        let bytes = causal_graph_to_rvf_bytes(&graph).unwrap();
        assert_eq!(&bytes[..8], b"WEFTECC1");
        assert_eq!(
            bytes[GRAPH_FILE_HEADER_LEN], 0x56,
            "CausalGraphSnap type byte"
        );
        assert_same_graph(&causal_graph_from_rvf_bytes(&bytes).unwrap(), &graph);
    }

    #[test]
    fn graph_bytes_reject_every_prefix_and_never_panic() {
        let bytes = causal_graph_to_rvf_bytes(&sample_graph()).unwrap();
        for n in 0..bytes.len() {
            assert!(
                causal_graph_from_rvf_bytes(&bytes[..n]).is_err(),
                "prefix of {n} bytes"
            );
        }
    }

    #[test]
    fn graph_bytes_reject_flipped_byte_bad_magic_and_trailing_bytes() {
        let bytes = causal_graph_to_rvf_bytes(&sample_graph()).unwrap();
        // A flip inside the JSON that keeps it parseable would pass a bare JSON
        // decode; the checksum catches it.
        let mut flipped = bytes.clone();
        let last = flipped.len() - 2;
        flipped[last] ^= 0x01;
        assert_eq!(
            causal_graph_from_rvf_bytes(&flipped).err(),
            Some(EccSegmentError::ChecksumMismatch)
        );
        let mut bad_magic = bytes.clone();
        bad_magic[0] ^= 0xff;
        assert_eq!(
            causal_graph_from_rvf_bytes(&bad_magic).err(),
            Some(EccSegmentError::Envelope("bad magic"))
        );
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert_eq!(
            causal_graph_from_rvf_bytes(&trailing).err(),
            Some(EccSegmentError::Envelope("trailing bytes"))
        );
    }

    #[test]
    fn graph_bytes_reject_hostile_declared_lengths() {
        let bytes = causal_graph_to_rvf_bytes(&sample_graph()).unwrap();
        // u64::MAX and u32::MAX + 1 must be errors on 32-bit and 64-bit alike.
        for declared in [u64::MAX, u64::from(u32::MAX) + 1, u64::from(u32::MAX)] {
            let mut bad = bytes.clone();
            bad[8..16].copy_from_slice(&declared.to_le_bytes());
            assert_eq!(
                causal_graph_from_rvf_bytes(&bad).err(),
                Some(EccSegmentError::Truncated),
                "declared {declared}"
            );
        }
    }

    #[test]
    fn graph_bytes_reject_wrong_segment_kind() {
        let graph = sample_graph();
        let mut payload = Vec::new();
        graph.save_to_writer(&mut payload).unwrap();
        let wire = segment_to_wire(&EccSegment {
            kind: EccSegmentType::Impulse,
            codec: EccSegmentCodec::Json,
            payload,
        });
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&GRAPH_FILE_MAGIC);
        bytes.extend_from_slice(&(wire.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&fnv1a64(&wire).to_le_bytes());
        bytes.extend_from_slice(&wire);
        assert_eq!(
            causal_graph_from_rvf_bytes(&bytes).err(),
            Some(EccSegmentError::Envelope("not a causal graph snapshot"))
        );
    }

    #[test]
    fn graph_file_save_load_roundtrip_and_missing() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("nested").join("graph.rvf");
        assert!(load_causal_graph_rvf(&path).unwrap().is_none());

        let graph = sample_graph();
        save_causal_graph_rvf(&graph, &path).unwrap();
        assert_same_graph(&load_causal_graph_rvf(&path).unwrap().unwrap(), &graph);

        // A second save replaces the first and leaves no staging files.
        let bigger = sample_graph();
        bigger.add_node("D".into(), serde_json::json!({}));
        save_causal_graph_rvf(&bigger, &path).unwrap();
        assert_eq!(
            load_causal_graph_rvf(&path).unwrap().unwrap().node_count(),
            4
        );
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "staging files left: {leftovers:?}");
    }

    #[test]
    fn graph_file_corrupt_is_invalid_data_not_panic() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("graph.rvf");
        for garbage in [&b""[..], &b"{{{{not an rvf file"[..], &[0xff; 64][..]] {
            std::fs::write(&path, garbage).unwrap();
            let err = load_causal_graph_rvf(&path).unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn failed_graph_save_keeps_previous_snapshot_and_cleans_staging() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("graph.rvf");
        save_causal_graph_rvf(&sample_graph(), &path).unwrap();
        let before = std::fs::read(&path).unwrap();

        // Replace the target with a directory so the final rename fails.
        let blocked = dir.path().join("blocked.rvf");
        std::fs::create_dir(&blocked).unwrap();
        assert!(save_causal_graph_rvf(&sample_graph(), &blocked).is_err());
        let staged = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(
            staged, 0,
            "staging file must be removed after a failed save"
        );
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}
