//! The `payload` object of a `compensated_vector`, by `payload_kind`.

use serde_json::Value;

use super::field::{Check, Fields, num_in, uint_of};
use super::{Class, Rejection};

const MAX_BEARINGS: usize = 360;
const MAX_EIGENPAIRS: usize = 16;
const MAX_DIM: u64 = 4096;

fn shape(msg: impl Into<String>) -> Rejection {
    Rejection::new(Class::Shape, msg)
}

pub(super) fn check(kind: &str, p: &Fields<'_>) -> Check<()> {
    match kind {
        "presence" => presence(p),
        "position" => position(p),
        "direction_power" => direction_power(p),
        _ => covariance_sketch(p),
    }
}

fn presence(p: &Fields<'_>) -> Check<()> {
    p.id("zone")?;
    p.num_in("probability", 0.0, 1.0)?;
    p.num_in("variance", 0.0, 0.25)?;
    Ok(())
}

/// Upper triangle of a 3x3 covariance, row-major: xx, xy, xz, yy, yz, zz (metres squared).
fn position(p: &Fields<'_>) -> Check<()> {
    p.vec3("position", 1000.0)?;
    let items = p.array("covariance_m2", 6)?;
    if items.len() != 6 {
        return Err(shape(
            "`covariance_m2` must hold 6 numbers (xx, xy, xz, yy, yz, zz)",
        ));
    }
    let mut c = [0.0; 6];
    for (i, item) in items.iter().enumerate() {
        let diagonal = matches!(i, 0 | 3 | 5);
        let lo = if diagonal { 0.0 } else { -1e6 };
        c[i] = num_in(item, "covariance_m2", lo, 1e6)?;
    }
    for (off, a, b) in [(1, 0, 3), (2, 0, 5), (4, 3, 5)] {
        if c[off].abs() > (c[a] * c[b]).sqrt() * (1.0 + 1e-9) {
            return Err(Rejection::new(
                Class::Range,
                "`covariance_m2` off-diagonal exceeds sqrt of its diagonals",
            ));
        }
    }
    Ok(())
}

fn same_length<'a>(p: &Fields<'a>, key: &str, n: usize) -> Check<&'a [Value]> {
    let items = p.array(key, MAX_BEARINGS)?;
    if items.len() == n {
        Ok(items)
    } else {
        Err(shape(format!(
            "`{key}` must have the same length as `bearings_deg`"
        )))
    }
}

fn direction_power(p: &Fields<'_>) -> Check<()> {
    let bearings = p.array("bearings_deg", MAX_BEARINGS)?;
    if bearings.is_empty() {
        return Err(shape("`bearings_deg` is empty"));
    }
    for b in bearings {
        num_in(b, "bearings_deg", -360.0, 360.0)?;
    }
    for item in same_length(p, "power", bearings.len())? {
        num_in(item, "power", -300.0, 300.0)?;
    }
    p.label("power_unit", 32)?;
    if p.has("elevation_deg") {
        for item in same_length(p, "elevation_deg", bearings.len())? {
            num_in(item, "elevation_deg", -90.0, 90.0)?;
        }
    }
    if p.has("power_variance") {
        for item in same_length(p, "power_variance", bearings.len())? {
            num_in(item, "power_variance", 0.0, 1e6)?;
        }
    }
    p.num_pos("bearing_sigma_deg", 180.0)?;
    Ok(())
}

fn covariance_sketch(p: &Fields<'_>) -> Check<()> {
    let dim = p.uint("dim", MAX_DIM)?;
    if dim < 2 {
        return Err(Rejection::new(Class::Range, "`dim` is below 2"));
    }
    p.label("unit", 32)?;
    let complex = p.boolean_opt("complex")?.unwrap_or(false);
    p.num_in_opt("trace", 0.0, 1e12)?;
    match p.one_of(
        "sketch",
        &["top_k_eigen", "quantised_upper_triangle", "blob_receipt"],
    )? {
        "top_k_eigen" => top_k(p, dim, complex),
        "quantised_upper_triangle" => quantised(p, dim, complex),
        _ => blob(p),
    }
}

fn top_k(p: &Fields<'_>, dim: u64, complex: bool) -> Check<()> {
    let k = p.uint("k", MAX_EIGENPAIRS as u64)?;
    if k == 0 || k > dim {
        return Err(Rejection::new(Class::Range, "`k` outside 1..=min(16, dim)"));
    }
    let values = p.array("eigenvalues", MAX_EIGENPAIRS)?;
    let mut previous = f64::INFINITY;
    for v in values {
        let x = num_in(v, "eigenvalues", 0.0, 1e12)?;
        if x > previous {
            return Err(shape("`eigenvalues` must be in non-increasing order"));
        }
        previous = x;
    }
    let parts: &[&str] = if complex {
        &["eigenvectors_re", "eigenvectors_im"]
    } else {
        &["eigenvectors_re"]
    };
    if !complex && p.has("eigenvectors_im") {
        return Err(shape("`eigenvectors_im` needs `complex` true"));
    }
    if values.len() as u64 != k {
        return Err(shape("`eigenvalues` must hold exactly k entries"));
    }
    for key in parts {
        let vectors = p.array(key, MAX_EIGENPAIRS)?;
        if vectors.len() as u64 != k {
            return Err(shape(format!("`{key}` must hold exactly k vectors")));
        }
        for vector in vectors {
            let row = vector
                .as_array()
                .filter(|r| r.len() as u64 == dim)
                .ok_or_else(|| shape(format!("each `{key}` entry must hold dim numbers")))?;
            for x in row {
                num_in(x, key, -1.0, 1.0)?;
            }
        }
    }
    p.num_in_opt("residual_trace", 0.0, 1e12)?;
    Ok(())
}

fn quantised(p: &Fields<'_>, dim: u64, complex: bool) -> Check<()> {
    let bits = uint_of(p.req("bits")?, "bits", 64)?;
    if bits != 8 && bits != 16 {
        return Err(shape("`bits` must be 8 or 16"));
    }
    p.num_pos("scale", 1e12)?;
    let data = p.raw_str("data_b64")?;
    let expected = dim * (dim + 1) / 2 * (bits / 8) * if complex { 2 } else { 1 };
    match base64_len(data) {
        None => Err(Rejection::new(
            Class::Text,
            "`data_b64` is not padded base64",
        )),
        Some(n) if n == expected => Ok(()),
        Some(n) => Err(shape(format!(
            "`data_b64` decodes to {n} bytes, expected {expected}"
        ))),
    }
}

/// Decoded byte length of padded standard base64, or `None` if the text is not valid.
fn base64_len(s: &str) -> Option<u64> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let padding = bytes.iter().rev().take_while(|&&b| b == b'=').count();
    if padding > 2 {
        return None;
    }
    let body = &bytes[..bytes.len() - padding];
    if !body
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    {
        return None;
    }
    Some((bytes.len() as u64 / 4) * 3 - padding as u64)
}

fn blob(p: &Fields<'_>) -> Check<()> {
    p.id("blob_receipt")?;
    let digest = p.label("blob_sha256", 64)?;
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(Rejection::new(
            Class::Text,
            "`blob_sha256` must be 64 lowercase hex characters",
        ));
    }
    if p.uint("blob_bytes", 1 << 40)? == 0 {
        return Err(Rejection::new(Class::Range, "`blob_bytes` is zero"));
    }
    p.label("blob_format", 32)?;
    Ok(())
}
