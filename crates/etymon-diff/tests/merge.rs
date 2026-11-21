//! Three-way merge behaviour.

use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_diff::merge;
use etymon_repo::worktree::Files;

fn entry(byte: u8) -> (Oid, EntryMode) {
    (Oid::from_bytes([byte; 32]), EntryMode::File)
}

fn files(pairs: &[(&str, u8)]) -> Files {
    pairs
        .iter()
        .map(|(path, byte)| (path.as_bytes().to_vec(), entry(*byte)))
        .collect()
}

#[test]
fn changes_to_different_paths_merge() {
    let base = files(&[("a.txt", 1), ("b.txt", 2)]);
    let ours = files(&[("a.txt", 9), ("b.txt", 2)]);
    let theirs = files(&[("a.txt", 1), ("b.txt", 8)]);

    let result = merge(&base, &ours, &theirs);
    assert!(result.is_clean());
    assert_eq!(result.files.get(b"a.txt".as_slice()), Some(&entry(9)));
    assert_eq!(result.files.get(b"b.txt".as_slice()), Some(&entry(8)));
}

#[test]
fn the_same_path_changed_differently_conflicts() {
    let base = files(&[("a.txt", 1)]);
    let ours = files(&[("a.txt", 9)]);
    let theirs = files(&[("a.txt", 8)]);

    let result = merge(&base, &ours, &theirs);
    assert_eq!(result.conflicts, vec![b"a.txt".to_vec()]);
    assert_eq!(result.files.get(b"a.txt".as_slice()), Some(&entry(9)));
}

#[test]
fn the_same_path_changed_identically_merges() {
    let base = files(&[("a.txt", 1)]);
    let ours = files(&[("a.txt", 9)]);
    let theirs = files(&[("a.txt", 9)]);

    assert!(merge(&base, &ours, &theirs).is_clean());
}

#[test]
fn a_deletion_on_one_side_wins_when_the_other_side_did_not_touch_it() {
    let base = files(&[("a.txt", 1), ("b.txt", 2)]);
    let ours = files(&[("a.txt", 1)]);
    let theirs = files(&[("a.txt", 9), ("b.txt", 2)]);

    let result = merge(&base, &ours, &theirs);
    assert!(result.is_clean());
    assert!(!result.files.contains_key(b"b.txt".as_slice()));
    assert_eq!(result.files.get(b"a.txt".as_slice()), Some(&entry(9)));
}

#[test]
fn a_deletion_against_a_modification_conflicts() {
    let base = files(&[("a.txt", 1)]);
    let ours = Files::new();
    let theirs = files(&[("a.txt", 9)]);

    let result = merge(&base, &ours, &theirs);
    assert_eq!(result.conflicts, vec![b"a.txt".to_vec()]);
}

#[test]
fn additions_on_both_sides_merge() {
    let base = Files::new();
    let ours = files(&[("mine.txt", 1)]);
    let theirs = files(&[("theirs.txt", 2)]);

    let result = merge(&base, &ours, &theirs);
    assert!(result.is_clean());
    assert_eq!(result.files.len(), 2);
}
