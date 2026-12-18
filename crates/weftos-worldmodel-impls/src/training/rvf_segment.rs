//! RVF segment encode/decode for LeWM small models (WEFT-532).
//!
//! Wire framing (aligned with ECC helper style, independent of kernel):
//!
//! ```text
//! [type:u8][codec:u8][sensor_class:u8][version_tag:u64 LE]
//! [weight_digest:u64 LE][weight_len:u32 LE][weights...]
//! ```
//!
//! `type` is [`SmallModelKind`] (`0x60` transmit-gate, `0x61` aggregate,
//! `0x62` encode). Codec `0x02` = raw weight blob (the `LWAL` action-linear
//! model), `0x03` = safetensors blob (candle ViT-tiny / AdaLN checkpoints).
//! [`codec_for_weights`] picks the codec from the payload, so a
//! [`ModelCheckpoint`] needs no codec field: a safetensors file is
//! self-identifying (8-byte LE header length, then a JSON header).

extern crate alloc;

use alloc::vec::Vec;

use weftos_worldmodel_core::{
    fnv1a64, ModelCheckpoint, SensorClass, SmallModelKind, TrainingSurfaceKind, WorldModelError,
    WorldModelResult, LEWM_MODEL_SEGMENT_CODEC_RAW, LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS,
};

/// Whether `bytes` is shaped like a safetensors file: an 8-byte little-endian header length
/// `n` with `8 + n <= len`, followed by a JSON object.
pub fn is_safetensors_blob(bytes: &[u8]) -> bool {
    let (Some(head), Some(&first)) = (bytes.first_chunk::<8>(), bytes.get(8)) else {
        return false;
    };
    first == b'{' && safetensors_header_fits(u64::from_le_bytes(*head), bytes.len())
}

/// Whether a declared safetensors JSON header length `n` (a `u64` on the wire) fits in a
/// buffer of `total_len` bytes after the 8-byte length prefix, and is at least `{}`.
///
/// The comparison is done in `usize` through `usize::try_from`, so a declared length above
/// `usize::MAX` (any value over `u32::MAX` on a 32-bit target) is rejected rather than
/// truncated by an `as` cast.
fn safetensors_header_fits(n: u64, total_len: usize) -> bool {
    let Some(room) = total_len.checked_sub(8) else {
        return false;
    };
    usize::try_from(n).is_ok_and(|n| n >= 2 && n <= room)
}

/// Codec byte for a weight payload: safetensors (`0x03`) when the blob is shaped like one,
/// raw (`0x02`) otherwise.
pub fn codec_for_weights(weights: &[u8]) -> u8 {
    if is_safetensors_blob(weights) {
        LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS
    } else {
        LEWM_MODEL_SEGMENT_CODEC_RAW
    }
}

/// Fixed header length before the weight blob.
pub const SEGMENT_HEADER_LEN: usize = 1 + 1 + 1 + 8 + 8 + 4; // 23

/// Framed LeWM model segment (RVF-deliverable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LewmModelSegment {
    /// Segment type = [`SmallModelKind`] discriminant.
    pub kind: SmallModelKind,
    /// Codec byte (`0x02` raw, `0x03` safetensors).
    pub codec: u8,
    /// Sensor class that owns this model.
    pub sensor_class: SensorClass,
    /// Model version tag.
    pub version_tag: u64,
    /// Digest of weights.
    pub weight_digest: u64,
    /// Opaque weight payload.
    pub weights: Vec<u8>,
}

impl LewmModelSegment {
    /// Build from a [`ModelCheckpoint`].
    pub fn from_checkpoint(cp: &ModelCheckpoint) -> Self {
        Self {
            kind: cp.kind,
            codec: codec_for_weights(&cp.weights),
            sensor_class: cp.sensor_class,
            version_tag: cp.version_tag,
            weight_digest: cp.weight_digest,
            weights: cp.weights.clone(),
        }
    }

    /// Convert back to a checkpoint (surface defaults to offline edge).
    pub fn into_checkpoint(
        self,
        surface: TrainingSurfaceKind,
        target_tick: Option<u64>,
    ) -> ModelCheckpoint {
        ModelCheckpoint {
            sensor_class: self.sensor_class,
            kind: self.kind,
            version_tag: self.version_tag,
            surface,
            weights: self.weights,
            weight_digest: self.weight_digest,
            target_tick,
        }
    }

    /// Verify `weight_digest` matches payload.
    pub fn verify_digest(&self) -> bool {
        fnv1a64(&self.weights) == self.weight_digest
    }
}

/// Encode a checkpoint into a framed segment.
pub fn encode_model_segment(cp: &ModelCheckpoint) -> LewmModelSegment {
    LewmModelSegment::from_checkpoint(cp)
}

/// Decode segment into a checkpoint with the given surface / target tick.
pub fn decode_model_segment(
    segment: &LewmModelSegment,
    surface: TrainingSurfaceKind,
    target_tick: Option<u64>,
) -> WorldModelResult<ModelCheckpoint> {
    if !segment.verify_digest() {
        return Err(WorldModelError::SegmentCodec);
    }
    Ok(ModelCheckpoint {
        sensor_class: segment.sensor_class,
        kind: segment.kind,
        version_tag: segment.version_tag,
        surface,
        weights: segment.weights.clone(),
        weight_digest: segment.weight_digest,
        target_tick,
    })
}

/// Weight length as the wire format's `u32`, or [`WorldModelError::SegmentCodec`]
/// when the blob is too large to describe (over `u32::MAX` bytes).
fn checked_weight_len(len: usize) -> WorldModelResult<u32> {
    u32::try_from(len).map_err(|_| WorldModelError::SegmentCodec)
}

/// Total wire length (header plus `weight_len` payload bytes), or
/// [`WorldModelError::SegmentCodec`] when the sum overflows `usize`.
///
/// On a 32-bit target `SEGMENT_HEADER_LEN + weight_len` can wrap for a payload within
/// `SEGMENT_HEADER_LEN` bytes of `usize::MAX`; a plain `+` would panic in debug builds and
/// wrap to a tiny capacity in release builds.
fn checked_wire_len(weight_len: usize) -> WorldModelResult<usize> {
    SEGMENT_HEADER_LEN
        .checked_add(weight_len)
        .ok_or(WorldModelError::SegmentCodec)
}

/// Declared wire weight length (`u32`) as a `usize`, or [`WorldModelError::SegmentCodec`]
/// when it does not fit the target's address space.
fn declared_weight_len(raw: u32) -> WorldModelResult<usize> {
    usize::try_from(raw).map_err(|_| WorldModelError::SegmentCodec)
}

fn write_wire(segment: &LewmModelSegment, len: u32) -> WorldModelResult<Vec<u8>> {
    let total = checked_wire_len(segment.weights.len())?;
    let mut out = Vec::new();
    // Reserve fallibly so a payload the allocator cannot hold (above `isize::MAX` bytes, or
    // out of memory) is an error, not a `capacity overflow` panic.
    out.try_reserve_exact(total)
        .map_err(|_| WorldModelError::SegmentCodec)?;
    out.push(segment.kind as u8);
    out.push(segment.codec);
    out.push(segment.sensor_class as u8);
    out.extend_from_slice(&segment.version_tag.to_le_bytes());
    out.extend_from_slice(&segment.weight_digest.to_le_bytes());
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&segment.weights);
    Ok(out)
}

/// Copy `N` bytes of `src` starting at `at`; `SegmentCodec` when out of range.
fn le_array<const N: usize>(src: &[u8], at: usize) -> WorldModelResult<[u8; N]> {
    src.get(at..)
        .and_then(|s| s.first_chunk::<N>())
        .copied()
        .ok_or(WorldModelError::SegmentCodec)
}

/// Wire bytes: header + weights.
///
/// The length field is a `u32`; use [`try_model_segment_to_wire`] when the
/// weights may exceed `u32::MAX` bytes.
///
/// # Panics
///
/// Panics if the weights are longer than `u32::MAX` bytes (4 GiB), since the
/// length cannot be encoded. Earlier versions silently truncated the length
/// and produced bytes that could not be parsed back.
pub fn model_segment_to_wire(segment: &LewmModelSegment) -> Vec<u8> {
    try_model_segment_to_wire(segment)
        .expect("model segment weights exceed u32::MAX bytes; use try_model_segment_to_wire")
}

/// Wire bytes: header + weights, failing when the weights do not fit the
/// format's `u32` length field.
///
/// # Errors
///
/// Returns [`WorldModelError::SegmentCodec`] if the weights are longer than
/// `u32::MAX` bytes, or if the framed length does not fit in memory.
pub fn try_model_segment_to_wire(segment: &LewmModelSegment) -> WorldModelResult<Vec<u8>> {
    let len = checked_weight_len(segment.weights.len())?;
    write_wire(segment, len)
}

/// Parse wire bytes produced by [`model_segment_to_wire`].
pub fn model_segment_from_wire(bytes: &[u8]) -> WorldModelResult<LewmModelSegment> {
    let Some((head, rest)) = bytes.split_first_chunk::<SEGMENT_HEADER_LEN>() else {
        return Err(WorldModelError::SegmentCodec);
    };
    let kind = SmallModelKind::try_from(head[0]).map_err(|_| WorldModelError::SegmentCodec)?;
    let codec = head[1];
    let sensor_class =
        SensorClass::try_from(head[2]).map_err(|_| WorldModelError::SegmentCodec)?;
    // Header offsets: 3..11 version tag, 11..19 digest, 19..23 weight length.
    let version_tag = u64::from_le_bytes(le_array(head, 3)?);
    let weight_digest = u64::from_le_bytes(le_array(head, 11)?);
    let weight_len = declared_weight_len(u32::from_le_bytes(le_array(head, 19)?))?;
    let weights = rest
        .get(..weight_len)
        .ok_or(WorldModelError::SegmentCodec)?
        .to_vec();
    if codec == LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS && !is_safetensors_blob(&weights) {
        return Err(WorldModelError::SegmentCodec);
    }
    let seg = LewmModelSegment {
        kind,
        codec,
        sensor_class,
        version_tag,
        weight_digest,
        weights,
    };
    if !seg.verify_digest() {
        return Err(WorldModelError::SegmentCodec);
    }
    Ok(seg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use weftos_worldmodel_core::{SensorClass, SmallModelKind, TrainingSurfaceKind};

    #[test]
    fn try_to_wire_matches_infallible_and_rejects_oversize_len() {
        let cp = ModelCheckpoint::new(
            SensorClass::Lidar,
            SmallModelKind::TransmitGate,
            1,
            TrainingSurfaceKind::OfflineEdge,
            alloc::vec![1, 2, 3],
            None,
        );
        let seg = encode_model_segment(&cp);
        assert_eq!(try_model_segment_to_wire(&seg).unwrap(), model_segment_to_wire(&seg));
        assert_eq!(checked_weight_len(u32::MAX as usize).unwrap(), u32::MAX);
        // A real >4 GiB blob is impractical to allocate; check the length gate
        // directly. `as u32` would turn this into 0 and emit a corrupt segment.
        #[cfg(target_pointer_width = "64")]
        {
            let too_big = u32::MAX as usize + 1;
            assert_eq!(too_big as u32, 0);
            assert!(matches!(
                checked_weight_len(too_big),
                Err(WorldModelError::SegmentCodec)
            ));
        }
    }

    #[test]
    fn roundtrip_wire() {
        let cp = ModelCheckpoint::new(
            SensorClass::Lidar,
            SmallModelKind::TransmitGate,
            42,
            TrainingSurfaceKind::OfflineEdge,
            alloc::vec![9, 8, 7, 6],
            Some(100),
        );
        let seg = encode_model_segment(&cp);
        let wire = model_segment_to_wire(&seg);
        assert_eq!(wire[0], 0x60);
        let restored = model_segment_from_wire(&wire).expect("wire");
        assert_eq!(restored.version_tag, 42);
        assert_eq!(restored.sensor_class, SensorClass::Lidar);
        assert_eq!(restored.weights, cp.weights);
        let cp2 = decode_model_segment(&restored, TrainingSurfaceKind::OfflineEdge, Some(100))
            .expect("decode");
        assert_eq!(cp2.weight_digest, cp.weight_digest);
        assert_eq!(cp2.target_tick, Some(100));
    }

    #[test]
    fn bad_digest_rejected() {
        let mut seg = LewmModelSegment {
            kind: SmallModelKind::Encode,
            codec: LEWM_MODEL_SEGMENT_CODEC_RAW,
            sensor_class: SensorClass::Generic,
            version_tag: 1,
            weight_digest: 0xDEAD,
            weights: alloc::vec![1, 2, 3],
        };
        assert!(!seg.verify_digest());
        let wire = model_segment_to_wire(&seg);
        assert!(model_segment_from_wire(&wire).is_err());
        seg.weight_digest = fnv1a64(&seg.weights);
        let wire = model_segment_to_wire(&seg);
        assert!(model_segment_from_wire(&wire).is_ok());
    }

    #[test]
    fn safetensors_payload_gets_codec_0x03_and_is_checked_on_the_wire() {
        // Minimal well-formed safetensors file: empty header object padded to 8 bytes.
        let mut blob = 8u64.to_le_bytes().to_vec();
        blob.extend_from_slice(b"{}      ");
        assert!(is_safetensors_blob(&blob));
        let cp = ModelCheckpoint::new(
            SensorClass::RgbD,
            SmallModelKind::Encode,
            7,
            TrainingSurfaceKind::OfflineEdge,
            blob,
            None,
        );
        let seg = encode_model_segment(&cp);
        assert_eq!(seg.codec, LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS);
        let wire = model_segment_to_wire(&seg);
        assert_eq!(wire[1], 0x03);
        assert_eq!(model_segment_from_wire(&wire).unwrap().weights, cp.weights);

        // A raw blob that claims the safetensors codec is refused.
        let mut bad = LewmModelSegment::from_checkpoint(&ModelCheckpoint::new(
            SensorClass::RgbD,
            SmallModelKind::Encode,
            8,
            TrainingSurfaceKind::OfflineEdge,
            alloc::vec![1, 2, 3, 4],
            None,
        ));
        assert_eq!(bad.codec, LEWM_MODEL_SEGMENT_CODEC_RAW);
        bad.codec = LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS;
        assert!(model_segment_from_wire(&model_segment_to_wire(&bad)).is_err());
    }

    #[test]
    fn truncated_wire_err() {
        assert!(model_segment_from_wire(&[0x60, 0x02]).is_err());
    }

    #[test]
    fn hostile_wire_bytes_are_errors_not_panics() {
        let cp = ModelCheckpoint::new(
            SensorClass::Lidar,
            SmallModelKind::TransmitGate,
            1,
            TrainingSurfaceKind::OfflineEdge,
            alloc::vec![1, 2, 3, 4],
            None,
        );
        let good = model_segment_to_wire(&encode_model_segment(&cp));
        // Every strict prefix of a valid segment is rejected.
        for n in 0..good.len() {
            assert_eq!(
                model_segment_from_wire(&good[..n]),
                Err(WorldModelError::SegmentCodec),
                "prefix of {n} bytes"
            );
        }
        // Declared weight length far beyond the buffer.
        let mut huge = good.clone();
        huge[19..23].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            model_segment_from_wire(&huge),
            Err(WorldModelError::SegmentCodec)
        );
        // Header-only input and garbage kind byte.
        assert_eq!(
            model_segment_from_wire(&[0xff; SEGMENT_HEADER_LEN]),
            Err(WorldModelError::SegmentCodec)
        );
    }

    // ---- 32-bit safety audit (BR follow-up FU-9) ----------------------------------------
    //
    // The 64-bit hosts that run CI cannot overflow `usize` with a real buffer, so these tests
    // drive the checked helpers with the boundary values directly. They are written so the
    // same assertions hold on 32-bit and 64-bit targets.

    #[test]
    fn checked_wire_len_rejects_usize_overflow_and_accepts_the_boundary() {
        assert_eq!(checked_wire_len(0), Ok(SEGMENT_HEADER_LEN));
        assert_eq!(
            checked_wire_len(usize::MAX - SEGMENT_HEADER_LEN),
            Ok(usize::MAX)
        );
        for over in [
            usize::MAX - SEGMENT_HEADER_LEN + 1,
            usize::MAX - 1,
            usize::MAX,
        ] {
            assert_eq!(
                checked_wire_len(over),
                Err(WorldModelError::SegmentCodec),
                "weight_len {over}"
            );
        }
        // The widest `u32` weight length plus the header overflows `usize` on a 32-bit target
        // (the case FU-9 describes) and fits on a 64-bit one.
        assert_eq!(
            checked_wire_len(u32::MAX as usize).is_ok(),
            usize::BITS > 32
        );
    }

    #[test]
    fn declared_weight_len_handles_u32_max_without_truncation() {
        assert_eq!(declared_weight_len(0), Ok(0));
        assert_eq!(declared_weight_len(u32::MAX), Ok(u32::MAX as usize));
        // Every `u32` fits `usize` on 32-bit and 64-bit targets; the helper must agree with
        // a lossless conversion rather than with an `as` cast of a wider value.
        assert_eq!(
            declared_weight_len(u32::MAX).ok().map(|n| n as u64),
            Some(u64::from(u32::MAX))
        );
    }

    #[test]
    fn weight_length_gate_rejects_every_value_past_u32_max() {
        // `usize::try_from(u64)` is the 32-bit truncation hazard: `u64::MAX as usize` is
        // `usize::MAX` on 64-bit and `u32::MAX` on 32-bit, and `(1 << 32) as u32` is 0.
        for wide in [u64::from(u32::MAX) + 1, u64::MAX / 2, u64::MAX] {
            let as_usize = usize::try_from(wide).unwrap_or(usize::MAX);
            assert_eq!(
                checked_weight_len(as_usize),
                Err(WorldModelError::SegmentCodec),
                "{wide} must not be accepted as a u32 length"
            );
        }
        assert_eq!(checked_weight_len(0), Ok(0));
        assert_eq!(checked_weight_len(u32::MAX as usize), Ok(u32::MAX));
    }

    #[test]
    fn safetensors_header_fit_is_exact_at_the_boundaries() {
        // room = total_len - 8
        assert!(safetensors_header_fits(2, 10));
        assert!(!safetensors_header_fits(2, 9));
        assert!(!safetensors_header_fits(1, 100), "shorter than `{{}}`");
        assert!(safetensors_header_fits(92, 100), "n == room");
        assert!(!safetensors_header_fits(93, 100), "n == room + 1");
        // Lengths below 8 cannot even hold the prefix.
        assert!(!safetensors_header_fits(2, 0));
        assert!(!safetensors_header_fits(2, 7));
        // Hostile declared lengths never pass and never panic.
        for n in [
            u64::from(u32::MAX),
            u64::from(u32::MAX) + 1,
            u64::MAX - 1,
            u64::MAX,
        ] {
            assert!(!safetensors_header_fits(n, 100), "n = {n}");
        }
        // n exactly at the largest representable room passes; one past it fails.
        let max_room = usize::MAX - 8;
        let n = u64::try_from(max_room).expect("usize fits u64");
        assert!(safetensors_header_fits(n, usize::MAX));
        assert!(!safetensors_header_fits(n + 1, usize::MAX));
        assert!(!safetensors_header_fits(u64::MAX, usize::MAX));
    }

    #[test]
    fn safetensors_probe_rejects_declared_u64_max_header() {
        let mut blob = u64::MAX.to_le_bytes().to_vec();
        blob.extend_from_slice(b"{}      ");
        assert!(!is_safetensors_blob(&blob));
        let mut blob = u64::from(u32::MAX).to_le_bytes().to_vec();
        blob.extend_from_slice(b"{}      ");
        assert!(!is_safetensors_blob(&blob));
    }

    #[test]
    fn hostile_header_fields_at_integer_limits_are_errors() {
        let cp = ModelCheckpoint::new(
            SensorClass::Lidar,
            SmallModelKind::TransmitGate,
            1,
            TrainingSurfaceKind::OfflineEdge,
            alloc::vec![1, 2, 3, 4],
            None,
        );
        let good = model_segment_to_wire(&encode_model_segment(&cp));
        // Declared weight length at and around the `u32` limit against a short buffer.
        for declared in [u32::MAX, u32::MAX - 1, u32::MAX / 2 + 1] {
            let mut bad = good.clone();
            bad[19..23].copy_from_slice(&declared.to_le_bytes());
            assert_eq!(
                model_segment_from_wire(&bad),
                Err(WorldModelError::SegmentCodec),
                "declared {declared}"
            );
        }
        // `u64::MAX` in the version tag and digest fields: parsed as data, rejected by the
        // digest check, never a panic.
        let mut bad = good.clone();
        bad[3..11].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(
            model_segment_from_wire(&bad).is_ok(),
            "version tag is opaque"
        );
        bad[11..19].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(
            model_segment_from_wire(&bad),
            Err(WorldModelError::SegmentCodec)
        );
        // Safetensors codec with a `u64::MAX` header length is refused.
        let mut st = u64::MAX.to_le_bytes().to_vec();
        st.extend_from_slice(b"{}      ");
        let seg = LewmModelSegment {
            kind: SmallModelKind::Encode,
            codec: LEWM_MODEL_SEGMENT_CODEC_SAFETENSORS,
            sensor_class: SensorClass::Generic,
            version_tag: 1,
            weight_digest: fnv1a64(&st),
            weights: st,
        };
        assert_eq!(
            model_segment_from_wire(&model_segment_to_wire(&seg)),
            Err(WorldModelError::SegmentCodec)
        );
    }

    #[test]
    fn safetensors_probe_is_total_on_short_input() {
        for n in 0..12usize {
            let _ = is_safetensors_blob(&alloc::vec![b'{'; n]);
        }
        assert!(!is_safetensors_blob(&[]));
    }
}
