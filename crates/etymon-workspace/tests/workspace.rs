//! Workspace behaviour.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use etymon_core::commit::Identity;
use etymon_core::id::Id128;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{ObjectStore, Stamp};
use etymon_repo::{Repo, create_commit, materialize};
use etymon_workspace::{
    Backend, Overlay, Stats, Workspace, ensure_lower, lower_path, prune_lowers,
};

fn setup() -> (tempfile::TempDir, Repo, Oid) {
    let dir = tempfile::tempdir().expect("tempdir");
    let (repo, commit) = setup_in(dir.path());
    (dir, repo, commit)
}

/// Initialises a repository with one commit in `dir`.
fn setup_in(dir: &Path) -> (Repo, Oid) {
    let repo = Repo::init(dir).expect("init");

    let blob = repo
        .write_object(&Object::Blob(b"one\n".to_vec()))
        .expect("blob");
    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::File, "a.txt", blob).expect("entry"),
    ])
    .expect("tree");
    let tree_oid = repo.write_object(&Object::Tree(tree)).expect("tree oid");
    let identity = Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    let commit = create_commit(
        &repo,
        tree_oid,
        &[],
        &identity,
        &identity,
        b"first",
        Vec::new(),
    )
    .expect("commit");

    (repo, commit)
}

#[test]
fn overlay_round_trips() {
    let mut entries = BTreeMap::new();
    entries.insert(
        b"src/lib.rs".to_vec(),
        Change::Put {
            oid: Oid::from_bytes([7; 32]),
            mode: EntryMode::Executable,
        },
    );
    entries.insert(b"gone.txt".to_vec(), Change::Delete);

    let mut overlay = Overlay::new(Id128::from_bytes([1; 16]), "refs/heads/main", Oid::ZERO);
    overlay.backend = Backend::Overlay;
    overlay.lower_base = Oid::from_bytes([9; 32]);
    overlay.replace(entries.clone());

    let encoded = overlay.encode().expect("encode");
    let decoded = Overlay::decode(&encoded).expect("decode");
    assert_eq!(decoded.entries(), &entries);
    assert_eq!(decoded.branch, "refs/heads/main");
    assert_eq!(decoded.backend, Backend::Overlay);
    assert_eq!(decoded.lower_base, Oid::from_bytes([9; 32]));
}

#[test]
fn unreferenced_lowers_are_pruned() {
    let (_dir, repo, commit) = setup();
    let lower = ensure_lower(&repo, commit).expect("lower");
    let id = Id128::now();
    let state_dir = repo.workspaces_dir().join(id.to_hex());
    fs::create_dir_all(&state_dir).expect("state dir");
    let mut overlay = Overlay::new(id, "refs/heads/main", commit);
    overlay.backend = Backend::Overlay;
    fs::write(state_dir.join("state"), overlay.encode().expect("encode")).expect("state");

    prune_lowers(&repo).expect("keep referenced");
    assert!(lower.is_dir());

    fs::remove_dir_all(&state_dir).expect("remove state");
    prune_lowers(&repo).expect("prune");
    assert!(!lower.exists());
}

#[test]
fn an_overlay_refuses_the_repository_root() {
    let (_dir, repo, commit) = setup();
    let error = Workspace::create_overlay(&repo, repo.root(), commit, "refs/heads/main")
        .expect_err("repository root");
    assert!(matches!(error, etymon_workspace::Error::Overlay(_)));
}

#[test]
fn lower_tree_is_shared_per_base() {
    let (_dir, repo, commit) = setup();
    let lower = ensure_lower(&repo, commit).expect("lower");
    assert_eq!(lower, lower_path(&repo, commit));
    assert_eq!(fs::read(lower.join("a.txt")).expect("read"), b"one\n");
    assert_eq!(ensure_lower(&repo, commit).expect("again"), lower);
}

#[test]
fn record_tracks_additions_modifications_and_deletions() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");

    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");

    assert!(workspace.status().expect("status").is_empty());

    fs::write(work.join("a.txt"), b"changed\n").expect("write");
    fs::write(work.join("b.txt"), b"new\n").expect("write");

    let status = workspace.record().expect("record");
    assert_eq!(status.modified, vec![b"a.txt".to_vec()]);
    assert_eq!(status.added, vec![b"b.txt".to_vec()]);
    assert!(status.deleted.is_empty());

    let changes = workspace.changes();
    assert_eq!(changes.len(), 2);
    assert!(matches!(
        changes.get(b"a.txt".as_slice()),
        Some(Change::Put { .. })
    ));

    fs::remove_file(work.join("b.txt")).expect("remove");
    let status = workspace.record().expect("record");
    assert!(
        status.is_empty(),
        "a file added then removed leaves nothing"
    );

    fs::remove_file(work.join("a.txt")).expect("remove");
    let status = workspace.record().expect("record");
    assert_eq!(status.deleted, vec![b"a.txt".to_vec()]);
    assert!(matches!(
        workspace.changes().get(b"a.txt".as_slice()),
        Some(Change::Delete)
    ));
}

#[test]
fn advance_clears_the_overlay() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");

    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");
    fs::write(work.join("a.txt"), b"changed\n").expect("write");
    workspace.record().expect("record");
    assert!(!workspace.changes().is_empty());

    let blob = repo
        .write_object(&Object::Blob(b"changed\n".to_vec()))
        .expect("blob");
    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::File, "a.txt", blob).expect("entry"),
    ])
    .expect("tree");
    let tree_oid = repo.write_object(&Object::Tree(tree)).expect("tree oid");
    let identity = Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    let second = create_commit(
        &repo,
        tree_oid,
        &[commit],
        &identity,
        &identity,
        b"second",
        Vec::new(),
    )
    .expect("commit");

    workspace.advance(second).expect("advance");
    assert_eq!(workspace.base(), second);
    assert!(workspace.changes().is_empty());
    assert!(workspace.status().expect("status").is_empty());
}

#[test]
fn find_walks_up_from_a_subdirectory() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");

    fs::create_dir_all(work.join("nested/deep")).expect("mkdir");
    let found = Workspace::find(&work.join("nested/deep"))
        .expect("find")
        .expect("workspace");
    assert_eq!(found.root(), work.canonicalize().expect("canonical"));
    assert_eq!(found.base(), commit);

    assert!(Workspace::find(repo.root()).expect("find").is_none());
}

fn aged(path: &std::path::Path) -> fs::Metadata {
    // A stamp taken in the same second as the scan is not trusted, so the tests
    // move the file back in time instead of sleeping.
    let handle = fs::OpenOptions::new().write(true).open(path).expect("open");
    handle
        .set_modified(SystemTime::now() - Duration::from_secs(3600))
        .expect("set mtime");
    fs::metadata(path).expect("metadata")
}

fn stats_path(repo: &Repo, work: &std::path::Path) -> std::path::PathBuf {
    let marker = etymon_workspace::Marker::read(work)
        .expect("read marker")
        .expect("a marker");
    repo.workspaces_dir()
        .join(marker.workspace.to_hex())
        .join("stats")
}

#[test]
fn a_stamp_that_matches_is_not_read_again() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");

    let metadata = aged(&work.join("a.txt"));
    workspace.record().expect("record");

    // Claim the file holds something else, with numbers that still match it. If
    // the file is read, the claim disappears; if the stamp is trusted, it stays.
    let claimed = Oid::from_bytes([9; 32]);
    let mut stats = Stats::default();
    stats.replace(
        BTreeMap::new(),
        BTreeMap::from([(
            b"a.txt".to_vec(),
            Stamp {
                oid: claimed,
                mode: EntryMode::File,
                size: metadata.len(),
                mtime: metadata.mtime(),
                mtime_nanos: metadata.mtime_nsec(),
                inode: metadata.ino(),
            },
        )]),
    );
    fs::write(stats_path(&repo, &work), stats.encode()).expect("write");

    let mut workspace = Workspace::find(&work).expect("find").expect("workspace");
    workspace.record().expect("record");

    assert!(
        matches!(
            workspace.changes().get(b"a.txt".as_slice()),
            Some(Change::Put { oid, .. }) if *oid == claimed
        ),
        "the file was read again: {:?}",
        workspace.changes()
    );
}

#[test]
fn a_file_modified_after_the_record_is_read_again() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");

    aged(&work.join("a.txt"));
    workspace.record().expect("record");

    // Same size, so only the timestamp can tell the two versions apart.
    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let status = workspace.record().expect("record");
    assert_eq!(status.modified, vec![b"a.txt".to_vec()]);

    let expected = repo
        .write_object(&Object::Blob(b"two\n".to_vec()))
        .expect("blob");
    assert!(matches!(
        workspace.changes().get(b"a.txt".as_slice()),
        Some(Change::Put { oid, .. }) if *oid == expected
    ));
}

#[test]
fn a_corrupt_stats_file_costs_a_scan_and_nothing_else() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");
    workspace.record().expect("record");

    fs::write(stats_path(&repo, &work), b"not a stats file").expect("write");

    let mut workspace = Workspace::find(&work).expect("find").expect("workspace");
    assert!(workspace.status().expect("status").is_empty());
    let status = workspace.record().expect("record");
    assert!(status.is_empty());
}

#[test]
fn a_new_file_in_a_recent_directory_is_seen_without_a_dirty_path() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");
    workspace.record().expect("record");

    // The directory is too recent to trust. The watcher may not have reported
    // b.txt yet, so the record has to list the directory itself.
    fs::File::open(&work)
        .expect("open")
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .expect("set mtime");
    workspace.record().expect("record the recent directory");

    fs::write(work.join("b.txt"), b"new\n").expect("write");
    let empty = BTreeSet::new();
    let status = workspace
        .record_watching(Some(&empty), Some((1_700_000_000, 1)))
        .expect("record");
    assert!(
        status.added.contains(&b"b.txt".to_vec()),
        "{:?}",
        status.added
    );
}

#[test]
fn a_prepared_record_is_not_written_until_it_is_saved() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");

    fs::write(work.join("a.txt"), b"changed\n").expect("write");
    workspace.prepare_watching(None, None).expect("prepare");
    assert!(!workspace.changes().is_empty());

    let reloaded = Workspace::find(&work).expect("find").expect("workspace");
    assert!(
        reloaded.changes().is_empty(),
        "a refused commit left its overlay behind"
    );

    workspace.save().expect("save");
    let reloaded = Workspace::find(&work).expect("find").expect("workspace");
    assert!(!reloaded.changes().is_empty());
}

#[test]
fn a_record_can_be_told_what_moved() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let commit_tree = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => commit.tree,
        _ => unreachable!(),
    };
    materialize(commit_tree, &work, repo.objects()).expect("materialize");
    let mut workspace = Workspace::create(&repo, &work, commit, "refs/heads/main").expect("create");
    workspace.record().expect("record");

    fs::write(work.join("a.txt"), b"changed\n").expect("write");
    fs::write(work.join("b.txt"), b"new\n").expect("write");

    // The watcher says only `b.txt` moved; `a.txt` is read anyway because its stamp
    // is older than the scan, so the change is not lost.
    let moved: std::collections::BTreeSet<Vec<u8>> = [b"b.txt".to_vec()].into_iter().collect();
    let status = workspace
        .record_watching(Some(&moved), Some((1_700_000_000, 4)))
        .expect("record");
    assert_eq!(status.added, vec![b"b.txt".to_vec()]);
    assert_eq!(status.modified, vec![b"a.txt".to_vec()]);
    assert_eq!(workspace.watcher(), Some((1_700_000_000, 4)));

    // A record that was not told anything forgets the watch rather than claiming it.
    workspace.record().expect("record");
    assert_eq!(workspace.watcher(), None);
}

#[test]
fn mutating_a_materialized_file_does_not_touch_the_object() {
    let (_dir, repo, commit) = setup();
    let work = repo.root().join("work");
    let (tree, blob) = match repo.read_object(commit).expect("read") {
        Object::Commit(commit) => {
            let Object::Tree(tree) = repo.read_object(commit.tree).expect("tree") else {
                unreachable!()
            };
            let entry = tree
                .entries()
                .iter()
                .find(|entry| entry.name == b"a.txt")
                .expect("a.txt");
            (commit.tree, entry.oid)
        }
        _ => unreachable!(),
    };
    materialize(tree, &work, repo.objects()).expect("materialize");
    fs::write(work.join("a.txt"), b"mutated\n").expect("mutate");
    assert_eq!(
        repo.objects().read_blob(blob).expect("blob"),
        b"one\n".to_vec()
    );
}

#[test]
fn concurrent_creations_do_not_remove_each_others_state() {
    let (_dir, repo, commit) = setup();
    let mut handles = Vec::new();
    for index in 0..16 {
        let repo = repo.clone();
        handles.push(std::thread::spawn(move || {
            let root = repo.root().join(format!("concurrent-{index}"));
            Workspace::create(&repo, &root, commit, "refs/heads/main").expect("create");
        }));
    }
    for handle in handles {
        handle.join().expect("join");
    }

    let found = etymon_workspace::list(&repo, 0).expect("list");
    assert_eq!(found.len(), 16);
    assert!(found.iter().all(|info| !info.stale));
    for info in found {
        let root = info.root.expect("root");
        let workspace = Workspace::find(&root).expect("find").expect("workspace");
        assert_eq!(workspace.base(), commit);
    }
}

#[test]
fn cleanup_does_not_remove_a_workspace_being_created() {
    let (_dir, repo, commit) = setup();
    let cleaner = {
        let repo = repo.clone();
        std::thread::spawn(move || {
            for _ in 0..200 {
                let _ = etymon_workspace::enforce_limit(&repo, "local", 1, 0);
            }
        })
    };
    let mut handles = Vec::new();
    for index in 0..32 {
        let repo = repo.clone();
        handles.push(std::thread::spawn(move || {
            let root = repo.root().join(format!("racing-{index}"));
            Workspace::create(&repo, &root, commit, "refs/heads/main").expect("create");
        }));
    }
    for handle in handles {
        handle.join().expect("join");
    }
    cleaner.join().expect("cleaner");

    let found = etymon_workspace::list(&repo, 0).expect("list");
    assert_eq!(found.len(), 32);
    for info in found {
        let root = info.root.expect("root");
        assert!(Workspace::find(&root).expect("find").is_some());
    }
}

#[test]
fn a_workspace_survives_losing_its_initial_state() {
    let (_dir, repo, commit) = setup();
    let root = repo.root().join("recoverable");
    Workspace::create(&repo, &root, commit, "refs/heads/main").expect("create");
    let id = etymon_workspace::Marker::read(&root)
        .expect("marker")
        .expect("marker")
        .workspace;
    fs::remove_file(repo.workspaces_dir().join(id.to_hex()).join("state")).expect("remove");

    let found = Workspace::find(&root).expect("find").expect("workspace");
    assert_eq!(found.base(), commit);
    assert_eq!(found.branch(), "refs/heads/main");

    let listed = etymon_workspace::list(&repo, 0).expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].base, commit);
    assert_eq!(listed[0].branch, "refs/heads/main");
    assert!(!listed[0].stale);
}

#[test]
fn a_lower_tree_materialises_a_chunked_dictionary_blob() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    for index in 0..64 {
        repo.write_object(&Object::Blob(
            format!("lower dictionary sample {index}\n")
                .repeat(16)
                .into_bytes(),
        ))
        .expect("sample");
    }
    let (id, dictionary) = repo.objects().train_dictionary(2048).expect("train");
    let directory = repo.objects().dictionary_dir();
    fs::create_dir_all(&directory).expect("dictionary directory");
    fs::write(directory.join(format!("{id:08x}.dict")), &dictionary).expect("dictionary");
    fs::write(directory.join("current"), format!("{id:08x}\n")).expect("current");
    drop(repo);

    let repo = Repo::open(dir.path()).expect("reopen");
    let payload = b"lower dictionary sample text ".repeat(64 * 1024);
    let blob = repo
        .write_object(&Object::Blob(payload.clone()))
        .expect("blob");
    let tree = Tree::new(vec![
        TreeEntry::new(EntryMode::File, "big.bin", blob).expect("entry"),
    ])
    .expect("tree");
    let tree = repo.write_object(&Object::Tree(tree)).expect("tree");
    let identity = Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    let commit = create_commit(
        &repo,
        tree,
        &[],
        &identity,
        &identity,
        b"chunked",
        Vec::new(),
    )
    .expect("commit");

    let lower = ensure_lower(&repo, commit).expect("lower");
    assert_eq!(fs::read(lower.join("big.bin")).expect("read"), payload);
}

/// A directory where btrfs subvolumes can be created, or `None` when this
/// machine has none. The snapshot backend needs a btrfs volume, and `/tmp` is
/// usually tmpfs or ext4, so the tests that need one look for a volume that
/// answers `btrfs subvolume create` and skip when none does.
fn btrfs_dir() -> Option<tempfile::TempDir> {
    let candidates: Vec<PathBuf> = std::env::var("ETYMON_TEST_BTRFS")
        .ok()
        .map(PathBuf::from)
        .into_iter()
        .chain(["/var/tmp", "/tmp"].map(PathBuf::from))
        .collect();
    for base in candidates {
        let Ok(dir) = tempfile::Builder::new()
            .prefix("etymon-btrfs-")
            .tempdir_in(&base)
        else {
            continue;
        };
        let probe = dir.path().join(".probe");
        let created = std::process::Command::new("btrfs")
            .args(["subvolume", "create"])
            .arg(&probe)
            .output();
        match created {
            Ok(output) if output.status.success() => {
                let _ = fs::remove_dir_all(&probe);
                return Some(dir);
            }
            _ => continue,
        }
    }
    None
}

fn btrfs_setup() -> Option<(tempfile::TempDir, Repo, Oid)> {
    let dir = btrfs_dir()?;
    let (repo, commit) = setup_in(dir.path());
    Some((dir, repo, commit))
}

#[test]
fn a_btrfs_workspace_is_a_snapshot_of_the_shared_base() {
    let Some((dir, repo, commit)) = btrfs_setup() else {
        eprintln!("skipped: no btrfs volume accepts subvolumes here");
        return;
    };
    let root = dir.path().join("work");
    let workspace =
        Workspace::create_btrfs(&repo, &root, commit, "refs/heads/main").expect("create");

    assert_eq!(fs::read(root.join("a.txt")).expect("read"), b"one\n");
    let base = etymon_workspace::btrfs_base_path(&repo, commit);
    assert!(base.is_dir());
    assert_eq!(fs::read(base.join("a.txt")).expect("read"), b"one\n");

    let marker = etymon_workspace::Marker::read(&root)
        .expect("marker")
        .expect("marker");
    assert_eq!(marker.backend, Backend::Btrfs);
    let found = Workspace::find(&root).expect("find").expect("workspace");
    assert_eq!(found.base(), commit);
    assert!(workspace.status().expect("status").is_empty());

    // A write in the workspace is copy-on-write: the base keeps its bytes.
    fs::write(root.join("a.txt"), b"changed\n").expect("write");
    assert_eq!(fs::read(base.join("a.txt")).expect("read"), b"one\n");
    let status = workspace.status().expect("status");
    assert_eq!(status.modified, vec![b"a.txt".to_vec()]);

    // A second workspace snapshots the same base and sees the original.
    let second = dir.path().join("second");
    Workspace::create_btrfs(&repo, &second, commit, "refs/heads/main").expect("second");
    assert_eq!(fs::read(second.join("a.txt")).expect("read"), b"one\n");
    assert_eq!(fs::read(root.join("a.txt")).expect("read"), b"changed\n");
}

#[test]
fn a_btrfs_base_is_pruned_when_no_workspace_references_it() {
    let Some((dir, repo, commit)) = btrfs_setup() else {
        eprintln!("skipped: no btrfs volume accepts subvolumes here");
        return;
    };
    let root = dir.path().join("work");
    Workspace::create_btrfs(&repo, &root, commit, "refs/heads/main").expect("create");
    let base = etymon_workspace::btrfs_base_path(&repo, commit);

    prune_lowers(&repo).expect("keep referenced");
    assert!(base.is_dir());

    let id = etymon_workspace::Marker::read(&root)
        .expect("marker")
        .expect("marker")
        .workspace;
    etymon_workspace::remove(&repo, id, true, 0).expect("remove");
    prune_lowers(&repo).expect("prune");
    assert!(!base.exists());
}

#[test]
fn a_btrfs_workspace_refuses_a_non_empty_target() {
    let Some((dir, repo, commit)) = btrfs_setup() else {
        eprintln!("skipped: no btrfs volume accepts subvolumes here");
        return;
    };
    let root = dir.path().join("work");
    fs::create_dir_all(&root).expect("dir");
    fs::write(root.join("keep"), b"kept\n").expect("write");

    let error = Workspace::create_btrfs(&repo, &root, commit, "refs/heads/main")
        .expect_err("non-empty target");
    assert!(matches!(error, etymon_workspace::Error::Btrfs(_)));
    assert_eq!(fs::read(root.join("keep")).expect("read"), b"kept\n");
}

#[test]
fn concurrent_btrfs_workspaces_share_one_base() {
    let Some((dir, repo, commit)) = btrfs_setup() else {
        eprintln!("skipped: no btrfs volume accepts subvolumes here");
        return;
    };
    let mut handles = Vec::new();
    for index in 0..8 {
        let repo = repo.clone();
        let root = dir.path().join(format!("concurrent-{index}"));
        handles.push(std::thread::spawn(move || {
            Workspace::create_btrfs(&repo, &root, commit, "refs/heads/main").expect("create");
            fs::write(root.join("a.txt"), format!("changed {index}\n")).expect("write");
        }));
    }
    for handle in handles {
        handle.join().expect("join");
    }

    let base = etymon_workspace::btrfs_base_path(&repo, commit);
    assert_eq!(fs::read(base.join("a.txt")).expect("read"), b"one\n");
    let found = etymon_workspace::list(&repo, 0).expect("list");
    assert_eq!(found.len(), 8);
    for info in found {
        let root = info.root.expect("root");
        assert!(root.join("a.txt").is_file());
    }
}
