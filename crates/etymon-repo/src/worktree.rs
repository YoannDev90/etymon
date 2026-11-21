//! Comparing a working directory against a tree.
//!
//! This is the minimal form of the overlay: walk the files, hash them, and keep
//! only the paths whose content or mode differs from the base tree. Deletions are
//! derived from the base tree, not from the working directory.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree};
use etymon_odb::ObjectDb;

use crate::Error;
use crate::tree_builder::{Change, PathChanges};

/// Reads trees and writes blobs and trees.
pub trait ObjectStore {
    /// Reads a tree by identifier.
    fn read_tree(&self, oid: Oid) -> Result<Tree, Error>;
    /// Writes a tree and returns its identifier.
    fn write_tree(&self, tree: &Tree) -> Result<Oid, Error>;
    /// Writes a blob and returns its identifier.
    fn write_blob(&self, bytes: &[u8]) -> Result<Oid, Error>;
    /// Reads a blob.
    fn read_blob(&self, oid: Oid) -> Result<Vec<u8>, Error>;
}

impl ObjectStore for ObjectDb {
    fn read_tree(&self, oid: Oid) -> Result<Tree, Error> {
        match ObjectDb::read(self, oid)? {
            etymon_core::object::Object::Tree(tree) => Ok(tree),
            _ => Err(Error::NotATree(oid)),
        }
    }

    fn write_tree(&self, tree: &Tree) -> Result<Oid, Error> {
        Ok(ObjectDb::write_object(
            self,
            &etymon_core::object::Object::Tree(tree.clone()),
        )?)
    }

    fn write_blob(&self, bytes: &[u8]) -> Result<Oid, Error> {
        Ok(ObjectDb::write_object(
            self,
            &etymon_core::object::Object::Blob(bytes.to_vec()),
        )?)
    }

    fn read_blob(&self, oid: Oid) -> Result<Vec<u8>, Error> {
        match ObjectDb::read(self, oid)? {
            etymon_core::object::Object::Blob(bytes) => Ok(bytes),
            _ => Err(Error::NotABlob(oid)),
        }
    }
}

/// Returns the changes that turn `base` into what `root` contains.
pub fn diff(root: &Path, base: Option<Oid>, store: &dyn ObjectStore) -> Result<PathChanges, Error> {
    let mut work: BTreeMap<Vec<u8>, (Oid, EntryMode)> = BTreeMap::new();
    scan(root, root, store, &mut work, true)?;

    let mut base_files: BTreeMap<Vec<u8>, (Oid, EntryMode)> = BTreeMap::new();
    if let Some(tree) = base {
        flatten(tree, &mut Vec::new(), store, &mut base_files)?;
    }

    let mut changes = PathChanges::new();
    for (path, (oid, mode)) in &work {
        match base_files.get(path) {
            Some((base_oid, base_mode)) if base_oid == oid && base_mode == mode => {}
            _ => {
                changes.insert(
                    path.clone(),
                    Change::Put {
                        oid: *oid,
                        mode: *mode,
                    },
                );
            }
        }
    }
    for path in base_files.keys() {
        if !work.contains_key(path) {
            changes.insert(path.clone(), Change::Delete);
        }
    }
    Ok(changes)
}

fn scan(
    dir: &Path,
    root: &Path,
    store: &dyn ObjectStore,
    out: &mut BTreeMap<Vec<u8>, (Oid, EntryMode)>,
    top: bool,
) -> Result<(), Error> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if top && name == ".etymon" {
            continue;
        }
        let full = entry.path();
        let relative = full
            .strip_prefix(root)
            .map_err(|_| Error::InvalidPath(full.as_os_str().as_bytes().to_vec()))?
            .as_os_str()
            .as_bytes()
            .to_vec();
        let metadata = fs::symlink_metadata(&full)?;

        if metadata.is_dir() {
            scan(&full, root, store, out, false)?;
            continue;
        }

        let (content, mode) = if metadata.file_type().is_symlink() {
            (
                fs::read_link(&full)?.as_os_str().as_bytes().to_vec(),
                EntryMode::Symlink,
            )
        } else {
            let executable = metadata.permissions().mode() & 0o111 != 0;
            (
                fs::read(&full)?,
                if executable {
                    EntryMode::Executable
                } else {
                    EntryMode::File
                },
            )
        };

        let oid = store.write_blob(&content)?;
        out.insert(relative, (oid, mode));
    }
    Ok(())
}

fn flatten(
    tree: Oid,
    prefix: &mut Vec<u8>,
    store: &dyn ObjectStore,
    out: &mut BTreeMap<Vec<u8>, (Oid, EntryMode)>,
) -> Result<(), Error> {
    for entry in store.read_tree(tree)?.entries() {
        let length = prefix.len();
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        prefix.extend_from_slice(&entry.name);

        if entry.mode == EntryMode::Tree {
            flatten(entry.oid, prefix, store, out)?;
        } else {
            out.insert(prefix.clone(), (entry.oid, entry.mode));
        }
        prefix.truncate(length);
    }
    Ok(())
}
