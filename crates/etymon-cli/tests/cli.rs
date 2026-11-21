//! End-to-end tests of the `etymon` binary.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run etymon")
}

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).expect("utf8")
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
