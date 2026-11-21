//! Comparing a working directory against a tree.
//!
//! This is the minimal form of the overlay: walk the files, hash them, and keep
//! only the paths whose content or mode differs from the base tree. Deletions are
//! derived from the base tree, not from the working directory.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree};
use etymon_odb::ObjectDb;

use crate::Error;
use crate::tree_builder::{Change, PathChanges};

/// Name of the file that marks a directory as a workspace.
pub const MARKER: &str = ".etymon-workspace";

/// What the filesystem reported when a file was last hashed.
///
/// A stamp is a guess, not a fact: it says "this path had this content when the
/// filesystem showed these numbers". Reusing a blob without reading it is only
/// correct when every number still matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stamp {
    /// Blob the content produced.
    pub oid: Oid,
    /// Mode recorded with it.
    pub mode: EntryMode,
    /// Size in bytes.
    pub size: u64,
    /// Modification time, in seconds.
    pub mtime: i64,
    /// Modification time, in nanoseconds.
    pub mtime_nanos: i64,
    /// Inode number.
    pub inode: u64,
}

impl Stamp {
    /// Returns true when the file cannot have changed since the stamp was taken.
    #[must_use]
    pub fn matches(&self, metadata: &fs::Metadata, mode: EntryMode) -> bool {
        self.mode == mode
            && self.size == metadata.len()
            && self.inode == metadata.ino()
            && self.mtime == metadata.mtime()
            && self.mtime_nanos == metadata.mtime_nsec()
    }
}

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

/// A file present in a working directory or a tree.
pub type Files = BTreeMap<Vec<u8>, (Oid, EntryMode)>;

/// Returns the changes that turn `base` into what `root` contains.
pub fn diff(root: &Path, base: Option<Oid>, store: &dyn ObjectStore) -> Result<PathChanges, Error> {
    diff_files(scan_files(root, store)?, base, store)
}

/// Like [`diff`], reading only the files whose stamp no longer matches.
pub fn diff_reusing(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    known: &BTreeMap<Vec<u8>, Stamp>,
) -> Result<(PathChanges, BTreeMap<Vec<u8>, Stamp>), Error> {
    let (work, stamps) = scan_files_reusing(root, store, known)?;
    Ok((diff_files(work, base, store)?, stamps))
}

fn diff_files(
    work: Files,
    base: Option<Oid>,
    store: &dyn ObjectStore,
) -> Result<PathChanges, Error> {
    let base_files = match base {
        Some(tree) => flatten(tree, store)?,
        None => Files::new(),
    };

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

/// Hashes every file under `root` into the object store.
///
/// Nested workspaces are skipped: a directory carrying its own marker is another
/// workspace's business, not a file of this one.
pub fn scan_files(root: &Path, store: &dyn ObjectStore) -> Result<Files, Error> {
    let (files, _) = scan_files_reusing(root, store, &BTreeMap::new())?;
    Ok(files)
}

/// Scans a working directory, hashing only the files whose stamp no longer matches.
///
/// Returns the files and the stamps to use next time. A stamp that matches is
/// trusted: the blob is reused without reading the file.
pub fn scan_files_reusing(
    root: &Path,
    store: &dyn ObjectStore,
    known: &BTreeMap<Vec<u8>, Stamp>,
) -> Result<(Files, BTreeMap<Vec<u8>, Stamp>), Error> {
    let mut files = Files::new();
    let mut stamps = BTreeMap::new();
    scan(root, root, store, known, &mut files, &mut stamps, true)?;
    Ok((files, stamps))
}

/// Flattens a tree into path-keyed entries.
pub fn flatten(tree: Oid, store: &dyn ObjectStore) -> Result<Files, Error> {
    let mut files = Files::new();
    flatten_into(tree, &mut Vec::new(), store, &mut files)?;
    Ok(files)
}

#[allow(clippy::too_many_arguments)]
fn scan(
    dir: &Path,
    root: &Path,
    store: &dyn ObjectStore,
    known: &BTreeMap<Vec<u8>, Stamp>,
    out: &mut Files,
    stamps: &mut BTreeMap<Vec<u8>, Stamp>,
    top: bool,
) -> Result<(), Error> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if top && name == ".etymon" {
            continue;
        }
        // The marker names a workspace; it is metadata, not content.
        if name == MARKER {
            continue;
        }
        let full = entry.path();
        let metadata = fs::symlink_metadata(&full)?;

        if metadata.is_dir() {
            if full.join(MARKER).is_file() {
                continue;
            }
            scan(&full, root, store, known, out, stamps, false)?;
            continue;
        }

        let relative = full
            .strip_prefix(root)
            .map_err(|_| Error::InvalidPath(full.as_os_str().as_bytes().to_vec()))?
            .as_os_str()
            .as_bytes()
            .to_vec();

        let mode = if metadata.file_type().is_symlink() {
            EntryMode::Symlink
        } else if metadata.permissions().mode() & 0o111 != 0 {
            EntryMode::Executable
        } else {
            EntryMode::File
        };

        let oid = match known.get(&relative) {
            Some(stamp) if stamp.matches(&metadata, mode) => stamp.oid,
            _ => {
                let content = if metadata.file_type().is_symlink() {
                    fs::read_link(&full)?.as_os_str().as_bytes().to_vec()
                } else {
                    fs::read(&full)?
                };
                store.write_blob(&content)?
            }
        };

        stamps.insert(
            relative.clone(),
            Stamp {
                oid,
                mode,
                size: metadata.len(),
                mtime: metadata.mtime(),
                mtime_nanos: metadata.mtime_nsec(),
                inode: metadata.ino(),
            },
        );
        out.insert(relative, (oid, mode));
    }
    Ok(())
}

fn flatten_into(
    tree: Oid,
    prefix: &mut Vec<u8>,
    store: &dyn ObjectStore,
    out: &mut Files,
) -> Result<(), Error> {
    for entry in store.read_tree(tree)?.entries() {
        let length = prefix.len();
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        prefix.extend_from_slice(&entry.name);

        if entry.mode == EntryMode::Tree {
            flatten_into(entry.oid, prefix, store, out)?;
        } else {
            out.insert(prefix.clone(), (entry.oid, entry.mode));
        }
        prefix.truncate(length);
    }
    Ok(())
}
