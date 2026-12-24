//! A commitment must accept only what it commits to.

use exo_dag::{
    Blake3Hash, DagEvent, DagStore, MerkleMountainRange, MmrProof, SparseMerkleTree, blake3_hash,
};

fn leaf(n: u8) -> Blake3Hash {
    blake3_hash(&[n])
}

#[test]
fn a_sparse_proof_cannot_claim_a_value_the_tree_does_not_hold() {
    let mut tree = SparseMerkleTree::new();
    tree.update(leaf(1), leaf(11));
    tree.update(leaf(2), leaf(12));
    let root = tree.root();

    let mut forged = tree.proof(&leaf(1)).expect("key 1 is in the tree");
    // Claim another value, and carry the real one along as a "sibling".
    let real = forged.value;
    forged.value = leaf(99);
    forged.siblings.push((forged.key, real));

    assert!(!SparseMerkleTree::verify(&forged, root));
}

#[test]
fn an_interior_hash_is_not_a_leaf() {
    let mut mmr = MerkleMountainRange::new();
    mmr.push(leaf(1));
    mmr.push(leaf(2));
    let root = mmr.root();

    // The root of two leaves, offered as the only leaf of a one-leaf range.
    let forged = MmrProof { leaf_index: 0, leaf: root, all_leaves: vec![root] };

    assert!(!MerkleMountainRange::verify(root, 0, &forged, root));
}

#[test]
fn event_ids_separate_source_from_kind() {
    let hlc = DagStore::default().clock().tick();
    let event = |source: &str, kind: &str| DagEvent {
        id: exo_dag::EventId::new(Blake3Hash::ZERO),
        hlc,
        source: source.to_owned(),
        kind: kind.to_owned(),
        payload: Vec::new(),
        parents: Vec::new(),
    };

    assert_ne!(event("a\0b", "c").compute_id(), event("a", "b\0c").compute_id());
}
