//! The index record's pointer (PG-9), the model key (PG-35) and the chunker (PG-11).

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where a chunk lives in the journal: never text, never a value, never a hash of either
/// (PG-9).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Pointer {
    /// Owner principal.
    pub principal: String,
    /// Acting bot (the chain's bot, TS-22).
    pub bot: String,
    /// Entry id.
    pub entry_id: String,
    /// Entry revision the chunk was cut from.
    pub revision: u64,
    /// Field path.
    pub field: String,
    /// Byte offset of the chunk in the corrected form of that revision.
    pub offset: u64,
    /// Byte length.
    pub len: u64,
    /// TS-25 digest of the record holding the original entry.
    pub entry_digest: String,
}

impl Pointer {
    /// The u64 vector id of this pointer (RVF id; the DiskANN id is its decimal string). It is
    /// derived from the pointer fields only, so a rebuild gives the same ids.
    #[must_use]
    pub fn id(&self) -> u64 {
        let canon = format!(
            "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
            self.principal,
            self.bot,
            self.entry_id,
            self.revision,
            self.field,
            self.offset,
            self.len,
            self.entry_digest
        );
        let h = Sha256::digest(canon.as_bytes());
        let mut b = [0u8; 8];
        b.copy_from_slice(&h[..8]);
        // Keep ids below 2^63 so they survive any signed conversion inside the crates.
        u64::from_le_bytes(b) >> 1
    }

    /// The de-duplication key of merged recall (PG-8): entry id, field and span.
    #[must_use]
    pub fn span_key(&self) -> (String, String, u64, u64) {
        (
            self.entry_id.clone(),
            self.field.clone(),
            self.offset,
            self.len,
        )
    }
}

/// Where an embedding model runs (IR-13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Locality {
    /// On the owner's mesh.
    OnMesh,
    /// A hosted third-party entry (the opt-in fallback, PG-33).
    Hosted,
}

/// One embedding model's identity: id, version, dimension, metric and locality (PG-6, PG-35).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ModelKey {
    /// Model id.
    pub id: String,
    /// Model version.
    pub version: String,
    /// Vector dimension.
    pub dim: usize,
    /// Locality.
    pub locality: Locality,
}

/// The one metric of both tiers: unit-normalised vectors, cosine ranking through L2 search
/// (the preflight record: DiskANN is L2 only, and for unit vectors squared L2 is 2 - 2 cos).
pub const METRIC: &str = "cosine (unit-normalised, L2 search)";

impl ModelKey {
    /// A file-name-safe tag of the model (id and version).
    #[must_use]
    pub fn tag(&self) -> String {
        format!("{}@{}", self.id, self.version)
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                    c
                } else {
                    '_'
                }
            })
            .collect()
    }

    /// Whether `other` names the same model id and version, dimension and metric.
    #[must_use]
    pub fn same_model(&self, other: &Self) -> bool {
        self.id == other.id && self.version == other.version && self.dim == other.dim
    }
}

/// The versioned chunker (PG-11): Unicode scalar windows with overlap.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chunker {
    /// Chunker version; a change means a rebuild (PG-6, PG-22).
    pub version: String,
    /// Chunk size in Unicode scalar values.
    pub size: usize,
    /// Overlap in scalars.
    pub overlap: usize,
}

impl Default for Chunker {
    fn default() -> Self {
        Self {
            version: "chunker-1".into(),
            size: 1_200,
            overlap: 150,
        }
    }
}

impl Chunker {
    /// Byte spans `(offset, len)` of the chunks of `text`, cut on scalar boundaries.
    #[must_use]
    pub fn spans(&self, text: &str) -> Vec<(usize, usize)> {
        let bounds: Vec<usize> = text
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .collect();
        let scalars = bounds.len() - 1;
        if scalars == 0 {
            return Vec::new();
        }
        let step = self.size.saturating_sub(self.overlap).max(1);
        let mut out = Vec::new();
        let mut start = 0;
        loop {
            let end = (start + self.size).min(scalars);
            out.push((bounds[start], bounds[end] - bounds[start]));
            if end == scalars {
                break;
            }
            start += step;
        }
        out
    }
}

/// Scales `v` to unit length (a zero vector stays zero).
#[must_use]
pub fn normalise(mut v: Vec<f32>) -> Vec<f32> {
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        for x in &mut v {
            *x /= n;
        }
    }
    v
}

/// SHA-256 hex of `bytes` (file checksums in manifests).
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunker_cuts_on_scalar_boundaries_with_overlap() {
        let c = Chunker {
            version: "t".into(),
            size: 4,
            overlap: 1,
        };
        let text = "aé€😀bcdefg";
        let spans = c.spans(text);
        for (o, l) in &spans {
            assert!(text.is_char_boundary(*o) && text.is_char_boundary(o + l));
        }
        assert_eq!(&text[spans[0].0..spans[0].0 + spans[0].1], "aé€😀");
        assert_eq!(&text[spans[1].0..spans[1].0 + spans[1].1], "😀bcd");
        assert_eq!(spans.last().map(|(o, l)| o + l), Some(text.len()));
        assert!(c.spans("").is_empty());
    }
}
