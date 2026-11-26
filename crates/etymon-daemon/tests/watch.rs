//! What the watcher reports, and when.

use std::fs;
use std::time::{Duration, Instant};

use etymon_daemon::{Snapshot, Watcher, Watches};

fn wait_for(watcher: &Watcher, path: &[u8]) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snapshot = watcher.snapshot(0);
        if snapshot.paths.iter().any(|reported| reported == path) {
            return snapshot;
        }
        assert!(Instant::now() < deadline, "never reported {:?}", path);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits until no new event has arrived for a moment, then returns that snapshot.
fn quiet(watcher: &Watcher) -> Snapshot {
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut previous = watcher.snapshot(0);
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let next = watcher.snapshot(0);
        if next.version == previous.version && !next.overflow {
            return next;
        }
        previous = next;
        assert!(Instant::now() < deadline, "the watcher never went quiet");
    }
}

fn watched() -> (tempfile::TempDir, Watcher) {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join(".etymon")).expect("mkdir");
    let watcher = Watcher::start(dir.path()).expect("watch");
    (dir, watcher)
}

#[test]
fn a_written_file_is_reported() {
    let (dir, watcher) = watched();
    assert!(watcher.snapshot(0).paths.is_empty());

    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    let snapshot = wait_for(&watcher, b"a.txt");
    assert!(!snapshot.overflow);
    assert!(snapshot.version >= 1);
}

#[test]
fn a_removed_file_is_reported() {
    let (dir, watcher) = watched();
    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    let seen = wait_for(&watcher, b"a.txt");

    fs::remove_file(dir.path().join("a.txt")).expect("remove");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if watcher
            .snapshot(seen.version)
            .paths
            .iter()
            .any(|p| p == b"a.txt")
        {
            break;
        }
        assert!(Instant::now() < deadline, "the removal was never reported");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_new_directory_brings_what_it_holds() {
    let (dir, watcher) = watched();

    // The files exist before the watch hears about the directory, which is the
    // race the watcher has to close on its own.
    let nested = dir.path().join("src/deep");
    fs::create_dir_all(&nested).expect("mkdir");
    fs::write(nested.join("a.rs"), b"fn a() {}\n").expect("write");
    fs::write(dir.path().join("src/b.rs"), b"fn b() {}\n").expect("write");

    wait_for(&watcher, b"src/deep/a.rs");
    wait_for(&watcher, b"src/b.rs");
    wait_for(&watcher, b"src");
}

#[test]
fn the_repository_state_is_not_the_working_tree() {
    let (dir, watcher) = watched();
    fs::write(dir.path().join(".etymon/log"), b"entry\n").expect("write");

    // Something else has to arrive for the check to mean anything: the event
    // loop is the thing being watched, not a sleep.
    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    let snapshot = wait_for(&watcher, b"a.txt");

    assert!(
        !snapshot
            .paths
            .iter()
            .any(|path| path.starts_with(b".etymon")),
        "{:?}",
        snapshot.paths
    );
}

#[test]
fn a_nested_workspace_is_not_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir(dir.path().join(".etymon")).expect("mkdir");
    fs::create_dir(dir.path().join("work")).expect("mkdir");
    fs::write(dir.path().join("work/.etymon-workspace"), b"marker").expect("write");

    let watcher = Watcher::start(dir.path()).expect("watch");
    fs::write(dir.path().join("work/secret.txt"), b"private\n").expect("write");
    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    let snapshot = wait_for(&watcher, b"a.txt");

    assert!(!snapshot.paths.iter().any(|path| path == b"work/secret.txt"));
    assert!(
        !snapshot
            .paths
            .iter()
            .any(|path| path.ends_with(b".etymon-workspace"))
    );
}

#[test]
fn only_what_moved_after_the_version_is_reported() {
    let (dir, watcher) = watched();
    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    wait_for(&watcher, b"a.txt");
    let seen = quiet(&watcher);

    fs::write(dir.path().join("b.txt"), b"two\n").expect("write");
    wait_for(&watcher, b"b.txt");

    let after = watcher.snapshot(seen.version);
    assert!(
        !after.paths.iter().any(|path| path == b"a.txt"),
        "a.txt was reported again: {:?}",
        after.paths
    );
    assert!(after.paths.iter().any(|path| path == b"b.txt"));
}

#[test]
fn a_watcher_says_when_it_started() {
    let (dir, watcher) = watched();
    fs::write(dir.path().join("a.txt"), b"one\n").expect("write");
    let snapshot = wait_for(&watcher, b"a.txt");

    // The client compares this against the timestamp in its index: a watcher that
    // started later cannot speak for stamps taken before it.
    assert_eq!(snapshot.started, watcher.started());
    assert!(snapshot.started > 0);
    drop(dir);
}

#[test]
fn one_tree_is_watched_once() {
    let first = tempfile::tempdir().expect("tempdir");
    let second = tempfile::tempdir().expect("tempdir");
    let mut watches = Watches::new();
    assert!(watches.is_empty());

    watches.get(first.path()).expect("watch");
    assert_eq!(watches.len(), 1);

    // The same directory under another spelling is the same tree.
    watches.get(&first.path().join(".")).expect("watch");
    assert_eq!(watches.len(), 1, "a tree was watched twice");

    watches.get(second.path()).expect("watch");
    assert_eq!(watches.len(), 2);
}
