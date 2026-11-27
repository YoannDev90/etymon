//! Atomic write and lock behaviour.

use std::fs;

use etymon_storage::{LockFile, atomic_write};

#[test]
fn writes_and_overwrites() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("a/b/c.txt");

    atomic_write(&path, b"first").expect("first write");
    assert_eq!(fs::read(&path).expect("read"), b"first");

    atomic_write(&path, b"second").expect("second write");
    assert_eq!(fs::read(&path).expect("read"), b"second");
}

#[test]
fn leaves_no_temporary_file_behind() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("object");

    atomic_write(&path, b"payload").expect("write");

    let names: Vec<String> = fs::read_dir(dir.path())
        .expect("read_dir")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, vec!["object".to_string()]);
}

#[test]
fn lock_is_exclusive_and_released_on_drop() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("repo.lock");

    {
        let _lock = LockFile::acquire(&path).expect("first lock");
        assert!(LockFile::acquire(&path).is_err(), "second lock must fail");
    }

    let _lock = LockFile::acquire(&path).expect("lock after release");
}

#[test]
fn a_dead_owner_does_not_keep_the_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("repo.lock");
    // A pid no live process is likely to have, with no matching start time.
    fs::write(&path, b"4294967295 1\n").expect("write stale lock");

    let _lock = LockFile::acquire(&path).expect("stale lock is recovered");
    assert!(path.exists());
}

#[test]
fn a_malformed_lock_is_recovered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("repo.lock");
    fs::write(&path, b"not a pid\n").expect("write malformed lock");

    // A malformed lock has no owner, so it is stale.
    let _lock = LockFile::acquire(&path).expect("malformed lock is recovered");
}

#[test]
fn a_range_can_be_cloned_without_a_userspace_copy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("object");
    let target = dir.path().join("work");
    fs::write(&source, b"headerPAYLOAD").expect("source");

    let kind = etymon_storage::clone_file_range(&target, &source, 6, 7)
        .expect("clone")
        .expect("supported");
    assert_eq!(fs::read(&target).expect("target"), b"PAYLOAD");
    assert!(matches!(
        kind,
        etymon_storage::CloneKind::Reflink | etymon_storage::CloneKind::CopyFileRange
    ));

    fs::write(&target, b"changed").expect("mutate");
    assert_eq!(fs::read(&source).expect("source"), b"headerPAYLOAD");
}

#[test]
fn an_empty_range_clones_to_an_empty_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("object");
    let target = dir.path().join("work");
    fs::write(&source, b"header").expect("source");
    etymon_storage::clone_file_range(&target, &source, 6, 0)
        .expect("clone")
        .expect("supported");
    assert!(fs::read(&target).expect("target").is_empty());
}

#[test]
fn a_copy_mode_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("object");
    let target = dir.path().join("work");
    fs::write(&source, b"headerPAYLOAD").expect("source");
    assert_eq!(
        etymon_storage::clone_file_range_with(
            etymon_storage::CloneMode::Copy,
            &target,
            &source,
            6,
            7
        )
        .expect("clone"),
        None
    );
    assert!(!target.exists());
}

#[test]
fn a_forced_range_copy_does_not_ask_for_a_reflink() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("object");
    let target = dir.path().join("work");
    fs::write(&source, b"headerPAYLOAD").expect("source");
    let kind = etymon_storage::clone_file_range_with(
        etymon_storage::CloneMode::CopyFileRange,
        &target,
        &source,
        6,
        7,
    )
    .expect("clone");
    if kind.is_some() {
        assert_eq!(fs::read(&target).expect("target"), b"PAYLOAD");
    }
}

#[test]
fn the_filesystem_is_named() {
    let dir = tempfile::tempdir().expect("tempdir");
    let kind = etymon_storage::filesystem(dir.path()).expect("filesystem");
    assert!(!kind.as_str().is_empty());
}

#[test]
fn a_filesystem_picks_the_path_it_can_use() {
    use etymon_storage::{CloneMode, Filesystem};
    assert_eq!(
        CloneMode::for_filesystem(Filesystem::Ext4),
        CloneMode::CopyFileRange
    );
    assert_eq!(
        CloneMode::for_filesystem(Filesystem::Tmpfs),
        CloneMode::Copy
    );
    assert_eq!(
        CloneMode::for_filesystem(Filesystem::Btrfs),
        CloneMode::Auto
    );
    assert_eq!(
        CloneMode::for_filesystem(Filesystem::Other(42)),
        CloneMode::Auto
    );
}
