//! Commit graph queries.

use etymon_core::commit::Identity;
use etymon_core::oid::Oid;
use etymon_core::tree::Tree;
use etymon_repo::{Repo, create_commit, merge_base};

fn setup() -> (tempfile::TempDir, Repo, Identity) {
    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let identity = Identity::new("t", "t@example.com", 0, "+0000").expect("identity");
    (dir, repo, identity)
}

fn commit(repo: &Repo, identity: &Identity, parents: &[Oid], message: &str) -> Oid {
    let tree = repo
        .write_object(&etymon_core::object::Object::Tree(
            Tree::new(Vec::new()).expect("tree"),
        ))
        .expect("tree oid");
    create_commit(
        repo,
        tree,
        parents,
        identity,
        identity,
        message.as_bytes(),
        Vec::new(),
    )
    .expect("commit")
}

#[test]
fn a_linear_history_has_the_ancestor_as_base() {
    let (_dir, repo, identity) = setup();
    let first = commit(&repo, &identity, &[], "first");
    let second = commit(&repo, &identity, &[first], "second");
    let third = commit(&repo, &identity, &[second], "third");

    assert_eq!(
        merge_base(&repo, third, second).expect("base"),
        Some(second)
    );
    assert_eq!(
        merge_base(&repo, second, third).expect("base"),
        Some(second)
    );
}

#[test]
fn diverging_branches_meet_at_their_fork() {
    let (_dir, repo, identity) = setup();
    let root = commit(&repo, &identity, &[], "root");
    let left = commit(&repo, &identity, &[root], "left");
    let right = commit(&repo, &identity, &[root], "right");

    assert_eq!(merge_base(&repo, left, right).expect("base"), Some(root));
}

#[test]
fn a_merge_commit_makes_the_base_the_closest_ancestor() {
    let (_dir, repo, identity) = setup();
    let root = commit(&repo, &identity, &[], "root");
    let left = commit(&repo, &identity, &[root], "left");
    let right = commit(&repo, &identity, &[root], "right");
    let merged = commit(&repo, &identity, &[left, right], "merge");

    assert_eq!(merge_base(&repo, merged, right).expect("base"), Some(right));
    assert_eq!(merge_base(&repo, merged, left).expect("base"), Some(left));
}

#[test]
fn unrelated_histories_have_no_base() {
    let (_dir, repo, identity) = setup();
    let one = commit(&repo, &identity, &[], "one");
    let two = commit(&repo, &identity, &[], "two");

    assert_eq!(merge_base(&repo, one, two).expect("base"), None);
}

#[test]
fn the_graph_is_cached_and_rebuilt_for_a_new_tip() {
    let (_dir, repo, identity) = setup();
    let first = commit(&repo, &identity, &[], "first");
    let second = commit(&repo, &identity, &[first], "second");

    let graph = repo.commit_graph(&[second]).expect("graph");
    assert_eq!(graph.len(), 2);
    assert_eq!(graph.generation(second), Some(1));

    let shared = repo.clone();
    assert_eq!(
        shared.commit_graph(&[second]).expect("cached").len(),
        2,
        "a clone shares the cache"
    );

    let third = commit(&repo, &identity, &[second], "third");
    let graph = repo.commit_graph(&[third]).expect("rebuilt");
    assert_eq!(graph.len(), 3);
    assert_eq!(graph.merge_base(third, second), Some(second));
}
