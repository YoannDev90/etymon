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
