//! Queries over the commit graph.

use std::collections::{HashSet, VecDeque};

use etymon_core::object::Object;
use etymon_core::oid::Oid;

use crate::{Error, Repo};

/// Returns the closest common ancestor of two commits.
///
/// Ancestry is walked breadth-first from `b`, so the first commit that is also an
/// ancestor of `a` is the nearest one, not merely any common ancestor.
pub fn merge_base(repo: &Repo, a: Oid, b: Oid) -> Result<Option<Oid>, Error> {
    let ancestors_of_a = ancestors(repo, a)?;

    let mut queue = VecDeque::from([b]);
    let mut seen = HashSet::new();
    while let Some(oid) = queue.pop_front() {
        if !seen.insert(oid) {
            continue;
        }
        if ancestors_of_a.contains(&oid) {
            return Ok(Some(oid));
        }
        queue.extend(parents(repo, oid)?);
    }
    Ok(None)
}

fn ancestors(repo: &Repo, start: Oid) -> Result<HashSet<Oid>, Error> {
    let mut seen = HashSet::new();
    let mut stack = vec![start];
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        stack.extend(parents(repo, oid)?);
    }
    Ok(seen)
}

fn parents(repo: &Repo, oid: Oid) -> Result<Vec<Oid>, Error> {
    match repo.read_object(oid)? {
        Object::Commit(commit) => Ok(commit.parents),
        _ => Err(Error::NotACommit(oid)),
    }
}
