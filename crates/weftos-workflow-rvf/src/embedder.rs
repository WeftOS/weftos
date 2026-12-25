/// Default embedding dimensionality (matches fastembed BAAI/bge-small-en-v1.5 and TypeScript package).
pub const DEFAULT_EMBEDDING_DIM: usize = 384;
pub const LOCAL_HASH_EMBEDDER_ID: &str = "weftos-hash-v1";

pub trait TextEmbedder: Send + Sync {
    fn id(&self) -> &str;
    fn dim(&self) -> usize;
    fn embed(&self, text: &str) -> Vec<f32>;
}

fn fnv1a64(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    const PRIME: u64 = 0x1000_0000_01b3;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '/' | '-')
}

/// Deterministic, zero-dependency 384-dim feature-hashed embedder combining
/// word tokens (weight 2.0) and character 3-grams (weight 1.0) with L2 normalization.
///
/// Byte-for-byte identical to `computeLocalHashEmbedding` in `@weftos/world-ruvector-pg`.
pub fn compute_local_hash_embedding(text: &str, dim: usize) -> Vec<f32> {
    let mut vec = vec![0.0_f32; dim];
    let normalized = text.to_lowercase();
    let trimmed = normalized.trim();
    if trimmed.is_empty() || dim == 0 {
        return vec;
    }

    let dim_u64 = dim as u64;
    let mut accumulate = |feature: &str, weight: f32| {
        let bytes = feature.as_bytes();
        let h1 = fnv1a64(bytes, 0xcbf2_9ce4_8422_2325);
        let h2 = fnv1a64(bytes, 0x8422_2325_cbf2_9ce4);
        let idx1 = (h1 % dim_u64) as usize;
        let sign1 = if (h1 >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
        let idx2 = (h2 % dim_u64) as usize;
        let sign2 = if (h2 >> 63) == 0 { 1.0_f32 } else { -1.0_f32 };
        vec[idx1] += sign1 * weight;
        vec[idx2] += sign2 * weight * 0.5;
    };

    for tok in trimmed
        .split(|c: char| !is_token_char(c))
        .filter(|t| !t.is_empty())
    {
        accumulate(&format!("w:{tok}"), 2.0);
        let chars: Vec<char> = tok.chars().collect();
        if chars.len() >= 3 {
            for window in chars.windows(3) {
                let gram: String = window.iter().collect();
                accumulate(&format!("g:{gram}"), 1.0);
            }
        }
    }

    let norm_sq: f32 = vec.iter().map(|v| v * v).sum();
    if norm_sq > 0.0 {
        let inv_norm = 1.0_f32 / norm_sq.sqrt();
        for v in &mut vec {
            *v *= inv_norm;
        }
    }

    vec
}

#[derive(Debug, Clone)]
pub struct LocalHashEmbedder {
    dim: usize,
}

impl Default for LocalHashEmbedder {
    fn default() -> Self {
        Self {
            dim: DEFAULT_EMBEDDING_DIM,
        }
    }
}

impl LocalHashEmbedder {
    pub fn new(dim: usize) -> Self {
        Self { dim }
    }
}

impl TextEmbedder for LocalHashEmbedder {
    fn id(&self) -> &str {
        LOCAL_HASH_EMBEDDER_ID
    }

    fn dim(&self) -> usize {
        self.dim
    }

    fn embed(&self, text: &str) -> Vec<f32> {
        compute_local_hash_embedding(text, self.dim)
    }
}

/// Format a float vector as a Postgres `ruvector` text literal: `[0.1,-0.2,...]`.
pub fn format_ruvector_literal(vec: &[f32]) -> String {
    let mut out = String::with_capacity(vec.len() * 10 + 2);
    out.push('[');
    for (i, &v) in vec.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        if v.is_finite() {
            out.push_str(&v.to_string());
        } else {
            out.push('0');
        }
    }
    out.push(']');
    out
}

/// Parse a Postgres `ruvector` text representation `[0.1,-0.2,...]` into `Vec<f32>`.
pub fn parse_ruvector_literal(literal: &str) -> Option<Vec<f32>> {
    let trimmed = literal.trim();
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    for part in inner.split(',') {
        let v: f32 = part.trim().parse().ok()?;
        out.push(v);
    }
    Some(out)
}
