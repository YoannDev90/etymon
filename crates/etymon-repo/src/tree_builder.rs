//! Folding a set of path changes into a tree.
//!
//! The overlay is a map of paths to blobs with tombstones. Folding it into the
//! base tree only writes the subtrees along the changed paths: unchanged
//! subtrees are reused by identifier, so the delta is implicit.

use std::collections::BTreeMap;

use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_odb::ObjectDb;

use crate::Error;

/// One change to a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Write a blob at this path.
    Put {
        /// Blob identifier.
        oid: Oid,
        /// File mode.
        mode: EntryMode,
    },
    /// Remove this path.
    Delete,
}

/// Path changes, keyed by `/`-separated path bytes.
pub type PathChanges = BTreeMap<Vec<u8>, Change>;

/// Reads and writes trees during a fold.
pub trait TreeStore {
    /// Reads a tree by identifier.
    fn read_tree(&self, oid: Oid) -> Result<Tree, Error>;
    /// Writes a tree and returns its identifier.
    fn write_tree(&self, tree: &Tree) -> Result<Oid, Error>;
}

impl TreeStore for ObjectDb {
    fn read_tree(&self, oid: Oid) -> Result<Tree, Error> {
        match ObjectDb::read(self, oid)? {
            Object::Tree(tree) => Ok(tree),
            _ => Err(Error::NotATree(oid)),
        }
    }

    fn write_tree(&self, tree: &Tree) -> Result<Oid, Error> {
        Ok(ObjectDb::write_object(self, &Object::Tree(tree.clone()))?)
    }
}

/// Folds `changes` into `base`, returning the new root tree.
///
/// An empty change set returns `base` unchanged, or the empty tree when there is
/// no base. Directories left empty by the fold are removed, because trees do not
/// track empty directories.
pub fn fold(base: Option<Oid>, changes: &PathChanges, store: &dyn TreeStore) -> Result<Oid, Error> {
    match fold_inner(base, changes, store)? {
        Some(oid) => Ok(oid),
        None => store.write_tree(&Tree::new(Vec::new())?),
    }
}

fn fold_inner(
    base: Option<Oid>,
    changes: &PathChanges,
    store: &dyn TreeStore,
) -> Result<Option<Oid>, Error> {
    if changes.is_empty() {
        return Ok(base);
    }

    let mut entries: BTreeMap<Vec<u8>, TreeEntry> = BTreeMap::new();
    if let Some(base) = base {
        for entry in store.read_tree(base)?.entries() {
            entries.insert(entry.name.clone(), entry.clone());
        }
    }

    let mut direct: Vec<(&Vec<u8>, &Change)> = Vec::new();
    let mut nested: BTreeMap<Vec<u8>, PathChanges> = BTreeMap::new();
    for (path, change) in changes {
        match split_path(path)? {
            None => direct.push((path, change)),
            Some((head, rest)) => {
                nested
                    .entry(head.to_vec())
                    .or_default()
                    .insert(rest.to_vec(), change.clone());
            }
        }
    }

    for (name, change) in direct {
        match change {
            Change::Put { oid, mode } => {
                if *mode == EntryMode::Tree {
                    return Err(Error::PathConflict(name.clone()));
                }
                // A direct put replaces whatever was at `name`, including a
                // subtree. Changes under that old subtree are no longer part of
                // the result; a put under it would make `name` both a file and a
                // directory in the same change set, which is a conflict.
                if let Some(sub) = nested.get(name) {
                    if sub
                        .values()
                        .any(|change| matches!(change, Change::Put { .. }))
                    {
                        return Err(Error::PathConflict(name.clone()));
                    }
                    nested.remove(name);
                }
                entries.insert(
                    name.clone(),
                    TreeEntry {
                        mode: *mode,
                        name: name.clone(),
                        oid: *oid,
                    },
                );
            }
            Change::Delete => {
                // A delete plus changes below it is a file (or directory) being
                // replaced by a directory; the nested fold starts from nothing.
                entries.remove(name);
            }
        }
    }

    for (name, sub) in nested {
        let base_sub = match entries.get(&name) {
            Some(entry) if entry.mode == EntryMode::Tree => Some(entry.oid),
            Some(_) => return Err(Error::PathConflict(name.clone())),
            None => None,
        };
        match fold_inner(base_sub, &sub, store)? {
            Some(oid) => {
                entries.insert(
                    name.clone(),
                    TreeEntry {
                        mode: EntryMode::Tree,
                        name,
                        oid,
                    },
                );
            }
            None => {
                entries.remove(&name);
            }
        }
    }

    if entries.is_empty() {
        return Ok(None);
    }
    let tree = Tree::new(entries.into_values().collect())?;
    Ok(Some(store.write_tree(&tree)?))
}

type SplitPath<'a> = Option<(&'a [u8], &'a [u8])>;

fn split_path(path: &[u8]) -> Result<SplitPath<'_>, Error> {
    if path.is_empty() {
        return Err(Error::InvalidPath(path.to_vec()));
    }
    match path.iter().position(|&b| b == b'/') {
        None => {
            if path == b"." || path == b".." || path.contains(&0) {
                return Err(Error::InvalidPath(path.to_vec()));
            }
            Ok(None)
        }
        Some(index) => {
            let (head, rest) = path.split_at(index);
            let rest = &rest[1..];
            if head.is_empty() || rest.is_empty() || head == b"." || head == b".." {
                return Err(Error::InvalidPath(path.to_vec()));
            }
            split_path(rest)?;
            Ok(Some((head, rest)))
        }
    }
}
