//! Roots, proofs and stored bytes must stay the same: other programs and proofs depend on them.

#[path = "../../../testing/golden.rs"]
mod golden;

use golden::{Golden, TestResult};
use indexed_merkle_map::types::{hash_pair, sha256_hash};
use indexed_merkle_map::{Field, IndexedMerkleMap, Leaf};

fn field(label: &str) -> Field {
    Field::from_bytes(sha256_hash(label.as_bytes()).to_bytes())
}

#[test]
fn values_of_the_map_are_unchanged() -> TestResult {
    let mut golden = Golden::default();

    golden.bytes("hash/sha256", sha256_hash(b"silvana").as_bytes())?;
    golden.bytes(
        "hash/pair",
        hash_pair(&sha256_hash(b"left"), &sha256_hash(b"right")).as_bytes(),
    )?;
    for number in [0u32, 1, 255, 256, u32::MAX] {
        golden.bytes(
            format!("field/from_u32/{number}"),
            Field::from_u32(number).as_bytes(),
        )?;
    }
    for number in [0u64, 1, 1 << 32, u64::MAX] {
        golden.bytes(
            format!("field/from_u64/{number}"),
            Field::from_u64(number).as_bytes(),
        )?;
    }
    for number in [0u128, 1, 1 << 64, u128::MAX] {
        golden.bytes(
            format!("field/from_u128/{number}"),
            Field::from_u128(number).as_bytes(),
        )?;
    }
    golden.text("field/text/small", Field::from_u32(2748))?;
    golden.text("field/text/large", field("text"))?;
    let leaf = Leaf::new(
        Field::from_u32(100),
        field("value"),
        Field::from_u32(300),
        5,
    );
    golden.bytes("leaf/hash", leaf.hash().as_bytes())?;
    golden.bytes("leaf/stored", &borsh::to_vec(&leaf)?)?;

    for height in [1usize, 2, 10, 20, 32] {
        golden.bytes(
            format!("height_{height:02}/empty/root"),
            IndexedMerkleMap::new(height).root().as_bytes(),
        )?;
    }

    for height in [10usize, 32] {
        let name = |what: &str| format!("height_{height:02}/{what}");
        let mut map = IndexedMerkleMap::new(height);

        for i in 0..40u32 {
            // Small numbers, large numbers and keys next to each other.
            let key = match i % 4 {
                0 => Field::from_u32(1000 - i),
                1 => Field::from_u32(i),
                _ => field(&format!("key {i}")),
            };
            let value = field(&format!("value {i}"));
            let witness = map
                .insert_and_generate_witness(key, value, true)?
                .ok_or("the insert gave no witness")?;
            IndexedMerkleMap::verify_insert(&witness)?;
            golden.bytes(name(&format!("insert_{i:02}/root")), map.root().as_bytes())?;
            if i % 13 == 0 {
                golden.bytes(
                    name(&format!("insert_{i:02}/witness")),
                    &borsh::to_vec(&witness)?,
                )?;
            }
        }

        let key = field("key 7");
        let witness = map
            .update_and_generate_witness(key, field("new value 7"), true)?
            .ok_or("the update gave no witness")?;
        IndexedMerkleMap::verify_update(&witness)?;
        golden.bytes(name("update/root"), map.root().as_bytes())?;
        golden.bytes(name("update/witness"), &borsh::to_vec(&witness)?)?;

        let old = map
            .set(field("key 10"), Field::zero())?
            .ok_or("key 10 was not in the map")?;
        golden.bytes(name("set/old_value"), old.as_bytes())?;
        golden.bytes(name("set/root"), map.root().as_bytes())?;

        for (what, key) in [("small", Field::from_u32(988)), ("large", field("key 7"))] {
            let proof = map
                .get_membership_proof(&key)
                .ok_or("no membership proof")?;
            let value = map.get_option(&key).ok_or("the key has no value")?;
            assert!(IndexedMerkleMap::verify_membership_proof(
                &map.root(),
                &proof,
                &key,
                &value,
                map.length()
            ));
            golden.bytes(
                name(&format!("member_{what}/proof")),
                &borsh::to_vec(&proof)?,
            )?;
        }
        for (what, key) in [("small", Field::from_u32(2)), ("large", field("not a key"))] {
            let proof = map
                .get_non_membership_proof(&key)
                .ok_or("no non-membership proof")?;
            assert!(IndexedMerkleMap::verify_non_membership_proof(
                &map.root(),
                &proof,
                &key,
                map.length()
            ));
            golden.bytes(
                name(&format!("not_member_{what}/proof")),
                &borsh::to_vec(&proof)?,
            )?;
        }

        let stored = borsh::to_vec(&map)?;
        golden.text(name("map/stored_length"), stored.len())?;
        golden.bytes(name("map/stored_sha256"), sha256_hash(&stored).as_bytes())?;
        let read: IndexedMerkleMap = borsh::from_slice(&stored)?;
        assert_eq!(read.root(), map.root());
        golden.text(name("length"), map.length())?;
    }

    golden.check("map.txt")
}
