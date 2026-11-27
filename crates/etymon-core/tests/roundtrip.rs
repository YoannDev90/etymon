//! Round-trip and rejection tests for the object encoders.

use etymon_core::commit::{Commit, Identity};
use etymon_core::error::Error;
use etymon_core::hash::{encode_object, hash_payload, verify_object};
use etymon_core::header::HeaderBlock;
use etymon_core::object::ObjectType;
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};

fn oid(byte: u8) -> Oid {
    Oid::from_bytes([byte; 32])
}

fn ident() -> Identity {
    Identity::new("Ada", "ada@example.com", 1_795_000_000, "+0100").expect("identity")
}

fn entry_bytes(mode: u8, name: &[u8], id: Oid) -> Vec<u8> {
    let mut v = vec![mode];
    v.extend_from_slice(name);
    v.push(0);
    v.extend_from_slice(id.as_bytes());
    v
}

fn sample_commit() -> Commit {
    Commit {
        tree: oid(1),
        parents: vec![oid(2), oid(3)],
        author: ident(),
        committer: ident(),
        extra: Vec::new(),
        message: b"subject\n\nbody\n".to_vec(),
    }
}

#[test]
fn oid_hex_roundtrip() {
    let id = oid(0xab);
    let hex = id.to_hex();
    assert_eq!(hex.len(), 64);
    assert_eq!(Oid::from_hex(&hex).expect("parse"), id);
    assert_eq!(id.short(), "abababababababab");
}

#[test]
fn hash_depends_on_type_and_length() {
    assert_ne!(
        hash_payload(ObjectType::Blob, b"x"),
        hash_payload(ObjectType::Tree, b"x")
    );
    assert_ne!(
        hash_payload(ObjectType::Blob, b""),
        hash_payload(ObjectType::Blob, b"\0")
    );
}

#[test]
fn empty_tree_has_empty_payload() {
    let tree = Tree::new(Vec::new()).expect("tree");
    assert!(tree.is_empty());
    assert!(tree.encode_payload().is_empty());
    assert_eq!(Tree::decode_payload(&[]).expect("decode"), tree);
}

#[test]
fn tree_sorts_and_roundtrips() {
    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::File, b"b.txt", oid(2)).expect("entry"),
        TreeEntry::new(EntryMode::Executable, b"a.sh", oid(1)).expect("entry"),
    ])
    .expect("tree");

    let names: Vec<&[u8]> = tree.entries().iter().map(|e| e.name.as_slice()).collect();
    assert_eq!(names, vec![b"a.sh".as_slice(), b"b.txt".as_slice()]);

    let payload = tree.encode_payload();
    assert_eq!(Tree::decode_payload(&payload).expect("decode"), tree);
}

#[test]
fn tree_orders_names_as_unsigned_bytes() {
    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::File, b"foo.bar", oid(1)).expect("entry"),
        TreeEntry::new(EntryMode::File, b"foo", oid(2)).expect("entry"),
    ])
    .expect("tree");

    let names: Vec<&[u8]> = tree.entries().iter().map(|e| e.name.as_slice()).collect();
    assert_eq!(names, vec![b"foo".as_slice(), b"foo.bar".as_slice()]);
}

#[test]
fn tree_rejects_duplicate_names() {
    let entries = vec![
        TreeEntry::new(EntryMode::File, b"same", oid(1)).expect("entry"),
        TreeEntry::new(EntryMode::File, b"same", oid(2)).expect("entry"),
    ];
    assert!(matches!(Tree::new(entries), Err(Error::DuplicateEntry(_))));
}

#[test]
fn tree_rejects_unsorted_payload() {
    let mut payload = entry_bytes(0, b"b", oid(2));
    payload.extend(entry_bytes(0, b"a", oid(1)));
    assert!(matches!(
        Tree::decode_payload(&payload),
        Err(Error::UnsortedTree(_, _))
    ));
}

#[test]
fn tree_rejects_bad_names() {
    for name in [
        b"".to_vec(),
        b"a/b".to_vec(),
        b".".to_vec(),
        b"..".to_vec(),
        b"nul\0inside".to_vec(),
        vec![b'x'; 256],
    ] {
        assert!(
            matches!(
                TreeEntry::new(EntryMode::File, name.clone(), oid(1)),
                Err(Error::InvalidName(_))
            ),
            "accepted {name:?}"
        );
    }
}

#[test]
fn commit_roundtrip() {
    let commit = sample_commit();
    let payload = commit.encode_payload().expect("encode");
    assert_eq!(Commit::decode_payload(&payload).expect("decode"), commit);
}

#[test]
fn commit_preserves_unknown_headers() {
    let mut commit = sample_commit();
    commit
        .extra
        .push(("x-attribution".into(), "agent-7/model-x".into()));

    let payload = commit.encode_payload().expect("encode");
    let decoded = Commit::decode_payload(&payload).expect("decode");
    assert_eq!(decoded.extra, commit.extra);
    assert_eq!(decoded, commit);
}

#[test]
fn commit_preserves_multiline_values() {
    let mut commit = sample_commit();
    commit.extra.push((
        "gpgsig".into(),
        "-----BEGIN PGP SIGNATURE-----\nabc\n-----END PGP SIGNATURE-----".into(),
    ));

    let payload = commit.encode_payload().expect("encode");
    let decoded = Commit::decode_payload(&payload).expect("decode");
    assert_eq!(decoded.extra[0].1, commit.extra[0].1);
}

#[test]
fn commit_rejects_duplicate_tree_header() {
    let mut commit = sample_commit();
    commit.extra.push(("tree".into(), oid(9).to_hex()));
    assert!(matches!(
        commit.encode_payload(),
        Err(Error::DuplicateHeader(_))
    ));
}

#[test]
fn commit_requires_tree_author_and_committer() {
    let payload = b"author: Ada <ada@example.com> 1 +0100\n\nmsg".to_vec();
    assert!(matches!(
        Commit::decode_payload(&payload),
        Err(Error::MissingHeader("tree"))
    ));
}

#[test]
fn tag_roundtrip() {
    let tag = Tag {
        object: oid(4),
        target_type: ObjectType::Commit,
        name: "v1.0".into(),
        tagger: Some(ident()),
        extra: vec![("x-note".into(), "kept".into())],
        message: b"release\n".to_vec(),
    };
    let payload = tag.encode_payload().expect("encode");
    assert_eq!(Tag::decode_payload(&payload).expect("decode"), tag);
}

#[test]
fn verify_object_roundtrip() {
    let stored = encode_object(ObjectType::Blob, b"hello\n");
    let (kind, id) = verify_object(&stored).expect("verify");
    assert_eq!(kind, ObjectType::Blob);
    assert_eq!(id, hash_payload(ObjectType::Blob, b"hello\n"));
}

#[test]
fn verify_object_rejects_length_mismatch() {
    let mut stored = encode_object(ObjectType::Blob, b"hello\n");
    stored.pop();
    assert!(matches!(
        verify_object(&stored),
        Err(Error::LengthMismatch { .. })
    ));
}

#[test]
fn verify_object_rejects_unknown_type() {
    assert!(matches!(
        verify_object(&[9, 0]),
        Err(Error::UnknownObjectType(9))
    ));
}

#[test]
fn identity_roundtrip() {
    let identity = ident();
    assert_eq!(
        Identity::parse(&identity.encode()).expect("parse"),
        identity
    );
}

#[test]
fn header_rejects_non_canonical_lines() {
    assert!(matches!(
        HeaderBlock::parse(b"Bad_Key: value\n\n"),
        Err(Error::InvalidHeaderKey(_))
    ));
    assert!(matches!(
        HeaderBlock::parse(b"key: value \n\n"),
        Err(Error::MalformedHeader(_))
    ));
    assert!(matches!(
        HeaderBlock::parse(b"key: value\r\n\n"),
        Err(Error::CarriageReturn)
    ));
}

#[test]
fn header_roundtrip_with_continuations() {
    let mut block = HeaderBlock::new();
    block.push("a", "one\ntwo").expect("push");
    block.push("b", "three").expect("push");

    let encoded = block.encode();
    assert_eq!(encoded, b"a: one\n two\nb: three\n");

    let (parsed, body) = HeaderBlock::parse(&encoded).expect("parse");
    assert!(body.is_empty());
    assert_eq!(parsed, block);
}

#[test]
fn identity_rejects_names_that_would_not_round_trip() {
    assert!(Identity::new("Ada ", "ada@example.com", 0, "+0000").is_err());
    assert!(Identity::new("Ada", "ada@example.com ", 0, "+0000").is_err());
    assert!(Identity::new("Ada\r", "ada@example.com", 0, "+0000").is_err());
    assert!(Identity::new("Ada", "ada@example.com\r", 0, "+0000").is_err());
}

#[test]
fn header_rejects_values_that_cannot_round_trip() {
    let mut block = HeaderBlock::new();
    assert!(block.push("key", "value ").is_err());
    assert!(block.push("key", "one\ntwo ").is_err());
    assert!(block.push("key", "\nvalue").is_err());
    assert!(block.push("key", "value\r").is_err());
}
