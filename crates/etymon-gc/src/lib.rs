//! Epoch-based reachability and reclamation.
//!
//! A collector takes the roots that every active epoch can still see, marks what
//! they reach through commits, trees and tags, and removes the rest. It never
//! guesses: a missing root or a missing child is an error, not an object to drop.

use std::collections::{BTreeSet, VecDeque};

use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_odb::{Error as OdbError, ObjectDb};

/// Errors from marking or sweeping the object graph.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The object database refused a read, a write or a removal.
    #[error(transparent)]
    Odb(#[from] OdbError),
    /// A root or a referenced object is missing.
    #[error("object {0} is missing")]
    Missing(Oid),
}

/// What one collection pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Objects reachable from the roots, including the roots themselves.
    pub reachable: usize,
    /// Objects removed because no root reached them.
    pub removed: Vec<Oid>,
}

/// Marks every object reachable from `roots`.
///
/// The roots must cover every active epoch. A commit reaches its tree and parents,
/// a tree reaches its entries, and a tag reaches its target.
pub fn reachable(db: &ObjectDb, roots: &[Oid]) -> Result<BTreeSet<Oid>, Error> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<Oid> = roots.iter().copied().collect();

    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        let object = db.read(oid).map_err(|error| match error {
            OdbError::NotFound(_) => Error::Missing(oid),
            other => Error::Odb(other),
        })?;
        match object {
            Object::Blob(_) => {}
            Object::Tree(tree) => {
                queue.extend(tree.entries().iter().map(|entry| entry.oid));
            }
            Object::Commit(commit) => {
                queue.push_back(commit.tree);
                queue.extend(commit.parents);
            }
            Object::Tag(tag) => queue.push_back(tag.object),
        }
    }

    Ok(seen)
}

/// Marks from `roots`, then removes every object they do not reach.
pub fn collect(db: &ObjectDb, roots: &[Oid]) -> Result<Report, Error> {
    let reachable = reachable(db, roots)?;
    let mut removed = Vec::new();
    for oid in db.oids()? {
        if !reachable.contains(&oid) && db.remove(oid)? {
            removed.push(oid);
        }
    }
    Ok(Report {
        reachable: reachable.len(),
        removed,
    })
}

#[cfg(test)]
mod tests {
    use etymon_core::object::Object;
    use etymon_core::oid::Oid;
    use etymon_core::tree::{EntryMode, Tree, TreeEntry};
    use etymon_odb::ObjectDb;

    use super::{Error, collect, reachable};

    #[test]
    fn a_tree_keeps_what_it_names_and_drops_the_rest() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let kept = db
            .write_object(&Object::Blob(b"kept".to_vec()))
            .expect("write");
        let dropped = db
            .write_object(&Object::Blob(b"dropped".to_vec()))
            .expect("write");
        let tree = Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"kept", kept).expect("entry"),
        ])
        .expect("tree");
        let root = db.write_object(&Object::Tree(tree)).expect("write");

        let report = collect(&db, &[root]).expect("collect");
        assert_eq!(report.reachable, 2);
        assert_eq!(report.removed, vec![dropped]);
        assert!(db.contains(root));
        assert!(db.contains(kept));
        assert!(!db.contains(dropped));
    }

    #[test]
    fn a_missing_root_is_an_error_not_a_sweep() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let orphan = db
            .write_object(&Object::Blob(b"orphan".to_vec()))
            .expect("write");

        assert!(matches!(collect(&db, &[Oid::ZERO]), Err(Error::Missing(_))));
        assert!(db.contains(orphan));
    }

    #[test]
    fn reachability_follows_commits_trees_and_tags() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path());
        let blob = db
            .write_object(&Object::Blob(b"content".to_vec()))
            .expect("write");
        let tree = Tree::new(vec![
            TreeEntry::new(EntryMode::File, b"file", blob).expect("entry"),
        ])
        .expect("tree");
        let tree = db.write_object(&Object::Tree(tree)).expect("write");
        let commit = etymon_core::commit::Commit {
            tree,
            parents: Vec::new(),
            author: etymon_core::commit::Identity::new("alice", "alice@example.com", 1, "+0000")
                .expect("identity"),
            committer: etymon_core::commit::Identity::new("alice", "alice@example.com", 1, "+0000")
                .expect("identity"),
            extra: Vec::new(),
            message: b"one".to_vec(),
        };
        let commit = db
            .write_object(&Object::Commit(commit))
            .expect("write commit");
        let tag = etymon_core::tag::Tag {
            object: commit,
            target_type: etymon_core::object::ObjectType::Commit,
            name: "v1".to_string(),
            tagger: None,
            extra: Vec::new(),
            message: b"release".to_vec(),
        };
        let tag = db.write_object(&Object::Tag(tag)).expect("write tag");

        let seen = reachable(&db, &[tag]).expect("mark");
        assert!(seen.contains(&tag));
        assert!(seen.contains(&commit));
        assert!(seen.contains(&tree));
        assert!(seen.contains(&blob));
        assert_eq!(seen.len(), 4);
    }
}
