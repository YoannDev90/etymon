//! Repository creation and opening.

use etymon_core::object::Object;
use etymon_repo::{Error, FORMAT_VERSION, Repo};

#[test]
fn init_creates_the_layout() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    assert!(dir.path().join(".etymon/repo").is_file());
    assert!(dir.path().join(".etymon/objects").is_dir());
    assert_eq!(repo.header().format, FORMAT_VERSION);
    assert_eq!(repo.header().hash, "blake3");
    assert_eq!(repo.header().id.len(), 32);
}

#[test]
fn init_twice_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    Repo::init(dir.path()).expect("first init");
    assert!(matches!(
        Repo::init(dir.path()),
        Err(Error::AlreadyExists(_))
    ));
}

#[test]
fn open_reads_the_header_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let created = Repo::init(dir.path()).expect("init");
    let reopened = Repo::open(dir.path()).expect("open");
    assert_eq!(created.header(), reopened.header());
}

#[test]
fn open_outside_a_repository_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(matches!(
        Repo::open(dir.path()),
        Err(Error::NotARepository(_))
    ));
}

#[test]
fn rejects_an_unknown_format_version() {
    let dir = tempfile::tempdir().expect("tempdir");
    Repo::init(dir.path()).expect("init");

    let path = dir.path().join(".etymon/repo");
    let text = std::fs::read_to_string(&path).expect("read");
    std::fs::write(
        &path,
        text.replace(&format!("etymon: {FORMAT_VERSION}"), "etymon: 99"),
    )
    .expect("write");

    assert!(matches!(
        Repo::open(dir.path()),
        Err(Error::UnsupportedFormat(99))
    ));
}

#[test]
fn objects_round_trip_through_the_repo() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let blob = Object::Blob(b"hello\n".to_vec());
    let oid = repo.write_object(&blob).expect("write");
    assert_eq!(repo.read_object(oid).expect("read"), blob);
}

#[test]
fn a_ready_list_survives_a_round_trip_and_ignores_junk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = etymon_repo::Repo::init(dir.path()).expect("init");

    assert!(repo.read_ready().expect("read").is_empty());

    let one = etymon_core::oid::Oid::from_bytes([1; 32]);
    let two = etymon_core::oid::Oid::from_bytes([2; 32]);
    let ready = vec![
        etymon_repo::Ready {
            commit: one,
            branch: "feature-a".to_string(),
            blocked: false,
            approver: Some("uid:1000".to_string()),
        },
        etymon_repo::Ready {
            commit: two,
            branch: "feature-b".to_string(),
            blocked: true,
            approver: None,
        },
    ];
    repo.write_ready(&ready).expect("write");
    assert_eq!(repo.read_ready().expect("read"), ready);

    // A blocked entry and an approval on the same line stay two flags.
    let text = std::fs::read_to_string(repo.ready_path()).expect("read file");
    assert!(
        text.contains(&format!("{} feature-b blocked", two.to_hex())),
        "{text}"
    );
    assert!(
        text.contains(&format!("{} feature-a approved-by=uid:1000", one.to_hex())),
        "{text}"
    );

    // A line nobody can parse costs that line, not the list.
    let mut bytes = std::fs::read(repo.ready_path()).expect("read file");
    bytes.extend_from_slice(b"not an entry\nshort\n");
    std::fs::write(repo.ready_path(), bytes).expect("write file");
    assert_eq!(repo.read_ready().expect("read"), ready);
}

#[test]
fn format_two_compresses_large_objects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let blob = Object::Blob(vec![b'a'; 64 * 1024]);
    let oid = repo.write_object(&blob).expect("write");
    let bytes = std::fs::read(repo.objects().path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);
    assert!(bytes.len() < 64 * 1024);
    assert_eq!(repo.read_object(oid).expect("read"), blob);
}

#[test]
fn a_version_one_repository_still_writes_raw_objects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _repo = Repo::init(dir.path()).expect("init");
    let header = dir.path().join(".etymon/repo");
    let text = std::fs::read_to_string(&header).expect("header");
    std::fs::write(
        &header,
        text.replace(&format!("etymon: {FORMAT_VERSION}"), "etymon: 1"),
    )
    .expect("rewrite");
    let repo = Repo::open(dir.path()).expect("open v1");
    let blob = Object::Blob(vec![b'a'; 64 * 1024]);
    let oid = repo.write_object(&blob).expect("write");
    let bytes = std::fs::read(repo.objects().path_for(oid)).expect("read file");
    assert_eq!(bytes[0], 1);
    assert_eq!(repo.read_object(oid).expect("read"), blob);
}

#[test]
fn format_three_chunks_large_blobs() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let payload = vec![b'a'; 4 << 20];
    let oid = repo
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    let bytes = std::fs::read(repo.objects().path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'C', b'K', 0x01]);
    assert_eq!(repo.read_object(oid).expect("read"), Object::Blob(payload));
}

#[test]
fn a_version_two_repository_compresses_without_chunking() {
    let dir = tempfile::tempdir().expect("tempdir");
    let _repo = Repo::init(dir.path()).expect("init");
    let header = dir.path().join(".etymon/repo");
    let text = std::fs::read_to_string(&header).expect("header");
    std::fs::write(&header, text.replace("etymon: 3", "etymon: 2")).expect("rewrite");
    let repo = Repo::open(dir.path()).expect("open v2");
    let payload = vec![b'a'; 4 << 20];
    let oid = repo
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    let bytes = std::fs::read(repo.objects().path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);
    assert_eq!(repo.read_object(oid).expect("read"), Object::Blob(payload));
}

#[test]
fn upgrading_the_header_reopens_the_store_with_new_storage_settings() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    drop(repo);
    let header = dir.path().join(".etymon/repo");
    let text = std::fs::read_to_string(&header).expect("header");
    std::fs::write(&header, text.replace("etymon: 3", "etymon: 1")).expect("rewrite");
    let mut repo = Repo::open(dir.path()).expect("open v1");
    repo.set_format(2).expect("format 2");
    assert_eq!(repo.header().format, 2);
    let payload = b"header upgrade ".repeat(8192);
    let oid = repo
        .write_object(&Object::Blob(payload.clone()))
        .expect("write");
    let bytes = std::fs::read(repo.objects().path_for(oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'D', b'Z', 0x01]);

    repo.set_format(3).expect("format 3");
    assert_eq!(repo.header().format, 3);
    let large = vec![b'a'; 4 << 20];
    let large_oid = repo
        .write_object(&Object::Blob(large.clone()))
        .expect("write");
    let bytes = std::fs::read(repo.objects().path_for(large_oid)).expect("read file");
    assert_eq!(&bytes[..4], &[0x00, b'C', b'K', 0x01]);
    assert_eq!(
        repo.read_object(large_oid).expect("read"),
        Object::Blob(large)
    );
    assert!(repo.set_format(2).is_err());
}
