//! Gate-context `"effect"` values for the gate DRT, including malformed ones.
//!
//! The Lean model only knows whether an effect is over the threshold. The gate
//! must read an unreadable effect as over it, so every malformed shape stands
//! in for effect variant 2 and keeps the model's verdict. Variants 0 and 1 are
//! under the threshold and are replaced by absent and partial effects.

use serde_json::{Value, json};

use super::drt_cases::Case;

/// Declared effects the gate cannot read: each must count as over threshold.
pub fn malformed() -> Vec<Value> {
    vec![
        json!(null),
        json!("high"),
        json!(true),
        json!(0.95),
        // Not an object, although serde would read it positionally as zeros.
        json!([0.0, 0.0, 0.0, 0.0, 0.0]),
        json!({"risk": "0.95"}),
        json!({"risk": null}),
        // A readable low dimension next to an unreadable one.
        json!({"risk": 0.05, "security": "0.95"}),
        json!({"fairness": {"value": 1.0}}),
        json!({"novelty": [1.0]}),
        json!({"privacy": false}),
    ]
}

/// The `"effect"` entry for `case`, or `None` to leave it out. The choice is
/// fixed by the case's encoding, so a failure reproduces.
pub fn effect_for(case: &Case) -> Option<Value> {
    let pick = case
        .encode()
        .bytes()
        .fold(0xCBF2_9CE4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01B3)
        });
    // The high bits: FNV's low bits follow the last bytes too closely.
    let pick = (pick >> 32) as usize;
    let choose = |values: &[Option<Value>]| values[pick % values.len()].clone();
    match case.effect {
        0 => choose(&[None, Some(json!({})), Some(json!({"risk": 0.05}))]),
        // Exactly the threshold, which is not over it.
        1 => choose(&[
            Some(json!({"risk": 0.7})),
            Some(json!({"security": 0.7, "risk": 0.0})),
        ]),
        _ => {
            let shapes = malformed();
            Some(shapes[pick % shapes.len()].clone())
        }
    }
}
