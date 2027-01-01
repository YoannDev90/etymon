//! Round-trip tests against the real Git command-line tool.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use etymon_core::object::Object;
use etymon_git::{export, export_packed, fetch_submodules, import, import_lfs, import_lfs_strict};
use etymon_log::Log;
use etymon_repo::Repo;
use sha2::{Digest, Sha256};
use tempfile::tempdir;

fn git(dir: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn git_with_bytes(dir: &std::path::Path, args: &[&str], input: &[u8]) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input)
        .expect("write git input");
    let output = child.wait_with_output().expect("wait git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn git_with_input(dir: &std::path::Path, args: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn git");
    child
        .stdin
        .as_mut()
        .expect("stdin")
        .write_all(input.as_bytes())
        .expect("write git input");
    let output = child.wait_with_output().expect("wait git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init_git(dir: &std::path::Path) {
    fs::create_dir_all(dir).expect("create git worktree");
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "Etymon Test"]);
    git(dir, &["config", "user.email", "etymon@example.test"]);
}

fn write(dir: &std::path::Path, path: &str, bytes: &[u8]) {
    let path = dir.join(path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("mkdir");
    }
    fs::write(path, bytes).expect("write");
}

fn only_pack_index(dir: &Path) -> PathBuf {
    let pack = dir.join(".git/objects/pack");
    let mut indexes = fs::read_dir(&pack)
        .expect("read pack directory")
        .map(|entry| entry.expect("pack entry").path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "idx"))
        .collect::<Vec<_>>();
    assert_eq!(
        indexes.len(),
        1,
        "expected one pack index in {}",
        pack.display()
    );
    indexes.remove(0)
}

fn assert_pack_has_delta(dir: &Path) {
    let index = only_pack_index(dir);
    let listing = git(
        dir,
        &["verify-pack", "-v", index.to_str().expect("index path")],
    );
    assert!(listing.contains("chain length"), "no delta in {listing}");
}

fn write_large_file(dir: &Path, replacement: &str) {
    let mut text = String::new();
    for line in 0..5000 {
        if line == 10 {
            text.push_str(replacement);
        } else if line == 4000 {
            text.push_str("another change\n");
        } else {
            text.push_str(&format!(
                "line {line:05} repeated text for delta compression\n"
            ));
        }
    }
    write(dir, "big.txt", text.as_bytes());
}

fn object_set(dir: &std::path::Path) -> BTreeSet<String> {
    git(dir, &["rev-list", "--objects", "--all"])
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

fn ref_value(dir: &std::path::Path, name: &str) -> String {
    git(dir, &["rev-parse", name]).trim().to_string()
}

#[test]
fn import_export_round_trips_a_git_repository() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "src/lib.rs", b"pub fn tokenize() {}\n");
    write(source.path(), "README.md", b"# fixture\n");
    write(source.path(), "foo.txt", b"file beside a directory\n");
    write(source.path(), "foo/inside.txt", b"inside\n");
    write(source.path(), "bin/run", b"#!/bin/sh\nexit 0\n");
    fs::set_permissions(
        source.path().join("bin/run"),
        fs::Permissions::from_mode(0o755),
    )
    .expect("chmod");
    std::os::unix::fs::symlink("src/lib.rs", source.path().join("lib-link")).expect("symlink");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "first"]);
    git(source.path(), &["tag", "-a", "v1", "-m", "first tag"]);

    write(
        source.path(),
        "src/lib.rs",
        b"pub fn tokenize() { let _ = 1; }\n",
    );
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "second"]);
    // Both refs and objects are packed; import must read the index and packfile.
    git(source.path(), &["gc", "--prune=now"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let imported = import(&repo, source.path()).expect("import");
    assert_eq!(imported.refs, 2);
    assert!(imported.commits >= 2);
    assert!(imported.tags >= 1);
    assert!(imported.is_clean(), "{:?}", imported.skipped);

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    git(
        destination.parent().expect("parent"),
        &["init", "-q", destination.to_str().expect("path")],
    );
    let exported = export(&repo, &destination).expect("export into an empty Git repository");
    assert_eq!(exported.refs, 2);
    assert!(exported.is_clean(), "{:?}", exported.skipped);

    assert_eq!(object_set(source.path()), object_set(&destination));
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
    assert_eq!(
        ref_value(source.path(), "refs/tags/v1"),
        ref_value(&destination, "refs/tags/v1")
    );
    git(&destination, &["fsck", "--full", "--no-progress"]);
}

#[test]
fn a_packed_export_is_a_valid_git_repository() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "src/lib.rs", b"pub fn tokenize() {}\n");
    write(source.path(), "README.md", b"# fixture\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "first"]);
    git(source.path(), &["tag", "-a", "v1", "-m", "first tag"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    let exported = export_packed(&repo, &destination).expect("packed export");
    assert!(exported.is_clean(), "{:?}", exported.skipped);
    let index = only_pack_index(&destination);
    assert!(index.is_file());
    // `verify-pack` checks every CRC and the pack trailer, which `fsck` does not.
    git(
        &destination,
        &["verify-pack", "-v", index.to_str().expect("index path")],
    );
    git(&destination, &["fsck", "--full", "--no-progress"]);
    assert_eq!(object_set(source.path()), object_set(&destination));
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
}

#[test]
fn import_keeps_unknown_when_exporting() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    let tree = ref_value(source.path(), "HEAD^{tree}");
    let parent = ref_value(source.path(), "HEAD");
    let raw = format!(
        "tree {tree}\nparent {parent}\nauthor A <a@example.test> 1700000000 +0000\ncommitter C <c@example.test> 1700000001 +0000\nx-unknown preserved\ngpgsig -----BEGIN PGP SIGNATURE-----\n version test\n \n abcdef\n -----END PGP SIGNATURE-----\n\nmessage\n"
    );
    let commit = git_with_input(
        source.path(),
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        &raw,
    )
    .trim()
    .to_string();
    git(source.path(), &["update-ref", "refs/heads/main", &commit]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");
    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn import_follows_alternates() {
    let base = tempdir().expect("base");
    init_git(base.path());
    write(base.path(), "file.txt", b"shared object\n");
    git(base.path(), &["add", "."]);
    git(base.path(), &["commit", "-q", "-m", "base"]);
    git(base.path(), &["gc", "--prune=now"]);

    let clone = tempdir().expect("clone");
    let clone_path = clone.path().join("shared");
    git(
        clone.path(),
        &[
            "clone",
            "-q",
            "--shared",
            base.path().to_str().expect("base path"),
            clone_path.to_str().expect("clone path"),
        ],
    );
    let alternates = clone_path.join(".git/objects/info/alternates");
    assert!(alternates.is_file(), "clone --shared wrote no alternates");

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, &clone_path).expect("import through alternates");
    assert!(report.is_clean(), "{report:?}");
    assert!(report.commits >= 1);
}

#[test]
fn lfs_pointers_expand_from_the_local_cache() {
    let source = tempdir().expect("source");
    init_git(source.path());
    let content = b"real lfs payload\n";
    let oid = Sha256::digest(content)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n",
        content.len()
    );
    write(source.path(), "asset.bin", pointer.as_bytes());
    let cache = source
        .path()
        .join(".git/lfs/objects")
        .join(&oid[..2])
        .join(&oid[2..4]);
    fs::create_dir_all(&cache).expect("lfs cache");
    fs::write(cache.join(&oid), content).expect("lfs object");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "lfs pointer"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import_lfs(&repo, source.path()).expect("import lfs");
    assert!(report.is_clean(), "{report:?}");

    let log = Log::open(repo.log_dir()).expect("log");
    let commit_oid = log.state().refs["refs/heads/main"];
    let Object::Commit(commit) = repo.read_object(commit_oid).expect("commit") else {
        panic!("not a commit");
    };
    let Object::Tree(tree) = repo.read_object(commit.tree).expect("tree") else {
        panic!("not a tree");
    };
    let entry = tree
        .entries()
        .iter()
        .find(|entry| entry.name == b"asset.bin")
        .expect("asset entry");
    let Object::Blob(bytes) = repo.read_object(entry.oid).expect("blob") else {
        panic!("not a blob");
    };
    assert_eq!(bytes, content);
}

#[test]
fn strict_lfs_import_refuses_a_missing_cached_object() {
    let source = tempdir().expect("source");
    init_git(source.path());
    let oid = "0".repeat(64);
    let pointer =
        format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 17\n");
    write(source.path(), "asset.bin", pointer.as_bytes());
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "lfs pointer"]);

    let lenient_dir = tempdir().expect("lenient");
    let lenient = Repo::init(lenient_dir.path()).expect("init lenient");
    let report = import_lfs(&lenient, source.path()).expect("lenient import");
    assert!(!report.is_clean(), "{report:?}");
    assert!(
        report.skipped.iter().any(|note| note.contains("lfs")),
        "{report:?}"
    );

    let strict_dir = tempdir().expect("strict");
    let strict = Repo::init(strict_dir.path()).expect("init strict");
    let error = import_lfs_strict(&strict, source.path()).expect_err("strict import");
    assert!(error.to_string().contains("lfs"), "{error}");
}

#[test]
fn a_non_empty_target_is_refused() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");

    let occupied = tempdir().expect("occupied");
    fs::create_dir_all(occupied.path().join(".git/refs/heads")).expect("mkdir .git");
    fs::write(occupied.path().join(".git/refs/heads/main"), b"deadbeef\n").expect("write ref");
    assert!(export(&repo, occupied.path()).is_err());
}

#[test]
fn a_merge_commit_and_a_gitlink_round_trip() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "base.txt", b"base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);

    git(source.path(), &["checkout", "-q", "-b", "side"]);
    write(source.path(), "side.txt", b"side\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "side"]);
    git(source.path(), &["checkout", "-q", "main"]);
    write(source.path(), "main.txt", b"main\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "main"]);
    git(
        source.path(),
        &["merge", "-q", "--no-ff", "-m", "merge", "side"],
    );

    let gitlink = "0123456789abcdef0123456789abcdef01234567";
    git(
        source.path(),
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{gitlink},sub"),
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "gitlink"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");
    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");

    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn a_sha256_repository_round_trips_through_a_pack() {
    let source = tempdir().expect("source");
    fs::create_dir_all(source.path()).expect("mkdir");
    let output = Command::new("git")
        .arg("-C")
        .arg(source.path())
        .args(["init", "-q", "-b", "main", "--object-format=sha256"])
        .output()
        .expect("run git");
    if !output.status.success() {
        eprintln!("skipping SHA-256 test: git does not support sha256");
        return;
    }
    git(source.path(), &["config", "user.name", "Etymon Test"]);
    git(
        source.path(),
        &["config", "user.email", "etymon@example.test"],
    );
    write(source.path(), "file.txt", b"hello\n");
    write(source.path(), "src/lib.rs", b"pub fn walk() {}\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(source.path(), &["tag", "-a", "v1", "-m", "tag"]);
    let gitlink = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    git(
        source.path(),
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{gitlink},sub"),
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "gitlink"]);
    git(source.path(), &["gc", "--quiet"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, source.path()).expect("import sha256");
    assert!(report.is_clean(), "{report:?}");
    let sidecar = fs::read_to_string(etymon_dir.path().join(".etymon/git")).expect("sidecar");
    assert!(sidecar.contains("hash: sha256"), "{sidecar}");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export sha256");
    assert_eq!(
        git(&destination, &["rev-parse", "--show-object-format"]).trim(),
        "sha256"
    );
    assert_eq!(
        ref_value(source.path(), "HEAD"),
        ref_value(&destination, "HEAD")
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
    let fsck = Command::new("git")
        .arg("-C")
        .arg(&destination)
        .arg("fsck")
        .output()
        .expect("git fsck");
    assert!(
        fsck.status.success(),
        "{}",
        String::from_utf8_lossy(&fsck.stderr)
    );

    // The pack index widens every identifier and both checksums to 32 bytes.
    let packed = tempdir().expect("packed");
    let packed = packed.path().join("git");
    let exported = export_packed(&repo, &packed).expect("packed export sha256");
    assert!(exported.is_clean(), "{:?}", exported.skipped);
    let index = only_pack_index(&packed);
    git(
        &packed,
        &["verify-pack", "-v", index.to_str().expect("index path")],
    );
    assert_eq!(object_set(source.path()), object_set(&packed));
}

#[test]
fn a_detached_head_round_trips() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    let head = ref_value(source.path(), "HEAD");
    git(source.path(), &["checkout", "-q", "--detach", &head]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");
    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(
        ref_value(source.path(), "HEAD"),
        ref_value(&destination, "HEAD")
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn importing_twice_is_idempotent() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("first import");
    import(&repo, source.path()).expect("second import is a no-op");
    let log = Log::open(repo.log_dir()).expect("open log");
    assert_eq!(log.state().sequence, 1);
}

#[test]
fn a_second_import_updates_refs_and_deletes_removed_ones() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(source.path(), &["tag", "-a", "v1", "-m", "tag"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("first import");

    write(source.path(), "second.txt", b"second\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "second"]);
    git(source.path(), &["tag", "-d", "v1"]);
    import(&repo, source.path()).expect("incremental import");

    let log = Log::open(repo.log_dir()).expect("open log");
    assert_eq!(log.state().sequence, 2);
    assert!(!log.state().refs.contains_key("refs/tags/v1"));

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&destination)
            .args(["rev-parse", "--verify", "refs/tags/v1"])
            .output()
            .expect("git rev-parse")
            .status
            .code()
            .is_some_and(|code| code != 0)
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn a_second_import_and_export_is_stable() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "src/lib.rs", b"pub fn walk() {}\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(source.path(), &["tag", "-a", "v1", "-m", "tag"]);

    let first = tempdir().expect("first etymon");
    let first_repo = Repo::init(first.path()).expect("init first");
    import(&first_repo, source.path()).expect("first import");
    let first_git = tempdir().expect("first git");
    let first_git = first_git.path().join("git");
    export(&first_repo, &first_git).expect("first export");

    let second = tempdir().expect("second etymon");
    let second_repo = Repo::init(second.path()).expect("init second");
    import(&second_repo, &first_git).expect("second import");
    let second_git = tempdir().expect("second git");
    let second_git = second_git.path().join("git");
    export(&second_repo, &second_git).expect("second export");

    assert_eq!(object_set(&first_git), object_set(&second_git));
    assert_eq!(
        ref_value(&first_git, "refs/heads/main"),
        ref_value(&second_git, "refs/heads/main")
    );
}

#[test]
fn export_can_fill_an_empty_bare_repository() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import");
    let destination = tempdir().expect("destination");
    git(
        destination.path(),
        &[
            "init",
            "-q",
            "--bare",
            destination.path().to_str().expect("path"),
        ],
    );
    export(&repo, destination.path()).expect("export into empty bare repo");
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(destination.path(), "refs/heads/main")
    );
    git(destination.path(), &["fsck", "--full", "--no-progress"]);
}

#[test]
fn packed_ofs_deltas_round_trip() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write_large_file(source.path(), "line 00010 first version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    write_large_file(source.path(), "line 00010 changed version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "edit"]);
    git(
        source.path(),
        &["repack", "-adf", "--depth=50", "--window=50"],
    );
    assert!(git(source.path(), &["count-objects", "-v"]).contains("count: 0"));
    assert_pack_has_delta(source.path());

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import packed objects");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn packed_ref_deltas_round_trip() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write_large_file(source.path(), "line 00010 first version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    write_large_file(source.path(), "line 00010 changed version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "edit"]);

    let objects = git(source.path(), &["rev-list", "--objects", "--all"]);
    let base = source.path().join(".git/objects/pack/pack");
    git_with_input(
        source.path(),
        &[
            "pack-objects",
            "--no-delta-base-offset",
            "--depth=50",
            "--window=50",
            base.to_str().expect("pack base"),
        ],
        &objects,
    );
    git(source.path(), &["prune-packed"]);
    assert!(git(source.path(), &["count-objects", "-v"]).contains("count: 0"));
    assert_pack_has_delta(source.path());

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import ref-delta pack");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn pack_index_v1_round_trips() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write_large_file(source.path(), "line 00010 first version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    write_large_file(source.path(), "line 00010 changed version\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "edit"]);

    let objects = git(source.path(), &["rev-list", "--objects", "--all"]);
    let base = source.path().join(".git/objects/pack/pack");
    git_with_input(
        source.path(),
        &[
            "pack-objects",
            "--index-version=1",
            "--no-delta-base-offset",
            "--depth=50",
            "--window=50",
            base.to_str().expect("pack base"),
        ],
        &objects,
    );
    git(source.path(), &["prune-packed"]);
    assert!(git(source.path(), &["count-objects", "-v"]).contains("count: 0"));
    let index = only_pack_index(source.path());
    let bytes = fs::read(&index).expect("read index");
    assert!(
        !bytes.starts_with(&[0xff, 0x74, 0x4f, 0x63]),
        "expected a v1 index"
    );

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import v1 index");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn loose_and_packed_objects_mix() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "base.txt", b"packed base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "packed base"]);
    git(source.path(), &["gc", "--prune=now"]);
    assert!(git(source.path(), &["count-objects", "-v"]).contains("count: 0"));

    write(source.path(), "later.txt", b"loose later\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "loose later"]);
    let loose = git(source.path(), &["count-objects", "-v"]);
    assert!(
        !loose.contains("count: 0"),
        "expected a loose object: {loose}"
    );

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    import(&repo, source.path()).expect("import mixed store");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn a_local_submodule_is_imported_and_exported() {
    let sub = tempdir().expect("submodule");
    init_git(sub.path());
    write(sub.path(), "lib.rs", b"pub fn value() -> u8 { 7 }\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "sub base"]);

    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "base.txt", b"base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    let sub_url = sub.path().to_str().expect("sub path");
    git(
        source.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            sub_url,
            "sub",
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "submodule"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, source.path()).expect("import");
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.submodules, 1, "{report:?}");

    let child_root = fs::read_dir(etymon_dir.path().join(".etymon/submodules"))
        .expect("submodules")
        .next()
        .expect("one child")
        .expect("child")
        .path();
    assert!(
        child_root.join(".etymon/repo").is_file(),
        "{}",
        child_root.display()
    );

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    let exported = export(&repo, &destination).expect("export");
    assert_eq!(exported.submodules, 1, "{exported:?}");
    assert!(destination.join("sub/.git").is_file());
    assert_eq!(
        ref_value(sub.path(), "refs/heads/main"),
        ref_value(&destination.join("sub"), "refs/heads/main")
    );
    assert!(git(&destination, &["ls-tree", "HEAD", "sub"]).contains("160000 commit"));
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main")
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}

#[test]
fn nested_local_submodules_are_imported_and_exported() {
    let leaf = tempdir().expect("leaf");
    init_git(leaf.path());
    write(leaf.path(), "leaf.txt", b"leaf\n");
    git(leaf.path(), &["add", "."]);
    git(leaf.path(), &["commit", "-q", "-m", "leaf"]);

    let middle = tempdir().expect("middle");
    init_git(middle.path());
    write(middle.path(), "middle.txt", b"middle\n");
    git(middle.path(), &["add", "."]);
    git(middle.path(), &["commit", "-q", "-m", "middle"]);
    git(
        middle.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            leaf.path().to_str().expect("leaf path"),
            "nested",
        ],
    );
    git(middle.path(), &["commit", "-q", "-m", "nested"]);

    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "base.txt", b"base\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    git(
        source.path(),
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            middle.path().to_str().expect("middle path"),
            "sub",
        ],
    );
    git(source.path(), &["commit", "-q", "-m", "submodule"]);

    fetch_submodules(source.path()).expect("fetch submodules");

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, source.path()).expect("import");
    assert!(report.is_clean(), "{report:?}");
    assert_eq!(report.submodules, 2, "{report:?}");

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    let exported = export(&repo, &destination).expect("export");
    assert_eq!(exported.submodules, 2, "{exported:?}");
    assert!(destination.join("sub/nested/.git").is_file());
    assert_eq!(
        ref_value(leaf.path(), "refs/heads/main"),
        ref_value(&destination.join("sub/nested"), "refs/heads/main")
    );
    assert!(git(&destination, &["ls-tree", "HEAD", "sub"]).contains("160000 commit"));
    assert_eq!(
        ref_value(middle.path(), "refs/heads/main"),
        ref_value(&destination.join("sub"), "refs/heads/main")
    );
}

#[test]
fn a_remote_submodule_that_is_not_checked_out_is_reported() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(
        source.path(),
        ".gitmodules",
        b"[submodule \"sub\"]\n\tpath = sub\n\turl = https://example.invalid/sub.git\n",
    );
    let gitlink = "0123456789abcdef0123456789abcdef01234567";
    git(
        source.path(),
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{gitlink},sub"),
        ],
    );
    git(source.path(), &["add", ".gitmodules"]);
    git(source.path(), &["commit", "-q", "-m", "remote submodule"]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, source.path()).expect("import");
    assert_eq!(report.submodules, 0, "{report:?}");
    assert!(!report.is_clean(), "{report:?}");
    assert!(
        report
            .skipped
            .iter()
            .any(|note| note.contains("not checked out")),
        "{report:?}"
    );
}

#[test]
fn a_gitlink_target_outside_the_child_refs_is_imported() {
    let sub = tempdir().expect("submodule");
    init_git(sub.path());
    write(sub.path(), "a.txt", b"a\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "a"]);
    let first = git(sub.path(), &["rev-parse", "HEAD"]).trim().to_string();
    write(sub.path(), "b.txt", b"b\n");
    git(sub.path(), &["add", "."]);
    git(sub.path(), &["commit", "-q", "-m", "b"]);
    let detached = git(sub.path(), &["rev-parse", "HEAD"]).trim().to_string();
    git(sub.path(), &["update-ref", "refs/heads/main", &first]);
    git(sub.path(), &["checkout", "-q", "--detach", &detached]);

    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "base.txt", b"base\n");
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

    let etymon = tempdir().expect("etymon");
    Repo::init(etymon.path()).expect("init etymon");
    let report = import(&Repo::open(etymon.path()).expect("open"), source.path()).expect("import");
    assert_eq!(report.submodules, 1, "{report:?}");

    let target = tempdir().expect("target");
    export(&Repo::open(etymon.path()).expect("open"), target.path()).expect("export");
    let output = Command::new("git")
        .arg("-C")
        .arg(target.path().join("sub"))
        .args(["cat-file", "-t", &detached])
        .output()
        .expect("git cat-file");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "commit");
}

#[test]
fn a_long_linear_history_does_not_overflow_the_stack() {
    // The import used to recurse once per parent; 30 000 commits is more depth
    // than an 8 MiB stack holds, and far less than a real repository has.
    let dir = tempdir().expect("tempdir");
    init_git(dir.path());
    let mut stream = String::new();
    stream.push_str("blob\nmark :1\ndata 2\nx\n\n");
    stream.push_str("reset refs/heads/main\n");
    for number in 1..=30_000u32 {
        let stamp = 1_600_000_000 + i64::from(number);
        stream.push_str(&format!(
            "commit refs/heads/main\nmark :{}\nauthor Etymon Test <etymon@example.test> {stamp} +0000\n\
             committer Etymon Test <etymon@example.test> {stamp} +0000\n\
             data 2\nc{}\n",
            number + 1,
            number % 10
        ));
        if number > 1 {
            stream.push_str(&format!("from :{number}\n"));
        }
        if number == 1 {
            stream.push_str("M 100644 :1 a.txt\n");
        }
        stream.push('\n');
    }
    git_with_input(dir.path(), &["fast-import", "--quiet"], &stream);

    let target = tempdir().expect("tempdir");
    let repo = Repo::init(target.path()).expect("init");
    let report = import(&repo, dir.path()).expect("import a long history");
    assert_eq!(report.commits, 30_000);
    let log = Log::open(repo.log_dir()).expect("open log");
    assert!(log.state().refs.contains_key("refs/heads/main"));
}

#[test]
fn a_group_writable_tree_mode_is_read_as_a_regular_file() {
    // git.git's early history carries 100664; git's own fsck warns and reads it
    // as 100644, so refusing it would refuse the repository.
    let dir = tempdir().expect("tempdir");
    init_git(dir.path());
    let blob = git_with_input(dir.path(), &["hash-object", "-w", "--stdin"], "x\n");
    let mut tree = Vec::new();
    tree.extend_from_slice(b"100664 a.txt\0");
    tree.extend_from_slice(&hex_bytes(blob.trim()));
    let tree_id = git_with_bytes(
        dir.path(),
        &["hash-object", "--literally", "-t", "tree", "-w", "--stdin"],
        &tree,
    );
    let commit = git(dir.path(), &["commit-tree", tree_id.trim(), "-m", "one"]);
    git(
        dir.path(),
        &["update-ref", "refs/heads/main", commit.trim()],
    );

    let target = tempdir().expect("tempdir");
    let repo = Repo::init(target.path()).expect("init");
    import(&repo, dir.path()).expect("import a 100664 tree");
    let log = Log::open(repo.log_dir()).expect("open log");
    let tip = *log
        .state()
        .refs
        .get("refs/heads/main")
        .expect("main was imported");
    let commit = match repo.read_object(tip).expect("read commit") {
        Object::Commit(commit) => commit,
        other => panic!("expected a commit, got {other:?}"),
    };
    let tree = match repo.read_object(commit.tree).expect("read tree") {
        Object::Tree(tree) => tree,
        other => panic!("expected a tree, got {other:?}"),
    };
    assert_eq!(tree.entries()[0].mode, etymon_core::tree::EntryMode::File);
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn import_keeps_a_latin1_name_an_unnamed_header_and_an_empty_email() {
    let source = tempdir().expect("source");
    init_git(source.path());
    write(source.path(), "file.txt", b"hello\n");
    git(source.path(), &["add", "."]);
    git(source.path(), &["commit", "-q", "-m", "base"]);
    let tree = ref_value(source.path(), "HEAD^{tree}");
    let parent = ref_value(source.path(), "HEAD");

    // Three things git.git and cargo really contain: a name that is not UTF-8,
    // a header key this format cannot name, and an identity with no email.
    let mut raw = Vec::new();
    raw.extend_from_slice(format!("tree {tree}\nparent {parent}\n").as_bytes());
    raw.extend_from_slice(b"author David K\xe5gedal <davidk@example.test> 1700000000 +0000\n");
    raw.extend_from_slice(b"committer Deploy from CI <> 1700000001 +0000\n");
    raw.extend_from_slice(b"HG:extra Mercurial\n\nmessage\n");
    let commit = git_with_bytes(
        source.path(),
        &["hash-object", "-t", "commit", "-w", "--stdin"],
        &raw,
    )
    .trim()
    .to_string();
    git(source.path(), &["update-ref", "refs/heads/main", &commit]);

    let etymon_dir = tempdir().expect("etymon");
    let repo = Repo::init(etymon_dir.path()).expect("init etymon");
    let report = import(&repo, source.path()).expect("import");
    assert!(report.skipped.is_empty(), "skipped: {:?}", report.skipped);

    let destination = tempdir().expect("destination");
    let destination = destination.path().join("git");
    export(&repo, &destination).expect("export");
    assert_eq!(
        ref_value(source.path(), "refs/heads/main"),
        ref_value(&destination, "refs/heads/main"),
        "the commit must come back with the same id"
    );
    assert_eq!(object_set(source.path()), object_set(&destination));
}
