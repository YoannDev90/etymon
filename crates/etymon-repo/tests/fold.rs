//! Folding path changes into trees, and sealing a commit.

use etymon_core::commit::Identity;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree};
use etymon_repo::tree_builder::{Change, PathChanges, fold};
use etymon_repo::{Error, Repo, create_commit};

fn ident() -> Identity {
    Identity::new("Ada", "ada@example.com", 1_795_000_000, "+0100").expect("identity")
}

fn blob(repo: &Repo, bytes: &[u8]) -> Oid {
    repo.write_object(&Object::Blob(bytes.to_vec()))
        .expect("blob")
}

fn put(oid: Oid) -> Change {
    Change::Put {
        oid,
        mode: EntryMode::File,
    }
}

fn tree_of(repo: &Repo, oid: Oid) -> Tree {
    match repo.read_object(oid).expect("read") {
        Object::Tree(tree) => tree,
        other => panic!("expected a tree, got {other:?}"),
    }
}

#[test]
fn empty_changes_return_the_base() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let base = fold(None, &PathChanges::new(), repo.objects()).expect("fold");
    assert!(tree_of(&repo, base).is_empty());

    let again = fold(Some(base), &PathChanges::new(), repo.objects()).expect("fold");
    assert_eq!(again, base);
}

#[test]
fn creates_nested_trees() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let main = blob(&repo, b"fn main() {}\n");
    let lib = blob(&repo, b"pub fn lib() {}\n");
    let readme = blob(&repo, b"# etymon\n");

    let mut changes = PathChanges::new();
    changes.insert(b"README.md".to_vec(), put(readme));
    changes.insert(b"src/main.rs".to_vec(), put(main));
    changes.insert(b"src/lib.rs".to_vec(), put(lib));

    let root = fold(None, &changes, repo.objects()).expect("fold");
    let root_tree = tree_of(&repo, root);
    let names: Vec<&[u8]> = root_tree
        .entries()
        .iter()
        .map(|e| e.name.as_slice())
        .collect();
    assert_eq!(names, vec![b"README.md".as_slice(), b"src".as_slice()]);

    let src = root_tree
        .entries()
        .iter()
        .find(|e| e.name == b"src")
        .expect("src entry");
    assert_eq!(src.mode, EntryMode::Tree);

    let src_tree = tree_of(&repo, src.oid);
    let src_names: Vec<&[u8]> = src_tree
        .entries()
        .iter()
        .map(|e| e.name.as_slice())
        .collect();
    assert_eq!(src_names, vec![b"lib.rs".as_slice(), b"main.rs".as_slice()]);
}

#[test]
fn delete_removes_an_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let keep = blob(&repo, b"keep\n");
    let drop = blob(&repo, b"drop\n");

    let mut changes = PathChanges::new();
    changes.insert(b"keep.txt".to_vec(), put(keep));
    changes.insert(b"drop.txt".to_vec(), put(drop));
    let base = fold(None, &changes, repo.objects()).expect("fold");

    let mut removal = PathChanges::new();
    removal.insert(b"drop.txt".to_vec(), Change::Delete);
    let root = fold(Some(base), &removal, repo.objects()).expect("fold");

    let root_tree = tree_of(&repo, root);
    let names: Vec<&[u8]> = root_tree
        .entries()
        .iter()
        .map(|e| e.name.as_slice())
        .collect();
    assert_eq!(names, vec![b"keep.txt".as_slice()]);
}

#[test]
fn emptying_a_directory_removes_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let file = blob(&repo, b"content\n");
    let mut changes = PathChanges::new();
    changes.insert(b"a/b/c.txt".to_vec(), put(file));
    let base = fold(None, &changes, repo.objects()).expect("fold");

    let mut removal = PathChanges::new();
    removal.insert(b"a/b/c.txt".to_vec(), Change::Delete);
    let root = fold(Some(base), &removal, repo.objects()).expect("fold");

    assert!(tree_of(&repo, root).is_empty());
}

#[test]
fn a_file_can_be_replaced_by_a_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let old = blob(&repo, b"old\n");
    let child = blob(&repo, b"child\n");
    let mut base_changes = PathChanges::new();
    base_changes.insert(b"a".to_vec(), put(old));
    let base = fold(None, &base_changes, repo.objects()).expect("fold");

    let mut changes = PathChanges::new();
    changes.insert(b"a".to_vec(), Change::Delete);
    changes.insert(b"a/b".to_vec(), put(child));
    let root = fold(Some(base), &changes, repo.objects()).expect("fold");

    let root_tree = tree_of(&repo, root);
    let entry = root_tree
        .entries()
        .iter()
        .find(|entry| entry.name == b"a")
        .expect("a");
    assert_eq!(entry.mode, EntryMode::Tree);
    let subtree = tree_of(&repo, entry.oid);
    assert_eq!(subtree.entries()[0].name, b"b".to_vec());
}

#[test]
fn a_directory_can_be_replaced_by_a_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let child = blob(&repo, b"child\n");
    let file = blob(&repo, b"file\n");
    let mut base_changes = PathChanges::new();
    base_changes.insert(b"a/b".to_vec(), put(child));
    let base = fold(None, &base_changes, repo.objects()).expect("fold");

    let mut changes = PathChanges::new();
    changes.insert(b"a/b".to_vec(), Change::Delete);
    changes.insert(b"a".to_vec(), put(file));
    let root = fold(Some(base), &changes, repo.objects()).expect("fold");

    let root_tree = tree_of(&repo, root);
    assert_eq!(root_tree.entries().len(), 1);
    assert_eq!(root_tree.entries()[0].name, b"a".to_vec());
    assert_eq!(root_tree.entries()[0].mode, EntryMode::File);
    assert_eq!(root_tree.entries()[0].oid, file);
}

#[test]
fn a_path_cannot_be_a_file_and_a_directory() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let file = blob(&repo, b"x\n");
    let mut changes = PathChanges::new();
    changes.insert(b"src".to_vec(), put(file));
    changes.insert(b"src/main.rs".to_vec(), put(file));

    assert!(matches!(
        fold(None, &changes, repo.objects()),
        Err(Error::PathConflict(_))
    ));
}

#[test]
fn rejects_invalid_paths() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let file = blob(&repo, b"x\n");

    for path in [
        b"".to_vec(),
        b"/absolute".to_vec(),
        b"trailing/".to_vec(),
        b"double//slash".to_vec(),
        b"../escape".to_vec(),
    ] {
        let mut changes = PathChanges::new();
        changes.insert(path.clone(), put(file));
        assert!(
            matches!(
                fold(None, &changes, repo.objects()),
                Err(Error::InvalidPath(_))
            ),
            "accepted {path:?}"
        );
    }
}

#[test]
fn sealing_a_commit_links_tree_and_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");

    let file = blob(&repo, b"hello\n");
    let mut changes = PathChanges::new();
    changes.insert(b"hello.txt".to_vec(), put(file));
    let tree = fold(None, &changes, repo.objects()).expect("fold");

    let root = create_commit(
        &repo,
        tree,
        &[],
        &ident(),
        &ident(),
        b"initial\n",
        Vec::new(),
    )
    .expect("commit");

    let child = create_commit(
        &repo,
        tree,
        &[root],
        &ident(),
        &ident(),
        b"second\n",
        Vec::new(),
    )
    .expect("commit");

    match repo.read_object(child).expect("read") {
        Object::Commit(commit) => {
            assert_eq!(commit.parents, vec![root]);
            assert_eq!(commit.tree, tree);
            assert_eq!(commit.message, b"second\n");
        }
        other => panic!("expected a commit, got {other:?}"),
    }
}

#[test]
fn a_commit_rejects_a_blob_as_tree() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let file = blob(&repo, b"not a tree\n");

    assert!(matches!(
        create_commit(&repo, file, &[], &ident(), &ident(), b"x\n", Vec::new()),
        Err(Error::NotATree(_))
    ));
}

#[test]
fn a_commit_rejects_a_tree_as_parent() {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let tree = fold(None, &PathChanges::new(), repo.objects()).expect("fold");

    assert!(matches!(
        create_commit(&repo, tree, &[tree], &ident(), &ident(), b"x\n", Vec::new()),
        Err(Error::NotACommit(_))
    ));
}
