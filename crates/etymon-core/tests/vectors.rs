//! Golden vectors.
//!
//! Run with `--nocapture` to print the table, then check it in as
//! `tests/vectors/vectors.txt`. A change in encoding fails the test instead of
//! silently altering every repository.

use etymon_core::commit::{Commit, Identity};
use etymon_core::hash::{encode_object, hash_payload};
use etymon_core::object::ObjectType;
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn oid(byte: u8) -> Oid {
    Oid::from_bytes([byte; 32])
}

fn ident() -> Identity {
    Identity::new("Ada", "ada@example.com", 1_795_000_000, "+0100").expect("identity")
}

fn row(name: &str, kind: ObjectType, payload: &[u8]) -> String {
    format!(
        "{name}\t{}\t{}\n",
        hash_payload(kind, payload),
        hex(&encode_object(kind, payload))
    )
}

fn table() -> String {
    let mut out = String::new();
    out.push_str(&row("empty blob", ObjectType::Blob, b""));
    out.push_str(&row("blob hello", ObjectType::Blob, b"hello\n"));

    let empty = Tree::new(Vec::new()).expect("tree");
    out.push_str(&row(
        "empty tree",
        ObjectType::Tree,
        &empty.encode_payload(),
    ));

    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::Executable, b"run.sh", oid(1)).expect("entry"),
        TreeEntry::new(EntryMode::File, b"README.md", oid(2)).expect("entry"),
    ])
    .expect("tree");
    out.push_str(&row(
        "tree two entries",
        ObjectType::Tree,
        &tree.encode_payload(),
    ));

    let nested = Tree::new(vec![
        TreeEntry::new(EntryMode::Tree, b"src", oid(5)).expect("entry"),
        TreeEntry::new(EntryMode::File, b"README.md", oid(2)).expect("entry"),
    ])
    .expect("tree");
    out.push_str(&row(
        "tree with directory",
        ObjectType::Tree,
        &nested.encode_payload(),
    ));

    let root = Commit {
        tree: oid(1),
        parents: Vec::new(),
        author: ident(),
        committer: ident(),
        extra: Vec::new(),
        message: b"initial\n".to_vec(),
    };
    out.push_str(&row(
        "root commit",
        ObjectType::Commit,
        &root.encode_payload().expect("encode"),
    ));

    let merge = Commit {
        parents: vec![oid(2), oid(3)],
        message: b"merge\n".to_vec(),
        ..root.clone()
    };
    out.push_str(&row(
        "merge commit",
        ObjectType::Commit,
        &merge.encode_payload().expect("encode"),
    ));

    let attributed = Commit {
        extra: vec![("x-attribution".into(), "agent-7/model-x".into())],
        ..root.clone()
    };
    out.push_str(&row(
        "commit unknown header",
        ObjectType::Commit,
        &attributed.encode_payload().expect("encode"),
    ));

    let signed = Commit {
        extra: vec![(
            "gpgsig".into(),
            "-----BEGIN PGP SIGNATURE-----\nabc\n-----END PGP SIGNATURE-----".into(),
        )],
        ..root.clone()
    };
    out.push_str(&row(
        "commit multiline header",
        ObjectType::Commit,
        &signed.encode_payload().expect("encode"),
    ));

    let tag = Tag {
        object: oid(4),
        target_type: ObjectType::Commit,
        name: "v1.0".into(),
        tagger: Some(ident()),
        extra: Vec::new(),
        message: b"release\n".to_vec(),
    };
    out.push_str(&row(
        "annotated tag",
        ObjectType::Tag,
        &tag.encode_payload().expect("encode"),
    ));
    out
}

#[test]
fn vectors_are_stable() {
    let table = table();
    print!("BEGIN-VECTORS\n{table}END-VECTORS\n");

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/vectors.txt");
    if let Ok(expected) = std::fs::read_to_string(&path) {
        assert_eq!(expected, table, "encoding changed; see {path:?}");
    }
}
