//! Property coverage for the canonical parsers.

use etymon_core::commit::Commit;
use etymon_core::hash::decode_object;
use etymon_core::header::HeaderBlock;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use proptest::prelude::*;

proptest! {
    #[test]
    fn every_parser_rejects_or_accepts_arbitrary_bytes_without_panicking(
        bytes in prop::collection::vec(any::<u8>(), 0..4096)
    ) {
        let _ = HeaderBlock::parse(&bytes);
        let _ = decode_object(&bytes);
        for kind in [ObjectType::Blob, ObjectType::Tree, ObjectType::Commit, ObjectType::Tag] {
            let _ = Object::decode(kind, &bytes);
        }
        let _ = Tree::decode_payload(&bytes);
        let _ = Commit::decode_payload(&bytes);
        let _ = Tag::decode_payload(&bytes);
        let _ = etymon_core::varint::read(&bytes);
    }

    #[test]
    fn oid_hex_roundtrips(bytes in prop::array::uniform32(any::<u8>())) {
        let oid = Oid::from_bytes(bytes);
        prop_assert_eq!(Oid::from_hex(&oid.to_hex()).expect("hex"), oid);
    }

    #[test]
    fn tree_roundtrips(
        names in prop::collection::btree_set("[a-z][a-z0-9_-]{0,30}", 0..32),
        modes in prop::collection::vec(0u8..5, 1..32),
        oids in prop::collection::vec(prop::array::uniform32(any::<u8>()), 1..32),
    ) {
        let mut entries = Vec::new();
        for (index, name) in names.into_iter().enumerate() {
            let mode = EntryMode::from_byte(modes[index % modes.len().max(1)])?;
            let oid = Oid::from_bytes(oids[index % oids.len().max(1)]);
            entries.push(TreeEntry::new(mode, name.into_bytes(), oid)?);
        }
        let tree = Tree::new(entries)?;
        let decoded = Tree::decode_payload(&tree.encode_payload())?;
        prop_assert_eq!(decoded, tree);
    }

    #[test]
    fn header_roundtrips(
        key in "[a-z][a-z0-9-]{0,20}",
        lines in prop::collection::vec("[!-~]{1,40}", 1..4),
    ) {
        let value = lines.join("\n");
        prop_assume!(!value.split('\n').any(|line| line.ends_with(' ')));
        let mut block = HeaderBlock::new();
        block.push(key, value).expect("valid header");
        let encoded = block.encode();
        let (decoded, rest) = HeaderBlock::parse(&encoded).expect("parse");
        prop_assert!(rest.is_empty());
        prop_assert_eq!(decoded, block);
    }
}
