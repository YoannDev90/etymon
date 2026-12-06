//! Decoding arbitrary bytes never panics, and a manifest round-trips.

use std::collections::BTreeMap;

use etymon_core::oid::Oid;
use etymon_index::{Entry, Key, Manifest};
use proptest::prelude::*;

proptest! {
    #[test]
    fn arbitrary_bytes_are_not_a_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
        let _ = Manifest::decode(&bytes);
    }

    #[test]
    fn a_manifest_round_trips(
        raw in proptest::collection::vec((0u8..8, 0u8..255, 0u32..4, 0u16..4096), 0..12)
    ) {
        let mut entries = BTreeMap::new();
        for (kind, subject, schema, length) in raw {
            let kind = format!("kind-{kind}");
            let key = Key::new(kind, Oid::from_bytes([subject; 32]), schema).expect("key");
            entries.insert(
                key.clone(),
                Entry {
                    key,
                    oid: Oid::from_bytes([subject; 32]),
                    length: u64::from(length),
                },
            );
        }
        let manifest = Manifest {
            entries: entries.into_values().collect(),
        };
        let encoded = manifest.encode().expect("encode");
        let decoded = Manifest::decode(&encoded).expect("decode");
        prop_assert_eq!(decoded, manifest);
    }
}
