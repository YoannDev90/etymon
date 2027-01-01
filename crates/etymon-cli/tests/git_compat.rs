//! End-to-end tests for the Git-compatible command surface.

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output, Stdio};

use etymon_cas::{Server, Store};

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_NAME", "Test User")
        .env("ETYMON_EMAIL", "test@example.com")
        .args(args)
        .output()
        .expect("run etymon")
}

fn run_env(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_etymon"));
    command
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_NAME", "Test User")
        .env("ETYMON_EMAIL", "test@example.com")
        .args(args);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("run etymon")
}

fn run_stdin(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir)
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_NAME", "Test User")
        .env("ETYMON_EMAIL", "test@example.com")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn etymon");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write stdin");
    child.wait_with_output().expect("wait for etymon")
}

fn ok(output: Output) -> String {
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn write(dir: &Path, path: &str, text: &str) {
    let full = dir.join(path);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).expect("parent");
    }
    fs::write(full, text).expect("write file");
}

fn init(dir: &Path) {
    ok(run(dir, &["init"]));
}

fn commit(dir: &Path, message: &str) {
    ok(run(dir, &["commit", "-m", message]));
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn ignore_config_editor_and_amend() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, ".etyignore", "target/\n*.log\n");
    write(dir, "target/out", "ignored");
    write(dir, "a.log", "ignored");
    write(dir, "keep.txt", "keep");
    let status = ok(run(dir, &["status"]));
    assert!(status.contains("keep.txt"));
    assert!(!status.contains("target/out"));
    assert!(!status.contains("a.log"));
    commit(dir, "base");

    ok(run(dir, &["config", "user.name", "Alice"]));
    ok(run(dir, &["config", "user.email", "alice@example.com"]));
    assert_eq!(ok(run(dir, &["config", "user.name"])).trim(), "Alice");
    let listed = ok(run(dir, &["config", "--list"]));
    assert!(listed.contains("user.name = Alice"));
    assert!(listed.contains("user.email = alice@example.com"));
    ok(run(dir, &["config", "--unset", "user.email"]));
    assert!(run(dir, &["config", "user.email"]).status.code() == Some(1));
    ok(run(dir, &["config", "alias.st", "status"]));
    assert!(ok(run(dir, &["st"])).contains("clean"));

    let editor = dir.join("editor.sh");
    fs::write(&editor, "#!/bin/sh\nprintf 'from editor\\n' > \"$1\"\n").expect("editor");
    let mut permissions = fs::metadata(&editor).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&editor, permissions).expect("chmod");
    write(dir, "keep.txt", "edited");
    let editor = editor.to_str().expect("editor path");
    ok(run_env(
        dir,
        &["commit"],
        &[
            ("EDITOR", editor),
            ("ETYMON_EDITOR", editor),
            ("VISUAL", editor),
        ],
    ));
    assert!(ok(run(dir, &["log", "--oneline"])).contains("from editor"));
    ok(run(dir, &["commit", "--amend", "-m", "amended"]));
    let log = ok(run(dir, &["log", "--oneline"]));
    assert!(log.contains("amended"));
    assert_eq!(log.lines().count(), 2);
}

#[test]
fn plumbing_commands() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, ".etyignore", "ignored/\n");
    write(dir, "a.txt", "a");
    commit(dir, "base");
    let head = ok(run(dir, &["rev-parse", "HEAD"])).trim().to_string();
    assert_eq!(head.len(), 64);
    assert_eq!(
        ok(run(dir, &["rev-parse", "--short", "HEAD"])).trim().len(),
        12
    );
    let root = dir.canonicalize().expect("canonical root");
    assert!(
        ok(run(dir, &["rev-parse", "--show-toplevel"])).contains(root.to_str().expect("root path"))
    );
    assert!(ok(run(dir, &["rev-parse", "--is-inside-work-tree"])).contains("true"));
    assert!(ok(run(dir, &["ls-files"])).contains("a.txt"));
    assert!(ok(run(dir, &["ls-files", "--stage"])).contains("100644"));
    assert!(ok(run(dir, &["for-each-ref"])).contains("refs/heads/main"));
    ok(run(dir, &["update-ref", "feature", "HEAD"]));
    assert!(ok(run(dir, &["for-each-ref"])).contains("refs/heads/feature"));
    assert_eq!(
        ok(run(dir, &["symbolic-ref", "--short", "HEAD"])).trim(),
        "main"
    );
    ok(run(dir, &["symbolic-ref", "HEAD", "refs/heads/feature"]));
    assert_eq!(
        ok(run(dir, &["symbolic-ref", "--short", "HEAD"])).trim(),
        "feature"
    );
    assert!(run(dir, &["check-ignore", "a.txt"]).status.code() == Some(1));
    write(dir, "ignored/file", "x");
    assert!(run(dir, &["check-ignore", "ignored/file"]).status.success());
}

#[test]
fn diff_show_grep_and_log_options() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "a.txt", "one\ntwo\n");
    commit(dir, "base");
    write(dir, "a.txt", "one\nTWO\n");
    let diff = ok(run(dir, &["diff"]));
    assert!(diff.contains("-two"));
    assert!(diff.contains("+TWO"));
    assert!(ok(run(dir, &["diff", "--stat"])).contains("a.txt"));
    assert_eq!(ok(run(dir, &["diff", "--name-only"])).trim(), "a.txt");
    assert!(ok(run(dir, &["grep", "-n", "TWO", "a.txt"])).contains("a.txt:2:TWO"));
    assert!(ok(run(dir, &["grep", "-i", "two"])).contains("TWO"));
    commit(dir, "second");
    assert!(ok(run(dir, &["show"])).contains("commit "));
    assert!(ok(run(dir, &["show", "--stat"])).contains("a.txt"));
    assert!(ok(run(dir, &["log", "--oneline"])).contains("base"));
    assert!(ok(run(dir, &["log", "--graph", "--oneline"])).contains("* "));
    assert!(ok(run(dir, &["log", "-p"])).contains("+TWO"));
    assert!(ok(run(dir, &["log", "--stat"])).contains("a.txt"));
    assert!(ok(run(dir, &["log", "--grep", "base", "--oneline"])).contains("base"));
}

#[test]
fn staging_commit_only_takes_what_was_added() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "a.txt", "one\n");
    write(dir, "b.txt", "b\n");
    commit(dir, "base");
    write(dir, "a.txt", "one\ntwo\n");
    write(dir, "c.txt", "c\n");
    ok(run(dir, &["add", "a.txt"]));
    let cached = ok(run(dir, &["diff", "--cached", "--name-only"]));
    assert!(cached.contains("a.txt"));
    assert!(!cached.contains("c.txt"));
    ok(run(dir, &["commit", "-m", "staged"]));
    let files = ok(run(dir, &["ls-files"]));
    assert!(files.contains("a.txt"));
    assert!(!files.contains("c.txt"));
    ok(run(dir, &["add", "c.txt"]));
    ok(run(dir, &["rm", "b.txt"]));
    ok(run(dir, &["commit", "-m", "rm"]));
    assert!(!ok(run(dir, &["ls-files"])).contains("b.txt"));
    ok(run(dir, &["mv", "a.txt", "d.txt"]));
    ok(run(dir, &["commit", "-m", "mv"]));
    assert!(ok(run(dir, &["ls-files"])).contains("d.txt"));
}

#[test]
fn add_patch_selects_one_hunk() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    let base: String = (1..=12).map(|line| format!("line{line}\n")).collect();
    write(dir, "a.txt", &base);
    commit(dir, "base");
    let changed = base
        .replace("line2\n", "LINE2\n")
        .replace("line11\n", "LINE11\n");
    write(dir, "a.txt", &changed);
    let output = run_stdin(dir, &["add", "-p", "a.txt"], "y\nn\n");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cached = ok(run(dir, &["diff", "--cached"]));
    assert!(cached.contains("+LINE2"));
    assert!(!cached.contains("LINE11"));
}

#[test]
fn switch_reset_restore_and_stash() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "a.txt", "one\n");
    commit(dir, "base");
    ok(run(dir, &["switch", "-c", "feature"]));
    write(dir, "b.txt", "b\n");
    ok(run(dir, &["add", "b.txt"]));
    ok(run(dir, &["commit", "-m", "feature"]));
    ok(run(dir, &["switch", "main"]));
    assert!(!dir.join("b.txt").exists());
    ok(run(dir, &["switch", "feature"]));
    assert!(dir.join("b.txt").exists());
    ok(run(dir, &["checkout", "-b", "other"]));
    assert_eq!(
        ok(run(dir, &["symbolic-ref", "--short", "HEAD"])).trim(),
        "other"
    );
    write(dir, "b.txt", "dirty\n");
    ok(run(dir, &["restore", "b.txt"]));
    assert_eq!(fs::read_to_string(dir.join("b.txt")).expect("read"), "b\n");
    write(dir, "b.txt", "staged\n");
    ok(run(dir, &["add", "b.txt"]));
    ok(run(dir, &["restore", "--staged", "b.txt"]));
    assert!(
        ok(run(dir, &["diff", "--cached", "--name-only"]))
            .trim()
            .is_empty()
    );
    ok(run(dir, &["stash", "push", "-m", "save"]));
    assert!(ok(run(dir, &["status"])).contains("clean"));
    assert!(ok(run(dir, &["stash", "list"])).contains("save"));
    ok(run(dir, &["stash", "pop"]));
    assert!(ok(run(dir, &["status"])).contains("b.txt"));
    ok(run(dir, &["reset", "--hard", "HEAD"]));
    assert!(ok(run(dir, &["status"])).contains("clean"));
}

#[test]
fn merge_conflict_markers_continue_and_abort() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "a.txt", "base\n");
    commit(dir, "base");
    ok(run(dir, &["switch", "-c", "feature"]));
    write(dir, "a.txt", "feature\n");
    commit(dir, "feature");
    ok(run(dir, &["switch", "main"]));
    write(dir, "a.txt", "main\n");
    commit(dir, "main");
    let conflict = run(dir, &["merge", "feature"]);
    assert!(!conflict.status.success());
    assert!(stdout(&conflict).contains("conflict"));
    let markers = fs::read_to_string(dir.join("a.txt")).expect("read");
    assert!(markers.contains("<<<<<<< HEAD"));
    assert!(markers.contains("======="));
    assert!(markers.contains(">>>>>>> feature"));
    ok(run(dir, &["merge", "--abort"]));
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).expect("read"),
        "main\n"
    );
    assert!(!run(dir, &["merge", "feature"]).status.success());
    write(dir, "a.txt", "resolved\n");
    ok(run(dir, &["merge", "--continue"]));
    let shown = ok(run(dir, &["show", "--json"]));
    let value: serde_json::Value = serde_json::from_str(&shown).expect("json");
    assert_eq!(value["parents"].as_array().expect("parents").len(), 2);
}

#[test]
fn cherry_pick_revert_and_rebase() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "a.txt", "one\n");
    commit(dir, "base");
    write(dir, "a.txt", "two\n");
    let second = ok(run(dir, &["commit", "-m", "second"])).trim().to_string();
    ok(run(dir, &["reset", "--hard", "HEAD~1"]));
    ok(run(dir, &["cherry-pick", &second]));
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).expect("read"),
        "two\n"
    );
    ok(run(dir, &["revert", "HEAD"]));
    assert_eq!(
        fs::read_to_string(dir.join("a.txt")).expect("read"),
        "one\n"
    );

    let other = tempfile::tempdir().expect("tempdir");
    let dir = other.path();
    init(dir);
    write(dir, "base.txt", "base\n");
    commit(dir, "base");
    ok(run(dir, &["switch", "-c", "feature"]));
    write(dir, "feature.txt", "feature\n");
    ok(run(dir, &["add", "feature.txt"]));
    commit(dir, "feature");
    ok(run(dir, &["switch", "main"]));
    write(dir, "main.txt", "main\n");
    ok(run(dir, &["add", "main.txt"]));
    commit(dir, "main");
    ok(run(dir, &["switch", "feature"]));
    ok(run(dir, &["rebase", "main"]));
    assert!(dir.join("feature.txt").exists());
    assert!(dir.join("main.txt").exists());
    assert!(ok(run(dir, &["log", "--oneline"])).contains("feature"));
}

#[test]
fn bisect_finds_the_first_bad_commit() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "f.txt", "1\n");
    commit(dir, "c1");
    write(dir, "f.txt", "2\n");
    commit(dir, "c2");
    write(dir, "f.txt", "3\n");
    let bad = ok(run(dir, &["commit", "-m", "c3"])).trim().to_string();
    let started = ok(run(dir, &["bisect", "start", "HEAD", "HEAD~2"]));
    assert!(started.contains("Bisecting"));
    assert_eq!(fs::read_to_string(dir.join("f.txt")).expect("read"), "2\n");
    let good = ok(run(dir, &["bisect", "good"]));
    assert!(good.contains(&bad));
    ok(run(dir, &["bisect", "reset"]));
    assert_eq!(
        ok(run(dir, &["symbolic-ref", "--short", "HEAD"])).trim(),
        "main"
    );
    assert_eq!(fs::read_to_string(dir.join("f.txt")).expect("read"), "3\n");
}

#[test]
fn remotes_and_tracking_refs() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    ok(run(dir, &["remote", "add", "origin", "127.0.0.1:1"]));
    assert!(ok(run(dir, &["remote", "list"])).contains("origin"));
    ok(run(dir, &["remote", "set-url", "origin", "127.0.0.1:2"]));
    assert!(ok(run(dir, &["remote", "list"])).contains("127.0.0.1:2"));
    ok(run(dir, &["remote", "remove", "origin"]));
    assert!(!ok(run(dir, &["remote", "list"])).contains("origin"));
}

#[test]
fn remote_fetch_push_upstream_delete_and_prune() {
    let source = tempfile::tempdir().expect("tempdir");
    let src = source.path();
    init(src);
    write(src, "a.txt", "a\n");
    commit(src, "base");
    let head = ok(run(src, &["rev-parse", "HEAD"])).trim().to_string();
    fs::write(
        src.join(".etymon/refs"),
        format!("etymon-refs 1\n{head} refs/heads/main\n"),
    )
    .expect("refs");
    let mut server = Server::bind(Store::open(src.join(".etymon")), "127.0.0.1:0").expect("bind");
    let addr = server.addr().to_string();

    let target = tempfile::tempdir().expect("tempdir");
    let dir = target.path();
    init(dir);
    ok(run(dir, &["remote", "add", "origin", &addr]));
    ok(run(dir, &["fetch", "--remote", "origin"]));
    assert_eq!(
        ok(run(dir, &["rev-parse", "refs/remotes/origin/main"])).trim(),
        head
    );
    ok(run(dir, &["branch", "main", "refs/remotes/origin/main"]));
    ok(run(
        dir,
        &["push", "--remote", "origin", "--branch", "main", "-u"],
    ));
    assert_eq!(
        ok(run(dir, &["config", "branch.main.remote"])).trim(),
        "origin"
    );
    assert_eq!(
        ok(run(dir, &["config", "branch.main.merge"])).trim(),
        "refs/heads/main"
    );
    ok(run(
        dir,
        &["push", "--remote", "origin", "--delete", "main"],
    ));
    assert!(!ok(run(dir, &["for-each-ref"])).contains("refs/remotes/origin/main"));

    let second = tempfile::tempdir().expect("tempdir");
    let dir2 = second.path();
    init(dir2);
    ok(run(dir2, &["remote", "add", "origin", &addr]));
    ok(run(
        dir2,
        &["update-ref", "refs/remotes/origin/main", &head],
    ));
    let pruned = ok(run(dir2, &["fetch", "--remote", "origin", "--prune"]));
    assert!(pruned.contains("pruned") || pruned.contains("already up to date"));
    assert!(!ok(run(dir2, &["for-each-ref"])).contains("refs/remotes/origin/main"));
    server.shutdown();
}

#[test]
fn ignore_init_detects_languages_and_adds_templates() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "Cargo.toml", "[package]\nname = \"demo\"\n");
    write(dir, "src/main.rs", "fn main() {}\n");
    write(dir, "pyproject.toml", "[project]\nname = \"demo\"\n");
    write(dir, "app.py", "print(1)\n");
    write(dir, "target/out", "ignored\n");

    let detected = ok(run(dir, &["ignore", "detect"]));
    assert!(detected.contains("Rust"));
    assert!(detected.contains("Python"));
    assert!(detected.contains("Cargo.toml"));
    let listed = ok(run(dir, &["ignore", "list"]));
    assert!(listed.contains("rust"));
    assert!(listed.contains("python"));
    let json = ok(run(dir, &["--json", "ignore", "detect"]));
    let value: serde_json::Value = serde_json::from_str(&json).expect("json");
    assert!(
        value["languages"]
            .as_array()
            .expect("languages")
            .iter()
            .any(|entry| entry["language"] == "rust")
    );

    let printed = ok(run(dir, &["ignore", "init", "--print"]));
    assert!(printed.contains("# Rust"));
    assert!(printed.contains("# Python"));
    assert!(!dir.join(".etyignore").exists());
    ok(run(dir, &["ignore", "init"]));
    let ignore = fs::read_to_string(dir.join(".etyignore")).expect("ignore");
    assert!(ignore.contains("# Rust"));
    assert!(ignore.contains("# Python"));
    assert!(ignore.contains("target"));
    assert!(ignore.contains("__pycache__/"));
    let status = ok(run(dir, &["status"]));
    assert!(status.contains("src/main.rs"));
    assert!(!status.contains("target/out"));

    ok(run(dir, &["ignore", "add", "go"]));
    let ignore = fs::read_to_string(dir.join(".etyignore")).expect("ignore");
    assert!(ignore.contains("# Go"));
    assert!(run(dir, &["ignore", "init"]).status.code() == Some(1));
    ok(run(
        dir,
        &["ignore", "init", "--force", "--language", "rust"],
    ));
    let ignore = fs::read_to_string(dir.join(".etyignore")).expect("ignore");
    assert!(ignore.contains("# Rust"));
    assert!(!ignore.contains("# Python"));
}

#[test]
fn legacy_ignore_name_is_still_read() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, ".etymonignore", "legacy/\n");
    write(dir, "legacy/file.txt", "ignored\n");
    write(dir, "keep.txt", "keep\n");
    let status = ok(run(dir, &["status"]));
    assert!(status.contains("keep.txt"));
    assert!(!status.contains("legacy/file.txt"));
    assert!(
        run(dir, &["check-ignore", "legacy/file.txt"])
            .status
            .success()
    );
    assert!(!run(dir, &["ignore", "init"]).status.success());
    ok(run(dir, &["ignore", "add", "go"]));
    let migrated = fs::read_to_string(dir.join(".etyignore")).expect("migrated");
    assert!(migrated.contains("legacy/"));
    assert!(migrated.contains("# Go"));
}

#[test]
fn gitignore_is_read_and_can_be_imported() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, ".gitignore", "target/\n*.log\n");
    write(dir, "src/.gitignore", "*.tmp\n");
    write(dir, "target/out", "ignored");
    write(dir, "app.log", "ignored");
    write(dir, "src/debug.tmp", "ignored");
    write(dir, "keep.txt", "keep");

    let status = ok(run(dir, &["status"]));
    assert!(status.contains("keep.txt"));
    assert!(!status.contains("target/out"));
    assert!(!status.contains("app.log"));
    assert!(!status.contains("src/debug.tmp"));
    assert!(
        run(dir, &["check-ignore", "src/debug.tmp"])
            .status
            .success()
    );

    let imported = ok(run(dir, &["ignore", "import"]));
    assert!(imported.contains("2 pattern(s)"));
    let etyignore = fs::read_to_string(dir.join(".etyignore")).expect("etyignore");
    assert!(etyignore.contains("target/"));
    assert!(etyignore.contains("*.log"));
    assert!(!run(dir, &["ignore", "import"]).status.success());
    ok(run(dir, &["ignore", "import", "--force"]));
}

#[test]
fn a_imported_gitignore_is_honoured_after_git_import() {
    let source = tempfile::tempdir().expect("source");
    let source_dir = source.path();
    fs::create_dir_all(source_dir).expect("mkdir source");
    git(source_dir, &["init", "-q", "-b", "main"]);
    git(source_dir, &["config", "user.name", "Etymon Test"]);
    git(source_dir, &["config", "user.email", "etymon@example.test"]);
    write(source_dir, ".gitignore", "target/\n");
    write(source_dir, "src/.gitignore", "*.log\n");
    write(source_dir, "src/main.rs", "fn main() {}\n");
    git(source_dir, &["add", "."]);
    git(source_dir, &["commit", "-q", "-m", "base"]);

    let etymon = tempfile::tempdir().expect("etymon");
    let dir = etymon.path();
    init(dir);
    let imported = run(
        dir,
        &["git", "import", source_dir.to_str().expect("source path")],
    );
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );

    write(dir, ".gitignore", "target/\n");
    write(dir, "src/.gitignore", "*.log\n");
    write(dir, "target/debug/app", "ignored");
    write(dir, "src/debug.log", "ignored");
    let status = ok(run(dir, &["status"]));
    assert!(!status.contains("target/debug/app"));
    assert!(!status.contains("src/debug.log"));
}

#[test]
fn git_import_fetches_a_local_submodule_on_request() {
    let sub = tempfile::tempdir().expect("submodule");
    fs::create_dir_all(sub.path()).expect("mkdir sub");
    git(sub.path(), &["init", "-q", "-b", "main"]);
    git(sub.path(), &["config", "user.name", "Etymon Test"]);
    git(sub.path(), &["config", "user.email", "etymon@example.test"]);
    write(sub.path(), "lib.txt", "sub\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "sub"]);

    let source = tempfile::tempdir().expect("source");
    fs::create_dir_all(source.path()).expect("mkdir source");
    git(source.path(), &["init", "-q", "-b", "main"]);
    git(source.path(), &["config", "user.name", "Etymon Test"]);
    git(
        source.path(),
        &["config", "user.email", "etymon@example.test"],
    );
    write(source.path(), "base.txt", "base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(
        source.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.path().to_str().expect("sub path"),
            "sub",
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "submodule"]);

    let etymon = tempfile::tempdir().expect("etymon");
    init(etymon.path());
    let imported = run(
        etymon.path(),
        &[
            "git",
            "import",
            "--fetch-submodules",
            source.path().to_str().expect("source path"),
        ],
    );
    assert!(
        imported.status.success(),
        "{}",
        String::from_utf8_lossy(&imported.stderr)
    );
    assert!(
        stdout(&imported).contains("1 submodules"),
        "{}",
        stdout(&imported)
    );
}

#[test]
fn ignore_import_converts_a_nested_gitignore_in_place() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, "src/.gitignore", "*.log\n");
    ok(run(dir, &["ignore", "import", "src/.gitignore"]));
    assert!(dir.join("src/.etyignore").is_file());
    assert!(!dir.join(".etyignore").exists());
    write(dir, "src/app.log", "ignored\n");
    write(dir, "src/app.rs", "kept\n");
    let status = ok(run(dir, &["status"]));
    assert!(!status.contains("src/app.log"));
    assert!(status.contains("src/app.rs"));
}

#[test]
fn ignore_import_recursive_converts_every_gitignore() {
    let temp = tempfile::tempdir().expect("tempdir");
    let dir = temp.path();
    init(dir);
    write(dir, ".gitignore", "target/\n");
    write(dir, "src/.gitignore", "*.log\n");
    write(dir, "src/nested/.gitignore", "*.tmp\n");
    ok(run(dir, &["ignore", "import", "--recursive"]));
    assert!(dir.join(".etyignore").is_file());
    assert!(dir.join("src/.etyignore").is_file());
    assert!(dir.join("src/nested/.etyignore").is_file());
}

#[test]
fn recursive_fsck_and_gc_visit_child_repositories() {
    let sub = tempfile::tempdir().expect("submodule");
    fs::create_dir_all(sub.path()).expect("mkdir sub");
    git(sub.path(), &["init", "-q", "-b", "main"]);
    git(sub.path(), &["config", "user.name", "Etymon Test"]);
    git(sub.path(), &["config", "user.email", "etymon@example.test"]);
    write(sub.path(), "lib.txt", "sub\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "sub"]);

    let source = tempfile::tempdir().expect("source");
    fs::create_dir_all(source.path()).expect("mkdir source");
    git(source.path(), &["init", "-q", "-b", "main"]);
    git(source.path(), &["config", "user.name", "Etymon Test"]);
    git(
        source.path(),
        &["config", "user.email", "etymon@example.test"],
    );
    write(source.path(), "base.txt", "base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(
        source.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.path().to_str().expect("sub path"),
            "sub",
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "submodule"]);

    let etymon = tempfile::tempdir().expect("etymon");
    init(etymon.path());
    ok(run(
        etymon.path(),
        &[
            "git",
            "import",
            source.path().to_str().expect("source path"),
        ],
    ));

    let fsck = ok(run(etymon.path(), &["fsck", "--recursive"]));
    assert!(fsck.contains("repository ."), "{fsck}");
    assert!(fsck.contains("/submodules/"), "{fsck}");
    let gc = ok(run(etymon.path(), &["gc", "--recursive", "--dry-run"]));
    assert!(gc.contains("repository ."), "{gc}");
    assert!(gc.contains("/submodules/"), "{gc}");
}

#[test]
fn backup_restores_child_repositories() {
    let sub = tempfile::tempdir().expect("submodule");
    fs::create_dir_all(sub.path()).expect("mkdir sub");
    git(sub.path(), &["init", "-q", "-b", "main"]);
    git(sub.path(), &["config", "user.name", "Etymon Test"]);
    git(sub.path(), &["config", "user.email", "etymon@example.test"]);
    write(sub.path(), "lib.txt", "sub\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "sub"]);

    let source = tempfile::tempdir().expect("source");
    fs::create_dir_all(source.path()).expect("mkdir source");
    git(source.path(), &["init", "-q", "-b", "main"]);
    git(source.path(), &["config", "user.name", "Etymon Test"]);
    git(
        source.path(),
        &["config", "user.email", "etymon@example.test"],
    );
    write(source.path(), "base.txt", "base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(
        source.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub.path().to_str().expect("sub path"),
            "sub",
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "submodule"]);

    let etymon = tempfile::tempdir().expect("etymon");
    init(etymon.path());
    ok(run(
        etymon.path(),
        &[
            "git",
            "import",
            source.path().to_str().expect("source path"),
        ],
    ));

    let snapshot = tempfile::tempdir().expect("snapshot");
    ok(run(
        etymon.path(),
        &["backup", snapshot.path().to_str().expect("snapshot path")],
    ));
    let restored = tempfile::tempdir().expect("restored");
    let target = restored.path().join("repo");
    ok(run(
        etymon.path(),
        &[
            "restore-backup",
            snapshot.path().to_str().expect("snapshot path"),
            target.to_str().expect("target path"),
        ],
    ));
    let children = target.join(".etymon/submodules");
    assert!(children.is_dir());
    let child = fs::read_dir(&children)
        .expect("submodules")
        .next()
        .expect("one child")
        .expect("child")
        .path();
    assert!(child.join(".etymon/repo").is_file());
    ok(run(&target, &["fsck", "--recursive"]));
}

/// A Git worktree with one commit, ready to attach to.
fn git_repository(dir: &Path) {
    git(dir, &["init", "-q"]);
    git(dir, &["config", "user.email", "test@example.com"]);
    git(dir, &["config", "user.name", "Test User"]);
    write(dir, "a.txt", "one\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "one"]);
}

#[test]
fn a_colocated_commit_is_visible_to_git_and_a_git_commit_is_visible_after_a_sync() {
    let dir = tempfile::tempdir().expect("tempdir");
    git_repository(dir.path());

    let attached = ok(run(dir.path(), &["init", "--git"]));
    assert!(attached.contains("attached"), "{attached}");
    // Git's index and the worktree are untouched by attaching.
    assert_eq!(git(dir.path(), &["status", "--porcelain"]), "");
    assert_eq!(git(dir.path(), &["ls-files"]), "a.txt\n");

    // A commit made here is a Git commit too.
    write(dir.path(), "a.txt", "one\ntwo\n");
    commit(dir.path(), "two");
    let log = git(dir.path(), &["log", "--format=%s"]);
    assert_eq!(log.lines().collect::<Vec<_>>(), vec!["two", "one"]);
    assert_eq!(git(dir.path(), &["status", "--porcelain"]), "");
    // The Git database is metadata, never content.
    assert_eq!(git(dir.path(), &["ls-files"]), "a.txt\n");

    // A commit made by Git is visible here after a sync.
    write(dir.path(), "a.txt", "one\ntwo\nthree\n");
    git(dir.path(), &["commit", "-qam", "three"]);
    ok(run(dir.path(), &["git", "sync"]));
    let history = ok(run(dir.path(), &["log", "--oneline"]));
    assert!(history.contains("three"), "{history}");
    assert!(history.contains("two"), "{history}");
}

#[test]
fn a_mirror_refuses_a_branch_git_moved_and_says_what_to_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    git_repository(dir.path());
    ok(run(dir.path(), &["init", "--git"]));

    write(dir.path(), "a.txt", "one\ntwo\n");
    git(dir.path(), &["commit", "-qam", "two"]);

    let refused = run(dir.path(), &["git", "mirror"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("moved since the last sync"), "{stderr}");
    assert!(stderr.contains("etymon git sync"), "{stderr}");

    ok(run(dir.path(), &["git", "sync"]));
    ok(run(dir.path(), &["git", "mirror"]));
}

#[test]
fn a_colocated_commit_can_skip_the_mirror_and_a_mirror_can_repair_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    git_repository(dir.path());
    ok(run(dir.path(), &["init", "--git"]));

    write(dir.path(), "a.txt", "one\ntwo\n");
    ok(run(dir.path(), &["commit", "-m", "two", "--no-mirror"]));
    // The commit is in the log and not in Git.
    let log = git(dir.path(), &["log", "--format=%s"]);
    assert_eq!(log.lines().collect::<Vec<_>>(), vec!["one"]);

    ok(run(dir.path(), &["git", "mirror"]));
    let log = git(dir.path(), &["log", "--format=%s"]);
    assert_eq!(log.lines().collect::<Vec<_>>(), vec!["two", "one"]);

    // The switch turns it off for a script too.
    write(dir.path(), "a.txt", "one\ntwo\nthree\n");
    let output = Command::new(env!("CARGO_BIN_EXE_etymon"))
        .current_dir(dir.path())
        .env("ETYMON_NO_DAEMON", "1")
        .env("ETYMON_COLOCATED_MIRROR", "0")
        .args(["commit", "-m", "three"])
        .output()
        .expect("run etymon");
    assert!(output.status.success());
    let log = git(dir.path(), &["log", "--format=%s"]);
    assert_eq!(log.lines().collect::<Vec<_>>(), vec!["two", "one"]);
}

#[test]
fn detaching_leaves_the_git_repository_exactly_as_git_left_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    git_repository(dir.path());
    ok(run(dir.path(), &["init", "--git"]));
    write(dir.path(), "a.txt", "one\ntwo\n");
    commit(dir.path(), "two");

    fs::remove_dir_all(dir.path().join(".etymon")).expect("remove the metadata");
    assert_eq!(git(dir.path(), &["status", "--porcelain"]), "");
    assert_eq!(git(dir.path(), &["log", "--format=%s"]).lines().count(), 2);
    assert!(git(dir.path(), &["fsck", "--no-progress"]).is_empty());
}
