//! Measures graph construction and merge-base against a fresh object walk.
//!
//! Run with a release build:
//!
//!   cargo run --release -p etymon-repo --example graph_bench -- 2000 20

use std::collections::{HashSet, VecDeque};
use std::time::Instant;

use etymon_core::commit::Identity;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::Tree;
use etymon_repo::{Repo, create_commit, merge_base};

fn walk_base(repo: &Repo, a: Oid, b: Oid) -> Option<Oid> {
    let mut ancestors = HashSet::new();
    let mut stack = vec![a];
    while let Some(oid) = stack.pop() {
        if !ancestors.insert(oid) {
            continue;
        }
        if let Ok(Object::Commit(commit)) = repo.read_object(oid) {
            stack.extend(commit.parents);
        }
    }
    let mut queue = VecDeque::from([b]);
    let mut seen = HashSet::new();
    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        if ancestors.contains(&oid) {
            return Some(oid);
        }
        if let Ok(Object::Commit(commit)) = repo.read_object(oid) {
            queue.extend(commit.parents);
        }
    }
    None
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let count: usize = args
        .get(1)
        .and_then(|arg| arg.parse().ok())
        .unwrap_or(2_000);
    let runs: usize = args.get(2).and_then(|arg| arg.parse().ok()).unwrap_or(20);

    let dir = tempfile::tempdir().expect("tempdir");
    let repo = Repo::init(dir.path()).expect("init");
    let identity = Identity::new("bench", "bench@example.com", 0, "+0000").expect("identity");
    let tree = repo
        .write_object(&Object::Tree(Tree::new(Vec::new()).expect("tree")))
        .expect("tree oid");

    let mut parent = Oid::ZERO;
    let mut middle = Oid::ZERO;
    for index in 0..count {
        parent = create_commit(
            &repo,
            tree,
            if parent == Oid::ZERO {
                &[]
            } else {
                std::slice::from_ref(&parent)
            },
            &identity,
            &identity,
            index.to_string().as_bytes(),
            Vec::new(),
        )
        .expect("commit");
        if index + 1 == count / 2 {
            middle = parent;
        }
    }
    let tip = parent;

    let start = Instant::now();
    let graph = repo.commit_graph(&[tip]).expect("graph");
    let build = start.elapsed();

    let start = Instant::now();
    for _ in 0..runs {
        assert_eq!(graph.merge_base(tip, middle), Some(middle));
    }
    let cached = start.elapsed();

    let start = Instant::now();
    for _ in 0..runs {
        assert_eq!(merge_base(&repo, tip, middle).expect("base"), Some(middle));
    }
    let cached_repo = start.elapsed();

    let start = Instant::now();
    for _ in 0..runs {
        assert_eq!(walk_base(&repo, tip, middle), Some(middle));
    }
    let walked = start.elapsed();

    println!("commits={count} runs={runs}");
    println!("graph_build_ms={:.3}", build.as_secs_f64() * 1000.0);
    println!(
        "graph_merge_base_ms={:.3}",
        cached.as_secs_f64() * 1000.0 / runs as f64
    );
    println!(
        "repo_merge_base_ms={:.3}",
        cached_repo.as_secs_f64() * 1000.0 / runs as f64
    );
    println!(
        "object_walk_merge_base_ms={:.3}",
        walked.as_secs_f64() * 1000.0 / runs as f64
    );
}
