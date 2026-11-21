//! Scanning a working directory, with and without stamps.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use etymon_core::oid::Oid;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{diff_reusing, scan_files_reusing};
use etymon_repo::{Index, Repo};

fn aged(path: &Path) {
    // A stamp taken in the same second as the scan is not trusted, so the tests
    // move the file back in time instead of sleeping.
    let handle = fs::OpenOptions::new().write(true).open(path).expect("open");
    handle
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .expect("set mtime");
}

fn aged_dir(path: &Path) {
    let handle = fs::File::open(path).expect("open");
    handle
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .expect("set dir mtime");
}

#[test]
fn a_stamp_that_matches_is_trusted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a.txt"), b"one\n").expect("write");
    aged(&work.join("a.txt"));

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert_eq!(first.files.len(), 1);
    assert_eq!(first.read, 1);

    // Claim the file holds something else, with numbers that still match it. If
    // the file is read, the claim disappears; if the stamp is trusted, it stays.
    let claimed = Oid::from_bytes([9; 32]);
    let mut files = first.index.files().clone();
    files.get_mut(b"a.txt".as_slice()).expect("stamp").oid = claimed;
    let mut known = Index::default();
    known.replace(first.index.dirs().clone(), files);

    let second = scan_files_reusing(&work, repo.objects(), &known).expect("scan");
    assert_eq!(second.read, 0, "the file was read again");
    let oid = second
        .index
        .files()
        .get(b"a.txt".as_slice())
        .expect("stamp")
        .oid;
    assert_eq!(oid, claimed);
}

#[test]
fn a_changed_file_is_read_even_when_the_size_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a.txt"), b"one\n").expect("write");
    aged(&work.join("a.txt"));

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");

    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let (changes, second) = diff_reusing(&work, None, repo.objects(), &first.index).expect("scan");

    let expected = repo
        .write_object(&etymon_core::object::Object::Blob(b"two\n".to_vec()))
        .expect("blob");
    assert!(
        matches!(
            changes.get(b"a.txt".as_slice()),
            Some(Change::Put { oid, .. }) if *oid == expected
        ),
        "the new content was not seen: {changes:?}"
    );
    assert_eq!(second.read, 1);
}

#[test]
fn an_unchanged_directory_is_not_listed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/a.rs"), b"fn a() {}\n").expect("write");
    fs::write(work.join("src/b.rs"), b"fn b() {}\n").expect("write");
    aged(&work.join("src/a.rs"));
    aged(&work.join("src/b.rs"));
    aged_dir(&work.join("src"));
    aged_dir(&work);

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert_eq!(first.files.len(), 2);
    assert_eq!(first.listed, 2, "both directories were listed");

    let second = scan_files_reusing(&work, repo.objects(), &first.index).expect("scan");
    assert_eq!(second.files, first.files);
    assert_eq!(second.listed, 0, "an unchanged directory was listed again");
    assert_eq!(second.read, 0, "an unchanged file was read again");
}

#[test]
fn a_new_file_in_a_touched_directory_is_seen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/a.rs"), b"fn a() {}\n").expect("write");
    aged(&work.join("src/a.rs"));
    aged_dir(&work.join("src"));
    aged_dir(&work);

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");

    // Writing a file moves the directory's timestamp, so the directory is listed
    // again and the new name is seen.
    fs::write(work.join("src/c.rs"), b"fn c() {}\n").expect("write");
    let second = scan_files_reusing(&work, repo.objects(), &first.index).expect("scan");
    assert_eq!(second.files.len(), 2);
    assert!(second.files.contains_key(b"src/c.rs".as_slice()));
    assert_eq!(second.read, 1, "only the new file was read");
}

#[test]
fn a_deleted_file_disappears() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/a.rs"), b"fn a() {}\n").expect("write");
    fs::write(work.join("src/b.rs"), b"fn b() {}\n").expect("write");
    aged(&work.join("src/a.rs"));
    aged(&work.join("src/b.rs"));
    aged_dir(&work.join("src"));
    aged_dir(&work);

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");

    fs::remove_file(work.join("src/b.rs")).expect("remove");
    let second = scan_files_reusing(&work, repo.objects(), &first.index).expect("scan");
    assert_eq!(second.files.len(), 1);
    assert!(!second.files.contains_key(b"src/b.rs".as_slice()));
    assert!(!second.index.files().contains_key(b"src/b.rs".as_slice()));
}

#[test]
fn a_directory_touched_in_the_scan_second_is_listed_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/a.rs"), b"fn a() {}\n").expect("write");
    aged(&work.join("src/a.rs"));

    // The directory was written to in the same second as the scan, so its stamp
    // is too coarse to trust: a file could have been added since.
    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64;
    let trusted = first.index.trusted_before(now + 1);
    assert!(trusted.dirs().contains_key(b"src".as_slice()));

    let untrusted = first.index.trusted_before(
        first
            .index
            .dirs()
            .get(b"src".as_slice())
            .expect("dir stamp")
            .mtime,
    );
    let second = scan_files_reusing(&work, repo.objects(), &untrusted).expect("scan");
    assert!(second.listed > 0, "a stamp from this second was trusted");
}
