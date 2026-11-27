//! Queries over the commit graph.

use etymon_core::oid::Oid;

use crate::{Error, Repo};

/// Returns the closest common ancestor of two commits.
///
/// The graph is built once per repository handle and cached, so repeated
/// merge-base queries on the same history read each commit once.
pub fn merge_base(repo: &Repo, a: Oid, b: Oid) -> Result<Option<Oid>, Error> {
    Ok(repo.commit_graph(&[a, b])?.merge_base(a, b))
}
