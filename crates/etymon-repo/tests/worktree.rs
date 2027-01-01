//! Scanning a working directory, with and without stamps.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use etymon_core::oid::Oid;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{diff_reusing, scan_files_reusing, scan_files_watching};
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
fn a_file_dropped_in_the_scan_second_is_still_read() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/a.rs"), b"fn a() {}\n").expect("write");
    aged_dir(&work.join("src"));
    aged_dir(&work);

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    let now = first
        .index
        .files()
        .get(b"src/a.rs".as_slice())
        .expect("file stamp")
        .mtime;

    // The file is too recent to trust. A cached parent would still hide it, so
    // every ancestor has to be listed again.
    let trusted = first.index.trusted_before(now);
    assert!(!trusted.dirs().contains_key(&Vec::new()));
    assert!(!trusted.dirs().contains_key(b"src".as_slice()));

    let second = scan_files_reusing(&work, repo.objects(), &trusted).expect("scan");
    assert!(second.files.contains_key(b"src/a.rs".as_slice()));
    assert_eq!(second.read, 1, "the recent file was not read again");
}

#[test]
fn nested_repository_state_and_workspaces_are_not_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join("nested/.etymon")).expect("mkdir");
    fs::write(work.join("nested/.etymon/index"), b"state").expect("write");
    fs::create_dir_all(work.join("agent")).expect("mkdir");
    fs::write(work.join("agent/.etymon-workspace"), b"marker").expect("write");
    fs::write(work.join("agent/secret.txt"), b"private\n").expect("write");
    fs::write(work.join("kept.txt"), b"kept\n").expect("write");

    let scan = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert!(scan.files.contains_key(b"kept.txt".as_slice()));
    assert!(!scan.files.contains_key(b"nested/.etymon/index".as_slice()));
    assert!(!scan.files.contains_key(b"agent/secret.txt".as_slice()));
    assert!(
        !scan
            .files
            .contains_key(b"agent/.etymon-workspace".as_slice())
    );
}

#[test]
fn the_git_database_is_not_content_even_when_the_watcher_names_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(work.join(".git/objects/ab")).expect("mkdir");
    fs::write(work.join(".git/index"), b"index").expect("write");
    fs::write(work.join(".git/objects/ab/cdef"), b"object").expect("write");
    fs::create_dir_all(work.join("nested/.git")).expect("mkdir");
    fs::write(work.join("nested/.git/HEAD"), b"ref: refs/heads/main\n").expect("write");
    fs::write(work.join("kept.txt"), b"kept\n").expect("write");

    let scan = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert!(scan.files.contains_key(b"kept.txt".as_slice()));
    assert!(!scan.files.contains_key(b".git/index".as_slice()));
    assert!(!scan.files.contains_key(b".git/objects/ab/cdef".as_slice()));
    assert!(!scan.files.contains_key(b"nested/.git/HEAD".as_slice()));

    // The watcher reports the Git database changing on every commit; those paths
    // must not reach the tree through the dirty list either.
    let mut dirty = std::collections::BTreeSet::new();
    dirty.insert(b".git/index".to_vec());
    dirty.insert(b".git/objects/ab/cdef".to_vec());
    let watched =
        scan_files_watching(&work, repo.objects(), &scan.index, &dirty).expect("watching scan");
    assert!(!watched.files.contains_key(b".git/index".as_slice()));
    assert!(
        !watched
            .files
            .contains_key(b".git/objects/ab/cdef".as_slice())
    );
    assert!(watched.files.contains_key(b"kept.txt".as_slice()));
}

#[test]
fn a_fifo_is_skipped_instead_of_blocking_the_scan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a.txt"), b"one\n").expect("write");

    let made = std::process::Command::new("mkfifo")
        .arg(work.join("pipe"))
        .status();
    if !made.map(|status| status.success()).unwrap_or(false) {
        return;
    }

    let scan = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert!(scan.files.contains_key(b"a.txt".as_slice()));
    assert!(!scan.files.contains_key(b"pipe".as_slice()));
}

#[test]
fn a_watched_file_replaced_by_a_directory_leaves_no_stale_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let work = repo.root().join("work");
    fs::create_dir_all(&work).expect("mkdir");
    fs::write(work.join("a"), b"file\n").expect("write");
    aged(&work.join("a"));

    let first = scan_files_reusing(&work, repo.objects(), &Index::default()).expect("scan");
    assert!(first.files.contains_key(b"a".as_slice()));

    fs::remove_file(work.join("a")).expect("remove");
    fs::create_dir(work.join("a")).expect("mkdir");
    fs::write(work.join("a/b"), b"child\n").expect("write");

    let dirty = [b"a".to_vec(), b"a/b".to_vec()].into_iter().collect();
    let second = scan_files_watching(&work, repo.objects(), &first.index, &dirty).expect("scan");
    assert!(!second.files.contains_key(b"a".as_slice()));
    assert!(second.files.contains_key(b"a/b".as_slice()));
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
