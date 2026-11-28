//! Object database behaviour.

use std::sync::Arc;
use std::thread;

use etymon_core::commit::{Commit, Identity};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_odb::{Error, ObjectDb};

fn ident() -> Identity {
    Identity::new("Ada", "ada@example.com", 1_795_000_000, "+0100").expect("identity")
}

fn db(dir: &tempfile::TempDir) -> ObjectDb {
    ObjectDb::open(dir.path().join("objects"))
}

#[test]
fn roundtrips_every_object_type() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);

    let blob = Object::Blob(b"hello\n".to_vec());
    let blob_oid = db.write_object(&blob).expect("write blob");
    assert!(db.contains(blob_oid));
    assert_eq!(db.read(blob_oid).expect("read blob"), blob);

    let tree = Object::Tree(
        Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"a.txt", blob_oid).expect("entry"),
        ])
        .expect("tree"),
    );
    let tree_oid = db.write_object(&tree).expect("write tree");
    assert_eq!(db.read(tree_oid).expect("read tree"), tree);

    let commit = Object::Commit(Commit {
        tree: tree_oid,
        parents: Vec::new(),
        author: ident(),
        committer: ident(),
        extra: Vec::new(),
        message: b"initial\n".to_vec(),
    });
    let commit_oid = db.write_object(&commit).expect("write commit");
    assert_eq!(db.read(commit_oid).expect("read commit"), commit);

    let tag = Object::Tag(Tag {
        object: commit_oid,
        target_type: ObjectType::Commit,
        name: "v1".into(),
        tagger: Some(ident()),
        extra: Vec::new(),
        message: b"release\n".to_vec(),
    });
    let tag_oid = db.write_object(&tag).expect("write tag");
    assert_eq!(db.read(tag_oid).expect("read tag"), tag);
}

#[test]
fn write_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let blob = Object::Blob(b"same bytes".to_vec());

    let first = db.write_object(&blob).expect("first");
    let second = db.write_object(&blob).expect("second");
    assert_eq!(first, second);
}

#[test]
fn layout_uses_two_character_fanout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(b"fanout".to_vec()))
        .expect("write");

    let hex = oid.to_hex();
    assert_eq!(
        db.path_for(oid),
        dir.path().join("objects").join(&hex[..2]).join(&hex[2..])
    );
}

#[test]
fn missing_object_is_not_found() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    assert!(matches!(
        db.read(Oid::from_bytes([9; 32])),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn detects_content_that_does_not_match_its_identifier() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(b"hello\n".to_vec()))
        .expect("write");

    // Same length, different content, stored under the original name.
    let forged = etymon_core::hash::encode_object(ObjectType::Blob, b"hellp\n");
    std::fs::write(db.path_for(oid), forged).expect("forged write");

    assert!(matches!(db.read(oid), Err(Error::Mismatch(_))));
}

#[test]
fn detects_truncation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(b"hello\n".to_vec()))
        .expect("write");

    let path = db.path_for(oid);
    let mut bytes = std::fs::read(&path).expect("read file");
    bytes.pop();
    std::fs::write(&path, bytes).expect("truncate");

    assert!(matches!(db.read(oid), Err(Error::Corrupt { .. })));
}

#[test]
fn rejects_non_canonical_trees() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);

    let mut payload = vec![0u8];
    payload.extend_from_slice(b"b");
    payload.push(0);
    payload.extend_from_slice(&[1u8; 32]);
    payload.push(0);
    payload.extend_from_slice(b"a");
    payload.push(0);
    payload.extend_from_slice(&[2u8; 32]);

    assert!(matches!(
        db.write_raw(ObjectType::Tree, &payload),
        Err(Error::Core(_))
    ));
}

#[test]
fn concurrent_writers_do_not_corrupt() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(db(&dir));

    let mut handles = Vec::new();
    for _ in 0..8 {
        let db = Arc::clone(&db);
        handles.push(thread::spawn(move || {
            for _ in 0..20 {
                db.write_object(&Object::Blob(vec![7u8; 4096]))
                    .expect("concurrent write");
            }
        }));
    }
    for handle in handles {
        handle.join().expect("join");
    }

    let oid = db
        .write_object(&Object::Blob(vec![7u8; 4096]))
        .expect("write");
    assert_eq!(db.read(oid).expect("read"), Object::Blob(vec![7u8; 4096]));
}

#[test]
fn a_payload_span_points_at_the_bytes_after_the_header() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(b"payload".to_vec()))
        .expect("write");
    let (kind, path, offset, length) = db.payload_span(oid).expect("span");
    assert_eq!(kind, ObjectType::Blob);
    assert_eq!(length, 7);
    let bytes = std::fs::read(path).expect("read");
    assert_eq!(&bytes[offset as usize..], b"payload");
}

#[test]
fn compresses_a_repetitive_blob_and_verifies_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let blob = Object::Blob(vec![b'a'; 64 * 1024]);
    let oid = db.write_object(&blob).expect("write");
    let bytes = std::fs::read(db.path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);
    assert!(bytes.len() < 64 * 1024);
    assert_eq!(db.read(oid).expect("read"), blob);
    assert_eq!(db.read_raw(oid).expect("raw").1, vec![b'a'; 64 * 1024]);
}

#[test]
fn a_compressed_object_has_no_payload_span_and_no_clone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(vec![b'a'; 64 * 1024]))
        .expect("write");
    assert!(matches!(db.payload_span(oid), Err(Error::Compressed(_))));
    let target = dir.path().join("clone");
    assert_eq!(
        db.clone_payload(etymon_storage::CloneMode::Copy, &target, oid)
            .expect("clone"),
        None
    );
    assert!(!target.exists());
}

#[test]
fn a_format_one_database_keeps_the_raw_representation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = ObjectDb::open_with_compression(dir.path().join("objects"), false);
    let oid = db
        .write_object(&Object::Blob(vec![b'a'; 64 * 1024]))
        .expect("write");
    let bytes = std::fs::read(db.path_for(oid)).expect("read file");
    assert_eq!(bytes[0], ObjectType::Blob.as_byte());
    assert_eq!(bytes.len(), 4 + 64 * 1024);
    assert_eq!(
        db.read(oid).expect("read"),
        Object::Blob(vec![b'a'; 64 * 1024])
    );
}

#[test]
fn a_corrupt_compressed_frame_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = db
        .write_object(&Object::Blob(vec![b'a'; 64 * 1024]))
        .expect("write");
    let path = db.path_for(oid);
    let mut bytes = std::fs::read(&path).expect("read file");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&path, bytes).expect("write corrupt");
    assert!(matches!(
        db.read(oid),
        Err(Error::Compression { .. } | Error::Corrupt { .. } | Error::Mismatch(_))
    ));
}
