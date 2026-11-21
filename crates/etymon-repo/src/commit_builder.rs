//! Creating commits from a clean tree.
//!
//! A commit is the sealed result of a change. It is only ever built from a tree
//! that has no conflict left in it, which is why nothing here knows about
//! conflicts at all.

use etymon_core::commit::{Commit, Identity};
use etymon_core::object::Object;
use etymon_core::oid::Oid;

use crate::{Error, Repo};

/// Builds a commit from a clean tree and writes it.
///
/// The tree must exist and be a tree, and every parent must exist and be a
/// commit. Anything else is an error, never a silently broken graph.
pub fn create_commit(
    repo: &Repo,
    tree: Oid,
    parents: &[Oid],
    author: &Identity,
    committer: &Identity,
    message: &[u8],
    extra: Vec<(String, String)>,
) -> Result<Oid, Error> {
    match repo.read_object(tree)? {
        Object::Tree(_) => {}
        _ => return Err(Error::NotATree(tree)),
    }
    for parent in parents {
        match repo.read_object(*parent)? {
            Object::Commit(_) => {}
            _ => return Err(Error::NotACommit(*parent)),
        }
    }

    let commit = Commit {
        tree,
        parents: parents.to_vec(),
        author: author.clone(),
        committer: committer.clone(),
        extra,
        message: message.to_vec(),
    };
    repo.write_object(&Object::Commit(commit))
}
