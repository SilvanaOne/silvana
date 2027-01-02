use indexed_merkle_map::{
    Field, Hash, IndexedMerkleMap, InsertWitness, Leaf, MerkleProof, ProvableIndexedMerkleMap as Provable,
};

fn number(value: u32) -> Field {
    Field::from_u32(value)
}

/// A map with the keys 10 and 30, and the honest witness for the key 20
fn witness() -> InsertWitness {
    let mut map = IndexedMerkleMap::new(5);
    map.insert(number(10), number(100)).unwrap();
    map.insert(number(30), number(300)).unwrap();
    let witness = map.insert_and_generate_witness(number(20), number(200), true).unwrap().unwrap();
    assert!(Provable::insert(&witness).is_ok());
    witness
}

/// The witness with another path for the new leaf and the new root that belongs to this path
fn with_path(witness: &InsertWitness, path: MerkleProof) -> InsertWitness {
    let root = Provable::compute_root(witness.new_leaf.hash(), &path);
    let mut changed = witness.clone();
    changed.new_root = Provable::combine_root_with_length(&root, witness.tree_length + 1);
    changed.new_leaf_proof_after = path;
    changed
}

#[test]
fn every_changed_sibling_is_refused() {
    let witness = witness();
    for level in 0..witness.new_leaf_proof_after.siblings.len() {
        for other in [Hash::zero(), Hash::from_bytes([7; 32])] {
            let mut path = witness.new_leaf_proof_after.clone();
            if path.siblings[level] == other {
                continue;
            }
            path.siblings[level] = other;
            assert!(Provable::insert(&with_path(&witness, path)).is_err(), "level {level}");
        }
    }
}

#[test]
fn another_value_for_a_present_key_is_refused() {
    let witness = witness();
    let mut path = witness.new_leaf_proof_after.clone();
    // The new leaf has the index 3, its neighbour is the leaf of the key 30.
    assert_eq!(path.siblings[0], Leaf::new(number(30), number(300), Field::zero(), 2).hash());
    path.siblings[0] = Leaf::new(number(30), number(999), Field::zero(), 2).hash();
    assert!(Provable::insert(&with_path(&witness, path)).is_err());
}

#[test]
fn a_new_root_without_the_changed_low_leaf_is_refused() {
    let mut map = IndexedMerkleMap::new(5);
    map.insert(number(10), number(100)).unwrap();
    map.insert(number(30), number(300)).unwrap();
    // The path before the low leaf changes: with it the key 10 still points to 30, and 20 could be proven missing.
    let low = map.get_membership_proof(&number(10)).unwrap();
    let witness = map.insert_and_generate_witness(number(20), number(200), true).unwrap().unwrap();
    let mut path = witness.new_leaf_proof_after.clone();
    path.siblings[1] = Provable::compute_root(
        low.leaf.hash(),
        &MerkleProof { siblings: low.merkle_proof.siblings[..1].to_vec(), path_indices: low.merkle_proof.path_indices[..1].to_vec() },
    );
    assert_ne!(path.siblings[1], witness.new_leaf_proof_after.siblings[1]);
    assert!(Provable::insert(&with_path(&witness, path)).is_err());
}

#[test]
fn paths_of_another_length_are_refused() {
    let witness = witness();
    let honest = &witness.new_leaf_proof_after;
    let mut longer = honest.clone();
    longer.siblings.push(Hash::zero());
    longer.path_indices.push(false);
    let mut shorter = honest.clone();
    shorter.siblings.pop();
    shorter.path_indices.pop();
    let mut more_bits = honest.clone();
    more_bits.path_indices.push(false);
    let mut many_bits = honest.clone();
    many_bits.path_indices.resize(80, false);
    let mut more_siblings = honest.clone();
    more_siblings.siblings.push(Hash::zero());
    for path in [longer, shorter, more_bits, many_bits, more_siblings] {
        assert!(Provable::insert(&with_path(&witness, path)).is_err());
    }
    let mut low = witness.clone();
    low.low_leaf_proof_before.path_indices.resize(80, false);
    assert!(Provable::insert(&low).is_err());
}

#[test]
fn paths_longer_than_any_map_are_refused() {
    let mut witness = witness();
    for path in [
        &mut witness.non_membership_proof.merkle_proof,
        &mut witness.low_leaf_proof_before,
        &mut witness.new_leaf_proof_after,
    ] {
        path.siblings.resize(80, Hash::zero());
        path.path_indices.resize(80, true);
    }
    assert!(Provable::insert(&witness).is_err());
}

#[test]
fn honest_witnesses_are_accepted_until_the_map_is_full() {
    for height in 2..=8 {
        let mut map = IndexedMerkleMap::new(height);
        for step in 1..1u32 << (height - 1) {
            // 73 has no common factor with 256, so the keys are all different and in mixed order.
            let key = number((step * 73) % 256 + 1);
            let witness = map.insert_and_generate_witness(key, number(step), true).unwrap().unwrap();
            assert!(Provable::insert(&witness).is_ok(), "height {height}, step {step}");
        }
    }
    let mut map = IndexedMerkleMap::new(32);
    for step in 1..40 {
        let witness = map.insert_and_generate_witness(number(step * 73 % 41), number(step), true).unwrap().unwrap();
        assert!(Provable::insert(&witness).is_ok(), "height 32, step {step}");
    }
}
