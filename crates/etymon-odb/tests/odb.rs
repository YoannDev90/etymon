//! Object database behaviour.

use std::sync::Arc;
use std::thread;

use etymon_core::commit::{Commit, Identity};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_core::varint;
use etymon_odb::{Error, MAX_DICTIONARY_SIZE, ObjectDb};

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

#[test]
fn chunking_round_trips_and_exposes_the_manifest() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let payload: Vec<u8> = (0..(4 << 20)).map(|index| (index % 251) as u8).collect();
    let blob = Object::Blob(payload.clone());
    let oid = db.write_object(&blob).expect("write");
    let bytes = std::fs::read(db.path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'C', b'K', 0x01]);
    let chunks = db.chunk_oids(oid).expect("chunks");
    assert!(chunks.len() > 1);
    for chunk in &chunks {
        assert!(db.contains(*chunk));
    }
    assert_eq!(db.read(oid).expect("read"), blob);
    assert!(matches!(db.payload_span(oid), Err(Error::Chunked(_))));
    assert_eq!(
        db.clone_payload(
            etymon_storage::CloneMode::Copy,
            &dir.path().join("clone"),
            oid
        )
        .expect("clone"),
        None
    );
}

#[test]
fn a_format_two_database_compresses_but_does_not_chunk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = ObjectDb::open_with_options(dir.path().join("objects"), true, false);
    let payload = vec![b'a'; 4 << 20];
    let oid = db
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    let bytes = std::fs::read(db.path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);
    assert!(db.chunk_oids(oid).expect("chunks").is_empty());
    assert_eq!(db.read(oid).expect("read"), Object::Blob(payload));
}

#[test]
fn a_dictionary_is_loaded_from_next_to_the_object_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    for index in 0..16 {
        db.write_object(&Object::Blob(
            format!("sample object {index} ").repeat(16).into_bytes(),
        ))
        .expect("sample");
    }
    let (id, dictionary) = db.train_dictionary(1024).expect("train");
    let directory = db.dictionary_dir();
    std::fs::create_dir_all(&directory).expect("dictionary directory");
    std::fs::write(directory.join(format!("{id:08x}.dict")), &dictionary).expect("dictionary");
    std::fs::write(directory.join("current"), format!("{id:08x}\n")).expect("current");
    let reopened = db_after_dictionary(&dir);
    assert_eq!(reopened.dictionary(), Some(dictionary.as_slice()));
    let payload = b"dictionary-compressed object ".repeat(4096);
    let oid = reopened
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    let bytes = std::fs::read(reopened.path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);
    assert_eq!(reopened.read(oid).expect("read"), Object::Blob(payload));
}

fn db_after_dictionary(dir: &tempfile::TempDir) -> ObjectDb {
    ObjectDb::open(dir.path().join("objects"))
}

#[test]
fn an_old_dictionary_still_decodes_after_a_new_one_is_trained() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    for index in 0..16 {
        db.write_object(&Object::Blob(
            format!("sample object {index} ").repeat(16).into_bytes(),
        ))
        .expect("sample");
    }
    let (first_id, first) = db.train_dictionary(1024).expect("first dictionary");
    let directory = db.dictionary_dir();
    std::fs::create_dir_all(&directory).expect("dictionary directory");
    std::fs::write(directory.join(format!("{first_id:08x}.dict")), &first).expect("first");
    std::fs::write(directory.join("current"), format!("{first_id:08x}\n")).expect("current");

    let with_first = db_after_dictionary(&dir);
    let old = with_first
        .write_object(&Object::Blob(
            b"written with the first dictionary ".repeat(512),
        ))
        .expect("old");
    assert!(with_first.read(old).is_ok());

    let (second_id, second) = with_first
        .train_dictionary(2048)
        .expect("second dictionary");
    assert_ne!(first_id, second_id);
    std::fs::write(directory.join(format!("{second_id:08x}.dict")), &second).expect("second");
    std::fs::write(directory.join("current"), format!("{second_id:08x}\n")).expect("current");

    let with_second = db_after_dictionary(&dir);
    assert!(with_second.dictionaries().len() >= 2);
    assert_eq!(
        with_second.read(old).expect("read old"),
        Object::Blob(b"written with the first dictionary ".repeat(512))
    );
    let new = with_second
        .write_object(&Object::Blob(
            b"written with the second dictionary ".repeat(512),
        ))
        .expect("new");
    assert!(with_second.read(new).is_ok());
}

#[test]
fn repack_rewrites_a_raw_object_without_changing_its_oid() {
    let dir = tempfile::tempdir().expect("tempdir");
    let raw = ObjectDb::open_with_compression(dir.path().join("objects"), false);
    let payload = b"repack me ".repeat(8192);
    let oid = raw
        .write_object(&Object::Blob(payload.clone()))
        .expect("write raw");
    assert_ne!(
        &std::fs::read(raw.path_for(oid)).expect("raw file")[..4],
        &[0x00, b'D', b'Z', 0x01]
    );

    let before = raw.stored_bytes().expect("raw size");
    let compressed = ObjectDb::open_with_options(dir.path().join("objects"), true, false);
    assert!(compressed.repack(oid).expect("repack"));
    let after = compressed.stored_bytes().expect("compressed size");
    assert!(after < before);
    assert_eq!(compressed.recount().expect("recount"), after);
    assert_eq!(
        &std::fs::read(compressed.path_for(oid)).expect("compressed file")[..4],
        &[0x00, b'D', b'Z', 0x01]
    );
    assert_eq!(compressed.read(oid).expect("read"), Object::Blob(payload));
    assert!(!compressed.repack(oid).expect("second repack"));
}

#[test]
fn a_missing_or_corrupt_dictionary_stops_a_dictionary_frame() {
    let dir = tempfile::tempdir().expect("tempdir");
    let objects = dir.path().join("objects");
    let db = ObjectDb::open_with_options(&objects, true, true);
    for index in 0..64 {
        db.write_object(&Object::Blob(
            format!("dictionary sample {index}\n")
                .repeat(16)
                .into_bytes(),
        ))
        .expect("sample");
    }
    let (id, dictionary) = db.train_dictionary(2048).expect("train");
    let directory = db.dictionary_dir();
    std::fs::create_dir_all(&directory).expect("dict directory");
    std::fs::write(directory.join(format!("{id:08x}.dict")), &dictionary).expect("dictionary");
    std::fs::write(directory.join("current"), format!("{id:08x}\n")).expect("current");

    let db = ObjectDb::open_with_options(&objects, true, true);
    let payload = b"dictionary sample text ".repeat(4096);
    let oid = db
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    assert_eq!(db.read(oid).expect("read"), Object::Blob(payload));
    assert!(db.used_dictionary_ids().expect("used").contains(&id));
    let path = directory.join(format!("{id:08x}.dict"));
    std::fs::write(&path, b"not a zstd dictionary").expect("corrupt dictionary");
    let fresh = ObjectDb::open_with_options(&objects, true, true);
    assert!(matches!(fresh.read(oid), Err(Error::Compression { .. })));
    std::fs::remove_file(path).expect("remove dictionary");

    let fresh = ObjectDb::open_with_options(&objects, true, true);
    assert!(matches!(fresh.read(oid), Err(Error::Compression { .. })));
}

#[test]
fn a_cyclic_chunk_manifest_is_an_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let oid = Oid::from_bytes([9; 32]);
    let mut manifest = vec![0x00, b'C', b'K', 0x01];
    varint::write(&mut manifest, 100);
    varint::write(&mut manifest, 1);
    manifest.extend_from_slice(oid.as_bytes());
    varint::write(&mut manifest, 100);
    let path = db.path_for(oid);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    std::fs::write(&path, manifest).expect("manifest");

    assert!(matches!(db.read(oid), Err(Error::Chunking { .. })));
}

#[test]
fn a_dictionary_larger_than_the_limit_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    assert!(db.train_dictionary(MAX_DICTIONARY_SIZE + 1).is_err());

    let directory = db.dictionary_dir();
    std::fs::create_dir_all(&directory).expect("directory");
    std::fs::write(
        directory.join("huge.dict"),
        vec![0u8; MAX_DICTIONARY_SIZE + 1],
    )
    .expect("huge dictionary");
    let reopened = db_after_dictionary(&dir);
    assert!(reopened.dictionary().is_none());
}

#[test]
fn stored_bytes_counter_tracks_writes_and_removals() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let first = db
        .write_object(&Object::Blob(b"first object".to_vec()))
        .expect("first");
    let second = db
        .write_object(&Object::Blob(b"second object".to_vec()))
        .expect("second");

    let after_writes = db.stored_bytes().expect("size");
    assert!(after_writes > 0);
    assert_eq!(db.recount().expect("recount"), after_writes);

    assert!(db.remove(second).expect("remove"));
    let after_remove = db.stored_bytes().expect("size");
    assert!(after_remove < after_writes);
    assert_eq!(db.recount().expect("recount"), after_remove);
    assert!(db.contains(first));
}

#[test]
fn removing_without_a_counter_does_not_poison_the_next_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let kept = db
        .write_object(&Object::Blob(b"kept object".to_vec()))
        .expect("kept");
    let removed = db
        .write_object(&Object::Blob(b"removed object".to_vec()))
        .expect("removed");
    assert!(db.remove(removed).expect("remove"));

    let size = db.stored_bytes().expect("size");
    assert!(size > 0);
    assert_eq!(db.recount().expect("recount"), size);
    assert!(db.contains(kept));
}

#[test]
fn a_missing_counter_is_rebuilt_from_the_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    db.write_object(&Object::Blob(b"some bytes".to_vec()))
        .expect("write");
    let expected = db.recount().expect("recount");
    std::fs::remove_file(dir.path().join("store-bytes")).expect("remove counter");
    assert_eq!(db.stored_bytes().expect("size"), expected);
}

#[test]
fn a_bundle_holds_objects_and_reads_them_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(64 * 1024 * 1024).expect("batch");
    let blobs: Vec<Object> = (0..64)
        .map(|index| Object::Blob(format!("object number {index}\n").into_bytes()))
        .collect();
    let mut oids = Vec::new();
    for blob in &blobs {
        oids.push(
            db.write_bundle(
                &mut batch,
                blob.kind(),
                &blob.encode_payload().expect("payload"),
            )
            .expect("write"),
        );
    }
    let finished = db.finish_bundle(batch).expect("finish");
    assert!(finished.bytes > 0);
    assert_eq!(finished.deltas, 0);

    for (blob, oid) in blobs.iter().zip(&oids) {
        assert!(db.contains(*oid), "contains {oid}");
        assert_eq!(&db.read(*oid).expect("read"), blob);
        assert!(
            !db.path_for(*oid).exists(),
            "a bundled object is not a loose file"
        );
    }
    let listed = db.oids().expect("oids");
    for oid in &oids {
        assert!(listed.contains(oid), "oids lists {oid}");
    }
    // The counter covers the data file and its index, both of which are store bytes.
    assert!(db.stored_bytes().expect("counted") >= finished.bytes);
}

#[test]
fn a_bundled_object_survives_a_new_handle() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let blob = Object::Blob(b"read me from a fresh handle\n".to_vec());
    let oid = db
        .write_bundle(
            &mut batch,
            blob.kind(),
            &blob.encode_payload().expect("payload"),
        )
        .expect("write");
    db.finish_bundle(batch).expect("finish");

    let reopened = ObjectDb::open(dir.path().join("objects"));
    assert_eq!(reopened.read(oid).expect("read"), blob);
}

#[test]
fn a_delta_entry_reads_back_and_names_its_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);

    let base_payload = b"fn main() {\n    println!(\"one\");\n}\n".repeat(40);
    let base = Object::Blob(base_payload.clone());
    let mut target_payload = base_payload.clone();
    target_payload[60..63].copy_from_slice(b"two");
    let target = Object::Blob(target_payload.clone());

    let mut batch = db.bundle_batch(64 * 1024 * 1024).expect("batch");
    let base_oid = db
        .write_bundle(
            &mut batch,
            base.kind(),
            &base.encode_payload().expect("payload"),
        )
        .expect("base");
    let delta_oid = db
        .write_bundle_delta(
            &mut batch,
            target.kind(),
            &target_payload,
            base_oid,
            &base_payload,
        )
        .expect("delta")
        .expect("a repeated file deltas");
    let finished = db.finish_bundle(batch).expect("finish");
    assert_eq!(finished.deltas, 1);

    assert_eq!(db.read(delta_oid).expect("read target"), target);
    assert_eq!(db.read(base_oid).expect("read base"), base);
    assert!(db.stored_bytes().expect("counted") < (base_payload.len() * 2) as u64);
}

#[test]
fn a_delta_chain_reads_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(64 * 1024 * 1024).expect("batch");

    // A base and three versions, each a small edit of the one before it. The
    // payload is large enough that a delta against it is itself compressed, and
    // the last version is three links from the object that holds its content.
    // Text that does not compress well, so the delta is what wins.
    let mut payload = Vec::new();
    for line in 0..4000u64 {
        payload.extend_from_slice(
            format!("let value_{line} = {};\n", line.wrapping_mul(2654435761)).as_bytes(),
        );
    }
    let base_oid = db
        .write_bundle(&mut batch, ObjectType::Blob, &payload)
        .expect("base");
    let mut previous = base_oid;
    let mut previous_payload = payload.clone();
    let mut versions = Vec::new();
    for version in 0..3u8 {
        let mut next = previous_payload.clone();
        next.extend_from_slice(format!("version {version}\n").as_bytes());
        let oid = db
            .write_bundle_delta(
                &mut batch,
                ObjectType::Blob,
                &next,
                previous,
                &previous_payload,
            )
            .expect("delta")
            .expect("a version of a file deltas");
        versions.push((oid, next.clone()));
        previous = oid;
        previous_payload = next;
    }
    let finished = db.finish_bundle(batch).expect("finish");
    assert_eq!(finished.deltas, 3);

    assert_eq!(
        db.read(base_oid).expect("read base"),
        Object::Blob(payload.clone())
    );
    for (oid, payload) in versions {
        assert_eq!(db.read(oid).expect("read version"), Object::Blob(payload));
    }
}

/// A rewrite plans on a length that belongs to the object and not to the
/// store, so every representation has to declare the same one: a loose file, a
/// whole bundle entry, a chunk manifest, and a delta that names the length it
/// produces.
#[test]
fn logical_size_does_not_depend_on_the_representation() {
    fn encoded_len(payload: usize) -> u64 {
        let mut rest = payload;
        let mut width = 1;
        while rest >= 0x80 {
            rest >>= 7;
            width += 1;
        }
        (1 + width + payload) as u64
    }

    let loose_dir = tempfile::tempdir().expect("tempdir");
    let loose = db(&loose_dir);
    let small = Object::Blob(b"tiny\n".to_vec());
    let repeated = Object::Blob(b"fn main() {\n    println!(\"one\");\n}\n".repeat(40));
    let chunked = Object::Blob((0..(2 << 20)).map(|index| (index % 251) as u8).collect());
    for object in [&small, &repeated, &chunked] {
        let oid = loose.write_object(object).expect("write");
        let payload = object.encode_payload().expect("payload");
        assert_eq!(
            loose.logical_size(oid).expect("loose size"),
            encoded_len(payload.len()),
            "a loose object of {} bytes",
            payload.len()
        );
    }

    let bundle_dir = tempfile::tempdir().expect("tempdir");
    let bundled = db(&bundle_dir);
    let mut batch = bundled.bundle_batch(64 * 1024 * 1024).expect("batch");
    let base_payload = repeated.encode_payload().expect("payload");
    let base = bundled
        .write_bundle(&mut batch, repeated.kind(), &base_payload)
        .expect("base");
    let mut next = base_payload.clone();
    next[60..63].copy_from_slice(b"two");
    let delta = bundled
        .write_bundle_delta(&mut batch, repeated.kind(), &next, base, &base_payload)
        .expect("delta")
        .expect("a version of a file deltas");
    let small_payload = small.encode_payload().expect("payload");
    let whole_small = bundled
        .write_bundle(&mut batch, small.kind(), &small_payload)
        .expect("small");
    let chunked_payload = chunked.encode_payload().expect("payload");
    let manifest = bundled
        .write_bundle(&mut batch, chunked.kind(), &chunked_payload)
        .expect("chunked");
    assert_eq!(bundled.finish_bundle(batch).expect("finish").deltas, 1);

    assert_eq!(
        bundled.logical_size(base).expect("bundled size"),
        encoded_len(base_payload.len())
    );
    assert_eq!(
        bundled.logical_size(delta).expect("delta size"),
        encoded_len(next.len()),
        "a delta declares the length it produces"
    );
    assert_eq!(
        bundled.logical_size(whole_small).expect("small size"),
        encoded_len(small_payload.len())
    );
    assert_eq!(
        bundled.logical_size(manifest).expect("manifest size"),
        encoded_len(chunked_payload.len())
    );
}

#[test]
fn a_delta_that_does_not_pay_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let base_payload = b"completely unrelated bytes on one side".to_vec();
    let target = b"and entirely different bytes on the other side".to_vec();
    let base = Object::Blob(base_payload.clone());
    let base_oid = db
        .write_bundle(&mut batch, base.kind(), &base_payload)
        .expect("base");
    let outcome = db
        .write_bundle_delta(
            &mut batch,
            ObjectType::Blob,
            &target,
            base_oid,
            &base_payload,
        )
        .expect("delta");
    assert!(
        outcome.is_none(),
        "an unrelated target should be stored whole"
    );
    db.finish_bundle(batch).expect("finish");
}

/// The `.idx` file of the only bundle in `dir`.
fn bundle_index(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::read_dir(dir.join("objects/bundles"))
        .expect("bundles")
        .flatten()
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("idx"))
        .expect("an index")
}

#[test]
fn a_damaged_index_checksum_is_reported_by_verify_bundles() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let blob = Object::Blob(b"index me\n".to_vec());
    let oid = db
        .write_bundle(
            &mut batch,
            blob.kind(),
            &blob.encode_payload().expect("payload"),
        )
        .expect("write");
    db.finish_bundle(batch).expect("finish");

    let index = bundle_index(dir.path());
    let mut bytes = std::fs::read(&index).expect("read index");
    let last = bytes.len() - 1;
    bytes[last] ^= 0xff;
    std::fs::write(&index, &bytes).expect("damage index");

    // Opening an index no longer hashes it: a command that reads two objects
    // must not pay for the two hundred thousand it does not read. The object is
    // still readable, because the entry is intact, and `fsck` is what reports
    // the sum.
    let reopened = ObjectDb::open(dir.path().join("objects"));
    assert_eq!(reopened.read(oid).expect("the entry is intact"), blob);
    let error = reopened
        .verify_bundles()
        .expect_err("a damaged checksum is reported");
    assert!(matches!(error, Error::BundleFormat { .. }), "{error}");
}

#[test]
fn opening_an_index_keeps_its_verdict_beside_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let blob = Object::Blob(b"walk me once\n".to_vec());
    let oid = db
        .write_bundle(
            &mut batch,
            blob.kind(),
            &blob.encode_payload().expect("payload"),
        )
        .expect("write");
    db.finish_bundle(batch).expect("finish");

    let reopened = ObjectDb::open(dir.path().join("objects"));
    assert_eq!(reopened.read(oid).expect("read"), blob);
    let verdicts = std::fs::read_dir(dir.path().join("bundle-verdicts"))
        .expect("the verdict directory")
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("ok"))
        .count();
    assert_eq!(
        verdicts, 1,
        "an opened index leaves its verdict so the next command does not walk it"
    );
}

#[test]
fn an_index_out_of_order_is_refused_at_open() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let mut oids = Vec::new();
    for body in [&b"one\n"[..], b"two\n", b"three\n"] {
        let blob = Object::Blob(body.to_vec());
        oids.push(
            db.write_bundle(
                &mut batch,
                blob.kind(),
                &blob.encode_payload().expect("payload"),
            )
            .expect("write"),
        );
    }
    db.finish_bundle(batch).expect("finish");

    // Swapping two entries keeps the length and the checksum is not read at
    // open, so only the order check can catch it — and it must, because a
    // binary search over an unsorted index answers wrongly and silently.
    let index = bundle_index(dir.path());
    let mut bytes = std::fs::read(&index).expect("read index");
    let first = 16;
    let second = 16 + 78;
    for offset in 0..78 {
        bytes.swap(first + offset, second + offset);
    }
    std::fs::write(&index, &bytes).expect("reorder index");
    // The verdict of the walk is a cache keyed by the file's identity; this
    // test is about the walk, so it starts without one.
    let _ = std::fs::remove_dir_all(dir.path().join("bundle-verdicts"));

    let reopened = ObjectDb::open(dir.path().join("objects"));
    let error = reopened
        .read(oids[0])
        .expect_err("an index out of order is refused");
    assert!(matches!(error, Error::BundleFormat { .. }), "{error}");
}

#[test]
fn a_damaged_entry_is_refused_when_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let blob = Object::Blob(b"point me somewhere else\n".to_vec());
    let oid = db
        .write_bundle(
            &mut batch,
            blob.kind(),
            &blob.encode_payload().expect("payload"),
        )
        .expect("write");
    db.finish_bundle(batch).expect("finish");

    let index = bundle_index(dir.path());
    let mut bytes = std::fs::read(&index).expect("read index");
    // The offset of the only entry, pushed past the end of the data file.
    bytes[16 + 32..16 + 40].copy_from_slice(&u64::MAX.to_le_bytes());
    std::fs::write(&index, &bytes).expect("damage index");

    let reopened = ObjectDb::open(dir.path().join("objects"));
    let error = reopened.read(oid).expect_err("a bad offset cannot read");
    assert!(
        matches!(error, Error::BundleFormat { .. } | Error::Io(_)),
        "{error}"
    );
}

#[test]
fn loose_and_bundled_objects_live_side_by_side() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = db(&dir);
    let loose = Object::Blob(b"written the old way\n".to_vec());
    let loose_oid = db.write_object(&loose).expect("loose");

    let mut batch = db.bundle_batch(1 << 20).expect("batch");
    let bundled = Object::Blob(b"written the new way\n".to_vec());
    let bundled_oid = db
        .write_bundle(
            &mut batch,
            bundled.kind(),
            &bundled.encode_payload().expect("payload"),
        )
        .expect("bundled");
    db.finish_bundle(batch).expect("finish");

    assert_eq!(db.read(loose_oid).expect("loose"), loose);
    assert_eq!(db.read(bundled_oid).expect("bundled"), bundled);
    assert!(db.path_for(loose_oid).is_file());
    assert!(!db.path_for(bundled_oid).exists());
}
