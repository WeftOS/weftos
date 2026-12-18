#![forbid(unsafe_code)]
//! SHAKE-256 (FIPS 202), 32-byte output, in-crate.
//!
//! Sealed layer names and the composed view name are SHAKE-256 digests
//! (ADR-128 T3). None of this crate's dependencies expose a real SHAKE-256:
//! `rvf-runtime`'s internal `simple_shake256_256` is an XOR fold, not
//! Keccak, and adding `sha3` is a dependency change this crate does not make
//! on its own. So the sponge is implemented here, checked against NIST
//! known-answer values and against Python's `hashlib.shake_256` on
//! multi-block inputs (see the tests). Swapping this module for
//! `sha3::Shake256` is a one-file change if the owner prefers the dependency.
//!
//! Throughput is that of a plain portable Keccak-f[1600] with no SIMD; the
//! T4 spike measured about 40 MB/s for hashing a layer, which is what to
//! expect when a large sealed layer is opened.

/// Bytes absorbed per permutation: 1600 bits minus a 512-bit capacity.
const RATE: usize = 136;

const ROUND_CONSTANTS: [u64; 24] = [
    0x0000_0000_0000_0001,
    0x0000_0000_0000_8082,
    0x8000_0000_0000_808a,
    0x8000_0000_8000_8000,
    0x0000_0000_0000_808b,
    0x0000_0000_8000_0001,
    0x8000_0000_8000_8081,
    0x8000_0000_0000_8009,
    0x0000_0000_0000_008a,
    0x0000_0000_0000_0088,
    0x0000_0000_8000_8009,
    0x0000_0000_8000_000a,
    0x0000_0000_8000_808b,
    0x8000_0000_0000_008b,
    0x8000_0000_0000_8089,
    0x8000_0000_0000_8003,
    0x8000_0000_0000_8002,
    0x8000_0000_0000_0080,
    0x0000_0000_0000_800a,
    0x8000_0000_8000_000a,
    0x8000_0000_8000_8081,
    0x8000_0000_0000_8080,
    0x0000_0000_8000_0001,
    0x8000_0000_8000_8008,
];

const ROTATIONS: [u32; 24] = [
    1, 3, 6, 10, 15, 21, 28, 36, 45, 55, 2, 14, 27, 41, 56, 8, 25, 43, 62, 18, 39, 61, 20, 44,
];

const PI_LANES: [usize; 24] = [
    10, 7, 11, 17, 18, 3, 5, 16, 8, 21, 24, 4, 15, 23, 19, 13, 12, 2, 20, 14, 22, 9, 6, 1,
];

fn keccak_f1600(state: &mut [u64; 25]) {
    for round_constant in ROUND_CONSTANTS {
        // theta
        let mut column = [0u64; 5];
        for (x, c) in column.iter_mut().enumerate() {
            *c = state[x] ^ state[x + 5] ^ state[x + 10] ^ state[x + 15] ^ state[x + 20];
        }
        for x in 0..5 {
            let d = column[(x + 4) % 5] ^ column[(x + 1) % 5].rotate_left(1);
            for y in 0..5 {
                state[x + 5 * y] ^= d;
            }
        }
        // rho and pi
        let mut carried = state[1];
        for (lane, rotation) in PI_LANES.iter().zip(ROTATIONS) {
            let next = state[*lane];
            state[*lane] = carried.rotate_left(rotation);
            carried = next;
        }
        // chi
        for y in 0..5 {
            let row: [u64; 5] = std::array::from_fn(|x| state[x + 5 * y]);
            for x in 0..5 {
                state[x + 5 * y] = row[x] ^ (!row[(x + 1) % 5] & row[(x + 2) % 5]);
            }
        }
        // iota
        state[0] ^= round_constant;
    }
}

/// Streaming SHAKE-256 absorber that squeezes exactly 32 bytes.
pub(crate) struct Shake256 {
    state: [u64; 25],
    block: [u8; RATE],
    filled: usize,
}

impl Shake256 {
    pub(crate) fn new() -> Self {
        Self {
            state: [0; 25],
            block: [0; RATE],
            filled: 0,
        }
    }

    fn absorb_block(&mut self) {
        for (lane, bytes) in self.state.iter_mut().zip(self.block.chunks_exact(8)) {
            let mut word = [0u8; 8];
            word.copy_from_slice(bytes);
            *lane ^= u64::from_le_bytes(word);
        }
        keccak_f1600(&mut self.state);
        self.filled = 0;
    }

    pub(crate) fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let take = (RATE - self.filled).min(data.len());
            self.block[self.filled..self.filled + take].copy_from_slice(&data[..take]);
            self.filled += take;
            data = &data[take..];
            if self.filled == RATE {
                self.absorb_block();
            }
        }
    }

    /// Absorb a `u64` as 8 little-endian bytes.
    pub(crate) fn update_u64(&mut self, value: u64) {
        self.update(&value.to_le_bytes());
    }

    /// Pad, permute, and return the first 32 output bytes.
    pub(crate) fn finalize(mut self) -> [u8; 32] {
        self.block[self.filled..].fill(0);
        self.block[self.filled] ^= 0x1f;
        self.block[RATE - 1] ^= 0x80;
        self.absorb_block();
        let mut out = [0u8; 32];
        for (chunk, lane) in out.chunks_exact_mut(8).zip(self.state.iter()) {
            chunk.copy_from_slice(&lane.to_le_bytes());
        }
        out
    }
}

/// SHAKE-256 of the concatenation of `parts`, 32 bytes.
#[cfg(test)]
pub(crate) fn shake256_32(parts: &[&[u8]]) -> [u8; 32] {
    let mut h = Shake256::new();
    for p in parts {
        h.update(p);
    }
    h.finalize()
}

/// Lowercase hex of a 32-byte digest.
pub(crate) fn hex32(digest: &[u8; 32]) -> String {
    use std::fmt::Write;
    digest.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(data: &[u8]) -> String {
        hex32(&shake256_32(&[data]))
    }

    // Known answers: NIST SHAKE256 for "" and "abc" (first 32 bytes), and
    // Python `hashlib.shake_256(...).hexdigest(32)` for the multi-block and
    // block-boundary inputs.
    #[test]
    fn matches_known_answers() {
        assert_eq!(
            hash(b""),
            "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762f"
        );
        assert_eq!(
            hash(b"abc"),
            "483366601360a8771c6863080cc4114d8db44530f8f1e1ee4f94ea37e78b5739"
        );
        assert_eq!(
            hash(&[b'a'; 135]),
            "55b991ece1e567b6e7c2c714444dd201cd51f4f3832d08e1d26bebc63e07a3d7"
        );
        assert_eq!(
            hash(&[b'a'; 136]),
            "8fcc5a08f0a1f6827c9cf64ee8d16e0443106359ca6c8efd230759256f44996a"
        );
        assert_eq!(
            hash(&[b'a'; 137]),
            "a44e1a438dad6273d540be65ee26386c59588efb09139dc086385d2db0c25782"
        );
        assert_eq!(
            hash(&[b'a'; 272]),
            "f0063200f64a4e66e186dcbd7e239bf2a72ca01077849d1dc89d02e7de5e2fa5"
        );
        let seq: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            hash(&seq),
            "34833f03ed88bb5f083ce590c7ae5af93ede33e11f53c70e47916c7044746acb"
        );
    }

    #[test]
    fn streaming_in_any_split_equals_one_shot() {
        let data: Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        let whole = shake256_32(&[&data]);
        for cut in [0, 1, 7, 135, 136, 137, 500, 999, 1000] {
            let (a, b) = data.split_at(cut);
            assert_eq!(shake256_32(&[a, b]), whole, "split at {cut}");
        }
        let mut h = Shake256::new();
        for byte in &data {
            h.update(std::slice::from_ref(byte));
        }
        assert_eq!(h.finalize(), whole, "byte at a time");
    }
}
