//! Scanning a working directory, with and without stamps.

use std::collections::BTreeMap;
use std::fs;
use std::time::{Duration, SystemTime};

use etymon_core::oid::Oid;
use etymon_repo::Repo;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::diff_reusing;

fn aged(path: &std::path::Path) {
    // A stamp taken in the same second as the scan is not trusted, so the test
    // moves the file back in time instead of sleeping.
    let handle = fs::OpenOptions::new().write(true).open(path).expect("open");
    handle
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .expect("set mtime");
}

#[test]
fn a_stamp_that_matches_is_trusted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a.txt"), b"one\n").expect("write");
    aged(&work.join("a.txt"));

    let (first, stamps) =
        diff_reusing(&work, None, repo.objects(), &BTreeMap::new()).expect("scan");
    assert_eq!(first.len(), 1);

    // Claim the file holds something else, with numbers that still match it. If
    // the file is read, the claim disappears; if the stamp is trusted, it stays.
    let claimed = Oid::from_bytes([9; 32]);
    let mut known = stamps;
    known.get_mut(b"a.txt".as_slice()).expect("stamp").oid = claimed;

    let (second, _) = diff_reusing(&work, None, repo.objects(), &known).expect("scan");
    assert!(
        matches!(
            second.get(b"a.txt".as_slice()),
            Some(Change::Put { oid, .. }) if *oid == claimed
        ),
        "the file was read again: {second:?}"
    );
}

#[test]
fn a_changed_file_is_read_even_when_the_size_matches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a.txt"), b"one\n").expect("write");
    aged(&work.join("a.txt"));

    let (_, stamps) = diff_reusing(&work, None, repo.objects(), &BTreeMap::new()).expect("scan");

    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let (changes, _) = diff_reusing(&work, None, repo.objects(), &stamps).expect("scan");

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
}
