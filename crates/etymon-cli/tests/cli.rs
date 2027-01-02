//! End-to-end tests of the `etymon` binary.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use etymon_cas::{Server, Store};
use etymon_core::commit::{Commit, Identity};
use etymon_core::hash::{encode_object, hash_payload};
use etymon_core::object::ObjectType;
use etymon_core::oid::Oid;

fn run(dir: &Path, args: &[&str]) -> Output {
    // Tests that want a daemon start one; the rest would leave a process behind for
    // every temporary repository.
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .args(args)
        .output()
        .expect("run etymon")
}

fn run_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_etymon"));
    command
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run etymon")
}

/// Runs `etymon` as a user would, letting it start a daemon if it wants one.
fn alone(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir)
        .env("ETYMON_DAEMON_IDLE", "5")
        .args(args)
        .output()
        .expect("run etymon")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf8")
}

fn json_stdout(output: &Output) -> serde_json::Value {
    serde_json::from_str(&stdout(output)).expect("JSON stdout")
}

#[test]
fn cas_publish_and_fetch_round_trip() {
    let source = tempfile::tempdir().expect("tempdir");
    assert!(run(source.path(), &["init"]).status.success());
    fs::write(source.path().join("a.txt"), b"over the object plane\n").expect("write");
    let oid = stdout(&run(source.path(), &["hash-object", "-w", "a.txt"]))
        .trim()
        .to_string();

    let mut server =
        Server::bind(Store::open(source.path().join(".etymon")), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();

    let publish = run(source.path(), &["cas", "publish", &oid, "--server", &addr]);
    assert!(
        publish.status.success(),
        "{}",
        String::from_utf8_lossy(&publish.stderr)
    );

    let target = tempfile::tempdir().expect("tempdir");
    assert!(run(target.path(), &["init"]).status.success());
    let fetch = run(target.path(), &["cas", "fetch", &oid, "--server", &addr]);
    assert!(
        fetch.status.success(),
        "{}",
        String::from_utf8_lossy(&fetch.stderr)
    );
    assert_eq!(
        stdout(&run(target.path(), &["cat-file", "-p", &oid])).trim(),
        "over the object plane"
    );
    server.shutdown();
}

#[test]
fn end_to_end_commit_and_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();

    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("hello.txt"), b"hello\n").expect("write file");
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/main.rs"), b"fn main() {}\n").expect("write file");

    let tree_out = run(root, &["write-tree"]);
    assert!(
        tree_out.status.success(),
        "{}",
        String::from_utf8_lossy(&tree_out.stderr)
    );
    let tree = stdout(&tree_out).trim().to_string();

    let commit_out = run(root, &["commit-tree", &tree, "-m", "initial"]);
    assert!(
        commit_out.status.success(),
        "{}",
        String::from_utf8_lossy(&commit_out.stderr)
    );
    let commit = stdout(&commit_out).trim().to_string();

    let kind = run(root, &["cat-file", "-t", &commit]);
    assert_eq!(stdout(&kind).trim(), "commit");

    let log = run(root, &["log", &commit]);
    assert!(log.status.success());
    assert!(stdout(&log).contains("initial"));
    assert!(stdout(&log).contains(&commit));
}

#[test]
fn hash_object_is_stable_and_write_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"same\n").expect("write");

    let plain = stdout(&run(root, &["hash-object", "a.txt"]))
        .trim()
        .to_string();
    let stored = stdout(&run(root, &["hash-object", "-w", "a.txt"]))
        .trim()
        .to_string();
    assert_eq!(plain, stored);

    let again = stdout(&run(root, &["hash-object", "-w", "a.txt"]))
        .trim()
        .to_string();
    assert_eq!(plain, again);

    assert_eq!(stdout(&run(root, &["cat-file", "-s", &plain])).trim(), "5");
}

#[test]
fn missing_object_fails() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let missing = "0".repeat(64);
    let output = run(root, &["cat-file", "-t", &missing]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not found"));
}

#[test]
fn commands_outside_a_repository_fail() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(dir.path(), &["write-tree"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not a repository"));
}

#[test]
fn works_from_a_subdirectory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write");
    fs::create_dir(root.join("nested")).expect("mkdir");

    let nested = root.join("nested");
    let output = run(&nested, &["write-tree", ".."]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn tree_of(root: &Path, commit: &str) -> String {
    stdout(&run(root, &["cat-file", "-p", commit]))
        .lines()
        .find_map(|line| line.strip_prefix("tree: ").map(str::to_string))
        .expect("tree header")
}

fn entry_line(root: &Path, tree: &str, name: &str) -> String {
    stdout(&run(root, &["cat-file", "-p", tree]))
        .lines()
        .find(|line| line.ends_with(&format!(" {name}")))
        .unwrap_or_else(|| panic!("no {name} in {tree}"))
        .to_string()
}

#[test]
fn commit_advances_main() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");

    let first = run(root, &["commit", "-m", "first"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_commit = stdout(&first).trim().to_string();

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let second = run(root, &["commit", "-m", "second"]);
    assert!(second.status.success());
    let second_commit = stdout(&second).trim().to_string();

    let log = run(root, &["log"]);
    assert!(log.status.success());
    let text = stdout(&log);
    assert!(text.contains("second"));
    assert!(text.contains("first"));
    assert!(text.contains(&second_commit));
    assert!(text.contains(&first_commit));
}

#[test]
fn snapshot_compacts_the_log_without_breaking_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let snapshot = run(root, &["snapshot"]);
    assert!(
        snapshot.status.success(),
        "{}",
        String::from_utf8_lossy(&snapshot.stderr)
    );
    assert!(stdout(&snapshot).contains("sequence"));
    assert!(root.join(".etymon/log/snapshot").exists());

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "second"]).status.success());
    let log = run(root, &["log"]);
    assert!(log.status.success());
    let text = stdout(&log);
    assert!(text.contains("first"));
    assert!(text.contains("second"));
}

#[test]
fn only_changed_paths_are_rewritten() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn a() {}\n").expect("write");
    fs::write(root.join("top.txt"), b"top\n").expect("write");

    let first = stdout(&run(root, &["commit", "-m", "first"]))
        .trim()
        .to_string();
    let first_tree = tree_of(root, &first);

    fs::write(root.join("top.txt"), b"top changed\n").expect("write");
    let second = stdout(&run(root, &["commit", "-m", "second"]))
        .trim()
        .to_string();
    let second_tree = tree_of(root, &second);

    assert_ne!(first_tree, second_tree);
    assert_eq!(
        entry_line(root, &first_tree, "src"),
        entry_line(root, &second_tree, "src"),
        "the unchanged subtree must be reused"
    );
}

#[test]
fn nothing_to_commit_writes_no_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"same\n").expect("write");

    assert!(run(root, &["commit", "-m", "first"]).status.success());
    let again = run(root, &["commit", "-m", "again"]);
    assert!(again.status.success());
    assert!(stdout(&again).contains("nothing to commit"));

    let log = stdout(&run(root, &["log"]));
    assert_eq!(log.matches("commit ").count(), 1);
}

#[test]
fn branch_creates_and_lists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let created = run(root, &["branch", "feature"]);
    assert!(
        created.status.success(),
        "{}",
        String::from_utf8_lossy(&created.stderr)
    );

    let listed = stdout(&run(root, &["branch"]));
    assert!(listed.contains("main"));
    assert!(listed.contains("feature"));

    // Repeating the same request is a no-op, so retries are safe.
    let duplicate = run(root, &["branch", "feature"]);
    assert!(duplicate.status.success());
    assert!(stdout(&duplicate).contains("already at"));

    // Asking for a different target is a conflict, not a silent move.
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "second"]).status.success());
    let moved = run(root, &["branch", "feature"]);
    assert!(!moved.status.success());
    assert!(String::from_utf8_lossy(&moved.stderr).contains("already exists"));
}

#[test]
fn branch_contains_lists_the_branches_that_descend_from_a_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let first = stdout(&run(root, &["branch"]))
        .lines()
        .find_map(|line| line.strip_prefix("main\t").map(str::to_string))
        .expect("main commit");
    assert!(run(root, &["branch", "feature"]).status.success());
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "second"]).status.success());

    let both = stdout(&run(root, &["branch", "--contains", &first]));
    assert!(both.contains("main"), "{both}");
    assert!(both.contains("feature"), "{both}");

    let only_main = stdout(&run(root, &["branch", "--contains", "main"]));
    assert!(only_main.contains("main"), "{only_main}");
    assert!(!only_main.contains("feature"), "{only_main}");

    let json = json_stdout(&run(root, &["--json", "branch", "--contains", &first]));
    assert_eq!(json["contains"], first);
    assert_eq!(json["branches"].as_array().map(Vec::len), Some(2));
}

fn queued_entries(root: &Path) -> usize {
    fs::read_dir(root.join(".etymon/outbox"))
        .map(|entries| {
            entries
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().ends_with(".entry"))
                .count()
        })
        .unwrap_or(0)
}

#[test]
fn offline_commits_survive_and_sync_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let first = run(root, &["commit", "--offline", "-m", "first"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert!(String::from_utf8_lossy(&first.stderr).contains("queued"));
    assert_eq!(queued_entries(root), 1);

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let second = run(root, &["commit", "--offline", "-m", "second"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(queued_entries(root), 2);

    let sync = run(root, &["sync"]);
    assert!(
        sync.status.success(),
        "{}",
        String::from_utf8_lossy(&sync.stderr)
    );
    assert!(stdout(&sync).contains("synced 2 of 2"));
    assert_eq!(queued_entries(root), 0);

    let log = run(root, &["log"]);
    assert!(log.status.success());
    let text = stdout(&log);
    assert!(text.contains("first"), "{text}");
    assert!(text.contains("second"), "{text}");
}

#[test]
fn an_online_commit_waits_for_the_outbox() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(
        run(root, &["commit", "--offline", "-m", "queued"])
            .status
            .success()
    );

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let online = run(root, &["commit", "-m", "online"]);
    assert!(!online.status.success());
    assert!(
        String::from_utf8_lossy(&online.stderr).contains("offline commit"),
        "{}",
        String::from_utf8_lossy(&online.stderr)
    );
    assert_eq!(queued_entries(root), 1);
}

#[test]
fn sync_sends_queued_entries_through_a_daemon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(
        run(root, &["commit", "--offline", "-m", "queued"])
            .status
            .success()
    );
    assert_eq!(queued_entries(root), 1);

    let sync = alone(root, &["sync"]);
    assert!(
        sync.status.success(),
        "{}",
        String::from_utf8_lossy(&sync.stderr)
    );
    assert!(stdout(&sync).contains("synced 1 of 1"));
    assert_eq!(queued_entries(root), 0);
    assert!(stdout(&run(root, &["log"])).contains("queued"));
}

#[test]
fn a_workspace_can_commit_offline_twice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    let work = root.join("work");
    assert!(run(root, &["checkout", "main", "work"]).status.success());

    fs::write(work.join("a.txt"), b"one\n").expect("write");
    let first = run(&work, &["commit", "--offline", "-m", "first"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let second = run(&work, &["commit", "--offline", "-m", "second"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(queued_entries(root), 2);

    let sync = run(&work, &["sync"]);
    assert!(
        sync.status.success(),
        "{}",
        String::from_utf8_lossy(&sync.stderr)
    );
    assert_eq!(queued_entries(root), 0);

    let log = run(root, &["log"]);
    let text = stdout(&log);
    assert!(text.contains("first"), "{text}");
    assert!(text.contains("second"), "{text}");
    assert!(run(&work, &["status"]).status.success());
}

#[test]
fn a_stale_queued_entry_is_reported_and_kept() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(
        run(root, &["commit", "--offline", "-m", "queued"])
            .status
            .success()
    );

    let tree = stdout(&run(root, &["write-tree"])).trim().to_string();
    let other = stdout(&run(root, &["commit-tree", &tree, "-m", "other"]))
        .trim()
        .to_string();
    assert!(run(root, &["branch", "main", &other]).status.success());

    let sync = run(root, &["sync"]);
    assert!(!sync.status.success());
    let errors = String::from_utf8_lossy(&sync.stderr);
    assert!(errors.contains("refs/heads/main"), "{errors}");
    assert_eq!(queued_entries(root), 1);

    let again = run(root, &["sync"]);
    assert!(!again.status.success());
    assert_eq!(queued_entries(root), 1);
}

#[test]
fn checkout_materialises_a_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn a() {}\n").expect("write");
    fs::write(root.join("README.md"), b"# demo\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let out = root.join("copy");
    let checkout = run(root, &["checkout", "main", "copy"]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    assert_eq!(
        fs::read(out.join("src/lib.rs")).expect("read"),
        b"pub fn a() {}\n"
    );
    assert_eq!(fs::read(out.join("README.md")).expect("read"), b"# demo\n");
}

#[test]
fn checkout_preserves_modes_and_symlinks() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("run.sh"), b"#!/bin/sh\n").expect("write");
    fs::set_permissions(root.join("run.sh"), fs::Permissions::from_mode(0o755)).expect("chmod");
    std::os::unix::fs::symlink("run.sh", root.join("link")).expect("symlink");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let checkout = run(root, &["checkout", "main", "copy"]);
    assert!(checkout.status.success());

    let mode = fs::metadata(root.join("copy/run.sh"))
        .expect("metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "executable bit lost");

    let link = fs::read_link(root.join("copy/link")).expect("read_link");
    assert_eq!(link, Path::new("run.sh"));
}

#[test]
fn checkout_refuses_a_non_empty_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    fs::create_dir(root.join("busy")).expect("mkdir");
    fs::write(root.join("busy/keep.txt"), b"keep\n").expect("write");

    let output = run(root, &["checkout", "main", "busy"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("not empty"));
    assert_eq!(
        fs::read(root.join("busy/keep.txt")).expect("read"),
        b"keep\n"
    );
}

#[test]
fn workspace_commit_advances_its_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    let base = stdout(&run(root, &["branch"]))
        .split_whitespace()
        .nth(1)
        .expect("tip")
        .to_string();

    assert!(run(root, &["checkout", "main", "work"]).status.success());
    let work = root.join("work");
    fs::write(work.join("a.txt"), b"two\n").expect("write");
    fs::write(work.join("b.txt"), b"new\n").expect("write");

    let status = stdout(&run(&work, &["status"]));
    assert!(status.contains("M a.txt"), "{status}");
    assert!(status.contains("A b.txt"), "{status}");

    let commit = run(&work, &["commit", "-m", "second"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );
    let tip = stdout(&commit).trim().to_string();

    let listed = stdout(&run(root, &["branch"]));
    assert!(listed.contains(&tip), "{listed}");
    assert_ne!(tip, base);

    let log = stdout(&run(root, &["log"]));
    assert!(log.contains("second"));
    assert!(log.contains("first"));

    // The workspace is clean once its change is sealed.
    assert!(stdout(&run(&work, &["status"])).contains("clean"));
}

#[test]
fn a_nested_workspace_is_not_part_of_its_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    assert!(run(root, &["checkout", "main", "work"]).status.success());

    fs::write(root.join("work/secret.txt"), b"inner\n").expect("write");

    // Committing at the root must not pick up the workspace's files.
    assert!(stdout(&run(root, &["commit", "-m", "again"])).contains("nothing to commit"));

    let status = stdout(&run(root.join("work").as_path(), &["status"]));
    assert!(status.contains("A secret.txt"), "{status}");
}

#[test]
fn symbolic_head_chooses_the_root_branch_and_reflog_follows_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let first = stdout(&run(root, &["commit", "-m", "first"]));
    assert!(run(root, &["branch", "topic"]).status.success());

    fs::write(root.join(".etymon/HEAD"), b"ref: refs/heads/topic\n").expect("HEAD");
    fs::write(root.join("b.txt"), b"two\n").expect("write");
    let topic = stdout(&run(root, &["commit", "-m", "topic"]));
    let topic = topic.trim();

    let branches = stdout(&run(root, &["branch"]));
    assert!(
        branches.contains(&format!("main\t{}", first.trim())),
        "{branches}"
    );
    assert!(branches.contains(&format!("topic\t{topic}")), "{branches}");

    let reflog = stdout(&run(root, &["reflog"]));
    assert!(reflog.contains(&topic[..16]), "{reflog}");
    let main_reflog = stdout(&run(root, &["reflog", "main"]));
    assert!(!main_reflog.contains(&topic[..16]), "{main_reflog}");
    assert!(stdout(&run(root, &["status"])).contains("clean"));
}

#[test]
fn a_clean_workspace_fast_forwards_when_its_branch_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    assert!(run(root, &["checkout", "main", "work"]).status.success());

    fs::write(root.join("root.txt"), b"root\n").expect("write");
    assert!(run(root, &["commit", "-m", "elsewhere"]).status.success());

    let work = root.join("work");
    let commit = run(&work, &["commit", "-m", "nothing"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );
    assert_eq!(fs::read(work.join("root.txt")).expect("read"), b"root\n");
    assert!(stdout(&run(&work, &["status"])).contains("clean"));
}

#[test]
fn a_workspace_refuses_to_commit_when_its_branch_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    assert!(run(root, &["checkout", "main", "work"]).status.success());

    // Someone else advances main.
    fs::write(root.join("a.txt"), b"moved\n").expect("write");
    assert!(run(root, &["commit", "-m", "elsewhere"]).status.success());

    fs::write(root.join("work/a.txt"), b"mine\n").expect("write");
    let commit = run(root.join("work").as_path(), &["commit", "-m", "mine"]);
    assert!(!commit.status.success());
    let stderr = String::from_utf8_lossy(&commit.stderr);
    assert!(stderr.contains("conflicting path(s)"), "{stderr}");
}

#[test]
fn a_workspace_rebases_clean_changes_onto_a_moved_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    assert!(run(root, &["checkout", "main", "work"]).status.success());

    // Someone else advances main with a disjoint change.
    fs::write(root.join("root.txt"), b"root\n").expect("write");
    assert!(run(root, &["commit", "-m", "elsewhere"]).status.success());

    let work = root.join("work");
    fs::write(work.join("mine.txt"), b"mine\n").expect("write");
    let commit = run(&work, &["commit", "-m", "mine"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );

    // The rebase carries both the branch's change and the workspace's change.
    assert_eq!(fs::read(work.join("root.txt")).expect("read"), b"root\n");
    assert_eq!(fs::read(work.join("mine.txt")).expect("read"), b"mine\n");
    assert!(stdout(&run(&work, &["status"])).contains("clean"));
    assert!(stdout(&run(&work, &["log"])).contains("mine"));
}

#[test]
fn integrate_merges_disjoint_changes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    let work = root.join("agent-alice");
    fs::write(work.join("alice.txt"), b"alice\n").expect("write");
    assert!(run(&work, &["commit", "-m", "alice"]).status.success());

    fs::write(root.join("main.txt"), b"main\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(
        merged.status.success(),
        "{}",
        String::from_utf8_lossy(&merged.stderr)
    );

    // Both sides survive, in the tree and on disk.
    assert_eq!(fs::read(work.join("alice.txt")).expect("read"), b"alice\n");
    assert_eq!(fs::read(work.join("main.txt")).expect("read"), b"main\n");
    assert!(stdout(&run(&work, &["status"])).contains("clean"));

    let log = stdout(&run(&work, &["log"]));
    assert!(log.contains("merge main"));
}

#[test]
fn integrate_reports_conflicts_and_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    let work = root.join("agent-alice");
    fs::write(work.join("a.txt"), b"alice\n").expect("write");
    assert!(run(&work, &["commit", "-m", "alice"]).status.success());
    let alice_tip = stdout(&run(&work, &["log"]))
        .lines()
        .next()
        .expect("tip")
        .to_string();

    fs::write(root.join("a.txt"), b"main\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(!merged.status.success());
    let text = stdout(&merged);
    assert!(text.contains("conflict a.txt"), "{text}");

    // The branch did not move and the file still holds our version.
    let after = stdout(&run(&work, &["log"]))
        .lines()
        .next()
        .expect("tip")
        .to_string();
    assert_eq!(after, alice_tip);
    assert_eq!(fs::read(work.join("a.txt")).expect("read"), b"alice\n");
}

#[test]
fn integrate_fast_forwards_when_possible() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    fs::write(root.join("new.txt"), b"new\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let work = root.join("agent-alice");
    let merged = run(&work, &["integrate", "main"]);
    assert!(merged.status.success());
    assert!(stdout(&merged).contains("fast-forwarded"));

    // The directory catches up without a new commit.
    assert_eq!(fs::read(work.join("new.txt")).expect("read"), b"new\n");
    let branches = stdout(&run(root, &["branch"]));
    let alice = branches
        .lines()
        .find(|line| line.starts_with("alice"))
        .expect("alice");
    let main = branches
        .lines()
        .find(|line| line.starts_with("main"))
        .expect("main");
    assert_eq!(
        alice.split_whitespace().nth(1),
        main.split_whitespace().nth(1)
    );
}

#[test]
fn integrate_merges_different_regions_of_one_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("lib.rs"), b"fn a() {}\nfn b() {}\nfn c() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    let work = root.join("agent-alice");
    fs::write(work.join("lib.rs"), b"fn a() { 1 }\nfn b() {}\nfn c() {}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "alice"]).status.success());

    fs::write(root.join("lib.rs"), b"fn a() {}\nfn b() {}\nfn c() { 3 }\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(
        merged.status.success(),
        "{}",
        String::from_utf8_lossy(&merged.stderr)
    );

    let content = fs::read_to_string(work.join("lib.rs")).expect("read");
    assert_eq!(content, "fn a() { 1 }\nfn b() {}\nfn c() { 3 }\n");
    assert!(stdout(&run(&work, &["status"])).contains("clean"));
}

#[test]
fn integrate_names_the_conflicting_lines() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("lib.rs"), b"fn a() {}\nfn b() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    let work = root.join("agent-alice");
    fs::write(work.join("lib.rs"), b"fn a() { 1 }\nfn b() {}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "alice"]).status.success());

    fs::write(root.join("lib.rs"), b"fn a() { 2 }\nfn b() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(!merged.status.success());
    let text = stdout(&merged);
    assert!(text.contains("conflict lib.rs (lines 1-1)"), "{text}");
    assert_eq!(
        fs::read_to_string(work.join("lib.rs")).expect("read"),
        "fn a() { 1 }\nfn b() {}\n"
    );
}

struct Daemon(Child);

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start_daemon(root: &Path) -> Daemon {
    let child = Command::new(env!("CARGO_BIN_EXE_etymon"))
        .arg("daemon")
        .current_dir(root)
        .env("ETYMON_DAEMON_IDLE", "60")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn daemon");
    let daemon = Daemon(child);

    let socket = root.join(".etymon/etyemond.sock");
    for _ in 0..300 {
        if socket.exists() {
            return daemon;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("the daemon did not start");
}

fn run_with_lease(root: &Path, token: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(root)
        .env("ETYMON_LEASE", token)
        .args(args)
        .output()
        .expect("run etymon")
}

#[test]
fn commits_go_through_a_running_daemon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let daemon = start_daemon(root);

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let first = run(root, &["commit", "-m", "through the daemon"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let second = run(root, &["commit", "-m", "again"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    let log = stdout(&run(root, &["log"]));
    assert!(log.contains("again"), "{log}");
    assert!(log.contains("through the daemon"), "{log}");

    drop(daemon);
}

#[test]
fn a_second_daemon_leaves_the_first_alone() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");

    let first = start_daemon(root);

    // It cannot have the log, so it must not have the socket either: a client that
    // finds no listener but a held lock would wait forever.
    let second = run(root, &["daemon"]);
    assert!(!second.status.success());

    let holders = run(root, &["lease", "list"]);
    assert!(
        holders.status.success(),
        "{}",
        String::from_utf8_lossy(&holders.stderr)
    );

    drop(first);
}

#[test]
fn the_daemon_watcher_feeds_the_next_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let daemon = start_daemon(root);

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/a.rs"), b"fn a() {}\n").expect("write");
    fs::write(root.join("src/gone.rs"), b"fn gone() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    // The index now names the watcher, so this commit reads only what moved: one
    // file written, one removed, one added.
    fs::write(root.join("src/a.rs"), b"fn a() { 1 }\n").expect("write");
    fs::remove_file(root.join("src/gone.rs")).expect("remove");
    fs::write(root.join("src/new.rs"), b"fn new() {}\n").expect("write");
    let moved = run(root, &["commit", "-m", "moved"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );

    // Nothing moved: the watcher says so, and no entry is written.
    let quiet = run(root, &["commit", "-m", "quiet"]);
    assert!(quiet.status.success());
    assert!(
        stdout(&quiet).contains("nothing to commit"),
        "{}",
        stdout(&quiet)
    );

    // The tree the watcher built is the tree the files make.
    assert!(run(root, &["checkout", "main", "copy"]).status.success());
    let copy = root.join("copy");
    assert_eq!(
        fs::read_to_string(copy.join("src/a.rs")).expect("read"),
        "fn a() { 1 }\n"
    );
    assert_eq!(
        fs::read_to_string(copy.join("src/new.rs")).expect("read"),
        "fn new() {}\n"
    );
    assert!(!copy.join("src/gone.rs").exists(), "the removal was lost");

    drop(daemon);
}

#[test]
fn a_restarted_daemon_makes_the_index_scan_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let daemon = start_daemon(root);
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    drop(daemon);

    // A change made while nothing was watching cannot be reported by the next
    // watcher, whose stamps predate it.
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let daemon = start_daemon(root);
    let second = run(root, &["commit", "-m", "second"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(run(root, &["checkout", "main", "copy"]).status.success());
    assert_eq!(
        fs::read_to_string(root.join("copy/a.txt")).expect("read"),
        "two\n"
    );

    drop(daemon);
}

#[test]
fn a_lease_keeps_another_writer_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let daemon = start_daemon(root);

    let token = stdout(&run(
        root,
        &["lease", "acquire", "refs/heads/main", "--holder", "alice"],
    ))
    .trim()
    .to_string();
    assert!(!token.is_empty());

    let listed = stdout(&run(root, &["lease", "list"]));
    assert!(listed.contains("alice"), "{listed}");

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let refused = run(root, &["commit", "-m", "no lease"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("leased"));

    let allowed = run_with_lease(root, &token, &["commit", "-m", "with lease"]);
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );

    drop(daemon);
}

#[test]
fn claim_take_accepts_a_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let daemon = start_daemon(root);

    // The caller names the symbol; the claim is still a path prefix underneath.
    let taken = run(
        root,
        &["claim", "take", "--symbol", "parse", "--holder", "alice"],
    );
    assert!(
        taken.status.success(),
        "{}",
        String::from_utf8_lossy(&taken.stderr)
    );
    assert!(
        String::from_utf8_lossy(&taken.stderr).contains("src/lib.rs"),
        "{}",
        String::from_utf8_lossy(&taken.stderr)
    );
    let listed = stdout(&run(root, &["claim", "list"]));
    assert!(listed.contains("src/lib.rs"), "{listed}");
    assert!(listed.contains("alice"), "{listed}");

    // A prefix and a symbol are two ways of saying the same thing.
    let both = run(
        root,
        &[
            "claim", "take", "src", "--symbol", "parse", "--holder", "bob",
        ],
    );
    assert!(!both.status.success());

    // A name that is not there is refused, and says so.
    let missing = run(root, &["claim", "take", "--symbol", "absent"]);
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no symbol absent"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    drop(daemon);
}

#[test]
fn claims_are_advisory_and_can_be_released() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let daemon = start_daemon(root);

    let token = stdout(&run(root, &["claim", "take", "src", "--holder", "alice"]))
        .trim()
        .to_string();
    assert!(!token.is_empty());

    let listed = stdout(&run(root, &["claim", "list"]));
    assert!(listed.contains("src"), "{listed}");
    assert!(listed.contains("alice"), "{listed}");

    let refused = run(root, &["claim", "take", "src/lib.rs", "--holder", "bob"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("overlaps"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A claim is advisory: it does not stop a commit that holds no lease.
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let commit = run(root, &["commit", "-m", "advisory claim"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );

    assert!(run(root, &["claim", "release", &token]).status.success());
    let allowed = run(root, &["claim", "take", "src/lib.rs", "--holder", "bob"]);
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );

    drop(daemon);
}

#[test]
fn a_stale_socket_is_replaced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let daemon = start_daemon(root);
    drop(daemon);
    let socket = root.join(".etymon/etyemond.sock");
    assert!(
        socket.exists(),
        "the killed daemon should leave its socket behind"
    );

    // Nothing answers on that path, so it is debris: a commit replaces it rather
    // than writing without a daemon for the rest of the repository's life.
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let commit = alone(root, &["commit", "-m", "after the daemon"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );
    assert!(
        root.join(".etymon/index").is_file(),
        "the stale socket cost the index"
    );

    assert!(alone(root, &["daemon", "--stop"]).status.success());
}

#[test]
fn symbols_lists_what_a_file_declares() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(
        root.join("lib.rs"),
        b"pub struct Parser;\n\nimpl Parser {\n    pub fn new() -> Self { Self }\n}\n\npub fn walk() {}\n",
    )
    .expect("write");

    let listed = stdout(&run(root, &["symbols", "lib.rs"]));
    assert!(listed.contains("struct"), "{listed}");
    assert!(listed.contains("Parser::new"), "{listed}");
    assert!(listed.contains("function"), "{listed}");
    assert!(listed.contains("walk"), "{listed}");
}

#[test]
fn a_function_that_changed_file_is_reported_as_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn walk(input: &str) -> usize {\n    input.len()\n}\n\npub fn render() -> u8 {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "refactor"]).status.success());

    fs::write(
        root.join("src/walk.rs"),
        b"pub fn walk(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/lib.rs"),
        b"pub mod walk;\n\npub fn render() -> u8 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let report = stdout(&run(root, &["semantic-diff", "refactor", "main"]));
    assert!(report.contains("moved"), "{report}");
    assert!(report.contains("function walk"), "{report}");
    assert!(report.contains("src/lib.rs → src/walk.rs"), "{report}");
    assert!(report.contains("modified"), "{report}");
    assert!(report.contains("function render"), "{report}");
}

#[test]
fn a_function_that_moved_and_changed_is_still_reported_as_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn walk(input: &str) -> usize {\n    let mut total = 0;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "refactor"]).status.success());

    fs::write(
        root.join("src/walk.rs"),
        b"pub fn walk(input: &str) -> usize {\n    let mut total = 1;\n    for byte in input.bytes() {\n        total += byte as usize;\n    }\n    total\n}\n",
    )
    .expect("write");
    fs::write(root.join("src/lib.rs"), b"pub mod walk;\n").expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let report = stdout(&run(root, &["semantic-diff", "refactor", "main"]));
    assert!(report.contains("moved"), "{report}");
    assert!(report.contains("function walk"), "{report}");
    assert!(report.contains("src/lib.rs → src/walk.rs"), "{report}");
    assert!(report.contains("similar"), "{report}");
}

#[test]
fn semantic_diff_reports_noise_only_when_asked() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/a.rs"), b"pub fn a() -> u8 {\n    1\n}\n").expect("write");
    fs::write(root.join("src/b.rs"), b"pub fn b() -> u8 {\n    2\n}\n").expect("write");
    fs::write(
        root.join("src/c.rs"),
        b"pub fn first() -> u8 {\n    1\n}\n\npub fn second() -> u8 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "refactor"]).status.success());

    fs::write(root.join("src/a.rs"), b"pub fn a() -> u8 {\n\n    1\n}\n").expect("write");
    fs::write(
        root.join("src/b.rs"),
        b"// why\npub fn b() -> u8 {\n    2\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/c.rs"),
        b"pub fn second() -> u8 {\n    2\n}\n\npub fn first() -> u8 {\n    1\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "noise", "-b", "refactor"])
            .status
            .success()
    );

    let quiet = stdout(&run(root, &["semantic-diff", "main", "refactor"]));
    assert!(!quiet.contains("noise"), "{quiet}");

    let report = stdout(&run(
        root,
        &["semantic-diff", "main", "refactor", "--noise"],
    ));
    assert!(report.contains("whitespace"), "{report}");
    assert!(report.contains("comments"), "{report}");
    assert!(report.contains("reordered"), "{report}");
    assert!(report.contains("src/a.rs"), "{report}");
    assert!(report.contains("src/b.rs"), "{report}");
    assert!(report.contains("src/c.rs"), "{report}");

    let json = json_stdout(&run(
        root,
        &["semantic-diff", "main", "refactor", "--noise", "--json"],
    ));
    let noise = json["noise"].as_array().expect("noise");
    assert_eq!(noise.len(), 3);
    let kinds: Vec<&str> = noise
        .iter()
        .map(|entry| entry["kind"].as_str().expect("kind"))
        .collect();
    assert_eq!(kinds, ["whitespace", "comments", "reordered"]);
}

#[test]
fn callers_and_impact_walk_the_call_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n\npub fn render(input: &str) -> usize {\n    parse(input) + 1\n}\n\nfn main() {\n    let _ = render(\"hello\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let callers = stdout(&run(root, &["callers", "tokenize"]));
    assert!(callers.contains("parse"), "{callers}");
    assert!(callers.contains("src/lib.rs:6"), "{callers}");
    assert!(!callers.contains("render"), "{callers}");

    let impact = stdout(&run(root, &["impact", "tokenize"]));
    assert!(impact.contains("parse"), "{impact}");
    assert!(impact.contains("render"), "{impact}");
    assert!(impact.contains("main"), "{impact}");
}

#[test]
fn context_prints_a_sorted_slice_of_one_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n\npub fn render(input: &str) -> usize {\n    parse(input) + 1\n}\n\nfn main() {\n    let _ = render(\"hello\");\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::tokenize;\n\n#[test]\nfn checks() {\n    let _ = tokenize(\"ab\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let text = stdout(&run(root, &["context", "parse"]));
    assert!(
        text.contains("symbol parse (function) at src/lib.rs:5-7"),
        "{text}"
    );
    assert!(text.contains("signature pub fn $"), "{text}");
    assert!(text.contains("callers (1):"), "{text}");
    assert!(text.contains("  render  src/lib.rs:10"), "{text}");
    assert!(text.contains("calls (1):"), "{text}");
    assert!(text.contains("  tokenize  src/lib.rs:6"), "{text}");
    assert!(text.contains("tests (0):"), "{text}");
    assert!(!text.contains("definition"), "{text}");

    let tests = stdout(&run(root, &["context", "tokenize"]));
    assert!(tests.contains("tests (1):"), "{tests}");
    assert!(tests.contains("  checks  tests/check.rs:5"), "{tests}");

    let json = json_stdout(&run(root, &["--json", "context", "parse"]));
    assert_eq!(json["command"], "context");
    assert_eq!(json["schema"], 1);
    assert_eq!(json["symbol"]["name"], "parse");
    assert_eq!(json["symbol"]["path"], "src/lib.rs");
    assert_eq!(json["callers"]["items"][0]["symbol"], "render");
    assert_eq!(json["calls"]["items"][0]["symbol"], "tokenize");
    assert_eq!(json["callers"]["truncated"], false);
    assert_eq!(json["definition"], serde_json::Value::Null);
}

#[test]
fn context_keeps_its_prefix_when_an_unrelated_commit_lands() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let first = stdout(&run(root, &["context", "parse"]));
    let again = stdout(&run(root, &["context", "parse"]));
    assert_eq!(first, again, "two runs over one revision differ");

    fs::write(root.join("src/other.rs"), b"pub fn other() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let second = stdout(&run(root, &["context", "parse"]));

    let mut before: Vec<&str> = first.lines().collect();
    let mut after: Vec<&str> = second.lines().collect();
    let revision = after.pop().expect("revision line");
    before.pop();
    assert_eq!(before, after, "an unrelated commit changed the prefix");
    assert!(revision.starts_with("revision "), "{revision}");
}

#[test]
fn context_body_and_history_are_opt_in() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let plain = stdout(&run(root, &["context", "tokenize"]));
    assert!(!plain.contains("history"), "{plain}");
    assert!(!plain.contains("input.chars().count()"), "{plain}");

    let full = stdout(&run(
        root,
        &["context", "tokenize", "--body", "--history", "5"],
    ));
    assert!(full.contains("definition"), "{full}");
    assert!(full.contains("input.chars().count()"), "{full}");
    assert!(full.contains("history (2):"), "{full}");
    assert!(full.contains("added function tokenize"), "{full}");

    let json = json_stdout(&run(
        root,
        &["--json", "context", "tokenize", "--body", "--history", "1"],
    ));
    assert!(
        json["definition"]
            .as_str()
            .is_some_and(|body| body.contains("input.chars().count()")),
        "{json}"
    );
    assert_eq!(json["history"]["total"], 1);
}

#[test]
fn context_refuses_an_ambiguous_name_and_honours_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/a.rs"), b"pub fn helper() {}\n").expect("write");
    fs::write(root.join("src/b.rs"), b"pub fn helper() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let ambiguous = run(root, &["context", "helper"]);
    assert!(!ambiguous.status.success());
    let error = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(error.contains("src/a.rs:1"), "{error}");
    assert!(error.contains("src/b.rs:1"), "{error}");

    let chosen = stdout(&run(root, &["context", "helper", "--path", "src/b.rs"]));
    assert!(chosen.contains("at src/b.rs:1"), "{chosen}");
}

#[test]
fn task_open_materialises_a_workspace_and_writes_its_context() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let base = head_oid(root);

    let json = json_stdout(&run(
        root,
        &[
            "--json", "task", "open", "parse", "--agent", "alice", "--branch", "feature",
        ],
    ));
    assert_eq!(json["command"], "task");
    assert_eq!(json["schema"], 1);
    assert_eq!(json["base"], base);
    assert_eq!(json["branch"], "feature");
    assert_eq!(json["symbol"]["name"], "parse");
    assert_eq!(json["symbol"]["path"], "src/lib.rs");
    assert_eq!(json["claims_skipped"], "no daemon");
    assert_eq!(json["claims"].as_array().map(Vec::len), Some(0));
    assert_eq!(json["env"]["ETYMON_AGENT"], "alice");
    assert_eq!(json["env"]["ETYMON_BASE"], base);

    let id = json["task"].as_str().expect("task").to_string();
    let workspace = PathBuf::from(json["root"].as_str().expect("root"));
    assert!(workspace.join("src/lib.rs").is_file());
    assert!(workspace.join(".etymon-workspace").is_file());

    let context = PathBuf::from(json["context"].as_str().expect("context"));
    let written = fs::read_to_string(&context).expect("context");
    let rendered = stdout(&run(root, &["context", "parse", "--rev", &base]));
    assert_eq!(written, rendered, "the context file is not the slice");

    assert!(stdout(&run(root, &["workspace", "list"])).contains(&id));

    let closed = run(root, &["task", "close", &id]);
    assert!(
        closed.status.success(),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    assert!(stdout(&closed).contains("released 0"));
    assert!(!workspace.exists(), "the task directory survived close");
    assert!(stdout(&run(root, &["workspace", "list"])).contains("no workspaces"));
}

#[test]
fn task_open_reports_a_claim_overlap_and_strict_refuses_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let daemon = start_daemon(root);

    let alice = json_stdout(&run(
        root,
        &["--json", "task", "open", "tokenize", "--agent", "alice"],
    ));
    assert_eq!(alice["claims"].as_array().map(Vec::len), Some(1), "{alice}");
    assert_eq!(alice["conflicts"].as_array().map(Vec::len), Some(0));

    let bob = json_stdout(&run(
        root,
        &["--json", "task", "open", "tokenize", "--agent", "bob"],
    ));
    assert_eq!(bob["conflicts"][0]["prefix"], "src/lib.rs", "{bob}");
    assert_eq!(bob["conflicts"][0]["holder"], "alice", "{bob}");
    assert_eq!(bob["claims"].as_array().map(Vec::len), Some(0));

    let strict = run(
        root,
        &["task", "open", "tokenize", "--agent", "carol", "--strict"],
    );
    assert!(!strict.status.success());
    let error = String::from_utf8_lossy(&strict.stderr);
    assert!(error.contains("claims overlap"), "{error}");
    assert!(error.contains("alice"), "{error}");

    let id = alice["task"].as_str().expect("task");
    let closed = run(root, &["task", "close", id]);
    assert!(
        closed.status.success(),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    assert!(stdout(&closed).contains("released 1"));
    assert!(stdout(&run(root, &["claim", "list"])).contains("no claims"));
    drop(daemon);
}

#[test]
fn task_close_refuses_a_dirty_workspace_without_force() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let json = json_stdout(&run(
        root,
        &["--json", "task", "open", "tokenize", "--agent", "alice"],
    ));
    let id = json["task"].as_str().expect("task").to_string();
    let workspace = PathBuf::from(json["root"].as_str().expect("root"));
    fs::write(
        workspace.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n",
    )
    .expect("write");

    let refused = run(root, &["task", "close", &id]);
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("uncommitted changes"), "{error}");
    assert!(error.contains("src/lib.rs"), "{error}");

    assert!(
        run(root, &["task", "close", &id, "--force"])
            .status
            .success()
    );
    assert!(!workspace.exists());

    let unknown = run(root, &["task", "close", &"0".repeat(32)]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("unknown task"));
}

#[test]
fn a_commit_never_records_the_git_database() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    fs::create_dir_all(root.join(".git/objects")).expect("mkdir");
    fs::write(root.join(".git/HEAD"), b"ref: refs/heads/main\n").expect("write");
    fs::write(root.join(".git/objects/blob"), b"junk\n").expect("write");
    fs::write(root.join("lib.rs"), b"pub fn a() {}\n").expect("write");
    assert!(run(root, &["init"]).status.success());
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let listing = stdout(&run(root, &["ls-files"]));
    assert!(listing.contains("lib.rs"), "{listing}");
    assert!(!listing.contains(".git"), "{listing}");

    // A `.git` file, the pointer a checked-out submodule carries, is metadata too.
    fs::remove_dir_all(root.join(".git")).expect("remove");
    fs::write(root.join(".git"), b"gitdir: ../modules/sub\n").expect("write");
    fs::write(root.join("other.rs"), b"pub fn b() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let listing = stdout(&run(root, &["ls-files"]));
    assert!(listing.contains("other.rs"), "{listing}");
    assert!(!listing.contains(".git"), "{listing}");
}

#[test]
fn map_and_outline_honour_a_limit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(
        root.join("lib.rs"),
        b"pub fn a() -> usize {\n    b()\n}\n\npub fn b() -> usize {\n    1\n}\n\npub fn c() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let full = json_stdout(&run(root, &["--json", "map"]));
    let total = full["nodes"].as_array().expect("nodes").len();
    assert!(total > 3, "{full}");

    // The cap keeps whole nodes and drops the edges that lost an endpoint.
    let capped = json_stdout(&run(root, &["--json", "map", "--limit", "3"]));
    let nodes = capped["nodes"].as_array().expect("nodes");
    assert_eq!(nodes.len(), 3);
    assert_eq!(capped["truncated"], true);
    assert_eq!(capped["total_nodes"], total);
    let kept: Vec<u64> = nodes
        .iter()
        .filter_map(|node| node["id"].as_u64())
        .collect();
    for edge in capped["edges"].as_array().expect("edges") {
        assert!(
            kept.contains(&edge["from"].as_u64().expect("from")),
            "{edge}"
        );
        assert!(kept.contains(&edge["to"].as_u64().expect("to")), "{edge}");
    }

    // Outline stops at a declaration boundary and says what it left out.
    let text = stdout(&run(root, &["outline", "--limit", "2"]));
    assert_eq!(text.matches("  pub fn").count(), 2, "{text}");
    assert!(
        text.contains("# truncated: 1 declaration omitted"),
        "{text}"
    );
    let json = json_stdout(&run(root, &["--json", "outline", "--limit", "2"]));
    assert_eq!(json["truncated"], true);
    assert_eq!(json["omitted"], 1);

    // Zero is no limit, which is what the other tests rely on.
    let unlimited = json_stdout(&run(root, &["--json", "outline", "--limit", "0"]));
    assert_eq!(unlimited["truncated"], false);
    assert_eq!(unlimited["omitted"], 0);
}

#[test]
fn dead_code_reports_the_function_nothing_calls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(
        root.join("lib.rs"),
        b"pub fn used() -> usize {\n    helper()\n}\n\nfn helper() -> usize {\n    1\n}\n\nfn orphan() -> usize {\n    2\n}\n\npub fn _ignored() -> usize {\n    3\n}\n\nfn main() {\n    used();\n}\n\nmod tests {\n    fn checks_the_orphan() {}\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    // Only the function no resolved edge reaches: not the callee, not `main`,
    // not a name starting with `_`, not an in-file test module.
    let text = stdout(&run(root, &["dead-code"]));
    assert!(text.contains("orphan"), "{text}");
    for absent in ["helper", "_ignored", "checks_the_orphan", "used"] {
        assert!(
            !text.contains(absent),
            "{absent} should not be listed: {text}"
        );
    }
    let json = json_stdout(&run(root, &["--json", "dead-code"]));
    assert_eq!(json["schema"], 1);
    let candidates = json["candidates"].as_array().expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["name"], "orphan");
    assert_eq!(candidates[0]["line"], 9);
    assert_eq!(candidates[0]["path"], "lib.rs");

    // A path filter that matches nothing says so.
    let empty = stdout(&run(root, &["dead-code", "--path", "nothing/"]));
    assert!(empty.contains("no function without a caller"), "{empty}");
}

#[test]
fn names_lists_symbols_and_completion_can_use_them() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(
        root.join("a.rs"),
        b"pub fn alpha() -> usize {\n    1\n}\n\npub struct Cache;\n\nimpl Cache {\n    pub fn get(&self) -> usize {\n        1\n    }\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let names = stdout(&run(root, &["names"]));
    assert_eq!(
        names.lines().collect::<Vec<_>>(),
        ["Cache", "Cache::get", "alpha"]
    );
    assert_eq!(
        stdout(&run(root, &["names", "--prefix", "Ca"]))
            .lines()
            .count(),
        2
    );
    assert_eq!(stdout(&run(root, &["names", "--prefix", "zz"])), "");
    assert_eq!(stdout(&run(root, &["names", "--path", "nothing/"])), "");

    // The generated script stays valid bash, and the block is opt-in.
    let plain = stdout(&run(root, &["completion", "bash"]));
    assert!(!plain.contains("_etymon_with_symbols"), "block is opt-in");
    let script = stdout(&run(root, &["completion", "bash", "--symbols"]));
    assert!(script.contains("_etymon_with_symbols"), "{script}");
    assert!(script.contains("etymon names --prefix"), "{script}");
    let parsed = std::process::Command::new("bash")
        .arg("-n")
        .arg("-c")
        .arg(&script)
        .output();
    if let Ok(parsed) = parsed {
        assert!(parsed.status.success(), "{:?}", parsed);
    }
}

#[test]
fn fsck_warns_about_paths_that_collide_by_case() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("Foo.rs"), b"a\n").expect("write");
    fs::write(root.join("foo.rs"), b"b\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    // A warning, not an error: the object is valid, the checkout may not be.
    let checked = run(root, &["fsck"]);
    assert!(checked.status.success());
    let text = stdout(&checked);
    assert!(text.contains("warning: path-collision"), "{text}");
    assert!(text.contains("Foo.rs") && text.contains("foo.rs"), "{text}");

    let json = json_stdout(&run(root, &["--json", "fsck"]));
    assert_eq!(json["ok"], true);
    assert_eq!(json["warnings"].as_array().expect("warnings").len(), 1);

    // Distinct names collide with nothing.
    let clean = tempfile::tempdir().expect("tempdir");
    assert!(run(clean.path(), &["init"]).status.success());
    fs::write(clean.path().join("Foo.rs"), b"a\n").expect("write");
    fs::write(clean.path().join("bar.rs"), b"b\n").expect("write");
    assert!(run(clean.path(), &["commit", "-m", "one"]).status.success());
    let text = stdout(&run(clean.path(), &["fsck"]));
    assert!(!text.contains("path-collision"), "{text}");
}

#[test]
fn origin_reports_the_copy_of_a_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(
        root.join("a.rs"),
        b"pub fn original(a: usize, b: usize) -> usize {\n    let total = a + b;\n    let doubled = total * 2;\n    doubled + total\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("b.rs"),
        b"pub fn copy(a: usize, b: usize) -> usize {\n    let total = a + b;\n    let doubled = total * 2;\n    doubled + total\n}\n\nfn tiny() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    // The copy is found from either side, at similarity 1.
    let text = stdout(&run(root, &["origin", "original"]));
    assert!(text.contains("copy"), "{text}");
    assert!(text.contains("1.00"), "{text}");
    assert!(!text.contains("tiny"), "{text}");
    let json = json_stdout(&run(root, &["--json", "origin", "copy"]));
    assert_eq!(json["schema"], 1);
    assert_eq!(json["matches"][0]["name"], "original");
    assert_eq!(json["matches"][0]["similarity"], 1.0);
    assert_eq!(json["threshold"], 0.6);

    // A body nobody resembles is not a match, and the order is stable.
    let lone = stdout(&run(root, &["origin", "tiny"]));
    assert!(lone.contains("no symbol above"), "{lone}");
    let first = stdout(&run(root, &["origin", "original"]));
    let second = stdout(&run(root, &["origin", "original"]));
    assert_eq!(first, second);
}

#[test]
fn blame_is_not_taken_by_a_commit_that_only_reformats() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.rs"), b"pub fn one() -> usize {\n    1\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "real"]).status.success());
    let first = json_stdout(&run(root, &["--json", "blame", "a.rs"]));
    let author = first["symbols"][0]["commit"].clone();

    // Blank lines and a comment: `cargo fmt` and a tidy-up, no token moved.
    fs::write(
        root.join("a.rs"),
        b"// a note about the one\npub fn one() -> usize {\n\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "fmt"]).status.success());

    // The walk compares fingerprints, so the reformat never takes the blame.
    let second = json_stdout(&run(root, &["--json", "blame", "a.rs"]));
    assert_eq!(second["symbols"][0]["commit"], author);
    assert_eq!(second["symbols"][0]["change"], "added");

    let history = json_stdout(&run(root, &["--json", "history", "one"]));
    assert_eq!(history["steps"].as_array().expect("steps").len(), 1);
}

#[test]
fn audit_journal_attributes_a_symbol_to_its_entries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.rs"), b"pub fn one() -> usize {\n    1\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    fs::write(
        root.join("a.rs"),
        b"pub fn one() -> usize {\n    2\n}\n\npub fn two() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    // Every line stands on its own, so `jq` and `head` work on the stream.
    let text = stdout(&run(root, &["audit", "journal"]));
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect();
    assert!(
        lines.iter().any(|line| line["operation"] == "ref.updated"),
        "{text}"
    );
    assert!(lines.iter().all(|line| line["kind"] == "entry"), "{text}");
    let actor = lines[0]["actor"].as_str().expect("actor").to_string();
    assert!(!actor.is_empty());

    let symbol = stdout(&run(root, &["audit", "journal", "--symbol", "one"]));
    let lines: Vec<serde_json::Value> = symbol
        .lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect();
    assert_eq!(lines.len(), 2, "{symbol}");
    assert_eq!(lines[0]["change"], "modified");
    assert_eq!(lines[1]["change"], "added");
    assert_eq!(lines[0]["symbol"], "one");
    assert!(lines.iter().all(|line| line["actor"] == actor.as_str()));

    // The actor filter keeps one principal, and an unknown one keeps nothing.
    let mine = stdout(&run(root, &["audit", "journal", "--actor", &actor]));
    // Two commits, three operations each: created, sealed, ref moved.
    assert_eq!(mine.lines().count(), 6, "{mine}");
    assert!(mine.lines().all(|line| {
        serde_json::from_str::<serde_json::Value>(line).expect("a JSON line")["actor"]
            == actor.as_str()
    }));
    assert!(stdout(&run(root, &["audit", "journal", "--actor", "nobody"])).is_empty());
}

#[test]
fn api_diff_reports_only_the_public_surface() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn kept(x: usize) -> usize {\n    x\n}\n\npub fn grows(x: usize) -> usize {\n    x\n}\n\npub fn gone() -> usize {\n    1\n}\n\nfn hidden() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn kept(x: usize) -> usize {\n    x + 1\n}\n\npub fn grows(x: usize, y: usize) -> usize {\n    x + y\n}\n\npub fn fresh() -> usize {\n    3\n}\n\nfn hidden() -> usize {\n    9\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let text = stdout(&run(root, &["api-diff", "HEAD~1", "HEAD"]));
    assert!(text.contains("+ crate::fresh"), "{text}");
    assert!(text.contains("- crate::gone"), "{text}");
    assert!(text.contains("~ crate::grows"), "{text}");
    // A body-only edit and a private helper are not the public surface.
    assert!(!text.contains("kept"), "{text}");
    assert!(!text.contains("hidden"), "{text}");
    assert!(text.contains("1 added, 1 removed, 1 changed"), "{text}");

    let json = json_stdout(&run(root, &["--json", "api-diff", "HEAD~1", "HEAD"]));
    assert_eq!(json["schema"], 1);
    assert_eq!(json["drift"], true);
    assert_eq!(json["added"][0]["name"], "fresh");
    assert_eq!(json["removed"][0]["name"], "gone");
    assert_eq!(json["changed"][0]["name"], "grows");

    // `--check` is the CI gate: it fails on drift and passes when nothing moved.
    let drift = run(root, &["api-diff", "HEAD~1", "HEAD", "--check"]);
    assert_eq!(drift.status.code(), Some(1));
    let steady = run(root, &["api-diff", "HEAD", "HEAD", "--check"]);
    assert!(steady.status.success());
    assert!(stdout(&steady).contains("no change in the public surface"));
}

#[test]
fn outline_prints_public_declarations_and_no_bodies() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::create_dir_all(root.join("web")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn public_api() -> usize {\n    let hidden_token = 42;\n    hidden_token\n}\n\nfn private_helper() -> usize {\n    0\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/app.py"),
        b"def public_function():\n    return 1\n\n\ndef _private_function():\n    return 2\n",
    )
    .expect("write");
    fs::write(
        root.join("web/only.js"),
        b"function loose() {\n  return 1;\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let text = stdout(&run(root, &["outline"]));
    assert!(text.contains("public_api"), "{text}");
    assert!(!text.contains("private_helper"), "{text}");
    assert!(!text.contains("hidden_token"), "a body leaked: {text}");
    assert!(text.contains("public_function"), "{text}");
    assert!(!text.contains("_private_function"), "{text}");

    // The same revision gives the same bytes.
    assert_eq!(text, stdout(&run(root, &["outline"])));

    let json = json_stdout(&run(root, &["--json", "outline"]));
    assert_eq!(json["schema"], 1);
    assert_eq!(json["truncated"], false);
    assert_eq!(json["omitted"], 0);
    let modules = json["modules"].as_array().expect("modules");
    let names = modules
        .iter()
        .map(|module| module["module"].as_str().expect("module"))
        .collect::<Vec<_>>();
    assert!(names.iter().any(|name| name.contains("web")), "{names:?}");
    // A module whose language carries no visibility marker says so.
    let unmarked = modules
        .iter()
        .find(|module| {
            module["module"]
                .as_str()
                .is_some_and(|name| name.contains("web"))
        })
        .expect("the javascript module");
    assert_eq!(unmarked["all_visible"], true, "{unmarked}");
    assert_eq!(unmarked["declarations"][0]["visibility"], "unknown");

    let rust = modules
        .iter()
        .find(|module| {
            module["declarations"][0]["path"]
                .as_str()
                .is_some_and(|path| path == "src/lib.rs")
        })
        .expect("the rust module");
    assert_eq!(rust["all_visible"], false);
    assert_eq!(
        rust["declarations"].as_array().expect("declarations").len(),
        1
    );
    assert_eq!(rust["declarations"][0]["visibility"], "public");
}

#[test]
fn outline_stops_at_a_declaration_boundary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    let mut library = String::new();
    for index in 0..12 {
        library.push_str(&format!(
            "pub fn exported_{index}(value: usize) -> usize {{\n    value + {index}\n}}\n\n"
        ));
    }
    fs::write(root.join("src/lib.rs"), library).expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let json = json_stdout(&run(root, &["--json", "outline", "--max-bytes", "200"]));
    assert_eq!(json["truncated"], true, "{json}");
    let omitted = json["omitted"].as_u64().expect("omitted") as usize;
    assert!(omitted > 0, "{json}");
    let modules = json["modules"].as_array().expect("modules");
    let emitted = modules
        .iter()
        .map(|module| {
            module["declarations"]
                .as_array()
                .expect("declarations")
                .len()
        })
        .sum::<usize>();
    assert_eq!(emitted + omitted, 12, "{json}");
    assert!(
        modules.iter().any(|module| module["truncated"] == true),
        "{json}"
    );

    let text = stdout(&run(root, &["outline", "--max-bytes", "200"]));
    assert!(
        text.contains(&format!("# truncated: {omitted} declarations omitted")),
        "{text}"
    );
    // Every emitted declaration is a whole line, never half of one.
    for line in text.lines().filter(|line| line.starts_with("  ")) {
        assert!(
            line.trim_end().ends_with("usize"),
            "a half declaration: {line:?}"
        );
    }
    assert_eq!(
        text.lines().filter(|line| line.starts_with("  ")).count(),
        emitted
    );
}

#[test]
fn outline_keeps_only_the_requested_subtree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::create_dir_all(root.join("other")).expect("mkdir");
    fs::write(
        root.join("src/a.rs"),
        b"pub fn in_src() -> usize {\n    1\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("other/b.rs"),
        b"pub fn in_other() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let text = stdout(&run(root, &["outline", "--path", "other"]));
    assert!(text.contains("in_other"), "{text}");
    assert!(!text.contains("in_src"), "{text}");

    let json = json_stdout(&run(root, &["--json", "outline", "--path", "other"]));
    let modules = json["modules"].as_array().expect("modules");
    assert_eq!(modules.len(), 1, "{json}");
    assert_eq!(modules[0]["declarations"][0]["path"], "other/b.rs");
}

#[test]
fn risk_scores_a_busy_symbol_above_a_lonely_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    let mut library = String::from(
        "pub fn lonely() -> usize {\n    1\n}\n\npub fn busy() -> usize {\n    2\n}\n",
    );
    for index in 0..10 {
        library.push_str(&format!(
            "\npub fn caller{index}() -> usize {{\n    busy()\n}}\n"
        ));
    }
    fs::write(root.join("src/lib.rs"), library).expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::lonely;\n\n#[test]\nfn lonely_works() {\n    assert_eq!(lonely(), 1);\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let lonely = json_stdout(&run(root, &["--json", "risk", "lonely"]));
    let busy = json_stdout(&run(root, &["--json", "risk", "busy"]));
    assert_eq!(lonely["schema"], 1);
    assert_eq!(lonely["mode"], "symbol");
    assert!(
        busy["score"].as_i64().expect("score") > lonely["score"].as_i64().expect("score"),
        "busy {busy} did not score above lonely {lonely}"
    );

    let factors = lonely["factors"].as_array().expect("factors");
    let names = factors
        .iter()
        .map(|factor| factor["name"].as_str().expect("name"))
        .collect::<Vec<_>>();
    assert_eq!(
        names,
        ["fan-in", "reach", "exported", "untested", "churn", "young"]
    );
    let factor = |json: &serde_json::Value, name: &str| {
        json["factors"]
            .as_array()
            .expect("factors")
            .iter()
            .find(|factor| factor["name"] == name)
            .cloned()
            .expect(name)
    };
    assert_eq!(factor(&busy, "fan-in")["value"], 10);
    assert_eq!(factor(&lonely, "untested")["points"], 0, "{lonely}");
    assert_eq!(factor(&busy, "untested")["points"], 25, "{busy}");

    // The same revision and flags give the same answer.
    let once = stdout(&run(root, &["risk", "busy"]));
    let twice = stdout(&run(root, &["risk", "busy"]));
    assert_eq!(once, twice);

    let file = json_stdout(&run(root, &["--json", "risk", "src/lib.rs"]));
    assert_eq!(file["mode"], "file", "{file}");

    let unknown = run(root, &["risk", "no_such_thing"]);
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no symbol or file named"));
}

#[test]
fn affected_tests_lists_tests_reached_by_a_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::tokenize;\n\n#[test]\nfn checks() {\n    let _ = tokenize(\"ab\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let human = stdout(&run(root, &["affected-tests", &old, &new]));
    assert!(human.contains("tests/check.rs"), "{human}");
    assert!(human.contains("checks"), "{human}");

    let report = json_stdout(&run(root, &["affected-tests", &old, &new, "--json"]));
    assert_eq!(report["command"], "affected-tests");
    assert_eq!(report["base"], old);
    assert_eq!(report["revision"], new);
    assert!(
        report["tests"]
            .as_array()
            .expect("tests")
            .iter()
            .any(|test| test["path"] == "tests/check.rs")
    );
}

#[test]
fn portable_semantic_artifacts_publish_and_fetch() {
    let source = tempfile::tempdir().expect("tempdir");
    let root = source.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn helper(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    // A semantic command fills both the local cache and the portable store.
    assert!(run(root, &["callers", "helper"]).status.success());
    let listed = json_stdout(&run(root, &["index", "list", "--json"]));
    assert!(listed["count"].as_u64().expect("count") >= 1, "{listed}");

    let mut server = Server::bind(Store::open(root.join(".etymon")), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();
    let published = stdout(&run(root, &["index", "publish", "--server", &addr]));
    let manifest = published.trim();
    assert_eq!(manifest.len(), 64, "{published}");

    let target = tempfile::tempdir().expect("tempdir");
    assert!(run(target.path(), &["init"]).status.success());
    let fetched = run(
        target.path(),
        &["index", "fetch", manifest, "--server", &addr],
    );
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    let target_list = json_stdout(&run(target.path(), &["index", "list", "--json"]));
    assert_eq!(
        target_list["count"].as_u64().expect("count"),
        listed["count"].as_u64().expect("count")
    );
    let verified = run(target.path(), &["index", "verify"]);
    assert!(
        verified.status.success(),
        "{}",
        String::from_utf8_lossy(&verified.stderr)
    );
    server.shutdown();
}

#[test]
fn map_exports_the_code_graph() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/render.rs"),
        b"use crate::parse;\n\npub fn render(input: &str) -> usize {\n    parse(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let map = json_stdout(&run(root, &["map", "--json"]));
    assert_eq!(map["command"], "map");
    assert_eq!(map["schema"], 1);
    assert_eq!(map["truncated"], false);
    let nodes = map["nodes"].as_array().expect("nodes");
    let edges = map["edges"].as_array().expect("edges");
    let symbol = |name: &str| {
        nodes
            .iter()
            .find(|node| node["kind"] == "symbol" && node["name"] == name)
            .unwrap_or_else(|| panic!("symbol {name}"))["id"]
            .as_u64()
            .expect("id")
    };
    assert!(edges.iter().any(|edge| {
        edge["kind"] == "call"
            && edge["from"] == symbol("parse")
            && edge["to"] == symbol("tokenize")
            && edge["confidence"] == "resolved"
    }));
    assert!(
        edges
            .iter()
            .any(|edge| edge["kind"] == "import" && edge["to"] == symbol("parse"))
    );

    let human = stdout(&run(root, &["map"]));
    assert!(human.contains("nodes:"), "{human}");
    assert!(human.contains("edges:"), "{human}");
    assert!(human.contains("symbols"), "{human}");
}

#[test]
fn map_can_focus_on_a_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/render.rs"),
        b"use crate::parse;\n\npub fn render(input: &str) -> usize {\n    parse(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let callers = json_stdout(&run(
        root,
        &[
            "map",
            "--around",
            "tokenize",
            "--depth",
            "1",
            "--direction",
            "callers",
            "--json",
        ],
    ));
    assert_eq!(callers["focus"], "tokenize");
    assert_eq!(callers["direction"], "callers");
    let nodes = callers["nodes"].as_array().expect("nodes");
    let node = |name: &str| {
        nodes
            .iter()
            .find(|node| node["name"] == name)
            .unwrap_or_else(|| panic!("node {name}"))
    };
    assert_eq!(node("tokenize")["distance"], 0);
    assert_eq!(node("parse")["distance"], 1);
    assert!(nodes.iter().all(|node| node["name"] != "render"));

    let both = json_stdout(&run(
        root,
        &[
            "map",
            "--around",
            "tokenize",
            "--depth",
            "2",
            "--direction",
            "both",
            "--json",
        ],
    ));
    assert_eq!(both["depth"], 2);
    assert_eq!(both["direction"], "both");
    let nodes = both["nodes"].as_array().expect("nodes");
    assert_eq!(
        nodes
            .iter()
            .find(|node| node["name"] == "render")
            .expect("render")["distance"],
        2
    );

    let human = stdout(&run(
        root,
        &[
            "map",
            "--around",
            "tokenize",
            "--depth",
            "1",
            "--direction",
            "callers",
        ],
    ));
    assert!(
        human.contains("around tokenize depth 1 (callers)"),
        "{human}"
    );
}

#[test]
fn map_changed_keeps_changed_symbols_and_their_callers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n\npub fn render(input: &str) -> usize {\n    parse(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n\npub fn render(input: &str) -> usize {\n    parse(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let map = json_stdout(&run(root, &["map", "--changed", &old, &new, "--json"]));
    assert_eq!(map["base"], old);
    assert_eq!(map["revision"], new);
    assert_eq!(map["changes"], 1);
    let nodes = map["nodes"].as_array().expect("nodes");
    let node = |name: &str| {
        nodes
            .iter()
            .find(|node| node["name"] == name)
            .unwrap_or_else(|| panic!("node {name}"))
    };
    assert_eq!(node("tokenize")["status"], "changed");
    assert_eq!(node("tokenize")["distance"], 0);
    assert_eq!(node("parse")["distance"], 1);
    assert!(nodes.iter().all(|node| node["name"] != "render"));
    assert!(
        map["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .any(|edge| edge["kind"] == "call" && edge["from"] == 1 && edge["to"] == 0)
    );

    let human = stdout(&run(root, &["map", "--changed", &old, &new]));
    assert!(human.contains("changed"), "{human}");
    assert!(human.contains("caller"), "{human}");
}

#[test]
fn map_changed_keeps_a_removed_symbol_and_its_old_callers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let map = json_stdout(&run(root, &["map", "--changed", &old, &new, "--json"]));
    let nodes = map["nodes"].as_array().expect("nodes");
    let tokenize = nodes
        .iter()
        .find(|node| node["name"] == "tokenize")
        .expect("removed tokenize");
    assert_eq!(tokenize["status"], "removed");
    assert_eq!(tokenize["distance"], 0);
    assert!(
        nodes
            .iter()
            .any(|node| node["name"] == "parse" && node["distance"] == 1)
    );
    assert!(
        map["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .any(|edge| edge["kind"] == "call")
    );
}

#[test]
fn map_changed_marks_a_test_caller() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::tokenize;\n\n#[test]\nfn checks() {\n    let _ = tokenize(\"ab\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let map = json_stdout(&run(root, &["map", "--changed", &old, &new, "--json"]));
    let checks = map["nodes"]
        .as_array()
        .expect("nodes")
        .iter()
        .find(|node| node["name"] == "checks")
        .expect("test caller");
    assert_eq!(checks["distance"], 1);
    assert_eq!(checks["test"], true);
    assert!(
        map["edges"]
            .as_array()
            .expect("edges")
            .iter()
            .any(|edge| edge["kind"] == "test")
    );
}

fn head_oid(root: &Path) -> String {
    json_stdout(&run(root, &["log", "--json"]))["commits"][0]["oid"]
        .as_str()
        .expect("oid")
        .to_string()
}

#[test]
fn map_writes_a_self_contained_html_view() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let path = root.join("map.html");
    let output = run(
        root,
        &[
            "map",
            "--around",
            "tokenize",
            "--depth",
            "1",
            "--html",
            path.to_str().expect("utf8"),
        ],
    );
    assert!(output.status.success());
    let html = fs::read_to_string(&path).expect("html");
    assert!(html.starts_with("<!doctype html>"), "{html}");
    assert!(html.contains("<canvas id=\"map\">"), "{html}");
    assert!(html.contains("id=\"q\""), "{html}");
    assert!(html.contains("id=\"results\""), "{html}");
    assert!(html.contains("id=\"details\""), "{html}");
    assert!(html.contains("Search name, path or module"), "{html}");
    assert!(html.contains("\"focus\":\"tokenize\""), "{html}");
    assert!(!html.contains("https://"), "{html}");
    assert!(!html.contains("http://"), "{html}");
}

#[test]
fn a_signed_semantic_manifest_publishes_and_fetches() {
    let source = tempfile::tempdir().expect("tempdir");
    let root = source.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn helper(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["callers", "helper"]).status.success());

    let key = source.path().join("signing.key");
    let public = stdout(&run(
        root,
        &["index", "keygen", "--out", key.to_str().expect("key path")],
    ))
    .trim()
    .to_string();
    assert_eq!(public.len(), 64, "{public}");

    let mut server = Server::bind(Store::open(root.join(".etymon")), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();
    let published = stdout(&run(
        root,
        &[
            "index",
            "publish",
            "--server",
            &addr,
            "--sign-key",
            key.to_str().expect("key path"),
        ],
    ));
    let signed = published
        .lines()
        .find_map(|line| line.strip_prefix("signed "))
        .expect("signed oid")
        .trim()
        .to_string();
    assert_eq!(signed.len(), 64, "{published}");

    let target = tempfile::tempdir().expect("tempdir");
    assert!(run(target.path(), &["init"]).status.success());
    let fetched = run(
        target.path(),
        &[
            "index",
            "fetch",
            &signed,
            "--server",
            &addr,
            "--verify-key",
            &public,
        ],
    );
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    assert!(stdout(&fetched).contains("signed by"));
    assert!(stdout(&fetched).contains("(verified)"));

    let unverified = run(
        target.path(),
        &["index", "fetch", &signed, "--server", &addr],
    );
    assert!(
        unverified.status.success(),
        "{}",
        String::from_utf8_lossy(&unverified.stderr)
    );
    assert!(stdout(&unverified).contains("not verified"));

    let other = source.path().join("other.key");
    let other_public = stdout(&run(
        root,
        &[
            "index",
            "keygen",
            "--out",
            other.to_str().expect("key path"),
        ],
    ))
    .trim()
    .to_string();
    let rejected = run(
        target.path(),
        &[
            "index",
            "fetch",
            &signed,
            "--server",
            &addr,
            "--verify-key",
            &other_public,
        ],
    );
    assert!(!rejected.status.success());
    server.shutdown();
}

#[test]
fn semantic_commands_read_python_and_javascript() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/tokenize.py"),
        b"def tokenize(text):\n    return text.split()\n",
    )
    .expect("write");
    fs::write(
        root.join("src/parse.py"),
        b"from tokenize import tokenize\n\ndef parse(text):\n    return tokenize(text)\n",
    )
    .expect("write");
    fs::write(
        root.join("src/render.js"),
        b"import { parse } from './parse';\n\nexport function render(text) {\n    return parse(text);\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "polyglot"]).status.success());

    let symbols = stdout(&run(root, &["symbols", "src/tokenize.py"]));
    assert!(
        symbols.contains("function") && symbols.contains("tokenize"),
        "{symbols}"
    );

    let callers = stdout(&run(root, &["callers", "tokenize"]));
    assert!(callers.contains("parse"), "{callers}");
    assert!(callers.contains("src/parse.py"), "{callers}");

    let impact = stdout(&run(root, &["impact", "tokenize"]));
    assert!(impact.contains("parse"), "{impact}");
    assert!(impact.contains("render"), "{impact}");
}

#[test]
fn a_call_inside_a_macro_is_seen() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\nfn main() {\n    println!(\"{}\", tokenize(\"hello\"));\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let callers = stdout(&run(root, &["callers", "tokenize"]));
    assert!(callers.contains("main"), "{callers}");
    assert!(callers.contains("src/lib.rs:6"), "{callers}");
}

#[test]
fn a_call_across_files_is_followed_through_its_import() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub mod parse;\npub mod render;\n\npub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/parse.rs"),
        b"use crate::tokenize;\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/render.rs"),
        b"use crate::parse::parse;\n\npub fn render(input: &str) -> usize {\n    parse(input) + 1\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/main.rs"),
        b"use crate::render::render;\n\nfn main() {\n    let _ = render(\"hello\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let callers = stdout(&run(root, &["callers", "tokenize"]));
    assert!(callers.contains("parse"), "{callers}");
    assert!(callers.contains("src/parse.rs:4"), "{callers}");

    let impact = stdout(&run(root, &["impact", "tokenize"]));
    assert!(impact.contains("parse"), "{impact}");
    assert!(impact.contains("render"), "{impact}");
    assert!(impact.contains("main"), "{impact}");
}

#[test]
fn a_self_import_resolves_inside_its_own_module() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub mod a;\n").expect("write");
    fs::write(
        root.join("src/a.rs"),
        b"use self::inner::helper;\n\npub mod inner {\n    pub fn helper() -> usize {\n        1\n    }\n}\n\npub fn entry() -> usize {\n    helper()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let callers = stdout(&run(root, &["callers", "helper"]));
    assert!(callers.contains("entry"), "{callers}");
    assert!(callers.contains("src/a.rs:10"), "{callers}");
}

#[test]
fn review_draws_the_change_grouped_by_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str) -> usize {\n    tokenize(input) * 2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "before"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn parse(input: &str, twice: bool) -> usize {\n    let tokens = tokenize(input);\n    if twice { tokens * 2 } else { tokens }\n}\n\npub fn extra() -> usize {\n    42\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let screen = stdout(&run(
        root,
        &["review", "before", "main", "--once", "--view", "changes"],
    ));
    assert!(screen.contains("src/lib.rs"), "{screen}");
    assert!(screen.contains("modified"), "{screen}");
    assert!(screen.contains("function parse"), "{screen}");
    assert!(screen.contains("added"), "{screen}");
    assert!(screen.contains("function extra"), "{screen}");
    assert!(screen.contains("q quit"), "{screen}");
    assert!(
        screen.contains("- pub fn parse(input: &str) -> usize {"),
        "{screen}"
    );
    assert!(
        screen.contains("+ pub fn parse(input: &str, twice: bool) -> usize {"),
        "{screen}"
    );
}

#[test]
fn a_rename_on_one_branch_and_an_edit_on_the_other_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    let elsewhere = dir.path().join("feature-workspace");
    let checkout = run(
        root,
        &["checkout", "feature", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    let feature_commit = run(&elsewhere, &["commit", "-m", "rename parse"]);
    assert!(
        feature_commit.status.success(),
        "{}",
        String::from_utf8_lossy(&feature_commit.stderr)
    );

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    let trimmed = input.trim();\n    trimmed.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "edit parse"]).status.success());

    let report = stdout(&run(root, &["conflicts", "main", "feature"]));
    assert!(report.contains("conflict"), "{report}");
    assert!(report.contains("function parse"), "{report}");
    assert!(report.contains("renamed parse → tokenize"), "{report}");
    assert!(report.contains("modified in src/lib.rs"), "{report}");
    assert!(
        report.contains("1 conflict, 0 both edited, 0 agreed"),
        "{report}"
    );
}

#[test]
fn two_branches_that_touched_different_symbols_have_no_conflict() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    let elsewhere = dir.path().join("feature-workspace");
    let checkout = run(
        root,
        &["checkout", "feature", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 7\n}\n",
    )
    .expect("write");
    assert!(
        run(&elsewhere, &["commit", "-m", "edit walk"])
            .status
            .success()
    );

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    let trimmed = input.trim();\n    trimmed.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "edit parse"]).status.success());

    let report = stdout(&run(root, &["conflicts", "main", "feature"]));
    assert!(
        report.contains("0 conflicts, 0 both edited, 0 agreed"),
        "{report}"
    );
}

#[test]
fn integrate_refuses_a_merge_a_text_merge_would_wave_through() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    let elsewhere = dir.path().join("feature-workspace");
    let checkout = run(
        root,
        &["checkout", "feature", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(
        run(&elsewhere, &["commit", "-m", "rename parse"])
            .status
            .success()
    );

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    let trimmed = input.trim();\n    trimmed.len()\n}\n\npub fn walk(input: &str) -> usize {\n    input.len() * 3\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "edit parse"]).status.success());

    let before = stdout(&run(root, &["branch"]));
    let integrate = run(root, &["integrate", "feature"]);
    assert!(!integrate.status.success(), "{integrate:?}");
    let said = format!(
        "{}{}",
        stdout(&integrate),
        String::from_utf8_lossy(&integrate.stderr)
    );
    assert!(said.contains("semantic conflict"), "{said}");
    assert!(said.contains("renamed parse → tokenize"), "{said}");

    let after = stdout(&run(root, &["branch"]));
    assert_eq!(before, after, "nothing should have been written");
}

#[test]
fn a_workspace_outside_the_repository_can_integrate() {
    let repository = tempfile::tempdir().expect("tempdir");
    let elsewhere = tempfile::tempdir().expect("tempdir");
    let root = repository.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("lib.rs"), b"fn a() {}\nfn c() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());

    let work = elsewhere.path().join("work");
    let checkout = run(root, &["checkout", "alice", work.to_str().expect("utf8")]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(work.join("lib.rs"), b"fn a() { 1 }\nfn c() {}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "alice"]).status.success());

    fs::write(root.join("lib.rs"), b"fn a() {}\nfn c() { 3 }\n").expect("write");
    assert!(run(root, &["commit", "-m", "main"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(
        merged.status.success(),
        "{}",
        String::from_utf8_lossy(&merged.stderr)
    );
    assert_eq!(
        fs::read_to_string(work.join("lib.rs")).expect("read"),
        "fn a() { 1 }\nfn c() { 3 }\n"
    );
}

#[test]
fn a_second_daemon_refuses_to_start() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let _first = start_daemon(root);

    let second = run(root, &["daemon"]);
    assert!(!second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("another writer holds the log"),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
}

#[test]
fn the_daemon_keeps_the_stat_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let daemon = start_daemon(root);

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    assert!(
        root.join(".etymon/index").is_file(),
        "the daemon should leave a stat index"
    );

    let second = run(root, &["commit", "-m", "second"]);
    assert!(second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stdout).contains("nothing to commit"),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let third = run(root, &["commit", "-m", "third"]);
    assert!(third.status.success());
    assert!(
        !String::from_utf8_lossy(&third.stdout).contains("nothing to commit"),
        "{}",
        String::from_utf8_lossy(&third.stdout)
    );

    drop(daemon);
}

#[test]
fn a_commit_starts_a_daemon_when_there_is_none() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let first = alone(root, &["commit", "-m", "first"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let socket = root.join(".etymon/etyemond.sock");
    assert!(socket.exists(), "the commit did not start a daemon");
    assert!(
        root.join(".etymon/index").is_file(),
        "the daemon it started left no index"
    );

    let second = alone(root, &["commit", "-m", "second"]);
    assert!(second.status.success());
    assert!(
        String::from_utf8_lossy(&second.stdout).contains("nothing to commit"),
        "{}",
        String::from_utf8_lossy(&second.stdout)
    );

    assert!(alone(root, &["daemon", "--stop"]).status.success());
    for _ in 0..200 {
        if !socket.exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        !socket.exists(),
        "the daemon did not take its socket with it"
    );
}

#[test]
fn a_commit_without_a_daemon_keeps_its_own_stamps() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    // A socket file that answers nothing is not a daemon, and opting out means it
    // stays debris rather than being replaced.
    fs::write(root.join(".etymon/etyemond.sock"), b"").expect("write");

    // With no daemon to hand the stamps to, the commit keeps them itself: they
    // carry no watcher, so the next scan reuses them from the filesystem numbers
    // alone. Leaving them out cost a full re-hash of the worktree every time.
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    let bytes = fs::read(root.join(".etymon/index")).expect("the commit kept its stamps");
    let index = etymon_repo::Index::decode(&bytes).expect("a readable index");
    assert!(index.files().contains_key(b"a.txt".as_slice()));
    assert!(
        index.watcher().is_none(),
        "no daemon, so no watcher to attest"
    );

    let second = run(root, &["commit", "-m", "second"]);
    assert!(second.status.success());
    assert!(String::from_utf8_lossy(&second.stdout).contains("nothing to commit"));
}

#[test]
fn a_second_root_commit_records_what_changed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("keep.txt"), b"keep\n").expect("write");
    fs::write(root.join("gone.txt"), b"gone\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    // Written in the same second as the commit before, so the stamps are too fresh
    // to trust and the files are read again. The index is still the delta.
    fs::write(root.join("keep.txt"), b"changed\n").expect("write");
    fs::remove_file(root.join("gone.txt")).expect("remove");
    fs::write(root.join("new.txt"), b"new\n").expect("write");
    assert!(run(root, &["commit", "-m", "second"]).status.success());

    let out = root.join("out");
    let checkout = run(root, &["checkout", "main", "out"]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    assert_eq!(fs::read(out.join("keep.txt")).expect("read"), b"changed\n");
    assert_eq!(fs::read(out.join("new.txt")).expect("read"), b"new\n");
    assert!(!out.join("gone.txt").exists(), "a deleted file came back");
}

#[test]
fn a_workspace_commit_reads_what_the_daemon_watched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    fs::write(root.join("src/lib.rs"), b"fn a() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let work = root.join("work");
    assert!(
        run(root, &["checkout", "main", work.to_str().expect("path")])
            .status
            .success()
    );
    let daemon = start_daemon(root);

    // The first commit in a workspace is what tells the daemon to watch it.
    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let first = alone(&work, &["commit", "-m", "in the workspace"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let again = alone(&work, &["commit", "-m", "nothing"]);
    assert!(String::from_utf8_lossy(&again.stdout).contains("nothing to commit"));

    // Everything a watch can miss: a modification, an addition and a deletion, all
    // after the watch started.
    fs::write(work.join("src/new.rs"), b"fn b() {}\n").expect("write");
    fs::remove_file(work.join("src/lib.rs")).expect("remove");
    let third = alone(&work, &["commit", "-m", "third"]);
    assert!(
        third.status.success(),
        "{}",
        String::from_utf8_lossy(&third.stderr)
    );

    let watched = fs::read_dir(root.join(".etymon/workspaces"))
        .expect("workspaces")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path().join("stats"))
        .any(|stats| etymon_repo::Index::read(&stats).watcher().is_some());
    assert!(
        watched,
        "the workspace never recorded the watch it was given"
    );
    drop(daemon);

    let out = root.join("out");
    assert!(
        run(root, &["checkout", "main", out.to_str().expect("path")])
            .status
            .success()
    );
    assert_eq!(fs::read(out.join("a.txt")).expect("read"), b"two\n");
    assert_eq!(
        fs::read(out.join("src/new.rs")).expect("read"),
        b"fn b() {}\n"
    );
    assert!(!out.join("src/lib.rs").exists(), "a deleted file came back");
}

#[test]
fn review_opens_on_what_the_change_reaches() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");

    let before =
        b"use crate::parse::parse;\n\npub fn render(input: &str) -> usize {\n    parse(input)\n}\n";
    fs::write(
        root.join("src/lib.rs"),
        b"pub mod parse;\npub mod render;\n",
    )
    .expect("write");
    fs::write(
        root.join("src/parse.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(root.join("src/render.rs"), before).expect("write");
    fs::write(
        root.join("tests/render.rs"),
        b"use crate::render::render;\n\nfn test_render() {\n    render(\"hi\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "before"]).status.success());

    // The signature changes, so every caller has to be read again.
    fs::write(
        root.join("src/parse.rs"),
        b"pub fn parse(input: &str, strict: bool) -> usize {\n    if strict { input.len() } else { 0 }\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("src/render.rs"),
        b"use crate::parse::parse;\n\npub fn render(input: &str) -> usize {\n    parse(input, true)\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());

    let screen = stdout(&run(root, &["review", "before", "--once"]));
    assert!(screen.contains("Impact"), "{screen}");
    assert!(screen.contains("modified function parse"), "{screen}");
    // The caller, one step away, then the test that calls the caller.
    assert!(screen.contains("<- render"), "{screen}");
    assert!(screen.contains("test_render"), "{screen}");
    assert!(screen.contains("test"), "{screen}");
    assert!(screen.contains("1 test file(s)"), "{screen}");
}

#[test]
fn review_opens_the_queue_when_given_no_revision() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    // Nothing is waiting yet, and the queue says so rather than opening empty.
    let empty = run(root, &["review", "--once", "--view", "queue"]);
    assert!(!empty.status.success());
    assert!(
        String::from_utf8_lossy(&empty.stderr).contains("nothing is waiting to be read"),
        "{}",
        String::from_utf8_lossy(&empty.stderr)
    );

    assert!(run(root, &["branch", "feature"]).status.success());
    fs::write(root.join("b.txt"), b"two\n").expect("write");
    assert!(
        run(
            root,
            &["commit", "-m", "on the branch", "--branch", "feature"]
        )
        .status
        .success()
    );

    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("feature"), "{queue}");
    assert!(queue.contains("1 ahead"), "{queue}");
    assert!(
        queue.contains("no other branch touches these symbols"),
        "{queue}"
    );
    assert!(queue.contains("enter opens it"), "{queue}");
}

#[test]
fn the_queue_says_which_rule_would_refuse_a_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir_all(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"fn hidden() -> u8 {\n    1\n}\n").expect("write");
    fs::write(
        root.join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["uid:0"]
"#,
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    fs::write(root.join("src/lib.rs"), b"pub fn api() -> u8 {\n    1\n}\n").expect("write");
    assert!(
        run(
            root,
            &["commit", "-m", "on the branch", "--branch", "feature"]
        )
        .status
        .success()
    );

    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("policy"), "{queue}");
    assert!(
        queue.contains("refused by policy: public-api"),
        "the queue names the rule the merge would refuse: {queue}"
    );
}

#[test]
fn the_queue_says_when_two_branches_edited_the_same_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");

    let one = "pub fn parse(input: &str) -> usize {\n    input.len()\n}\n";
    let two = "pub fn parse(input: &str) -> usize {\n    input.len() + 1\n}\n";
    let three = "pub fn parse(input: &str) -> usize {\n    input.len() + 2\n}\n";
    fs::write(root.join("src/lib.rs"), one).expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "edit-a"]).status.success());
    assert!(run(root, &["branch", "edit-b"]).status.success());

    fs::write(root.join("src/lib.rs"), two).expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "edit-a"])
            .status
            .success()
    );
    fs::write(root.join("src/lib.rs"), three).expect("write");
    assert!(
        run(root, &["commit", "-m", "three", "--branch", "edit-b"])
            .status
            .success()
    );

    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("edit-a"), "{queue}");
    assert!(queue.contains("!1"), "{queue}");
    assert!(queue.contains("1 symbol also touched by edit-b"), "{queue}");
    assert!(queue.contains("2 conflicting"), "{queue}");
}

#[test]
fn the_queue_calls_a_rename_and_an_edit_structural() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "rename"]).status.success());
    assert!(run(root, &["branch", "edit"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse_all(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "rename"])
            .status
            .success()
    );
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(input: &str) -> usize {\n    input.len() + 1\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "three", "--branch", "edit"])
            .status
            .success()
    );

    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("1 symbol also touched by"), "{queue}");
    assert!(queue.contains(", 1 structural"), "{queue}");
}

#[test]
fn a_branch_marked_ready_is_integrated_by_all() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        "pub fn one() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        "pub fn one() -> usize {\n    1\n}\n\npub fn two() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "feature"])
            .status
            .success()
    );

    assert!(run(root, &["approve", "feature"]).status.success());
    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("\u{2713} feature"), "{queue}");
    assert!(queue.contains("1 ready"), "{queue}");

    let all = stdout(&run(root, &["integrate", "--all"]));
    assert!(all.contains("1 integrated"), "{all}");
    assert!(run(root, &["integrate", "--all"]).status.success());

    let log = stdout(&run(root, &["log"]));
    assert!(log.contains("two"), "{log}");

    // Nothing is left to review, and the queue says so instead of drawing an empty one.
    let queue = run(root, &["review", "--once", "--view", "queue"]);
    assert!(!queue.status.success());
    assert!(
        String::from_utf8_lossy(&queue.stderr).contains("nothing is waiting to be read"),
        "{}",
        String::from_utf8_lossy(&queue.stderr)
    );
}

#[test]
fn a_branch_that_moved_after_being_approved_is_not_integrated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        "pub fn one() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        "pub fn one() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "feature"])
            .status
            .success()
    );
    assert!(run(root, &["approve", "feature"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        "pub fn one() -> usize {\n    3\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "three", "--branch", "feature"])
            .status
            .success()
    );

    let all = stdout(&run(root, &["integrate", "--all"]));
    assert!(all.contains("moved since it was approved"), "{all}");
    let log = stdout(&run(root, &["log"]));
    assert!(!log.contains("three"), "{log}");
}

#[test]
fn nothing_ready_integrates_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), "a\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let all = stdout(&run(root, &["integrate", "--all"]));
    assert!(all.contains("nothing is marked ready"), "{all}");
}

#[test]
fn a_branch_a_merge_stopped_on_is_shown_blocked_in_the_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        "pub fn parse() -> usize {\n    1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature-a"]).status.success());
    assert!(run(root, &["branch", "feature-b"]).status.success());

    // Both branches rewrite the same line from the same base: no merge settles it.
    fs::write(
        root.join("src/lib.rs"),
        "pub fn parse() -> usize {\n    2\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "feature-a"])
            .status
            .success()
    );
    fs::write(
        root.join("src/lib.rs"),
        "pub fn parse() -> usize {\n    3\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "three", "--branch", "feature-b"])
            .status
            .success()
    );

    assert!(run(root, &["approve", "feature-a"]).status.success());
    assert!(run(root, &["approve", "feature-b"]).status.success());

    let all = run(root, &["integrate", "--all"]);
    assert!(!all.status.success());
    let said = String::from_utf8_lossy(&all.stderr);
    assert!(
        said.contains("stopped at feature-b after 1 integrated"),
        "{said}"
    );

    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("\u{2717} feature-b"), "{queue}");
    assert!(queue.contains("blocked: src/lib.rs lines 2-2"), "{queue}");
    assert!(
        queue.contains("enter opens the file it stopped on"),
        "{queue}"
    );
    assert!(queue.contains("1 blocked"), "{queue}");

    // Marking it again offers another try, so the screen stops calling it blocked.
    assert!(run(root, &["approve", "feature-b"]).status.success());
    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(!queue.contains("blocked:"), "{queue}");

    // With no revision given, the screen opens on the file that stopped it.
    let screen = stdout(&run(root, &["review", "--once"]));
    assert!(screen.contains("modified function parse"), "{screen}");
    assert!(screen.contains("src/lib.rs"), "{screen}");
}

#[test]
fn marking_a_branch_that_moved_records_the_new_tip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "feature"])
            .status
            .success()
    );
    assert!(run(root, &["approve", "feature"]).status.success());

    fs::write(root.join("a.txt"), b"three\n").expect("write");
    assert!(
        run(root, &["commit", "-m", "three", "--branch", "feature"])
            .status
            .success()
    );

    // The mark named the old tip, so marking again has to move it, not shrug.
    let again = stdout(&run(root, &["approve", "feature"]));
    assert!(again.contains("ready: feature at"), "{again}");
    let queue = stdout(&run(root, &["review", "--once", "--view", "queue"]));
    assert!(queue.contains("1 ready"), "{queue}");
}

#[test]
fn an_edit_and_an_append_do_not_stop_the_integration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("lib.rs"), b"fn parse() -> usize {\n    1\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    assert!(run(root, &["branch", "feature-a"]).status.success());
    assert!(run(root, &["branch", "feature-b"]).status.success());

    // Both branches rewrite the same line the same way; one of them also adds a function
    // after it. Git calls this a conflict because the file ends with the brace both
    // sides kept.
    fs::write(root.join("lib.rs"), b"fn parse() -> usize {\n    2\n}\n").expect("write");
    assert!(
        run(root, &["commit", "-m", "two", "--branch", "feature-a"])
            .status
            .success()
    );
    fs::write(
        root.join("lib.rs"),
        b"fn parse() -> usize {\n    2\n}\n\nfn extra() -> usize {\n    4\n}\n",
    )
    .expect("write");
    assert!(
        run(
            root,
            &[
                "commit",
                "-m",
                "same line, plus extra",
                "--branch",
                "feature-b"
            ]
        )
        .status
        .success()
    );

    assert!(run(root, &["approve", "feature-a"]).status.success());
    assert!(run(root, &["approve", "feature-b"]).status.success());

    let all = run(root, &["integrate", "--all"]);
    assert!(
        all.status.success(),
        "{}",
        String::from_utf8_lossy(&all.stderr)
    );
    assert_eq!(
        fs::read(root.join("lib.rs")).expect("read"),
        b"fn parse() -> usize {\n    2\n}\n\nfn extra() -> usize {\n    4\n}\n"
    );
}

#[test]
fn status_reports_the_repository_root_against_main() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    fs::write(root.join("a.txt"), b"two\n").expect("write");
    let modified = stdout(&run(root, &["status"]));
    assert!(modified.contains("M a.txt"), "{modified}");

    fs::write(root.join("b.txt"), b"new\n").expect("write");
    let added = stdout(&run(root, &["status"]));
    assert!(added.contains("A b.txt"), "{added}");

    fs::remove_file(root.join("a.txt")).expect("remove");
    let deleted = stdout(&run(root, &["status"]));
    assert!(deleted.contains("D a.txt"), "{deleted}");
}

#[test]
fn a_refused_workspace_commit_can_be_retried_with_the_lease() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(run(root, &["checkout", "alice", "work"]).status.success());
    let work = root.join("work");

    let daemon = start_daemon(root);
    let token = stdout(&run(
        root,
        &["lease", "acquire", "refs/heads/alice", "--holder", "alice"],
    ))
    .trim()
    .to_string();
    assert!(!token.is_empty());

    fs::write(work.join("a.txt"), b"two\n").expect("write");
    let refused = run(&work, &["commit", "-m", "blocked"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("leased"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    let allowed = run_with_lease(&work, &token, &["commit", "-m", "allowed"]);
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    assert!(
        !stdout(&allowed).contains("nothing to commit"),
        "{}",
        stdout(&allowed)
    );

    assert!(run(root, &["checkout", "alice", "copy"]).status.success());
    assert_eq!(
        fs::read_to_string(root.join("copy/a.txt")).expect("read"),
        "two\n"
    );

    drop(daemon);
}

#[test]
fn integrate_fast_forwards_at_the_root_and_updates_the_worktree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "work"]).status.success());

    fs::write(root.join("work/a.txt"), b"two\n").expect("write");
    assert!(
        run(root.join("work").as_path(), &["commit", "-m", "feature"])
            .status
            .success()
    );

    let integrated = run(root, &["integrate", "feature"]);
    assert!(
        integrated.status.success(),
        "{}",
        String::from_utf8_lossy(&integrated.stderr)
    );

    let again = run(root, &["commit", "-m", "nothing should remain"]);
    assert!(again.status.success());
    assert!(
        stdout(&again).contains("nothing to commit"),
        "{}",
        stdout(&again)
    );

    assert!(run(root, &["checkout", "main", "copy"]).status.success());
    assert_eq!(
        fs::read_to_string(root.join("copy/a.txt")).expect("read"),
        "two\n",
        "the root worktree still held the old file"
    );
}

#[test]
fn integrate_all_refuses_a_workspace_on_another_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["branch", "other"]).status.success());
    assert!(run(root, &["checkout", "feature", "work"]).status.success());
    assert!(run(root, &["approve", "other"]).status.success());

    let all = run(root.join("work").as_path(), &["integrate", "--all"]);
    assert!(!all.status.success());
    assert!(
        String::from_utf8_lossy(&all.stderr).contains("merges into main"),
        "{}",
        String::from_utf8_lossy(&all.stderr)
    );
}

#[test]
fn a_branch_name_with_a_space_is_refused_without_touching_the_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    let bad = run(root, &["branch", "foo bar"]);
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("invalid ref name"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );

    assert!(run(root, &["log"]).status.success());
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "after"]).status.success());
}

#[test]
fn a_file_can_be_replaced_by_a_directory_and_back() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a"), b"file\n").expect("write");
    assert!(run(root, &["commit", "-m", "file"]).status.success());

    fs::remove_file(root.join("a")).expect("remove");
    fs::create_dir(root.join("a")).expect("mkdir");
    fs::write(root.join("a/b"), b"child\n").expect("write");
    let as_dir = run(root, &["commit", "-m", "directory"]);
    assert!(
        as_dir.status.success(),
        "{}",
        String::from_utf8_lossy(&as_dir.stderr)
    );
    assert!(
        run(root, &["checkout", "main", "copy-dir"])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(root.join("copy-dir/a/b")).expect("read"),
        "child\n"
    );

    fs::remove_dir_all(root.join("a")).expect("remove");
    fs::write(root.join("a"), b"file again\n").expect("write");
    let as_file = run(root, &["commit", "-m", "file again"]);
    assert!(
        as_file.status.success(),
        "{}",
        String::from_utf8_lossy(&as_file.stderr)
    );
    assert!(
        run(root, &["checkout", "main", "copy-file"])
            .status
            .success()
    );
    assert_eq!(
        fs::read_to_string(root.join("copy-file/a")).expect("read"),
        "file again\n"
    );
}

#[test]
fn a_nested_workspace_is_not_committed_by_its_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["checkout", "main", "work"]).status.success());

    let daemon = start_daemon(root);
    fs::write(root.join("work/secret.txt"), b"private\n").expect("write");
    fs::write(root.join("b.txt"), b"new\n").expect("write");
    std::thread::sleep(Duration::from_millis(200));

    let committed = run(root, &["commit", "-m", "parent"]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );

    assert!(run(root, &["checkout", "main", "copy"]).status.success());
    assert!(root.join("copy/b.txt").is_file());
    assert!(
        !root.join("copy/work").exists(),
        "the parent committed its child workspace"
    );

    drop(daemon);
}

#[test]
fn fsck_accepts_a_clean_repository() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    let out = run(root, &["fsck"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = stdout(&out);
    assert!(text.contains("checked 3 object(s)"), "{text}");
    assert!(text.contains("0 unreachable"), "{text}");
}

fn install_hook(root: &Path, name: &str, body: &str) {
    let dir = root.join(".etymon/hooks");
    fs::create_dir_all(&dir).expect("hooks dir");
    let path = dir.join(name);
    fs::write(&path, body).expect("write hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("chmod");
    }
}

#[test]
fn a_failing_pre_commit_hook_stops_the_commit_and_no_verify_skips_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    install_hook(
        root,
        "pre-commit",
        "#!/bin/sh\necho \"$ETYMON_BRANCH\" > seen.txt\necho blocked by the hook >&2\nexit 3\n",
    );

    let refused = run(root, &["commit", "-m", "base"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("blocked by the hook"), "{stderr}");
    assert!(stderr.contains("pre-commit hook failed"), "{stderr}");
    assert!(
        stdout(&run(root, &["log"])).is_empty(),
        "nothing was committed"
    );
    assert_eq!(
        fs::read_to_string(root.join("seen.txt")).expect("hook ran"),
        "main\n"
    );
    assert!(
        stdout(&run(root, &["reflog"])).contains("no reflog"),
        "no ref moved"
    );

    let forced = run(root, &["commit", "-m", "base", "--no-verify"]);
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert_eq!(stdout(&run(root, &["log"])).matches("commit ").count(), 1);
}

#[test]
fn a_commit_msg_hook_rewrites_the_message() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    install_hook(
        root,
        "commit-msg",
        "#!/bin/sh\nprintf '\\n\\nReviewed-by: hook\\n' >> \"$1\"\n",
    );

    let committed = run(root, &["commit", "-m", "subject"]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );

    let log = run(root, &["--json", "log", "--limit", "1"]);
    let value: serde_json::Value = serde_json::from_slice(&log.stdout).expect("json log");
    let message = value["commits"][0]["message"].as_str().expect("message");
    assert!(message.starts_with("subject"), "{message}");
    assert!(message.contains("Reviewed-by: hook"), "{message}");
}

#[test]
fn a_failing_post_commit_hook_warns_but_keeps_the_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    install_hook(root, "post-commit", "#!/bin/sh\ntouch ran\nexit 1\n");

    let committed = run(root, &["commit", "-m", "base"]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );
    let stderr = String::from_utf8_lossy(&committed.stderr);
    assert!(
        stderr.contains("warning: post-commit hook failed"),
        "{stderr}"
    );
    assert!(root.join("ran").exists(), "the hook ran in the worktree");
    assert_eq!(stdout(&run(root, &["log"])).matches("commit ").count(), 1);
}

#[test]
fn a_pre_push_hook_can_stop_the_push() {
    let source = tempfile::tempdir().expect("source");
    let remote = tempfile::tempdir().expect("remote");
    assert!(run(source.path(), &["init"]).status.success());
    fs::write(source.path().join("a.txt"), b"one\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "one"])
            .status
            .success()
    );
    let head = json_stdout(&run(source.path(), &["--json", "branch"]))["branches"][0]["commit"]
        .as_str()
        .expect("commit id")
        .to_string();
    let server = Server::bind(Store::open(remote.path()), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();
    install_hook(
        source.path(),
        "pre-push",
        "#!/bin/sh\nprintf '%s|%s|%s|%s|%s|%s\\n' \"$1\" \"$2\" \"$ETYMON_BRANCH\" \"$ETYMON_PUSH_OLD\" \"$ETYMON_PUSH_NEW\" \"$ETYMON_PUSH_TAGS\" > pushed.txt\nexit 1\n",
    );

    let refused = run(source.path(), &["push", "--server", &addr]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("pre-push hook failed"), "{stderr}");
    let seen = fs::read_to_string(source.path().join("pushed.txt")).expect("hook ran");
    let fields: Vec<&str> = seen.trim().split('|').collect();
    assert_eq!(fields[0], "origin");
    assert_eq!(fields[1], addr);
    assert_eq!(fields[2], "main");
    assert_eq!(fields[3], Oid::ZERO.to_hex(), "nothing was on the remote");
    assert_eq!(fields[4], head);
    assert_eq!(fields[5], "", "no tag was pushed");

    let pushed = run(source.path(), &["push", "--server", &addr, "--no-verify"]);
    assert!(
        pushed.status.success(),
        "{}",
        String::from_utf8_lossy(&pushed.stderr)
    );
}

#[test]
fn a_push_with_nothing_to_send_skips_the_hook() {
    let source = tempfile::tempdir().expect("source");
    let remote = tempfile::tempdir().expect("remote");
    assert!(run(source.path(), &["init"]).status.success());
    fs::write(source.path().join("a.txt"), b"one\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "one"])
            .status
            .success()
    );
    let server = Server::bind(Store::open(remote.path()), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();
    let first = run(source.path(), &["push", "--server", &addr]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    install_hook(source.path(), "pre-push", "#!/bin/sh\ntouch ran\nexit 1\n");
    let again = run(source.path(), &["push", "--server", &addr]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    assert!(stdout(&again).contains("up to date"), "{}", stdout(&again));
    assert!(
        !source.path().join("ran").exists(),
        "a push that moves nothing does not run the hook"
    );

    let json = json_stdout(&run(source.path(), &["--json", "push", "--server", &addr]));
    assert_eq!(json["up_to_date"], serde_json::Value::Bool(true));
    assert_eq!(json["objects"], serde_json::json!(0));
    assert!(!source.path().join("ran").exists());

    let tagged = run(source.path(), &["tag", "v1"]);
    assert!(
        tagged.status.success(),
        "{}",
        String::from_utf8_lossy(&tagged.stderr)
    );
    let refused = run(source.path(), &["push", "--server", &addr, "--tags"]);
    assert!(
        !refused.status.success(),
        "a tag is something to send, so the hook runs"
    );
    assert!(source.path().join("ran").exists());
}

#[test]
fn a_workspace_commit_runs_the_hook_in_the_workspace_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"one\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());

    let workspace = repo.join("ws");
    let checkout = run(
        repo,
        &["checkout", "main", workspace.to_str().expect("path")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );
    install_hook(
        repo,
        "pre-commit",
        "#!/bin/sh\npwd > seen.txt\nprintf '%s\\n' \"$ETYMON_BRANCH\" >> seen.txt\n",
    );

    fs::write(workspace.join("a.txt"), b"changed\n").expect("write");
    let committed = run(&workspace, &["commit", "-m", "change"]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );

    let seen = fs::read_to_string(workspace.join("seen.txt")).expect("hook ran");
    let lines: Vec<&str> = seen.lines().collect();
    assert_eq!(
        Path::new(lines[0]).canonicalize().expect("canonical"),
        workspace.canonicalize().expect("canonical workspace")
    );
    assert_eq!(lines[1], "main");
    assert_eq!(
        stdout(&run(&workspace, &["status"])).trim(),
        "A seen.txt",
        "a file the hook wrote after the scan is not in the commit"
    );
}

#[test]
fn hook_lists_every_hook_and_runs_one_by_hand() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let listed = stdout(&run(root, &["hook"]));
    for name in [
        "pre-commit",
        "commit-msg",
        "post-commit",
        "pre-push",
        "post-merge",
    ] {
        assert!(listed.contains(name), "{listed}");
    }
    assert!(listed.contains(".etymon/hooks"), "{listed}");

    let unknown = run(root, &["hook", "run", "pre-rebase"]);
    assert!(!unknown.status.success());
    assert!(
        String::from_utf8_lossy(&unknown.stderr).contains("unknown hook"),
        "{}",
        String::from_utf8_lossy(&unknown.stderr)
    );

    let missing = run(root, &["hook", "run", "pre-commit"]);
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("not installed"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    install_hook(root, "pre-commit", "#!/bin/sh\ntouch manual \"$@\"\n");
    let ran = run(root, &["hook", "run", "pre-commit", "one", "two"]);
    assert!(
        ran.status.success(),
        "{}",
        String::from_utf8_lossy(&ran.stderr)
    );
    assert!(root.join("manual").exists());

    let listed = stdout(&run(root, &["hook"]));
    let line = listed
        .lines()
        .find(|line| line.starts_with("pre-commit"))
        .expect("pre-commit row");
    assert!(line.contains("installed"), "{line}");
}

#[test]
fn no_hooks_in_the_environment_skips_every_hook() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    install_hook(root, "pre-commit", "#!/bin/sh\nexit 1\n");

    let committed = run_env(root, &["commit", "-m", "base"], &[("ETYMON_NO_HOOKS", "1")]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );
}

#[test]
fn fsck_names_the_sequence_where_the_log_chain_breaks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "next"]).status.success());
    let _ = run(root, &["daemon", "--stop"]);

    // Rewrite the second entry with another actor, keeping its frame valid.
    let segment = root.join(".etymon/log/00000000000000000001.log");
    let bytes = fs::read(&segment).expect("read segment");
    let mut frames = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let (length, used) = etymon_core::varint::read(&bytes[position..]).expect("length");
        let start = position + used;
        let end = start + length as usize;
        frames.push(bytes[start..end].to_vec());
        position = end + 8;
    }
    assert_eq!(frames.len(), 2);
    // Editing the first entry breaks the link the second one carries.
    let mut edited = etymon_log::Entry::decode(&frames[0]).expect("decode");
    edited.actor = "intruder".to_string();
    let payload = edited.encode().expect("encode");
    let mut rebuilt = Vec::new();
    for frame in [payload.as_slice(), frames[1].as_slice()] {
        etymon_core::varint::write(&mut rebuilt, frame.len() as u64);
        rebuilt.extend_from_slice(frame);
        rebuilt.extend_from_slice(&blake3::hash(frame).as_bytes()[..8]);
    }
    fs::write(&segment, &rebuilt).expect("write segment");

    let out = run(root, &["fsck"]);
    assert!(!out.status.success(), "fsck accepted a broken chain");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("broken chain at sequence 2"), "{stderr}");
}

#[test]
fn fsck_reports_an_unreachable_object_without_failing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("orphan.txt"), b"orphan\n").expect("write");
    assert!(
        run(root, &["hash-object", "-w", "orphan.txt"])
            .status
            .success()
    );

    let out = run(root, &["fsck"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout(&out).contains("1 unreachable"));
}

#[test]
fn fsck_reports_a_corrupt_object() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let oid = stdout(&run(root, &["hash-object", "-w", "a.txt"]))
        .trim()
        .to_string();
    let path = root.join(".etymon/objects").join(&oid[..2]).join(&oid[2..]);
    let mut bytes = fs::read(&path).expect("read object");
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&path, bytes).expect("corrupt object");

    let out = run(root, &["fsck"]);
    assert!(!out.status.success());
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(errors.contains(&oid), "{errors}");
}

#[test]
fn fsck_reports_a_ref_to_a_missing_object() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let commit = stdout(&run(root, &["commit", "-m", "base"]))
        .trim()
        .to_string();
    assert!(run(root, &["branch", "other", &commit]).status.success());

    let path = root
        .join(".etymon/objects")
        .join(&commit[..2])
        .join(&commit[2..]);
    fs::remove_file(path).expect("remove commit object");

    let out = run(root, &["fsck"]);
    assert!(!out.status.success());
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(errors.contains("refs/heads/other"), "{errors}");
    assert!(errors.contains(&commit), "{errors}");
}

#[test]
fn fsck_reports_a_noncanonical_object() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());

    let identity = Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    let commit = Commit {
        tree: Oid::ZERO,
        parents: Vec::new(),
        author: identity.clone(),
        committer: identity,
        extra: Vec::new(),
        message: Vec::new(),
    };
    let mut payload = commit.encode_payload().expect("encode");
    assert!(payload.ends_with(b"\n\n"));
    payload.pop();
    let oid = hash_payload(ObjectType::Commit, &payload);
    let path = root
        .join(".etymon/objects")
        .join(&oid.to_hex()[..2])
        .join(&oid.to_hex()[2..]);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(&path, encode_object(ObjectType::Commit, &payload)).expect("write object");

    let out = run(root, &["fsck"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not canonical"));
}

#[test]
fn fsck_accepts_a_deep_history() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    for index in 0..24 {
        fs::write(root.join("a.txt"), format!("line {index}\n")).expect("write");
        assert!(run(root, &["commit", "-m", "step"]).status.success());
    }

    let out = run(root, &["fsck"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(stdout(&out).contains("0 unreachable"));
}

#[test]
fn fsck_reports_head_to_a_missing_ref() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join(".etymon/HEAD"), b"ref: refs/heads/gone\n").expect("HEAD");

    let out = run(root, &["fsck"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("refs/heads/gone"));
}

#[test]
fn doctor_reports_a_healthy_repository() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    let out = run(root, &["--json", "doctor"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json = json_stdout(&out);
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(json["schema"], 1);
    assert_eq!(json["command"], "doctor");
    let checks = json["checks"].as_array().expect("checks");
    assert!(
        checks.iter().all(|check| check["status"] != "fail"),
        "{json}"
    );
    assert!(checks.iter().any(|check| check["name"] == "header"));

    let text = stdout(&run(root, &["doctor"]));
    assert!(text.contains("0 fail"), "{text}");
}

#[test]
fn doctor_warns_about_a_queued_offline_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(
        run(root, &["commit", "--offline", "-m", "queued"])
            .status
            .success()
    );

    let json = json_stdout(&run(root, &["--json", "doctor"]));
    let outbox = json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "outbox")
        .expect("outbox check");
    assert_eq!(outbox["status"], "warn", "{json}");
    assert_eq!(json["ok"], true, "{json}");
    assert_eq!(queued_entries(root), 1);
}

#[test]
fn doctor_fails_on_a_ref_to_a_missing_object() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    let commit = stdout(&run(root, &["commit", "-m", "base"]))
        .trim()
        .to_string();
    fs::remove_file(
        root.join(".etymon/objects")
            .join(&commit[..2])
            .join(&commit[2..]),
    )
    .expect("remove commit object");

    let out = run(root, &["doctor"]);
    assert!(!out.status.success());
    let text = stdout(&out);
    assert!(text.contains("refs/heads/main"), "{text}");
    assert!(text.contains("fail"), "{text}");
}

#[test]
fn doctor_fails_on_a_missing_dictionary() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let dicts = root.join(".etymon/dicts");
    fs::create_dir_all(&dicts).expect("dicts");
    fs::write(dicts.join("current"), b"deadbeef\n").expect("current");

    let out = run(root, &["doctor"]);
    assert!(!out.status.success());
    let text = stdout(&out);
    assert!(text.contains("deadbeef"), "{text}");
}

#[test]
fn doctor_deep_runs_the_object_walk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    let json = json_stdout(&run(root, &["--json", "doctor", "--deep"]));
    let deep = json["checks"]
        .as_array()
        .expect("checks")
        .iter()
        .find(|check| check["name"] == "objects-deep")
        .expect("deep check");
    assert_eq!(deep["status"], "ok", "{json}");
}

#[test]
fn gc_dry_run_reports_and_collect_removes_the_same_orphan() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("kept.txt"), b"kept\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    fs::write(root.join("orphan.txt"), b"orphan\n").expect("write");
    let orphan = stdout(&run(root, &["hash-object", "-w", "orphan.txt"]))
        .trim()
        .to_string();

    let dry = run(root, &["gc", "--dry-run"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry = stdout(&dry);
    assert!(dry.contains(&format!("would remove {orphan}")), "{dry}");
    assert!(
        run(root, &["cat-file", "-p", &orphan]).status.success(),
        "dry run removed the object"
    );

    let collect = run(root, &["gc"]);
    assert!(
        collect.status.success(),
        "{}",
        String::from_utf8_lossy(&collect.stderr)
    );
    let collect = stdout(&collect);
    assert!(collect.contains(&format!("removed {orphan}")), "{collect}");
    assert!(!run(root, &["cat-file", "-p", &orphan]).status.success());
    assert!(run(root, &["fsck"]).status.success());
}

#[test]
fn gc_epoch_open_list_and_close() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let opened = run(root, &["gc", "epoch", "open"]);
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    let opened = stdout(&opened);
    let id = opened
        .split_whitespace()
        .nth(3)
        .expect("epoch id")
        .to_string();
    assert_eq!(id.len(), 32, "{opened}");

    let listed = run(root, &["gc", "epoch", "list"]);
    assert!(listed.status.success());
    assert!(stdout(&listed).contains(&id));

    let closed = run(root, &["gc", "epoch", "close", &id]);
    assert!(
        closed.status.success(),
        "{}",
        String::from_utf8_lossy(&closed.stderr)
    );
    let listed = run(root, &["gc", "epoch", "list"]);
    assert!(listed.status.success());
    assert!(stdout(&listed).contains("no active GC epochs"));

    let stale = run(root, &["gc", "epoch", "close", &id]);
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("no active GC epoch"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    let collected = run(root, &["gc"]);
    assert!(
        collected.status.success(),
        "{}",
        String::from_utf8_lossy(&collected.stderr)
    );
}

#[test]
fn gc_refuses_while_another_writer_holds_the_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let _writer = etymon_log::Log::open_writer(root.join(".etymon/log")).expect("writer");
    let refused = run(root, &["gc"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("another writer holds the log"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

#[test]
fn gc_refuses_a_missing_root_and_removes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("kept.txt"), b"kept\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    fs::write(root.join("orphan.txt"), b"orphan\n").expect("write");
    let orphan = stdout(&run(root, &["hash-object", "-w", "orphan.txt"]))
        .trim()
        .to_string();

    fs::write(
        root.join(".etymon/ready"),
        format!("{} missing\n", Oid::from_bytes([0xab; 32]).to_hex()),
    )
    .expect("ready");
    let refused = run(root, &["gc"]);
    assert!(!refused.status.success());
    assert!(
        run(root, &["cat-file", "-p", &orphan]).status.success(),
        "a failed collection removed an object"
    );
}

#[test]
fn json_commands_share_the_versioned_envelope() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());

    let log = run(root, &["log", "--json"]);
    assert!(
        log.status.success(),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );
    let log = json_stdout(&log);
    assert_eq!(log["schema"], 1);
    assert_eq!(log["command"], "log");
    assert_eq!(log["ok"], true);
    assert_eq!(log["commits"].as_array().expect("commits").len(), 1);
    assert_eq!(log["truncated"], false);

    let status = json_stdout(&run(root, &["status", "--json"]));
    assert_eq!(status["command"], "status");
    assert_eq!(status["clean"], true);

    let branch = json_stdout(&run(root, &["branch", "--json"]));
    assert_eq!(branch["command"], "branch");
    assert!(
        branch["branches"]
            .as_array()
            .expect("branches")
            .iter()
            .any(|branch| branch["name"] == "main")
    );

    let fsck = json_stdout(&run(root, &["fsck", "--json"]));
    assert_eq!(fsck["command"], "fsck");
    assert_eq!(fsck["ok"], true);
    assert!(fsck["checked"].as_u64().expect("checked") > 0);

    let gc = json_stdout(&run(root, &["gc", "--dry-run", "--json"]));
    assert_eq!(gc["command"], "gc");
    assert_eq!(gc["dry_run"], true);
    assert_eq!(gc["would_remove_total"], 0);

    let diff = json_stdout(&run(root, &["semantic-diff", "HEAD", "HEAD", "--json"]));
    assert_eq!(diff["command"], "semantic-diff");
    assert_eq!(diff["changes"].as_array().expect("changes").len(), 0);

    let callers = json_stdout(&run(root, &["callers", "main", "--json"]));
    assert_eq!(callers["command"], "callers");
    assert!(callers["callers"].is_array());

    let impact = json_stdout(&run(root, &["impact", "main", "--json"]));
    assert_eq!(impact["command"], "impact");
    assert!(impact["impact"].is_array());

    let review = json_stdout(&run(root, &["review", "HEAD", "HEAD", "--once", "--json"]));
    assert_eq!(review["command"], "review");
    assert!(!review["frame"].as_str().expect("frame").is_empty());

    let approve = json_stdout(&run(root, &["approve", "main", "--json"]));
    assert_eq!(approve["command"], "approve");
    assert_eq!(approve["ready"], true);

    let opened = json_stdout(&run(root, &["gc", "epoch", "open", "--json"]));
    assert_eq!(opened["action"], "epoch-open");
    let epoch = opened["epoch"].as_str().expect("epoch").to_string();
    let listed = json_stdout(&run(root, &["gc", "epoch", "list", "--json"]));
    assert_eq!(listed["action"], "epoch-list");
    assert_eq!(listed["epochs"].as_array().expect("epochs").len(), 1);
    let closed = json_stdout(&run(root, &["gc", "epoch", "close", &epoch, "--json"]));
    assert_eq!(closed["action"], "epoch-close");
}

#[test]
fn json_errors_and_limits_are_structured() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    fs::write(root.join("a.txt"), b"two\n").expect("write");
    assert!(run(root, &["commit", "-m", "second"]).status.success());

    let log = run(root, &["log", "--json", "--limit", "1"]);
    assert!(log.status.success());
    let log = json_stdout(&log);
    assert_eq!(log["commits"].as_array().expect("commits").len(), 1);
    assert_eq!(log["truncated"], true);

    let outside = tempfile::tempdir().expect("tempdir");
    let failed = run(outside.path(), &["status", "--json"]);
    assert!(!failed.status.success());
    let failed = json_stdout(&failed);
    assert_eq!(failed["schema"], 1);
    assert_eq!(failed["ok"], false);
    assert_eq!(failed["error"]["code"], "command_failed");

    let unsupported = run(root, &["hash-object", "--json"]);
    assert!(!unsupported.status.success());
    let unsupported = json_stdout(&unsupported);
    assert_eq!(unsupported["ok"], false);
    assert_eq!(unsupported["error"]["code"], "unsupported_json");
    assert!(unsupported["error"]["message"].as_str().is_some());
}

#[test]
fn backup_and_restore_verify_the_durable_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).expect("create repo");
    assert!(run(&repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"backed up\n").expect("write");
    assert!(run(&repo, &["commit", "-m", "first"]).status.success());
    let head = json_stdout(&run(&repo, &["log", "--limit", "1", "--json"]));
    let commit = head["commits"][0]["oid"].clone();
    let tree = head["commits"][0]["tree"].clone();

    let snapshot = dir.path().join("snapshot");
    let backup = run(&repo, &["backup", snapshot.to_str().unwrap()]);
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
    assert!(snapshot.join("manifest").is_file());
    assert!(snapshot.join("data").is_dir());

    let restored = dir.path().join("restored");
    let restore = run(
        &repo,
        &[
            "restore-backup",
            snapshot.to_str().unwrap(),
            restored.to_str().unwrap(),
        ],
    );
    assert!(
        restore.status.success(),
        "{}",
        String::from_utf8_lossy(&restore.stderr)
    );
    assert!(
        stdout(&restore).contains("fsck clean"),
        "{}",
        stdout(&restore)
    );
    let restored_head = json_stdout(&run(&restored, &["log", "--limit", "1", "--json"]));
    assert_eq!(restored_head["commits"][0]["oid"], commit);
    assert_eq!(restored_head["commits"][0]["tree"], tree);
    assert!(run(&restored, &["fsck"]).status.success());

    let quick = dir.path().join("quick");
    let quick = run(
        &repo,
        &[
            "restore-backup",
            "--no-verify",
            snapshot.to_str().unwrap(),
            quick.to_str().unwrap(),
        ],
    );
    assert!(
        quick.status.success(),
        "{}",
        String::from_utf8_lossy(&quick.stderr)
    );
    assert!(!stdout(&quick).contains("fsck clean"));

    let json_restore = dir.path().join("json-restore");
    let output = run(
        &repo,
        &[
            "restore-backup",
            "--json",
            snapshot.to_str().unwrap(),
            json_restore.to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report = json_stdout(&output);
    assert_eq!(report["ok"], true);
    assert_eq!(report["verified"], true);

    let data = snapshot.join("data").join("repo");
    let mut bytes = fs::read(&data).expect("read data");
    bytes[0] ^= 0xff;
    fs::write(&data, bytes).expect("tamper");
    let tampered = dir.path().join("tampered");
    let refused = run(
        &repo,
        &[
            "restore-backup",
            snapshot.to_str().unwrap(),
            tampered.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("wrong digest"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(!tampered.join(".etymon").exists());
}

#[test]
fn backup_can_stop_the_local_daemon_first() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).expect("create repo");
    assert!(run(&repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"point in time\n").expect("write");
    let commit = alone(&repo, &["commit", "-m", "first"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );
    let socket = repo.join(".etymon/etyemond.sock");
    assert!(socket.exists(), "the commit did not start a daemon");

    let snapshot = dir.path().join("snapshot");
    let backup = run(
        &repo,
        &["backup", "--stop-daemon", snapshot.to_str().unwrap()],
    );
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
    assert!(!socket.exists(), "the daemon did not stop");
    assert!(snapshot.join("manifest").is_file());
}

#[test]
fn raft_members_reports_the_single_node() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());

    let listed = alone(repo, &["raft", "members"]);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(stdout(&listed).contains("1 local"), "{}", stdout(&listed));

    let report = json_stdout(&alone(repo, &["raft", "members", "--json"]));
    assert_eq!(report["command"], "raft");
    assert_eq!(report["members"][0]["id"], 1);
    assert_eq!(report["members"][0]["address"], "local");

    let _ = run(repo, &["daemon", "--stop"]);
}

#[test]
fn the_leader_epoch_moves_forward_and_drops_every_lease() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let daemon = start_daemon(root);

    assert_eq!(stdout(&run(root, &["raft", "epoch"])).trim(), "1");
    let report = json_stdout(&run(root, &["raft", "epoch", "--json"]));
    assert_eq!(report["epoch"], 1);
    assert_eq!(report["advanced"], false);

    let token = stdout(&run(
        root,
        &["lease", "acquire", "refs/heads/main", "--holder", "alice"],
    ))
    .trim()
    .to_string();
    assert!(!token.is_empty());

    let moved = run(root, &["raft", "epoch", "--advance", "2"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert_eq!(stdout(&moved).trim(), "2");
    assert_eq!(stdout(&run(root, &["raft", "epoch"])).trim(), "2");
    assert!(
        stdout(&run(root, &["lease", "list"])).contains("no leases"),
        "a lease from the previous term survived"
    );

    let stale = run(root, &["raft", "epoch", "--advance", "2"]);
    assert!(!stale.status.success());
    assert!(
        String::from_utf8_lossy(&stale.stderr).contains("stale leader epoch"),
        "{}",
        String::from_utf8_lossy(&stale.stderr)
    );

    drop(daemon);
}

#[test]
fn status_refuses_to_run_from_the_metadata_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path().join("repo");
    fs::create_dir(&repo).expect("create repo");
    assert!(run(&repo, &["init"]).status.success());
    let meta = repo.join(".etymon");
    let output = run(&meta, &["status"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("metadata directory"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_large_worktree_file_names_the_path_in_the_limit_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"0123456789abcdef").expect("write");

    let output = run_env(repo, &["status"], &[("ETYMON_MAX_OBJECT_BYTES", "8")]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("a.txt"), "{stderr}");
    assert!(stderr.contains("over the 8-byte limit"), "{stderr}");
}

#[test]
fn configured_object_store_and_log_limits_are_enforced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"0123456789abcdef").expect("write");

    let object = run_env(
        repo,
        &["hash-object", "-w", "a.txt"],
        &[("ETYMON_MAX_OBJECT_BYTES", "8")],
    );
    assert!(!object.status.success());
    assert!(
        String::from_utf8_lossy(&object.stderr).contains("over the 8-byte limit"),
        "{}",
        String::from_utf8_lossy(&object.stderr)
    );

    let store = run_env(
        repo,
        &["hash-object", "-w", "a.txt"],
        &[("ETYMON_MAX_STORE_BYTES", "1")],
    );
    assert!(!store.status.success());
    assert!(
        String::from_utf8_lossy(&store.stderr).contains("over the 1-byte limit"),
        "{}",
        String::from_utf8_lossy(&store.stderr)
    );

    let log = run_env(
        repo,
        &["commit", "-m", "a commit whose log entry is too large"],
        &[("ETYMON_MAX_LOG_ENTRY_BYTES", "8")],
    );
    assert!(!log.status.success());
    assert!(
        String::from_utf8_lossy(&log.stderr).contains("over the 8-byte limit"),
        "{}",
        String::from_utf8_lossy(&log.stderr)
    );
}

#[test]
fn workspace_exec_runs_in_the_root_and_propagates_the_exit_code() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());

    let workspace = repo.join("runner");
    let checkout = run(repo, &["checkout", "main", workspace.to_str().unwrap()]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    let found = etymon_workspace::Workspace::find(&workspace)
        .expect("find")
        .expect("workspace");
    let id = found.id().to_hex();

    let output = run(
        &workspace,
        &[
            "workspace",
            "exec",
            "--",
            "sh",
            "-c",
            "printf '%s\\n' \"$PWD\" \"$ETYMON_WORKSPACE\" \"$ETYMON_AGENT\" \"$ETYMON_BASE\"",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output_text = stdout(&output);
    let lines: Vec<&str> = output_text.lines().collect();
    assert_eq!(
        Path::new(lines[0]).canonicalize().expect("canonical root"),
        workspace.canonicalize().expect("canonical workspace")
    );
    assert_eq!(lines[1], id);
    assert_eq!(lines[2], found.agent());
    assert_eq!(lines[3], found.base().to_hex());

    let by_id = run(
        repo,
        &[
            "workspace",
            "exec",
            &id,
            "--",
            "sh",
            "-c",
            "printf '%s' \"$ETYMON_WORKSPACE\"",
        ],
    );
    assert!(
        by_id.status.success(),
        "{}",
        String::from_utf8_lossy(&by_id.stderr)
    );
    assert_eq!(stdout(&by_id), id);

    let failure = run(
        &workspace,
        &["workspace", "exec", "--", "sh", "-c", "exit 7"],
    );
    assert_eq!(failure.status.code(), Some(7));

    let outside = tempfile::tempdir().expect("tempdir");
    let refused = run(outside.path(), &["workspace", "exec", "--", "true"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("not inside a workspace"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

fn sandbox_available() -> bool {
    let dir = tempfile::tempdir().expect("sandbox probe");
    let path = dir.path().to_string_lossy().into_owned();
    Command::new("bwrap")
        .args([
            "--die-with-parent",
            "--unshare-all",
            "--ro-bind",
            "/",
            "/",
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--bind",
            &path,
            &path,
            "--chdir",
            &path,
            "--",
            "true",
        ])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[test]
fn workspace_exec_sandbox_makes_the_root_writable_and_the_host_read_only() {
    if !sandbox_available() {
        eprintln!("skipping sandbox test: bubblewrap namespaces are unavailable");
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());

    let workspace = repo.join("sandboxed");
    let checkout = run(repo, &["checkout", "main", workspace.to_str().unwrap()]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    let output = run(
        &workspace,
        &[
            "workspace",
            "exec",
            "--sandbox",
            "--",
            "sh",
            "-c",
            "test -w \"$PWD\" && test ! -w /usr && printf sandboxed",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout(&output), "sandboxed");
}

#[test]
fn workspace_exec_timeout_propagates_timeout_status() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());
    let workspace = repo.join("timed");
    assert!(
        run(repo, &["checkout", "main", workspace.to_str().unwrap()])
            .status
            .success()
    );

    let timed = run(
        &workspace,
        &["workspace", "exec", "--timeout", "1", "--", "sleep", "5"],
    );
    assert_eq!(timed.status.code(), Some(124));
}

#[test]
fn workspace_list_refuses_active_removal_and_force_cleans_state() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());

    let workspace = repo.join("ws1");
    let checkout = run(repo, &["checkout", "main", workspace.to_str().unwrap()]);
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(workspace.join("b.txt"), b"b\n").expect("write");
    let mut found = etymon_workspace::Workspace::find(&workspace)
        .expect("find")
        .expect("workspace");
    found.record().expect("record");
    let blob = match found.changes().get(b"b.txt".as_slice()).expect("change") {
        etymon_repo::tree_builder::Change::Put { oid, .. } => oid.to_hex(),
        _ => panic!("b.txt should be a put"),
    };

    let before = json_stdout(&run(repo, &["gc", "--dry-run", "--json"]));
    assert!(
        !before["would_remove"]
            .as_array()
            .expect("would_remove")
            .iter()
            .any(|oid| oid == &blob)
    );

    let listing = stdout(&run(repo, &["workspace", "list"]));
    assert!(listing.contains("active"), "{listing}");
    let id = listing.split_whitespace().next().expect("id").to_string();

    let refused = run(repo, &["workspace", "remove", &id]);
    assert!(!refused.status.success());
    assert!(workspace.join(".etymon-workspace").exists());

    let forced = run(repo, &["workspace", "remove", &id, "--force"]);
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );
    assert!(!workspace.join(".etymon-workspace").exists());
    assert!(workspace.join("a.txt").exists());
    assert!(stdout(&run(repo, &["workspace", "list"])).contains("no workspaces"));

    let after = json_stdout(&run(repo, &["gc", "--dry-run", "--json"]));
    assert!(
        after["would_remove"]
            .as_array()
            .expect("would_remove")
            .iter()
            .any(|oid| oid == &blob)
    );
}

#[test]
fn workspace_ttl_and_per_agent_limit_are_enforced() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());

    let workspace = repo.join("old");
    let checkout = run_env(
        repo,
        &["checkout", "main", workspace.to_str().unwrap()],
        &[("ETYMON_AGENT", "alice"), ("ETYMON_WORKSPACE_MAX", "1")],
    );
    assert!(checkout.status.success());
    let listing = stdout(&run_env(
        repo,
        &["workspace", "list"],
        &[("ETYMON_WORKSPACE_TTL", "1")],
    ));
    let id = listing.split_whitespace().next().expect("id").to_string();
    let state = repo
        .join(".etymon")
        .join("workspaces")
        .join(&id)
        .join("state");
    let file = fs::File::options().write(true).open(&state).expect("state");
    file.set_times(
        fs::FileTimes::new().set_modified(std::time::SystemTime::now() - Duration::from_secs(10)),
    )
    .expect("mtime");
    let stale = stdout(&run_env(
        repo,
        &["workspace", "list"],
        &[("ETYMON_WORKSPACE_TTL", "1")],
    ));
    assert!(stale.contains("stale"), "{stale}");
    let removed = run_env(
        repo,
        &["workspace", "remove", &id],
        &[("ETYMON_WORKSPACE_TTL", "1")],
    );
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );

    let first = run_env(
        repo,
        &["checkout", "main", "one"],
        &[("ETYMON_AGENT", "alice"), ("ETYMON_WORKSPACE_MAX", "1")],
    );
    assert!(first.status.success());
    let second = run_env(
        repo,
        &["checkout", "main", "two"],
        &[("ETYMON_AGENT", "alice"), ("ETYMON_WORKSPACE_MAX", "1")],
    );
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("already has 1 workspaces"));
}

#[test]
fn removing_a_workspace_releases_its_leases_and_claims() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = dir.path();
    assert!(run(repo, &["init"]).status.success());
    fs::write(repo.join("a.txt"), b"a\n").expect("write");
    assert!(run(repo, &["commit", "-m", "first"]).status.success());
    let workspace = repo.join("ws");
    assert!(
        run(repo, &["checkout", "main", workspace.to_str().unwrap()])
            .status
            .success()
    );
    let daemon = start_daemon(repo);

    let lease = stdout(&run(
        &workspace,
        &["lease", "acquire", "refs/heads/main", "--holder", "alice"],
    ));
    assert!(!lease.trim().is_empty());
    let claim = stdout(&run(
        &workspace,
        &["claim", "take", "src", "--holder", "alice"],
    ));
    assert!(!claim.trim().is_empty());

    let listing = stdout(&run(repo, &["workspace", "list"]));
    let id = listing.split_whitespace().next().expect("id").to_string();
    let removed = run(repo, &["workspace", "remove", &id, "--force"]);
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(stdout(&removed).contains("released 2"));
    assert!(stdout(&run(repo, &["lease", "list"])).contains("no leases"));
    assert!(stdout(&run(repo, &["claim", "list"])).contains("no claims"));
    drop(daemon);
}

#[test]
fn dictionary_training_and_chunked_objects_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    for index in 0..20 {
        fs::write(
            root.join(format!("sample-{index}.txt")),
            format!("sample object {index}\n").repeat(8),
        )
        .expect("write sample");
    }
    assert!(run(root, &["commit", "-m", "samples"]).status.success());

    let trained = run(root, &["dictionary", "--train"]);
    assert!(
        trained.status.success(),
        "{}",
        String::from_utf8_lossy(&trained.stderr)
    );
    assert!(root.join(".etymon/dicts/current").is_file());

    let payload = vec![b'a'; 4 << 20];
    fs::write(root.join("big.bin"), &payload).expect("write big");
    let oid = stdout(&run(root, &["hash-object", "-w", "big.bin"]))
        .trim()
        .to_string();
    let object = run(root, &["cat-file", "-p", &oid]);
    assert!(object.status.success());
    assert_eq!(object.stdout, payload);
    assert!(run(root, &["commit", "-m", "big"]).status.success());
    let repack = run(root, &["repack"]);
    assert!(
        repack.status.success(),
        "{}",
        String::from_utf8_lossy(&repack.stderr)
    );
    assert_eq!(run(root, &["cat-file", "-p", &oid]).stdout, payload);
    assert!(run(root, &["checkout", "main", "copy"]).status.success());
    assert_eq!(
        fs::read(root.join("copy/big.bin")).expect("checkout"),
        payload
    );
    let check = run(root, &["fsck"]);
    assert!(check.status.success());
    assert!(
        !stdout(&check).contains("dangling"),
        "chunked objects should not be dangling: {}",
        stdout(&check)
    );
}

#[test]
fn repack_upgrades_a_version_one_store_and_keeps_objects_readable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let header = root.join(".etymon/repo");
    let text = fs::read_to_string(&header).expect("header");
    fs::write(&header, text.replace("etymon: 3", "etymon: 1")).expect("rewrite");
    let payload = b"repack this object ".repeat(4096);
    fs::write(root.join("large.txt"), &payload).expect("write");
    let oid = stdout(&run(root, &["hash-object", "-w", "large.txt"]))
        .trim()
        .to_string();
    assert!(run(root, &["commit", "-m", "v1"]).status.success());

    let repack = run(root, &["repack"]);
    assert!(
        repack.status.success(),
        "{}",
        String::from_utf8_lossy(&repack.stderr)
    );
    let header = fs::read_to_string(&header).expect("header");
    assert!(header.contains("etymon: 3"), "{header}");
    assert!(run(root, &["fsck"]).status.success());
    assert_eq!(run(root, &["cat-file", "-p", &oid]).stdout, payload);
}

#[test]
fn fsck_reports_a_missing_chunk() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let mut state = 0x1234_5678u32;
    let payload: Vec<u8> = (0..(4 << 20))
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state as u8
        })
        .collect();
    fs::write(root.join("large.bin"), &payload).expect("write");
    assert!(run(root, &["commit", "-m", "chunked"]).status.success());

    let mut chunks = Vec::new();
    for fanout in fs::read_dir(root.join(".etymon/objects")).expect("fanout") {
        for entry in fs::read_dir(fanout.expect("fanout").path()).expect("objects") {
            let path = entry.expect("object").path();
            if path
                .metadata()
                .is_ok_and(|metadata| metadata.len() >= 64 * 1024)
            {
                chunks.push(path);
            }
        }
    }
    chunks.sort();
    assert!(!chunks.is_empty());
    fs::remove_file(&chunks[0]).expect("remove chunk");

    let check = run(root, &["fsck"]);
    assert!(!check.status.success());
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(text.contains("chunk"), "{text}");
}

/// Every file under a store's object directory, named and hashed in order.
fn store_digest(root: &Path) -> String {
    fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, base, out);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("ok") {
                // A verdict on an index is a cache, and it carries the file's
                // modification time, so two copies of one store cannot match.
                continue;
            } else {
                let name = path
                    .strip_prefix(base)
                    .unwrap_or(&path)
                    .display()
                    .to_string();
                out.push((name, fs::read(&path).unwrap_or_default()));
            }
        }
    }
    let objects = root.join(".etymon/objects");
    let mut files = Vec::new();
    walk(&objects, &objects, &mut files);
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = blake3::Hasher::new();
    for (name, bytes) in files {
        hasher.update(name.as_bytes());
        hasher.update(&(bytes.len() as u64).to_le_bytes());
        hasher.update(&bytes);
    }
    hasher.finalize().to_hex().to_string()
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("mkdir");
    for entry in fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

#[test]
fn repack_bundle_writes_the_same_bytes_twice() {
    let dir = tempfile::tempdir().expect("tempdir");
    let first = dir.path().join("first");
    fs::create_dir_all(&first).expect("mkdir");
    assert!(run(&first, &["init"]).status.success());
    // Several versions of one file, and one blob that two paths name: both are
    // places where the plan could follow a hash map's order instead of the
    // objects.
    // What the plan can be tempted to order by a hash: blobs that several paths
    // name, paths whose versions start from the same blob, and files of one
    // extension close in size, which is what the window picks between.
    for directory in 0..6 {
        let nested = first.join(format!("d{directory}"));
        fs::create_dir_all(&nested).expect("mkdir");
        for file in 0..8 {
            let body = format!(
                "{}{directory} {file}\n{}",
                "shared opening line\n".repeat(40),
                format!("distinct {directory}/{file}\n").repeat(20)
            );
            fs::write(nested.join(format!("f{file}.rs")), body).expect("write");
        }
    }
    assert!(run(&first, &["commit", "-m", "base"]).status.success());
    for round in 0..6 {
        for directory in 0..6 {
            let path = first.join(format!("d{directory}/f0.rs"));
            let body = format!(
                "{}{directory} {round}\n{}",
                "shared opening line\n".repeat(40),
                format!("version {round}\n").repeat(20)
            );
            fs::write(path, body).expect("write");
        }
        let message = format!("round {round}");
        assert!(run(&first, &["commit", "-m", &message]).status.success());
    }
    let second = dir.path().join("second");
    copy_tree(&first, &second);

    for root in [&first, &second] {
        let repack = run(root, &["repack", "--bundle"]);
        assert!(
            repack.status.success(),
            "{}",
            String::from_utf8_lossy(&repack.stderr)
        );
    }
    assert_eq!(
        store_digest(&first),
        store_digest(&second),
        "the same store must be written the same way twice"
    );
}

/// A path is not a type. A file that becomes a directory gives one path a blob
/// in one commit and a tree in the next, so the versions of that path are not
/// interchangeable: the reader refuses a delta whose base is another type, and
/// a rewrite must not write one. Before this was checked the first rewrite
/// stored the tree against the blob, passed its own index check, and the second
/// rewrite failed reading its own store.
#[test]
fn repack_never_pairs_a_blob_with_a_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(
        root.join("x"),
        b"a file that is about to become a directory\n".repeat(40),
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "file"]).status.success());
    fs::remove_file(root.join("x")).expect("remove");
    fs::create_dir(root.join("x")).expect("mkdir");
    fs::write(root.join("x/y.txt"), b"now a directory\n").expect("write");
    assert!(run(root, &["commit", "-m", "directory"]).status.success());

    for round in 0..2 {
        let repack = run(root, &["repack", "--bundle"]);
        assert!(
            repack.status.success(),
            "rewrite {round}: {}",
            String::from_utf8_lossy(&repack.stderr)
        );
        assert!(
            run(root, &["fsck"]).status.success(),
            "rewrite {round} left a store fsck refuses"
        );
        // The blob the tree replaced and the file that lives in it now are both
        // read back: `diff` decodes the payloads, `fsck` re-encodes them.
        let diff = run(root, &["diff", "HEAD~1", "HEAD"]);
        assert!(
            diff.status.success(),
            "rewrite {round} could not diff across the type change: {}",
            String::from_utf8_lossy(&diff.stderr)
        );
    }
}

/// A rewrite is a function of content, so a second one over its own output
/// writes the same bytes. The plan used to read the stored length, which calls
/// a delta small and a whole object large, so a rewrite of a rewritten store
/// chose other bases every time. The shape below gives the plan versions of one
/// file and files of one extension close in size, which is what the window and
/// the index pair up.
#[test]
fn repack_bundle_is_a_fixed_point() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    for directory in 0..4 {
        let nested = root.join(format!("d{directory}"));
        fs::create_dir_all(&nested).expect("mkdir");
        for file in 0..6 {
            let body = format!(
                "{}{directory} {file}\n{}",
                "shared opening line\n".repeat(40),
                format!("distinct {directory}/{file}\n").repeat(20)
            );
            fs::write(nested.join(format!("f{file}.rs")), body).expect("write");
        }
    }
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    for round in 0..4 {
        for directory in 0..4 {
            let path = root.join(format!("d{directory}/f0.rs"));
            let body = format!(
                "{}{directory} {round}\n{}",
                "shared opening line\n".repeat(39),
                format!("version {round}\n").repeat(21)
            );
            fs::write(path, body).expect("write");
        }
        let message = format!("round {round}");
        assert!(run(root, &["commit", "-m", &message]).status.success());
    }

    let first = run(root, &["repack", "--bundle", "--json"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first = json_stdout(&first);
    assert!(
        first["deltas"].as_u64().expect("deltas") > 0,
        "the shape must produce deltas, or it tests nothing"
    );
    let once = store_digest(root);

    let second = run(root, &["repack", "--bundle", "--json"]);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second = json_stdout(&second);
    assert_eq!(
        second["bytes_after"], first["bytes_after"],
        "a second rewrite must write the same bytes"
    );
    assert_eq!(store_digest(root), once, "byte for byte, file for file");
    assert!(run(root, &["fsck"]).status.success());
}

#[test]
fn repack_dry_run_is_read_only_and_a_rerun_is_idempotent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    let header = root.join(".etymon/repo");
    let text = fs::read_to_string(&header).expect("header");
    fs::write(&header, text.replace("etymon: 3", "etymon: 1")).expect("downgrade");
    fs::write(root.join("a.txt"), b"repack me\n".repeat(8192)).expect("write");
    let commit = stdout(&run(root, &["commit", "-m", "first"]))
        .trim()
        .to_string();

    let dry = run(root, &["repack", "--dry-run", "--json"]);
    assert!(
        dry.status.success(),
        "{}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry = json_stdout(&dry);
    assert_eq!(dry["dry_run"], true);
    assert!(dry["would_rewrite"].as_u64().expect("would_rewrite") > 0);
    assert!(dry["objects_after"].is_null());
    assert!(dry["bytes_after"].is_null());
    assert!(
        fs::read_to_string(&header)
            .expect("header")
            .contains("etymon: 1")
    );
    assert!(run(root, &["cat-file", "-p", &commit]).status.success());

    let progress = run(root, &["repack", "--dry-run", "--progress", "--json"]);
    assert!(progress.status.success());
    assert!(json_stdout(&progress)["dry_run"].as_bool().unwrap_or(false));
    assert!(String::from_utf8_lossy(&progress.stderr).contains("repack:"));

    // A crash after the header rewrite leaves a valid mixed store: format 3
    // accepts the raw objects the old writer made.
    let text = fs::read_to_string(&header).expect("header");
    fs::write(&header, text.replace("etymon: 1", "etymon: 3")).expect("upgrade header only");
    assert!(run(root, &["cat-file", "-p", &commit]).status.success());
    assert!(run(root, &["fsck"]).status.success());

    let first = run(root, &["repack", "--json"]);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first = json_stdout(&first);
    assert!(first["rewritten"].as_u64().expect("rewritten") > 0);
    assert!(first["objects_after"].as_u64().expect("objects_after") > 0);
    assert!(
        fs::read_to_string(&header)
            .expect("header")
            .contains("etymon: 3")
    );

    let second = run(root, &["repack", "--json"]);
    assert!(second.status.success());
    assert_eq!(json_stdout(&second)["rewritten"], 0);
}

#[test]
fn repack_prune_removes_unreachable_objects() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"kept\n").expect("write");
    assert!(run(root, &["commit", "-m", "first"]).status.success());
    fs::write(root.join("orphan.bin"), b"unreachable\n").expect("write");
    let orphan = stdout(&run(root, &["hash-object", "-w", "orphan.bin"]))
        .trim()
        .to_string();
    assert!(run(root, &["cat-file", "-p", &orphan]).status.success());

    let dry = run(root, &["repack", "--prune", "--dry-run", "--json"]);
    assert!(dry.status.success());
    assert!(
        json_stdout(&dry)["would_prune"]
            .as_u64()
            .expect("would_prune")
            >= 1
    );
    assert!(run(root, &["cat-file", "-p", &orphan]).status.success());

    let repack = run(root, &["repack", "--prune", "--json"]);
    assert!(
        repack.status.success(),
        "{}",
        String::from_utf8_lossy(&repack.stderr)
    );
    assert!(json_stdout(&repack)["pruned"].as_u64().expect("pruned") >= 1);
    assert!(!run(root, &["cat-file", "-p", &orphan]).status.success());
}

#[test]
fn dictionary_train_apply_and_prune_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    for index in 0..20 {
        fs::write(
            root.join(format!("sample-{index}.txt")),
            format!("dictionary apply sample {index}\n").repeat(16),
        )
        .expect("write");
    }
    assert!(run(root, &["commit", "-m", "samples"]).status.success());

    let trained = run(root, &["dictionary", "--train", "--apply", "--json"]);
    assert!(
        trained.status.success(),
        "{}",
        String::from_utf8_lossy(&trained.stderr)
    );
    let trained = json_stdout(&trained);
    let id = trained["trained"]["id"].as_str().expect("id").to_string();
    assert!(!id.is_empty());
    assert!(trained["applied"]["rewritten"].as_u64().expect("rewritten") > 0);
    let dictionaries = root.join(".etymon/dicts");
    let dictionary = dictionaries.join(format!("{id}.dict"));
    assert!(dictionary.is_file());

    fs::copy(&dictionary, dictionaries.join("deadbeef.dict")).expect("copy");
    let pruned = run(root, &["dictionary", "--prune", "--json"]);
    assert!(
        pruned.status.success(),
        "{}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    let pruned = json_stdout(&pruned);
    let removed = pruned["pruned"]["removed"]
        .as_array()
        .expect("removed")
        .iter()
        .filter_map(|id| id.as_str())
        .collect::<Vec<_>>();
    assert!(removed.contains(&"deadbeef"), "{removed:?}");
    let known = pruned["dictionaries"]
        .as_array()
        .expect("dictionaries")
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .collect::<Vec<_>>();
    assert!(!known.contains(&"deadbeef"), "{known:?}");
    assert!(dictionary.is_file());
    assert!(
        fs::read_to_string(dictionaries.join("current"))
            .expect("current")
            .contains(&id)
    );
}

#[test]
fn an_import_reaches_the_log_of_a_running_daemon() {
    let source = tempfile::tempdir().expect("tempdir");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(source.path())
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Etymon Test"]);
    git(&["config", "user.email", "etymon@example.test"]);
    fs::write(source.path().join("file.txt"), b"hello\n").expect("write");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);

    // A migration: import once, work in Etymon, then take Git changes in later.
    let etymon = tempfile::tempdir().expect("tempdir");
    assert!(run(etymon.path(), &["init"]).status.success());
    let first = run(
        etymon.path(),
        &["git", "import", source.path().to_str().expect("path")],
    );
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );

    fs::write(etymon.path().join("local.txt"), b"ours\n").expect("write");
    let committed = alone(etymon.path(), &["commit", "-m", "ours"]);
    assert!(
        committed.status.success(),
        "{}",
        String::from_utf8_lossy(&committed.stderr)
    );
    assert!(
        etymon.path().join(".etymon/etyemond.sock").exists(),
        "the commit should have started a daemon"
    );

    fs::write(source.path().join("file.txt"), b"hello again\n").expect("write");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "theirs"]);

    // The daemon holds the log writer, so this used to fail with
    // "another writer holds the log".
    let second = alone(
        etymon.path(),
        &["git", "import", source.path().to_str().expect("path")],
    );
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );

    // The import moves main onto the Git tip, so the local commit is no longer
    // reachable; the log still holds one entry per write.
    let log = stdout(&run(etymon.path(), &["log", "--oneline"]));
    assert_eq!(log.lines().count(), 2, "{log}");
    assert!(log.contains("theirs"), "{log}");
    let reflog = stdout(&run(etymon.path(), &["reflog"]));
    assert_eq!(
        reflog.lines().count(),
        3,
        "each write moves main once: {reflog}"
    );
    assert!(run(etymon.path(), &["fsck"]).status.success());
}

#[test]
fn git_import_and_export_round_trip() {
    let source = tempfile::tempdir().expect("tempdir");
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .arg("-C")
            .arg(source.path())
            .args(args)
            .output()
            .expect("run git");
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["config", "user.name", "Etymon Test"]);
    git(&["config", "user.email", "etymon@example.test"]);
    fs::write(source.path().join("file.txt"), b"hello\n").expect("write");
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "base"]);
    git(&["tag", "-a", "v1", "-m", "tag"]);
    git(&["gc", "--prune=now"]);

    let etymon = tempfile::tempdir().expect("tempdir");
    assert!(run(etymon.path(), &["init"]).status.success());
    let imported = run(
        etymon.path(),
        &["git", "import", source.path().to_str().expect("path")],
    );
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert!(stdout(&imported).contains("2 refs"));
    let fsck = run(etymon.path(), &["fsck"]);
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );

    let destination = tempfile::tempdir().expect("tempdir").path().join("git");
    let exported = run(
        etymon.path(),
        &["git", "export", destination.to_str().expect("path")],
    );
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let exported_main = Command::new("git")
        .args([
            "-C",
            destination.to_str().expect("path"),
            "rev-parse",
            "refs/heads/main",
        ])
        .output()
        .expect("run git");
    assert!(exported_main.status.success());
    assert_eq!(
        git(&["rev-parse", "refs/heads/main"]).trim(),
        String::from_utf8(exported_main.stdout)
            .expect("utf8")
            .trim()
    );
}

#[test]
fn a_native_etymon_history_can_be_exported_to_git() {
    let etymon = tempfile::tempdir().expect("tempdir");
    assert!(run(etymon.path(), &["init"]).status.success());
    fs::write(etymon.path().join("file.txt"), b"native\n").expect("write");
    let commit = run(etymon.path(), &["commit", "-m", "native commit"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );
    let destination = etymon.path().join("exported");
    let exported = run(
        etymon.path(),
        &["git", "export", destination.to_str().expect("path")],
    );
    assert!(
        exported.status.success(),
        "{}",
        String::from_utf8_lossy(&exported.stderr)
    );
    let fsck = Command::new("git")
        .args([
            "-C",
            destination.to_str().expect("path"),
            "fsck",
            "--full",
            "--no-progress",
        ])
        .output()
        .expect("run git");
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );
    let log = Command::new("git")
        .args([
            "-C",
            destination.to_str().expect("path"),
            "log",
            "--format=%s",
            "-1",
        ])
        .output()
        .expect("run git");
    assert_eq!(
        String::from_utf8(log.stdout).expect("utf8").trim(),
        "native commit"
    );
}

#[test]
fn tags_are_created_listed_and_deleted() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"tagged\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());

    let lightweight = run(root, &["tag", "v1"]);
    assert!(
        lightweight.status.success(),
        "{}",
        String::from_utf8_lossy(&lightweight.stderr)
    );
    let annotated = run(root, &["tag", "-a", "v2", "-m", "release two"]);
    assert!(
        annotated.status.success(),
        "{}",
        String::from_utf8_lossy(&annotated.stderr)
    );

    let listed = stdout(&run(root, &["tag"]));
    assert!(listed.contains("v1"));
    assert!(listed.contains("v2"));
    assert!(listed.contains("->"));

    let json = json_stdout(&run(root, &["--json", "tag"]));
    assert_eq!(json["command"], "tag");
    let tags = json["tags"].as_array().expect("tags array");
    assert_eq!(tags.len(), 2);
    let v2 = tags.iter().find(|tag| tag["name"] == "v2").expect("v2");
    assert_eq!(v2["annotated"], true);
    assert_eq!(v2["message"], "release two");

    let no_message = run(root, &["tag", "-a", "v3"]);
    assert!(!no_message.status.success());
    assert!(
        String::from_utf8_lossy(&no_message.stderr).contains("needs a message"),
        "{}",
        String::from_utf8_lossy(&no_message.stderr)
    );

    let nameless = run(root, &["tag", "-d"]);
    assert!(!nameless.status.success());
    assert!(
        String::from_utf8_lossy(&nameless.stderr).contains("a tag name is required"),
        "{}",
        String::from_utf8_lossy(&nameless.stderr)
    );

    let deleted = run(root, &["tag", "-d", "v1"]);
    assert!(
        deleted.status.success(),
        "{}",
        String::from_utf8_lossy(&deleted.stderr)
    );
    assert!(!stdout(&run(root, &["tag"])).contains("v1"));
}

#[test]
fn remote_push_clone_fetch_and_pull_round_trip() {
    let source = tempfile::tempdir().expect("source");
    let remote = tempfile::tempdir().expect("remote");
    let target_root = tempfile::tempdir().expect("target root");
    let target = target_root.path().join("clone");

    assert!(run(source.path(), &["init"]).status.success());
    fs::write(source.path().join("a.txt"), b"one\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "one"])
            .status
            .success()
    );
    assert!(
        run(source.path(), &["tag", "-a", "v1", "-m", "release one"])
            .status
            .success()
    );

    let mut server = Server::bind(Store::open(remote.path()), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();

    let pushed = run(source.path(), &["push", "--server", &addr, "--tags"]);
    assert!(
        pushed.status.success(),
        "{}",
        String::from_utf8_lossy(&pushed.stderr)
    );

    let cloned = run(
        target_root.path(),
        &["clone", &addr, target.to_str().expect("path")],
    );
    assert!(
        cloned.status.success(),
        "{}",
        String::from_utf8_lossy(&cloned.stderr)
    );
    assert_eq!(
        fs::read_to_string(target.join("a.txt")).expect("read clone"),
        "one\n"
    );
    let tags = stdout(&run(&target, &["tag"]));
    assert!(tags.contains("v1"));
    assert_eq!(stdout(&run(&target, &["status"])).trim(), "clean");

    fs::write(source.path().join("a.txt"), b"one\ntwo\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "two"])
            .status
            .success()
    );
    let pushed = run(source.path(), &["push", "--server", &addr]);
    assert!(
        pushed.status.success(),
        "{}",
        String::from_utf8_lossy(&pushed.stderr)
    );

    let fetched = run(&target, &["fetch", "--server", &addr]);
    assert!(
        fetched.status.success(),
        "{}",
        String::from_utf8_lossy(&fetched.stderr)
    );
    let pulled = run(&target, &["pull", "--server", &addr]);
    assert!(
        pulled.status.success(),
        "{}",
        String::from_utf8_lossy(&pulled.stderr)
    );
    assert_eq!(
        fs::read_to_string(target.join("a.txt")).expect("read pulled"),
        "one\ntwo\n"
    );
    server.shutdown();
}

#[test]
fn completion_scripts_are_generated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let output = run(dir.path(), &["completion", "bash"]);
    assert!(output.status.success());
    let script = stdout(&output);
    assert!(script.contains("etymon"));
    assert!(script.contains("complete"));
}

#[test]
fn every_shell_gets_the_symbol_completion_it_can_take() {
    let dir = tempfile::tempdir().expect("tempdir");

    let bash = stdout(&run(dir.path(), &["completion", "bash", "--symbols"]));
    assert!(bash.contains("_etymon_symbols"));
    assert!(bash.contains("etymon names --prefix"));

    let zsh = stdout(&run(dir.path(), &["completion", "zsh", "--symbols"]));
    assert!(zsh.contains("_etymon_symbols"));
    assert!(zsh.contains("compdef _etymon_with_symbols etymon"));
    assert!(zsh.contains("etymon names --prefix"));

    let fish = stdout(&run(dir.path(), &["completion", "fish", "--symbols"]));
    assert!(fish.contains("__fish_seen_subcommand_from"));
    assert!(fish.contains("etymon names --prefix"));

    // A shell with no wrapper still gets a script that runs.
    let plain = stdout(&run(dir.path(), &["completion", "zsh"]));
    assert!(!plain.contains("_etymon_symbols"));
    assert!(plain.contains("_etymon"));
}

#[test]
fn man_pages_render_for_every_command() {
    let dir = tempfile::tempdir().expect("tempdir");

    let top = stdout(&run(dir.path(), &["man"]));
    assert!(top.contains(".TH etymon 1"));
    assert!(top.contains("Version control that understands your code"));

    let out = dir.path().join("man");
    let written = run(dir.path(), &["man", "--out", out.to_str().expect("utf8")]);
    assert!(written.status.success());
    let page = fs::read_to_string(out.join("etymon-commit.1")).expect("commit page");
    assert!(page.contains(".TH etymon-commit 1"));
    assert!(page.contains("Record the working directory as a commit"));
    let nested = fs::read_to_string(out.join("etymon-git-import.1")).expect("nested page");
    assert!(nested.contains("etymon\\-git\\-import"));
    let pages = fs::read_dir(&out).expect("dir").count();
    assert!(pages > 100, "only {pages} pages");
}

#[test]
fn push_refuses_history_it_has_not_fetched_and_then_accepts_it() {
    let source = tempfile::tempdir().expect("source");
    let remote = tempfile::tempdir().expect("remote");
    let target_root = tempfile::tempdir().expect("target root");
    let target = target_root.path().join("clone");

    assert!(run(source.path(), &["init"]).status.success());
    fs::write(source.path().join("a.txt"), b"one\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "one"])
            .status
            .success()
    );

    let mut server = Server::bind(Store::open(remote.path()), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();
    assert!(
        run(source.path(), &["push", "--server", &addr])
            .status
            .success()
    );
    assert!(
        run(
            target_root.path(),
            &["clone", &addr, target.to_str().expect("path")]
        )
        .status
        .success()
    );

    fs::write(source.path().join("a.txt"), b"one\ntwo\n").expect("write");
    assert!(
        run(source.path(), &["commit", "-m", "two"])
            .status
            .success()
    );
    assert!(
        run(source.path(), &["push", "--server", &addr])
            .status
            .success()
    );

    fs::write(target.join("b.txt"), b"local\n").expect("write");
    assert!(run(&target, &["commit", "-m", "local"]).status.success());
    let refused = run(&target, &["push"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("run `etymon fetch` first"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    assert!(run(&target, &["fetch"]).status.success());
    let diverged = run(&target, &["push"]);
    assert!(!diverged.status.success());
    assert!(
        String::from_utf8_lossy(&diverged.stderr).contains("not be a fast-forward"),
        "{}",
        String::from_utf8_lossy(&diverged.stderr)
    );

    assert!(run(&target, &["pull"]).status.success());
    assert!(run(&target, &["push"]).status.success());
    server.shutdown();
}

#[test]
fn audit_signs_and_verifies_the_log() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let keygen = run(root, &["audit", "keygen"]);
    assert!(
        keygen.status.success(),
        "{}",
        String::from_utf8_lossy(&keygen.stderr)
    );
    let checkpoint = run(root, &["audit", "checkpoint"]);
    assert!(
        checkpoint.status.success(),
        "{}",
        String::from_utf8_lossy(&checkpoint.stderr)
    );
    let verify = run(root, &["audit", "verify"]);
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(stdout(&verify).contains("1 checkpoint"));

    let json = run(root, &["audit", "verify", "--json"]);
    assert!(json.status.success());
    let value = json_stdout(&json);
    assert_eq!(value["ok"], true);
    assert_eq!(value["checkpoints"], 1);

    let fsck = run(root, &["fsck", "--audit-key", ".etymon/audit.pub"]);
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );

    let other = tempfile::tempdir().expect("tempdir");
    let other_key = other.path().join("other.key");
    assert!(
        run(
            root,
            &[
                "audit",
                "keygen",
                "--out",
                other_key.to_str().expect("path")
            ]
        )
        .status
        .success()
    );
    let public = other.path().join("other.pub");
    let refused = run(
        root,
        &["audit", "verify", "--key", public.to_str().expect("path")],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("unknown key"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

#[test]
fn audit_verify_refuses_an_empty_trail() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    assert!(run(root, &["audit", "keygen"]).status.success());

    let verify = run(root, &["audit", "verify"]);
    assert!(!verify.status.success());
    assert!(
        String::from_utf8_lossy(&verify.stderr).contains("no checkpoints"),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
}

#[test]
fn a_cadence_appends_a_checkpoint_after_a_local_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    assert!(run(root, &["audit", "keygen"]).status.success());
    fs::write(root.join("a.txt"), b"one\n").expect("write");

    let commit = run_env(
        root,
        &["commit", "-m", "one"],
        &[
            ("ETYMON_AUDIT_CHECKPOINT_ENTRIES", "1"),
            ("ETYMON_AUDIT_KEY", ".etymon/audit.key"),
        ],
    );
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );

    let verify = run(root, &["audit", "verify"]);
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(stdout(&verify).contains("1 checkpoint"));
}

#[test]
fn semantic_diff_marks_a_signature_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let human = stdout(&run(root, &["semantic-diff", &old, &new]));
    assert!(human.contains("modified (signature)"), "{human}");
    assert!(human.contains("x : i32"), "{human}");

    let json = json_stdout(&run(root, &["semantic-diff", &old, &new, "--json"]));
    assert_eq!(json["changes"][0]["signature_changed"], true);
    assert_eq!(json["changes"][0]["kind"], "modified");
    assert!(
        json["changes"][0]["to_signature"]
            .as_str()
            .expect("to_signature")
            .contains("y : i32")
    );
}

#[test]
fn affected_tests_breaking_follows_signature_changes_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::tokenize;\n\n#[test]\nfn checks() {\n    let _ = tokenize(\"ab\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.chars().count()\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "body"]).status.success());
    let body = head_oid(root);
    let quiet = stdout(&run(root, &["affected-tests", &old, &body, "--breaking"]));
    assert!(quiet.contains("0 breaking change(s)"), "{quiet}");
    assert!(!quiet.contains("tests/check.rs"), "{quiet}");

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str, twice: bool) -> usize {\n    if twice { input.len() * 2 } else { input.len() }\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "signature"]).status.success());
    let signature = head_oid(root);
    let report = stdout(&run(
        root,
        &["affected-tests", &body, &signature, "--breaking"],
    ));
    assert!(report.contains("1 breaking change(s)"), "{report}");
    assert!(report.contains("tests/check.rs"), "{report}");

    let json = json_stdout(&run(
        root,
        &["affected-tests", &body, &signature, "--breaking", "--json"],
    ));
    assert_eq!(json["breaking"], true);
}

#[test]
fn conflicts_reports_two_branches_that_changed_one_signature() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "ours"]).status.success());
    assert!(run(root, &["branch", "theirs"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "ours", "-b", "ours"])
            .status
            .success()
    );

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i64) -> i32 {\n    x as i32\n}\n",
    )
    .expect("write");
    assert!(
        run(root, &["commit", "-m", "theirs", "-b", "theirs"])
            .status
            .success()
    );

    let report = stdout(&run(root, &["conflicts", "ours", "theirs"]));
    assert!(report.contains("conflict"), "{report}");
    assert!(report.contains("signature"), "{report}");
    assert!(report.contains("1 signature"), "{report}");
}

#[test]
fn history_follows_a_rename_and_a_move() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "add"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "rename"]).status.success());
    fs::create_dir(root.join("src/parse")).expect("mkdir");
    fs::write(
        root.join("src/parse/mod.rs"),
        b"pub fn tokenize(x: i32) -> i32 {\n    x + 1\n}\n",
    )
    .expect("write");
    fs::write(root.join("src/lib.rs"), b"pub mod parse;\n").expect("write");
    assert!(run(root, &["commit", "-m", "move"]).status.success());

    let report = stdout(&run(root, &["history", "tokenize"]));
    assert!(report.contains("added"), "{report}");
    assert!(report.contains("renamed parse → tokenize"), "{report}");
    assert!(
        report.contains("moved src/lib.rs → src/parse/mod.rs"),
        "{report}"
    );

    let json = json_stdout(&run(root, &["history", "tokenize", "--json"]));
    assert_eq!(json["command"], "history");
    assert_eq!(
        json["steps"].as_array().expect("steps").last().unwrap()["kind"],
        "added"
    );
}

#[test]
fn blame_attributes_each_symbol_to_its_last_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn a() -> i32 {\n    1\n}\n\npub fn b() -> i32 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let first = head_oid(root);

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn a() -> i32 {\n    3\n}\n\npub fn b() -> i32 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let second = head_oid(root);

    let json = json_stdout(&run(root, &["blame", "src/lib.rs", "--json"]));
    assert_eq!(json["command"], "blame");
    let symbols = json["symbols"].as_array().expect("symbols");
    let a = symbols
        .iter()
        .find(|symbol| symbol["name"] == "a")
        .expect("a");
    let b = symbols
        .iter()
        .find(|symbol| symbol["name"] == "b")
        .expect("b");
    assert_eq!(a["commit"], second);
    assert_eq!(b["commit"], first);
}

#[test]
fn history_follows_a_symbol_introduced_on_a_side_branch() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn a() -> i32 {\n    1\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    let elsewhere = dir.path().join("feature-workspace");
    let checkout = run(
        root,
        &["checkout", "feature", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );
    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn a() -> i32 {\n    1\n}\n\npub fn b() -> i32 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(&elsewhere, &["commit", "-m", "add b"]).status.success());
    let feature = head_oid(&elsewhere);

    fs::write(root.join("src/lib.rs"), b"pub fn a() -> i32 {\n    3\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "edit a"]).status.success());

    let integrate = run(root, &["integrate", "feature"]);
    assert!(
        integrate.status.success(),
        "{}{}",
        stdout(&integrate),
        String::from_utf8_lossy(&integrate.stderr)
    );
    let merge = head_oid(root);
    assert_ne!(merge, feature);

    let json = json_stdout(&run(root, &["history", "b", "--json"]));
    let steps = json["steps"].as_array().expect("steps");
    let added = steps.last().expect("added");
    assert_eq!(added["kind"], "added");
    assert_eq!(added["commit"], feature);
    assert_ne!(added["commit"], merge);
}

#[test]
fn semantic_diff_can_read_the_working_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let first = head_oid(root);
    let before = stdout(&run(root, &["log", "--json"]));

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n",
    )
    .expect("write");
    let report = stdout(&run(root, &["semantic-diff", "--worktree"]));
    assert!(report.contains("modified (signature)"), "{report}");

    let after = stdout(&run(root, &["log", "--json"]));
    assert_eq!(before, after, "the worktree diff wrote a log entry");

    assert!(run(root, &["commit", "-m", "two"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y + 1\n}\n",
    )
    .expect("write");

    let from_first = stdout(&run(
        root,
        &["semantic-diff", "--worktree", "--base", &first],
    ));
    assert!(from_first.contains("modified (signature)"), "{from_first}");

    let from_head = stdout(&run(root, &["semantic-diff", "--worktree"]));
    assert!(!from_head.contains("(signature)"), "{from_head}");
}

#[test]
fn semantic_diff_reads_a_workspace_overlay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    let elsewhere = dir.path().join("workspace");
    let checkout = run(
        root,
        &["checkout", "main", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );

    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn parse(x: i32, y: i32) -> i32 {\n    x + y\n}\n",
    )
    .expect("write");
    let report = stdout(&run(&elsewhere, &["semantic-diff", "--worktree"]));
    assert!(report.contains("modified (signature)"), "{report}");

    let refused = run(
        &elsewhere,
        &["semantic-diff", "--worktree", "--base", "HEAD"],
    );
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("--base is not supported"),
        "{:?}",
        refused
    );
}

#[test]
fn affected_tests_can_read_the_working_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str) -> usize {\n    input.len()\n}\n",
    )
    .expect("write");
    fs::write(
        root.join("tests/check.rs"),
        b"use crate::tokenize;\n\n#[test]\nfn checks() {\n    let _ = tokenize(\"ab\");\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());

    fs::write(
        root.join("src/lib.rs"),
        b"pub fn tokenize(input: &str, twice: bool) -> usize {\n    if twice { input.len() * 2 } else { input.len() }\n}\n",
    )
    .expect("write");
    let report = stdout(&run(root, &["affected-tests", "--worktree", "--breaking"]));
    assert!(report.contains("tests/check.rs"), "{report}");
    assert!(report.contains("revision worktree"), "{report}");

    let json = json_stdout(&run(root, &["affected-tests", "--worktree", "--json"]));
    assert_eq!(json["worktree"], true);
    assert_eq!(json["revision"], "worktree");
}

#[test]
fn revision_syntax_follows_first_parents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x + 1\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    fs::write(
        root.join("src/lib.rs"),
        b"pub fn parse(x: i32) -> i32 {\n    x + 2\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "three"]).status.success());

    let report = stdout(&run(root, &["semantic-diff", "HEAD~2", "HEAD"]));
    assert!(report.contains("modified"), "{report}");
    assert!(
        !run(root, &["semantic-diff", "HEAD~3", "HEAD"])
            .status
            .success()
    );
    let same = stdout(&run(root, &["semantic-diff", "HEAD~0", "HEAD^0"]));
    assert!(same.trim().is_empty(), "{same}");
    assert!(
        !run(root, &["semantic-diff", "HEAD~x", "HEAD"])
            .status
            .success()
    );
}

#[test]
fn revision_syntax_follows_merge_parents() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::write(root.join("src/lib.rs"), b"pub fn a() -> i32 {\n    1\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "base"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());

    let elsewhere = dir.path().join("feature-workspace");
    let checkout = run(
        root,
        &["checkout", "feature", elsewhere.to_str().expect("utf8")],
    );
    assert!(
        checkout.status.success(),
        "{}",
        String::from_utf8_lossy(&checkout.stderr)
    );
    fs::write(
        elsewhere.join("src/lib.rs"),
        b"pub fn a() -> i32 {\n    1\n}\n\npub fn b() -> i32 {\n    2\n}\n",
    )
    .expect("write");
    assert!(run(&elsewhere, &["commit", "-m", "add b"]).status.success());

    fs::write(root.join("src/lib.rs"), b"pub fn a() -> i32 {\n    3\n}\n").expect("write");
    assert!(run(root, &["commit", "-m", "edit a"]).status.success());
    let integrate = run(root, &["integrate", "feature"]);
    assert!(
        integrate.status.success(),
        "{}{}",
        stdout(&integrate),
        String::from_utf8_lossy(&integrate.stderr)
    );

    let first = stdout(&run(root, &["semantic-diff", "main^1", "main"]));
    assert!(first.contains("added"), "{first}");
    let second = stdout(&run(root, &["semantic-diff", "main^2", "main"]));
    assert!(second.contains("modified"), "{second}");
}

/// A checker written in the text format, answering a fixed body.
fn plugin_source(answer: &str) -> String {
    let manifest = r#"{"abi":1,"name":"no-todo","kind":"check","version":"1"}"#;
    let (mlen, alen) = (manifest.len(), answer.len());
    let manifest = manifest.replace('"', "\\\"");
    let answer = answer.replace('"', "\\\"");
    format!(
        r#"(module
  (memory (export "memory") 2)
  (global $next (mut i32) (i32.const 8192))
  (data (i32.const 16) "{manifest}")
  (data (i32.const 4096) "{answer}")
  (func (export "etymon_alloc") (param $len i32) (result i32)
    (local $p i32)
    (local.set $p (global.get $next))
    (global.set $next (i32.add (local.get $p) (local.get $len)))
    (local.get $p))
  (func (export "etymon_manifest") (result i64)
    (i64.or (i64.shl (i64.const 16) (i64.const 32)) (i64.const {mlen})))
  (func (export "etymon_run") (param i32 i32) (result i64)
    (i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const {alen}))))"#
    )
}

fn install_plugin(root: &Path, name: &str, source: &str) {
    let directory = root.join(".etymon/plugins");
    fs::create_dir_all(&directory).expect("plugins dir");
    fs::write(directory.join(name), source).expect("write plugin");
}

#[test]
fn plugin_list_names_what_the_repository_opts_into() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    install_plugin(root.path(), "no-todo.wasm", &plugin_source("{}"));

    let listed = run(root.path(), &["plugin", "list"]);
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let text = stdout(&listed);
    assert!(text.contains("no-todo"), "{text}");
    assert!(text.contains("check"), "{text}");
    assert!(text.contains("abi 1"), "{text}");

    let json = json_stdout(&run(root.path(), &["plugin", "list", "--json"]));
    assert_eq!(json["plugins"][0]["name"], "no-todo");
    assert_eq!(json["plugins"][0]["abi"], 1);
}

#[test]
fn plugin_check_reports_a_problem_and_fails() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::create_dir_all(root.path().join("src")).expect("src");
    fs::write(root.path().join("src/lib.rs"), b"fn a() {}\n").expect("write");
    let answer = r#"{"problems":[{"path":"src/lib.rs","line":1,"severity":"error","code":"no-todo","message":"no TODO markers"}]}"#;
    install_plugin(root.path(), "no-todo.wasm", &plugin_source(answer));

    let checked = run(root.path(), &["plugin", "check"]);
    assert!(!checked.status.success());
    let text = stdout(&checked);
    assert!(
        text.contains("src/lib.rs:1: error no-todo: no TODO markers (no-todo)"),
        "{text}"
    );

    let json = json_stdout(&run(root.path(), &["plugin", "check", "--json"]));
    assert_eq!(json["ok"], false);
    assert_eq!(json["problems"][0]["plugin"], "no-todo");
    assert_eq!(json["problems"][0]["severity"], "error");
    assert_eq!(json["files"], 1);
}

#[test]
fn plugin_check_succeeds_when_nothing_is_reported() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::write(root.path().join("a.rs"), b"fn a() {}\n").expect("write");
    install_plugin(
        root.path(),
        "quiet.wasm",
        &plugin_source(r#"{"problems":[]}"#),
    );

    let checked = run(root.path(), &["plugin", "check"]);
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    assert!(
        stdout(&checked).contains("nothing to report"),
        "{}",
        stdout(&checked)
    );
}

#[test]
fn plugin_check_without_plugins_says_so() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    let checked = run(root.path(), &["plugin", "check"]);
    assert!(checked.status.success());
    assert!(
        stdout(&checked).contains("no plugins"),
        "{}",
        stdout(&checked)
    );
}

#[test]
fn a_plugin_that_wants_an_import_is_refused() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    install_plugin(
        root.path(),
        "greedy.wasm",
        r#"(module
  (import "env" "clock" (func $clock (result i64)))
  (memory (export "memory") 1))"#,
    );
    let listed = run(root.path(), &["plugin", "list"]);
    assert!(!listed.status.success());
    let text = String::from_utf8_lossy(&listed.stderr).to_string();
    assert!(text.contains("env::clock"), "{text}");
}

#[test]
fn plugin_check_honours_a_pathspec() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::create_dir_all(root.path().join("src")).expect("src");
    fs::write(root.path().join("src/lib.rs"), b"fn a() {}\n").expect("write");
    fs::write(root.path().join("src/other.rs"), b"fn b() {}\n").expect("write");
    install_plugin(
        root.path(),
        "quiet.wasm",
        &plugin_source(r#"{"problems":[]}"#),
    );

    let json = json_stdout(&run(
        root.path(),
        &["plugin", "check", "src/lib.rs", "--json"],
    ));
    assert_eq!(json["files"], 1, "{json}");
}

#[test]
fn a_plugin_that_never_returns_runs_out_of_fuel() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::write(root.path().join("a.rs"), b"fn a() {}\n").expect("write");
    let source = plugin_source("{}").replace(
        r#"(i64.or (i64.shl (i64.const 4096) (i64.const 32)) (i64.const 2))"#,
        "(loop $l (br $l)) (i64.const 0)",
    );
    install_plugin(root.path(), "spin.wasm", &source);

    let checked = run_env(
        root.path(),
        &["plugin", "check"],
        &[("ETYMON_PLUGIN_FUEL", "10000")],
    );
    assert!(!checked.status.success());
    let text = String::from_utf8_lossy(&checked.stderr).to_string();
    assert!(text.contains("ran out of fuel"), "{text}");
}

/// The example plugin that ships with the repository, so the shipped text is what
/// the tests exercise.
const NO_UNWRAP: &str = include_str!("../../../examples/plugins/no-unwrap.wat");

#[test]
fn the_example_plugin_reads_the_request_it_is_given() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::create_dir_all(root.path().join("src")).expect("src");
    fs::write(
        root.path().join("src/clean.rs"),
        b"pub fn a() -> u32 {\n    1\n}\n",
    )
    .expect("write");
    fs::write(
        root.path().join("src/risky.rs"),
        b"pub fn b() -> u32 {\n    let value = Some(1u32);\n    value.unwrap()\n}\n",
    )
    .expect("write");
    install_plugin(root.path(), "no-unwrap.wasm", NO_UNWRAP);

    let checked = run(root.path(), &["plugin", "check"]);
    assert!(!checked.status.success());
    let text = stdout(&checked);
    assert!(
        text.contains("src/risky.rs: error no-unwrap: do not call unwrap() (no-unwrap)"),
        "{text}"
    );
    assert!(!text.contains("src/clean.rs"), "{text}");
}

#[test]
fn the_example_plugin_takes_more_files_than_its_pages_hold() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::create_dir_all(root.path().join("src")).expect("src");
    for index in 0..120 {
        let body = (0..40)
            .map(|line| format!("pub fn item_{index}_{line}() -> u32 {{ {line} }}\n"))
            .collect::<String>();
        fs::write(root.path().join(format!("src/file_{index}.rs")), body).expect("write");
    }
    fs::write(
        root.path().join("src/risky.rs"),
        b"pub fn b() -> u32 {\n    Some(1u32).unwrap()\n}\n",
    )
    .expect("write");
    install_plugin(root.path(), "no-unwrap.wasm", NO_UNWRAP);

    let checked = run(root.path(), &["plugin", "check"]);
    let text = stdout(&checked);
    assert!(text.contains("src/risky.rs: error no-unwrap"), "{text}");
}

#[test]
fn the_example_plugin_is_quiet_when_nothing_calls_unwrap() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(run(root.path(), &["init"]).status.success());
    fs::write(root.path().join("a.rs"), b"pub fn a() -> u32 {\n    1\n}\n").expect("write");
    install_plugin(root.path(), "no-unwrap.wasm", NO_UNWRAP);

    let checked = run(root.path(), &["plugin", "check"]);
    assert!(
        checked.status.success(),
        "{}{}",
        stdout(&checked),
        String::from_utf8_lossy(&checked.stderr)
    );
}

#[test]
fn ownership_judges_symbols_by_signature_and_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::create_dir_all(dir.path().join("vendor")).expect("mkdir");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 1 }\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[default]
action = "auto"

[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["uid:0"]

[[rule]]
name = "vendored"
path = "vendor/**"
action = "forbidden"
reason = "generated by vendor.sh"
"#,
    )
    .expect("write");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 2 }\n").expect("write");
    // A file the extractor finds no symbol in is judged by its path alone.
    fs::write(dir.path().join("vendor/data.txt"), "generated\n").expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "change", "--no-verify"])
            .status
            .success()
    );

    let listed = stdout(&run(dir.path(), &["owners", "list"]));
    assert!(listed.contains("public-api"), "{listed}");
    assert!(listed.contains("vendored"), "{listed}");

    let check = run(dir.path(), &["owners", "check", "--json"]);
    assert!(
        !check.status.success(),
        "a forbidden change must fail the check"
    );
    let report = json_stdout(&check);
    assert_eq!(report["ok"], false, "{report}");
    assert_eq!(report["blocked"], true, "{report}");
    let violations = report["violations"].as_array().expect("violations");
    assert_eq!(violations.len(), 2, "{report}");
    let vendored = violations
        .iter()
        .find(|one| one["rule"] == "vendored")
        .expect("the vendored file");
    assert_eq!(vendored["action"], "forbidden");
    assert_eq!(vendored["path"], "vendor/data.txt");
    assert_eq!(vendored["symbol"], serde_json::Value::Null);
    let api = violations
        .iter()
        .find(|one| one["rule"] == "public-api")
        .expect("the signature rule");
    assert_eq!(api["symbol"], "api");
    assert_eq!(api["action"], "review");
}

#[test]
fn the_daemon_refuses_a_forbidden_change_that_no_verify_let_through() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(
        dir.path().join("OWNERS.toml"),
        "[[rule]]\nname = \"keys\"\npath = \"*.pem\"\naction = \"forbidden\"\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "policy"])
            .status
            .success()
    );

    fs::write(dir.path().join("key.pem"), "secret\n").expect("write");
    // `--no-verify` skips the client's gate. The daemon is the boundary, so the
    // commit is refused there and the branch does not move.
    let refused = alone(dir.path(), &["commit", "-m", "leak", "--no-verify"]);
    assert!(!refused.status.success(), "the daemon must refuse");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("forbidden"), "{stderr}");

    let log = stdout(&run(dir.path(), &["log", "--oneline"]));
    assert!(log.contains("policy"), "{log}");
    assert!(!log.contains("leak"), "{log}");

    // The control: the same change on a branch the gate does not guard lands, so
    // what refused the first attempt was the protected ref and not the change.
    fs::remove_file(dir.path().join("key.pem")).expect("remove");
    assert!(
        alone(dir.path(), &["switch", "-c", "work"])
            .status
            .success()
    );
    fs::write(dir.path().join("key.pem"), "secret\n").expect("write");
    assert!(
        alone(dir.path(), &["commit", "-m", "leak", "--no-verify"])
            .status
            .success()
    );
}

#[test]
fn ownership_trusts_a_listed_owner_and_lets_auto_through() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 1 }\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    // The actor this test runs as owns the rule and wrote the change, so `self`
    // is what lets its own approval count.
    let me = format!("uid:{}", etymon_auth::current_uid());
    fs::write(
        dir.path().join("OWNERS.toml"),
        format!(
            r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["{me}"]
self = true

[[rule]]
name = "docs"
path = "docs/**"
action = "review"
owners = ["{me}"]
self = true
"#
        ),
    )
    .expect("write");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 2 }\n").expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "change"])
            .status
            .success()
    );

    let clean = run(dir.path(), &["owners", "check", "--json"]);
    assert!(
        clean.status.success(),
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
    let report = json_stdout(&clean);
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["blocked"], false, "{report}");
    assert_eq!(
        report["violations"].as_array().expect("violations").len(),
        0
    );
}

#[test]
fn ownership_check_says_a_self_approval_is_not_enough() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 1 }\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    let me = format!("uid:{}", etymon_auth::current_uid());
    fs::write(
        dir.path().join("OWNERS.toml"),
        format!(
            r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["{me}"]
"#
        ),
    )
    .expect("write");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 2 }\n").expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "change"])
            .status
            .success()
    );

    // The caller is a listed owner *and* the author: no second opinion.
    let checked = run(dir.path(), &["owners", "check", "--json"]);
    assert!(
        checked.status.success(),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let report = json_stdout(&checked);
    assert_eq!(report["ok"], true, "{report}");
    let violations = report["violations"].as_array().expect("violations");
    assert_eq!(violations.len(), 1, "{report}");
    assert_eq!(violations[0]["rule"], "public-api");
    let reason = violations[0]["reason"].as_str().expect("reason");
    assert!(reason.contains("other than its author"), "{reason}");
}

#[test]
fn ownership_answers_who_for_a_path_and_a_symbol() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn api() -> u8 { 1 }\nfn helper() -> u8 { 2 }\n",
    )
    .expect("write");
    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["uid:0"]
"#,
    )
    .expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    let api = run(dir.path(), &["owners", "who", "src/lib.rs", "api"]);
    assert!(
        api.status.success(),
        "{}",
        String::from_utf8_lossy(&api.stderr)
    );
    let text = stdout(&api);
    assert!(text.contains("public-api"), "{text}");
    assert!(text.contains("review"), "{text}");

    let helper = stdout(&run(dir.path(), &["owners", "who", "src/lib.rs", "helper"]));
    assert!(helper.contains("no rule matches"), "{helper}");

    let missing = run(dir.path(), &["owners", "who", "src/lib.rs", "nope"]);
    assert!(!missing.status.success());
}

#[test]
fn ownership_without_a_policy_reports_nothing_and_succeeds() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(dir.path().join("a.txt"), "content\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    let check = run(dir.path(), &["owners", "check", "--json"]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let report = json_stdout(&check);
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(
        report["violations"].as_array().expect("violations").len(),
        0
    );

    // `list` and `who` say the same thing instead of failing.
    let listed = run(dir.path(), &["owners", "list"]);
    assert!(listed.status.success());
    assert!(stdout(&listed).contains("no OWNERS.toml"));
    assert!(
        run(dir.path(), &["owners", "who", "a.txt"])
            .status
            .success()
    );
}

#[test]
fn ownership_follows_a_symbol_that_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "forbidden"
reason = "the public surface is frozen"
"#,
    )
    .expect("write");
    fs::write(
        dir.path().join("src/old.rs"),
        "pub fn api() -> u8 {\n    1\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "base", "--no-verify"])
            .status
            .success()
    );

    // The same body under a new name: a move, not an add and a remove.
    fs::remove_file(dir.path().join("src/old.rs")).expect("remove");
    fs::write(
        dir.path().join("src/new.rs"),
        "pub fn api() -> u8 {\n    1\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "move", "--no-verify"])
            .status
            .success()
    );

    let check = run(dir.path(), &["owners", "check", "--json"]);
    assert!(!check.status.success(), "a move into the rule must fail");
    let report = json_stdout(&check);
    let violations = report["violations"].as_array().expect("violations");
    let api = violations
        .iter()
        .find(|one| one["symbol"] == "api")
        .expect("the moved symbol");
    assert_eq!(api["path"], "src/new.rs", "{report}");
}

#[test]
fn ownership_a_signature_rule_ignores_a_body_edit_and_catches_a_new_signature() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "forbidden"
owners = ["*"]
"#,
    )
    .expect("write");
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn api() -> u8 {\n    1\n}\nfn hidden() -> u8 {\n    2\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "base", "--no-verify"])
            .status
            .success()
    );

    // A private body edit touches no rule.
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn api() -> u8 {\n    1\n}\nfn hidden() -> u8 {\n    3\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "private"])
            .status
            .success()
    );
    let clean = run(dir.path(), &["owners", "check", "--json"]);
    assert!(clean.status.success(), "{}", stdout(&clean));
    assert_eq!(
        json_stdout(&clean)["violations"]
            .as_array()
            .expect("violations")
            .len(),
        0
    );

    // A function that becomes public matches `pub *`.
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn api() -> u8 {\n    1\n}\npub fn hidden() -> u8 {\n    3\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "public", "--no-verify"])
            .status
            .success()
    );
    let caught = run(dir.path(), &["owners", "check", "--json"]);
    assert!(!caught.status.success());
    let report = json_stdout(&caught);
    let violations = report["violations"].as_array().expect("violations");
    assert_eq!(violations.len(), 1, "{report}");
    assert_eq!(violations[0]["symbol"], "hidden");
}

#[test]
fn ownership_limit_bounds_the_list_and_says_so() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["uid:0"]
"#,
    )
    .expect("write");
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn one() -> u8 {\n    1\n}\npub fn two() -> u8 {\n    2\n}\npub fn three() -> u8 {\n    3\n}\n",
    )
    .expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn one() -> u8 {\n    4\n}\npub fn two() -> u8 {\n    5\n}\npub fn three() -> u8 {\n    6\n}\n",
    )
    .expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "change"])
            .status
            .success()
    );

    let bounded = run(dir.path(), &["owners", "check", "--json", "--limit", "1"]);
    let report = json_stdout(&bounded);
    assert_eq!(
        report["violations"].as_array().expect("violations").len(),
        1,
        "{report}"
    );
    assert_eq!(report["truncated"], true, "{report}");
    assert_eq!(report["rules"], 1, "{report}");
}

#[test]
fn ownership_first_match_wins_in_the_order_list_shows() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::create_dir_all(dir.path().join("src")).expect("mkdir");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 1 }\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "base"]).status.success());

    // Both rules match; the first one listed decides, so nothing is forbidden.
    fs::write(
        dir.path().join("OWNERS.toml"),
        r#"[[rule]]
name = "first"
signature = "pub *"
action = "review"
owners = ["uid:0"]

[[rule]]
name = "second"
signature = "pub *"
action = "forbidden"
"#,
    )
    .expect("write");
    fs::write(dir.path().join("src/lib.rs"), "pub fn api() -> u8 { 2 }\n").expect("write");
    assert!(
        run(dir.path(), &["commit", "-m", "change"])
            .status
            .success()
    );

    let listed = stdout(&run(dir.path(), &["owners", "list"]));
    let first = listed.find("first").expect("first rule");
    let second = listed.find("second").expect("second rule");
    assert!(
        first < second,
        "the list is the evaluation order:\n{listed}"
    );

    let check = run(dir.path(), &["owners", "check", "--json"]);
    assert!(check.status.success(), "{}", stdout(&check));
    let report = json_stdout(&check);
    let violations = report["violations"].as_array().expect("violations");
    assert_eq!(violations.len(), 1, "{report}");
    assert_eq!(violations[0]["rule"], "first", "{report}");
    assert_eq!(violations[0]["action"], "review", "{report}");
}

#[test]
fn ownership_commit_refuses_a_forbidden_change_and_integrate_refuses_it_anyway() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    fs::write(
        root.join("OWNERS.toml"),
        r#"[[rule]]
name = "vendored"
path = "vendor/**"
action = "forbidden"
reason = "generated by vendor.sh"
"#,
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "feat"]).status.success());

    // The commit gate refuses and names the rule.
    let work = root.join("feat");
    fs::create_dir_all(work.join("vendor")).expect("mkdir");
    fs::write(work.join("vendor/data.txt"), b"generated\n").expect("write");
    let refused = run(&work, &["commit", "-m", "add generated"]);
    assert!(!refused.status.success(), "the commit must be refused");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("vendored"), "{said}");
    assert!(said.contains("forbidden"), "{said}");

    // `--no-verify` gets the commit through, and the merge still refuses it.
    let forced = run(&work, &["commit", "-m", "add generated", "--no-verify"]);
    assert!(
        forced.status.success(),
        "{}",
        String::from_utf8_lossy(&forced.stderr)
    );

    let merged = run(root, &["integrate", "feature"]);
    assert!(!merged.status.success(), "the merge must be refused");
    let said = String::from_utf8_lossy(&merged.stderr);
    assert!(said.contains("vendored"), "{said}");
    assert!(said.contains("integrate refused"), "{said}");

    // `--force` is about conflicts, not about policy.
    let forced = run(root, &["integrate", "feature", "--force"]);
    assert!(!forced.status.success(), "--force must not override policy");
}

#[test]
fn ownership_integrate_needs_an_owner_to_approve_the_commit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    let me = format!("uid:{}", etymon_auth::current_uid());
    fs::write(
        root.join("OWNERS.toml"),
        format!(
            r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["{me}"]
self = true
"#
        ),
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "feat"]).status.success());

    let work = root.join("feat");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/lib.rs"), b"pub fn api() -> u8 {\n    1\n}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "public api"]).status.success());

    // No approval yet: the merge is refused, and says who could approve.
    let refused = run(root, &["integrate", "feature"]);
    assert!(!refused.status.success(), "an unapproved merge must fail");
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("public-api"), "{said}");
    assert!(said.contains("etymon approve"), "{said}");

    assert!(run(root, &["approve", "feature"]).status.success());
    let merged = run(root, &["integrate", "feature"]);
    assert!(
        merged.status.success(),
        "an approval by a listed owner must integrate: {}",
        String::from_utf8_lossy(&merged.stderr)
    );
}

#[test]
fn ownership_an_owner_may_not_approve_their_own_change() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    let me = format!("uid:{}", etymon_auth::current_uid());
    fs::write(
        root.join("OWNERS.toml"),
        format!(
            r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["{me}"]
"#
        ),
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "feat"]).status.success());

    let work = root.join("feat");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/lib.rs"), b"pub fn api() -> u8 {\n    1\n}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "public api"]).status.success());

    // The author is the owner, and their own approval is not a second opinion.
    assert!(run(root, &["approve", "feature"]).status.success());
    let refused = run(root, &["integrate", "feature"]);
    assert!(
        !refused.status.success(),
        "self-approval must not integrate"
    );
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(said.contains("other than its author"), "{said}");
    assert!(said.contains("public-api"), "{said}");
}

#[test]
fn ownership_an_approval_for_another_commit_does_not_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    let me = format!("uid:{}", etymon_auth::current_uid());
    fs::write(
        root.join("OWNERS.toml"),
        format!(
            r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["{me}"]
"#
        ),
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "feat"]).status.success());
    let work = root.join("feat");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/lib.rs"), b"pub fn api() -> u8 {\n    1\n}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "public api"]).status.success());

    assert!(run(root, &["approve", "feature"]).status.success());
    // The branch moves: the approval was about the commit it named.
    fs::write(work.join("src/lib.rs"), b"pub fn api() -> u8 {\n    2\n}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "again"]).status.success());

    let refused = run(root, &["integrate", "feature"]);
    assert!(
        !refused.status.success(),
        "a moved branch is no longer approved"
    );
}

#[test]
fn ownership_an_approval_by_somebody_unlisted_does_not_count() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"base\n").expect("write");
    // Nobody in this process is `uid:0`, so this rule trusts somebody else.
    fs::write(
        root.join("OWNERS.toml"),
        r#"[[rule]]
name = "public-api"
signature = "pub *"
action = "review"
owners = ["uid:0"]
"#,
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "feature"]).status.success());
    assert!(run(root, &["checkout", "feature", "feat"]).status.success());
    let work = root.join("feat");
    fs::create_dir_all(work.join("src")).expect("mkdir");
    fs::write(work.join("src/lib.rs"), b"pub fn api() -> u8 {\n    1\n}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "public api"]).status.success());

    assert!(run(root, &["approve", "feature"]).status.success());
    let refused = run(root, &["integrate", "feature"]);
    assert!(
        !refused.status.success(),
        "an approval by a subject the rule does not list must not count"
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("public-api"));
}

#[test]
fn integrate_settles_a_reorder_against_a_real_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("lib.rs"), b"fn a() {}\nfn b() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    // Ours only swapped two declarations: no edit at all.
    let work = root.join("agent-alice");
    fs::write(work.join("lib.rs"), b"fn b() {}\nfn a() {}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "reorder"]).status.success());

    // Theirs edited one body.
    fs::write(root.join("lib.rs"), b"fn a() {}\nfn b() { 2 }\n").expect("write");
    assert!(run(root, &["commit", "-m", "edit"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(
        merged.status.success(),
        "a reorder cannot disagree with an edit: {}",
        String::from_utf8_lossy(&merged.stderr)
    );
    assert_eq!(
        fs::read_to_string(work.join("lib.rs")).expect("read"),
        "fn a() {}\nfn b() { 2 }\n"
    );
    let said = String::from_utf8_lossy(&merged.stderr);
    assert!(said.contains("reordered"), "{said}");
    assert!(said.contains("dropped"), "{said}");
    assert!(stdout(&run(&work, &["status"])).contains("clean"));
}

#[test]
fn integrate_settles_a_comment_change_against_a_real_edit() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("lib.rs"), b"fn a() {}\n").expect("write");
    assert!(run(root, &["commit", "-m", "initial"]).status.success());
    assert!(run(root, &["branch", "alice"]).status.success());
    assert!(
        run(root, &["checkout", "alice", "agent-alice"])
            .status
            .success()
    );

    let work = root.join("agent-alice");
    fs::write(work.join("lib.rs"), b"// explains a\nfn a() {}\n").expect("write");
    assert!(run(&work, &["commit", "-m", "comment"]).status.success());

    fs::write(root.join("lib.rs"), b"fn a() { 1 }\n").expect("write");
    assert!(run(root, &["commit", "-m", "edit"]).status.success());

    let merged = run(&work, &["integrate", "main"]);
    assert!(
        merged.status.success(),
        "a comment cannot disagree with an edit: {}",
        String::from_utf8_lossy(&merged.stderr)
    );
    assert_eq!(
        fs::read_to_string(work.join("lib.rs")).expect("read"),
        "fn a() { 1 }\n"
    );
}

#[test]
fn undo_puts_a_commit_back_with_one_new_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(dir.path().join("a.txt"), "one\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "one"]).status.success());
    let first = stdout(&run(dir.path(), &["rev-parse", "HEAD"]))
        .trim()
        .to_string();
    fs::write(dir.path().join("a.txt"), "two\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "two"]).status.success());

    let undone = run(dir.path(), &["undo", "--json"]);
    assert!(
        undone.status.success(),
        "{}",
        String::from_utf8_lossy(&undone.stderr)
    );
    let report = json_stdout(&undone);
    assert_eq!(report["command"], "undo", "{report}");
    assert_eq!(report["schema"], 1, "{report}");
    assert_eq!(report["dry_run"], false, "{report}");
    let moves = report["moves"].as_array().expect("moves");
    assert_eq!(moves.len(), 1, "{report}");
    assert_eq!(moves[0]["name"], "refs/heads/main");
    assert_eq!(moves[0]["to"], first.as_str(), "{report}");

    assert_eq!(
        stdout(&run(dir.path(), &["rev-parse", "HEAD"])).trim(),
        first,
        "the branch is back"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).expect("read"),
        "one\n",
        "and so is the worktree"
    );
    let log = stdout(&run(dir.path(), &["log", "--oneline"]));
    assert!(log.contains("one"), "{log}");
    assert!(!log.contains("two"), "{log}");

    // Undoing the undo is a redo: the same reasoning, the other way round.
    assert!(run(dir.path(), &["undo"]).status.success());
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).expect("read"),
        "two\n"
    );
}

#[test]
fn undo_dry_run_writes_nothing() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(dir.path().join("a.txt"), "one\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "one"]).status.success());
    fs::write(dir.path().join("a.txt"), "two\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "two"]).status.success());
    let before = stdout(&run(dir.path(), &["rev-parse", "HEAD"]));
    let reflog_before = stdout(&run(dir.path(), &["reflog"]));

    let dry = run(dir.path(), &["undo", "--dry-run"]);
    assert!(dry.status.success());
    let printed = stdout(&dry);
    assert!(printed.contains("refs/heads/main"), "{printed}");
    assert!(printed.contains("nothing written"), "{printed}");

    assert_eq!(stdout(&run(dir.path(), &["rev-parse", "HEAD"])), before);
    assert_eq!(stdout(&run(dir.path(), &["reflog"])), reflog_before);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).expect("read"),
        "two\n"
    );
}

#[test]
fn undo_to_a_sequence_refuses_a_ref_it_would_clobber() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    for name in ["one", "two"] {
        fs::write(dir.path().join("a.txt"), format!("{name}\n")).expect("write");
        assert!(
            run(dir.path(), &["commit", "-m", name]).status.success(),
            "{name}"
        );
    }
    let first = stdout(&run(dir.path(), &["rev-parse", "HEAD~1"]))
        .trim()
        .to_string();

    // Sequence 1 is the first commit's own move, so `--to 1` wants to put `main`
    // back where it was before the second commit and the worktree with it.
    let undone = run(dir.path(), &["undo", "--to", "1"]);
    assert!(
        undone.status.success(),
        "{}",
        String::from_utf8_lossy(&undone.stderr)
    );
    assert_eq!(
        stdout(&run(dir.path(), &["rev-parse", "HEAD"])).trim(),
        first
    );

    // The range is put back as a set, so it nets to nothing once it has been
    // undone: only the undo entry above sequence 1 is left, and it moved the ref
    // to where it already is.
    let again = run(dir.path(), &["undo", "--to", "1"]);
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
    let printed = stdout(&again);
    assert!(printed.contains("nothing to undo"), "{printed}");

    // A new commit above the range makes it net to a move back again.
    fs::write(dir.path().join("a.txt"), "three\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "three"]).status.success());
    let twice = run(dir.path(), &["undo", "--to", "1"]);
    assert!(
        twice.status.success(),
        "{}",
        String::from_utf8_lossy(&twice.stderr)
    );
    assert_eq!(
        stdout(&run(dir.path(), &["rev-parse", "HEAD"])).trim(),
        first
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).expect("read"),
        "one\n"
    );
}

#[test]
fn undo_refuses_to_delete_the_branch_it_has_checked_out() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(dir.path().join("a.txt"), "one\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "one"]).status.success());
    let before = stdout(&run(dir.path(), &["rev-parse", "HEAD"]));

    // The only ref move in the log is the one that created `main`, so undoing it
    // would delete the branch the worktree is standing on.
    let refused = run(dir.path(), &["undo"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("would not exist"), "{stderr}");
    assert!(stderr.contains("switch to another branch"), "{stderr}");
    assert_eq!(stdout(&run(dir.path(), &["rev-parse", "HEAD"])), before);
    assert_eq!(
        fs::read_to_string(dir.path().join("a.txt")).expect("read"),
        "one\n"
    );
}

#[test]
fn undo_actor_only_answers_for_a_principal_that_moved_a_ref() {
    let dir = tempfile::tempdir().expect("tempdir");
    assert!(run(dir.path(), &["init"]).status.success());
    fs::write(dir.path().join("a.txt"), "one\n").expect("write");
    assert!(run(dir.path(), &["commit", "-m", "one"]).status.success());

    let nobody = run(dir.path(), &["undo", "--actor", "agent:nobody"]);
    assert!(!nobody.status.success());
    assert!(
        String::from_utf8_lossy(&nobody.stderr).contains("moved no ref"),
        "{}",
        String::from_utf8_lossy(&nobody.stderr)
    );
}

/// A function before and after it was split in two, with a test on each half.
const WHOLE: &str = "\
pub fn handle(request: &Request, store: &mut Store) -> Response {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    store.write_all(&rows);
    Response::rows(rows, counts)
}
";

const HALVES: &str = "\
pub fn parse(request: &Request) -> Vec<(String, String)> {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    rows
}

pub fn apply(rows: Vec<(String, String)>, store: &mut Store) -> Response {
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    store.write_all(&rows);
    Response::rows(rows, counts)
}
";

#[test]
fn a_split_is_one_change_in_semantic_diff_and_both_halves_reach_their_tests() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::create_dir(root.join("src")).expect("mkdir");
    fs::create_dir(root.join("tests")).expect("mkdir");
    fs::write(root.join("src/handler.rs"), WHOLE).expect("write");
    fs::write(
        root.join("tests/handler.rs"),
        b"use crate::handler::handle;\n\n#[test]\nfn checks() {\n    let _ = handle;\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "one"]).status.success());
    let old = head_oid(root);

    fs::write(root.join("src/handler.rs"), HALVES).expect("write");
    fs::write(
        root.join("tests/handler.rs"),
        b"use crate::handler::{apply, parse};\n\n#[test]\nfn checks() {\n    let _ = (parse, apply);\n}\n",
    )
    .expect("write");
    assert!(run(root, &["commit", "-m", "two"]).status.success());
    let new = head_oid(root);

    let human = stdout(&run(root, &["semantic-diff", &old, &new]));
    assert!(human.contains("split (2 parts)"), "{human}");
    assert!(human.contains("parse"), "{human}");
    assert!(human.contains("apply"), "{human}");
    assert!(
        !human.contains("added"),
        "the parts are the split, not additions: {human}"
    );

    let report = json_stdout(&run(root, &["--json", "semantic-diff", &old, &new]));
    let changes = report["changes"].as_array().expect("changes");
    let split = changes
        .iter()
        .find(|change| change["kind"] == "split")
        .unwrap_or_else(|| panic!("no split in {report}"));
    assert_eq!(split["symbol"], "handle");
    let parts: Vec<&str> = split["split_into"]
        .as_array()
        .expect("split_into")
        .iter()
        .map(|part| part["symbol"].as_str().expect("symbol"))
        .collect();
    assert!(
        parts.contains(&"parse") && parts.contains(&"apply"),
        "{split}"
    );
    assert!(
        split["coverage"].as_f64().expect("coverage") >= 0.6,
        "{split}"
    );

    // Both halves are new symbols, so the test that calls them is reached, and the
    // test that called the whole function is reached through the symbol that left.
    let reached = stdout(&run(root, &["affected-tests", &old, &new]));
    assert!(reached.contains("tests/handler.rs"), "{reached}");

    // Read the other way round, the same pair is a join.
    let back = stdout(&run(root, &["semantic-diff", &new, &old]));
    assert!(back.contains("joined (2 parts)"), "{back}");

    // The lineage of either half reads back past the split instead of starting at it.
    let history = stdout(&run(root, &["history", "parse"]));
    assert!(history.contains("handle"), "{history}");
    assert!(
        history.contains(old.as_str()) || history.contains("split"),
        "{history}"
    );
}

#[test]
fn a_status_without_a_daemon_keeps_the_stamps_it_scanned() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path();
    assert!(run(root, &["init"]).status.success());
    fs::write(root.join("a.txt"), b"a\n").expect("write file");
    let commit = run(root, &["commit", "-m", "a"]);
    assert!(
        commit.status.success(),
        "{}",
        String::from_utf8_lossy(&commit.stderr)
    );

    // Without a daemon nobody else writes the index, so `status` keeps its own
    // stamps: the next scan reuses them instead of hashing the whole worktree.
    fs::remove_file(root.join(".etymon/index")).expect("drop the index");
    let status = run(root, &["status"]);
    assert!(status.status.success());
    let bytes = fs::read(root.join(".etymon/index")).expect("status left its stamps");
    let index = etymon_repo::Index::decode(&bytes).expect("a readable index");
    assert!(index.files().contains_key(b"a.txt".as_slice()));
    assert!(
        index.watcher().is_none(),
        "no daemon, so no watcher to attest"
    );

    // The same files, read back: a scan that trusts them lists and reads nothing.
    let repo = etymon_repo::Repo::discover(root).expect("discover");
    // Two seconds on, so the racy-clean rule keeps the stamps of this scan.
    let later = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_secs() as i64
        + 2;
    let scan = etymon_repo::worktree::scan_files_reusing(
        repo.root(),
        repo.objects(),
        &index.trusted_before(later),
    )
    .expect("scan");
    assert_eq!(scan.read, 0, "a trusted stamp is not hashed again");
    assert_eq!(scan.listed, 0, "a trusted directory is not listed again");
}
