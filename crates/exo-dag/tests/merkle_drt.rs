//! The mountain range and sparse tree against the Lean model (`formal/WeftGov/Merkle.lean`).
//!
//! Regenerate the vectors from `formal/`:
//! `lake env lean --run tools/MerkleDrtGen.lean ../crates/exo-dag/tests/data/merkle_drt_v1.txt`

use exo_dag::{Blake3Hash, MerkleMountainRange, SmtProof, SparseMerkleTree, blake3_hash};

const VECTORS: &str = include_str!("data/merkle_drt_v1.txt");

fn leaf_data(i: u8) -> Blake3Hash {
    blake3_hash(&[b'L', i])
}

/// Hash a model node (`Li` or `(a b)`), returning it and the text after it.
fn node(shape: &str) -> (Blake3Hash, &str) {
    if let Some(rest) = shape.strip_prefix('(') {
        let (left, rest) = node(rest);
        let (right, rest) = node(rest.strip_prefix(' ').expect("space between children"));
        let mut bytes = vec![0x01];
        bytes.extend_from_slice(left.as_bytes());
        bytes.extend_from_slice(right.as_bytes());
        (blake3_hash(&bytes), rest.strip_prefix(')').expect("closed node"))
    } else {
        let rest = shape.strip_prefix('L').expect("leaf or node");
        let end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let index: u8 = rest[..end].parse().expect("leaf index");
        let mut bytes = vec![0x00];
        bytes.extend_from_slice(leaf_data(index).as_bytes());
        (blake3_hash(&bytes), &rest[end..])
    }
}

#[test]
fn mountain_range_roots_have_the_model_shape() {
    let mut mmr = MerkleMountainRange::new();
    let mut seen = 0;
    for line in VECTORS.lines().filter_map(|l| l.strip_prefix("MMR ")) {
        let (n, shape) = line.split_once(' ').expect("count and shape");
        let n: u8 = n.parse().expect("leaf count");
        assert_eq!(usize::from(n), mmr.len() + 1, "counts are consecutive");
        mmr.push(leaf_data(n - 1));
        assert_eq!(mmr.root(), node(shape).0, "{n} leaves");
        seen += 1;
    }
    assert_eq!(seen, 65);
}

fn key(k: &str) -> Blake3Hash {
    blake3_hash(format!("k{k}").as_bytes())
}

fn value(v: &str) -> Blake3Hash {
    blake3_hash(format!("v{v}").as_bytes())
}

fn entries(list: &str) -> Vec<(Blake3Hash, Blake3Hash)> {
    list.split_whitespace()
        .map(|pair| {
            let (k, v) = pair.split_once(':').expect("key:value");
            (key(k), value(v))
        })
        .collect()
}

#[test]
fn sparse_proofs_are_judged_as_the_model_judges_them() {
    let (mut accepted, mut refused) = (0, 0);
    for line in VECTORS.lines().filter_map(|l| l.strip_prefix("SMT ")) {
        let mut parts = line.split('|');
        let mut head = parts.next().expect("claim").split_whitespace();
        let verdict = head.next() == Some("1");
        let proof = SmtProof {
            key: key(head.next().expect("key")),
            value: value(head.next().expect("value")),
            siblings: entries(parts.next().expect("siblings")),
        };
        let mut tree = SparseMerkleTree::new();
        for (k, v) in entries(parts.next().expect("tree")) {
            tree.update(k, v);
        }
        // The model's empty tree has no root to match; the code's is all zero.
        assert_eq!(SparseMerkleTree::verify(&proof, tree.root()), verdict, "{line}");
        if verdict {
            assert_eq!(tree.get(&proof.key), Some(proof.value), "accepted a false claim: {line}");
            accepted += 1;
        } else {
            refused += 1;
        }
    }
    assert!(accepted > 500 && refused > 500, "{accepted} accepted, {refused} refused");
}
