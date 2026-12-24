//! Differential test: the filters on the caller doors onto the chain against
//! the Lean model `formal/WeftGov/Doors.lean`.
//!
//! `chain.append`, `chain_bridge` and the project guest refuse an event when
//! any of the three predicates below holds. `tests/data/doors_drt_v1.txt` is
//! written by `formal/tools/DoorsDrtGen.lean`.

#![cfg(feature = "exochain")]

use clawft_kernel::chain::{is_caller_reserved_kind, is_caller_reserved_source, is_local_only};
use serde_json::json;

fn name(hex: &str) -> String {
    if hex == "-" {
        return String::new();
    }
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex byte"))
        .collect();
    String::from_utf8(bytes).expect("utf-8 name")
}

#[test]
fn the_doors_refuse_what_the_model_refuses() {
    let mut checked = 0;
    let mut wrong = Vec::new();
    for line in include_str!("data/doors_drt_v1.txt").lines() {
        let f: Vec<&str> = line.split(' ').collect();
        let [refused, source, kind, root] = f[..] else {
            panic!("fields: {line}");
        };
        let (source, kind) = (name(source), name(kind));
        let payload = if root == "1" {
            json!({"tree_root_hash": "00"})
        } else {
            json!({})
        };
        let got = is_caller_reserved_source(&source)
            || is_caller_reserved_kind(&kind)
            || is_local_only(&source, &kind, Some(&payload));
        checked += 1;
        if got != (refused == "1") {
            wrong.push(format!(
                "source {source:?} kind {kind:?} root {root}: rust refused={got}"
            ));
        }
    }
    assert!(checked > 10_000, "the vector file is complete: {checked}");
    assert!(
        wrong.is_empty(),
        "{} of {checked} differ, first:\n{}",
        wrong.len(),
        wrong.iter().take(8).cloned().collect::<Vec<_>>().join("\n")
    );
}
