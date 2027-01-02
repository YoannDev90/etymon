//! Comparing a working directory against a tree.
//!
//! This is the minimal form of the overlay: walk the files, hash them, and keep
//! only the paths whose content or mode differs from the base tree. Deletions are
//! derived from the base tree, not from the working directory.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::fs::Metadata;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use etymon_core::oid::Oid;
use etymon_core::tree::{EntryMode, Tree};
use etymon_odb::{Error as OdbError, ObjectDb};
use etymon_storage::{CloneKind, CloneMode};

use crate::ignore::{Ignore, Layer};
use crate::index::{DirStamp, Index};
use crate::tree_builder::{Change, PathChanges};
use crate::{Error, IGNORE_FILE, LEGACY_IGNORE_FILE};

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
pub trait ObjectStore: Sync {
    /// Reads a tree by identifier.
    fn read_tree(&self, oid: Oid) -> Result<Tree, Error>;
    /// Writes a tree and returns its identifier.
    fn write_tree(&self, tree: &Tree) -> Result<Oid, Error>;
    /// Writes a blob and returns its identifier.
    fn write_blob(&self, bytes: &[u8]) -> Result<Oid, Error>;
    /// Reads a blob.
    fn read_blob(&self, oid: Oid) -> Result<Vec<u8>, Error>;
    /// Materialises a blob from the store without a userspace copy, when the
    /// backend can. Returns the kind and number of bytes written, or `None` to
    /// fall back to a plain write.
    fn clone_blob(&self, _oid: Oid, _target: &Path) -> Result<Option<(CloneKind, u64)>, Error> {
        Ok(None)
    }

    /// Materialises a blob using a chosen path.
    fn clone_blob_with(
        &self,
        oid: Oid,
        target: &Path,
        _mode: CloneMode,
    ) -> Result<Option<(CloneKind, u64)>, Error> {
        self.clone_blob(oid, target)
    }

    /// Materialises a blob into a path that does not exist yet.
    fn clone_blob_direct(
        &self,
        oid: Oid,
        target: &Path,
        mode: CloneMode,
    ) -> Result<Option<(CloneKind, u64)>, Error> {
        self.clone_blob_with(oid, target, mode)
    }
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

    fn clone_blob(&self, oid: Oid, target: &Path) -> Result<Option<(CloneKind, u64)>, Error> {
        self.clone_blob_with(
            oid,
            target,
            CloneMode::from_env().unwrap_or(CloneMode::Auto),
        )
    }

    fn clone_blob_with(
        &self,
        oid: Oid,
        target: &Path,
        mode: CloneMode,
    ) -> Result<Option<(CloneKind, u64)>, Error> {
        Ok(self.clone_payload(mode, target, oid)?)
    }

    fn clone_blob_direct(
        &self,
        oid: Oid,
        target: &Path,
        mode: CloneMode,
    ) -> Result<Option<(CloneKind, u64)>, Error> {
        Ok(self.clone_payload_direct(mode, target, oid)?)
    }
}

/// A file present in a working directory or a tree.
pub type Files = BTreeMap<Vec<u8>, (Oid, EntryMode)>;

/// Returns the changes that turn `base` into what `root` contains.
pub fn diff(root: &Path, base: Option<Oid>, store: &dyn ObjectStore) -> Result<PathChanges, Error> {
    diff_with(root, base, store, &Ignore::default())
}

/// Like [`diff`], with `.etyignore` patterns.
pub fn diff_with(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    ignore: &Ignore,
) -> Result<PathChanges, Error> {
    diff_files(&scan_files_with(root, store, ignore)?, base, store)
}

/// Like [`diff`], reading only the files whose stamp no longer matches.
pub fn diff_reusing(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    known: &Index,
) -> Result<(PathChanges, Scan), Error> {
    diff_reusing_with(root, base, store, known, &Ignore::default())
}

/// Like [`diff_reusing`], with `.etyignore` patterns.
pub fn diff_reusing_with(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    known: &Index,
    ignore: &Ignore,
) -> Result<(PathChanges, Scan), Error> {
    let scan = scan_files_reusing_with(root, store, known, ignore)?;
    Ok((diff_files(&scan.files, base, store)?, scan))
}

fn read_content(
    full: &Path,
    metadata: &fs::Metadata,
    path: &[u8],
    limit: u64,
) -> Result<Vec<u8>, Error> {
    if metadata.file_type().is_symlink() {
        return Ok(fs::read_link(full)?.as_os_str().as_bytes().to_vec());
    }
    if metadata.len() > limit {
        return Err(Error::ObjectTooLarge {
            path: String::from_utf8_lossy(path).into_owned(),
            size: metadata.len(),
            limit,
        });
    }
    Ok(fs::read(full)?)
}

fn write_blob_at(store: &dyn ObjectStore, path: &[u8], content: &[u8]) -> Result<Oid, Error> {
    store.write_blob(content).map_err(|error| match error {
        Error::Odb(OdbError::ObjectTooLarge { size, limit }) => Error::ObjectTooLarge {
            path: String::from_utf8_lossy(path).into_owned(),
            size,
            limit,
        },
        other => other,
    })
}

fn diff_files(
    work: &Files,
    base: Option<Oid>,
    store: &dyn ObjectStore,
) -> Result<PathChanges, Error> {
    let base_files = match base {
        Some(tree) => flatten(tree, store)?,
        None => Files::new(),
    };
    Ok(diff_against(work, &base_files))
}

/// The changes between a scanned worktree and an already flattened base.
///
/// Flattening a tree walks and decodes every tree object; a caller that has the
/// base for another reason should hand it over rather than pay for it again.
#[must_use]
pub fn diff_against(work: &Files, base_files: &Files) -> PathChanges {
    let mut changes = PathChanges::new();
    for (path, (oid, mode)) in work {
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
    changes
}

/// Hashes every file under `root` into the object store.
///
/// Nested workspaces are skipped: a directory carrying its own marker is another
/// workspace's business, not a file of this one.
pub fn scan_files(root: &Path, store: &dyn ObjectStore) -> Result<Files, Error> {
    scan_files_with(root, store, &Ignore::default())
}

/// Like [`scan_files`], with `.etyignore` patterns.
pub fn scan_files_with(
    root: &Path,
    store: &dyn ObjectStore,
    ignore: &Ignore,
) -> Result<Files, Error> {
    Ok(scan_files_reusing_with(root, store, &Index::default(), ignore)?.files)
}

/// What a scan found, and how much of the cache it could use.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// Every file in the working tree.
    pub files: Files,
    /// Stamps for the next scan.
    pub index: Index,
    /// Directories that had to be listed.
    pub listed: usize,
    /// Files that had to be read and hashed.
    pub read: usize,
}

/// Scans a working directory, reusing the stamps that still hold.
///
/// Returns the files and the stamps to use next time. A file stamp that matches is
/// trusted, so the blob is reused without reading the file. A directory stamp that
/// matches is trusted too, so the directory is not listed: a directory whose
/// timestamp did not move cannot have gained or lost an entry.
pub fn scan_files_reusing(
    root: &Path,
    store: &dyn ObjectStore,
    known: &Index,
) -> Result<Scan, Error> {
    scan_files_reusing_with(root, store, known, &Ignore::default())
}

/// Like [`scan_files_reusing`], with `.etyignore` patterns.
pub fn scan_files_reusing_with(
    root: &Path,
    store: &dyn ObjectStore,
    known: &Index,
    ignore: &Ignore,
) -> Result<Scan, Error> {
    let mut scan = Scan::default();
    let walker = Walker {
        store,
        known,
        limit: etymon_odb::object_limit()?,
        ignore,
    };
    walker.walk(root, &[], None, &mut scan, &ignore.layer(b""))?;
    Ok(scan)
}

/// What a walk needs and does not change as it descends.
struct Walker<'a> {
    store: &'a dyn ObjectStore,
    known: &'a Index,
    limit: u64,
    ignore: &'a Ignore,
}

/// A directory's entries: a name with the metadata its listing already carried,
/// or none when the name came from the index.
type Entries = Vec<(Vec<u8>, Option<Metadata>)>;

impl Walker<'_> {
    fn walk(
        &self,
        dir: &Path,
        relative: &[u8],
        listed_metadata: Option<Metadata>,
        scan: &mut Scan,
        parent: &Layer,
    ) -> Result<(), Error> {
        // A listing of the parent already carried this directory's metadata; only the
        // cached path has to ask the filesystem again.
        let metadata = match listed_metadata {
            Some(metadata) => metadata,
            None => fs::symlink_metadata(dir)?,
        };
        let stamp = DirStamp::from_metadata(&metadata);
        // A listing hands back each entry's metadata with its name, in one `fstatat`;
        // asking for the name and then stat'ing the path costs a second syscall and a
        // path allocation per entry.
        let entries: Entries = match self.known.dirs().get(relative) {
            Some(known_stamp) if *known_stamp == stamp => cached_names(self.known, relative)
                .into_iter()
                .map(|name| (name, None))
                .collect(),
            _ => {
                scan.listed += 1;
                listed_entries(dir)?
            }
        };
        // What the listing says about the directory itself, without a second look: a
        // workspace is content of its own, and an ignore file here changes the layer
        // for everything below.
        let mut workspace = false;
        let mut ignores = false;
        for (name, _) in &entries {
            if name == MARKER.as_bytes() {
                workspace = true;
            } else if is_ignore_name(name) {
                ignores = true;
            }
        }
        // The scan root may itself be a workspace, which is what its marker said when
        // it was created; a marker further down names a repository inside this one.
        if workspace && !relative.is_empty() {
            return Ok(());
        }
        let layer = if ignores && !relative.is_empty() {
            parent.with_dir(self.ignore, relative)
        } else {
            parent.clone()
        };

        scan.index.insert_dir(relative.to_vec(), stamp);

        // One path buffer for the whole directory: `dir.join(name)` allocates per
        // entry, and a stat needs the path anyway.
        let mut full = dir.to_path_buf();
        full.reserve(128);
        for (name, listed) in entries {
            if name == b".etymon".as_slice() {
                continue;
            }
            // The Git database is metadata, as `.etymon` is: Git never tracks it either.
            if name == b".git".as_slice() {
                continue;
            }
            // The marker names a workspace; it is metadata, not content.
            if name == MARKER.as_bytes() {
                continue;
            }
            full.push(OsStr::from_bytes(&name));
            let child = entry_path(relative, &name);
            let metadata = match listed {
                Some(metadata) => metadata,
                None => fs::symlink_metadata(&full)?,
            };
            if layer.matches(&child, metadata.is_dir()) {
                full.pop();
                continue;
            }

            if metadata.is_dir() {
                let outcome = self.walk(&full, &child, Some(metadata), scan, &layer);
                full.pop();
                outcome?;
                continue;
            }

            let mode = mode_of(&metadata);
            if !metadata.file_type().is_symlink() && !metadata.is_file() {
                full.pop();
                continue;
            }

            let oid = match self.known.files().get(&child) {
                Some(stamp) if stamp.matches(&metadata, mode) => stamp.oid,
                _ => {
                    let content = read_content(&full, &metadata, &child, self.limit)?;
                    scan.read += 1;
                    write_blob_at(self.store, &child, &content)?
                }
            };
            full.pop();

            scan.index.insert_file(
                child.clone(),
                Stamp {
                    oid,
                    mode,
                    size: metadata.len(),
                    mtime: metadata.mtime(),
                    mtime_nanos: metadata.mtime_nsec(),
                    inode: metadata.ino(),
                },
            );
            scan.files.insert(child, (oid, mode));
        }
        Ok(())
    }
}

/// Like [`diff_reusing`], with the paths that moved supplied by a watcher.
pub fn diff_watching(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    known: &Index,
    dirty: &BTreeSet<Vec<u8>>,
) -> Result<(PathChanges, Scan), Error> {
    diff_watching_with(root, base, store, known, dirty, &Ignore::default())
}

/// Like [`diff_watching`], with `.etyignore` patterns.
pub fn diff_watching_with(
    root: &Path,
    base: Option<Oid>,
    store: &dyn ObjectStore,
    known: &Index,
    dirty: &BTreeSet<Vec<u8>>,
    ignore: &Ignore,
) -> Result<(PathChanges, Scan), Error> {
    let scan = scan_files_watching_with(root, store, known, dirty, ignore)?;
    Ok((diff_files(&scan.files, base, store)?, scan))
}

/// Scans a working directory knowing which paths moved.
///
/// The watcher's list is the whole point: a path it did not report still holds
/// what the index says it holds, so it is neither listed nor read. Anything under
/// a path that moved is looked at too, since a removed directory takes its
/// children with it without naming them.
pub fn scan_files_watching(
    root: &Path,
    store: &dyn ObjectStore,
    known: &Index,
    dirty: &BTreeSet<Vec<u8>>,
) -> Result<Scan, Error> {
    scan_files_watching_with(root, store, known, dirty, &Ignore::default())
}

/// Like [`scan_files_watching`], with `.etyignore` patterns.
pub fn scan_files_watching_with(
    root: &Path,
    store: &dyn ObjectStore,
    known: &Index,
    dirty: &BTreeSet<Vec<u8>>,
    ignore: &Ignore,
) -> Result<Scan, Error> {
    let limit = etymon_odb::object_limit()?;
    let mut scan = Scan {
        files: known
            .files()
            .iter()
            .filter(|(path, _)| !ignored(root, path, ignore))
            .map(|(path, stamp)| (path.clone(), (stamp.oid, stamp.mode)))
            .collect(),
        index: known.clone(),
        listed: 0,
        read: 0,
    };
    for path in known.files().keys() {
        if ignored(root, path, ignore) {
            scan.index.remove_file(path);
        }
    }

    let mut candidates: BTreeSet<Vec<u8>> = BTreeSet::new();
    for path in dirty {
        candidates.insert(path.clone());
        let prefix = entry_path(path, b"");
        let under = known
            .files()
            .range(prefix.clone()..)
            .map(|(known_path, _)| known_path)
            .take_while(|known_path| known_path.starts_with(&prefix));
        candidates.extend(under.cloned());
    }

    // The watcher is an optimisation, not a proof: an event that has not reached
    // the thread yet is not in `dirty`. Stat the files the index knows about, so a
    // missed change to an existing file is still read. This costs one stat per
    // known file, never a read.
    for (path, stamp) in known.files() {
        if candidates.contains(path) || ignored(root, path, ignore) {
            continue;
        }
        let full = root.join(OsStr::from_bytes(path));
        let changed = match fs::symlink_metadata(&full) {
            Ok(metadata) => {
                metadata.is_dir()
                    || (!metadata.file_type().is_symlink() && !metadata.is_file())
                    || !stamp.matches(&metadata, mode_of(&metadata))
            }
            Err(_) => true,
        };
        if changed {
            candidates.insert(path.clone());
        }
    }

    for path in candidates {
        if ignored(root, &path, ignore) {
            scan.files.remove(&path);
            scan.index.remove_file(&path);
            continue;
        }
        let full = root.join(OsStr::from_bytes(&path));
        let metadata = match fs::symlink_metadata(&full) {
            Ok(metadata) => metadata,
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                scan.files.remove(&path);
                scan.index.remove_file(&path);
                continue;
            }
            Err(error) => return Err(Error::Io(error)),
        };
        if metadata.is_dir() {
            scan.files.remove(&path);
            scan.index.remove_file(&path);
            continue;
        }
        if !metadata.file_type().is_symlink() && !metadata.is_file() {
            scan.files.remove(&path);
            scan.index.remove_file(&path);
            continue;
        }

        let mode = mode_of(&metadata);

        let oid = match known.files().get(&path) {
            Some(stamp) if stamp.matches(&metadata, mode) => stamp.oid,
            _ => {
                let content = read_content(&full, &metadata, &path, limit)?;
                scan.read += 1;
                write_blob_at(store, &path, &content)?
            }
        };

        scan.index.insert_file(
            path.clone(),
            Stamp {
                oid,
                mode,
                size: metadata.len(),
                mtime: metadata.mtime(),
                mtime_nanos: metadata.mtime_nsec(),
                inode: metadata.ino(),
            },
        );
        scan.files.insert(path, (oid, mode));
    }
    Ok(scan)
}

fn mode_of(metadata: &fs::Metadata) -> EntryMode {
    if metadata.file_type().is_symlink() {
        EntryMode::Symlink
    } else if metadata.permissions().mode() & 0o111 != 0 {
        EntryMode::Executable
    } else {
        EntryMode::File
    }
}

/// Whether `path` is repository or workspace metadata rather than content.
///
/// A watcher path is relative to the tree root. `.etymon` and `.git` are skipped at
/// any depth so a nested repository's state is not committed — including the Git
/// database of the repository this one is colocated with, which the watcher sees
/// change on every commit — and every directory carrying a workspace marker is
/// skipped with its subtree.
fn ignored(root: &Path, path: &[u8], ignore: &Ignore) -> bool {
    if path
        .split(|&byte| byte == b'/')
        .any(|part| part == b".etymon" || part == b".git")
    {
        return true;
    }
    if path == MARKER.as_bytes() {
        return true;
    }
    if ignore.ignores_path(path) {
        return true;
    }
    let mut full = root.to_path_buf();
    for part in path.split(|&byte| byte == b'/') {
        full.push(OsStr::from_bytes(part));
        if full.join(MARKER).is_file() {
            return true;
        }
    }
    false
}

fn entry_path(dir: &[u8], name: &[u8]) -> Vec<u8> {
    if dir.is_empty() {
        return name.to_vec();
    }
    let mut path = Vec::with_capacity(dir.len() + 1 + name.len());
    path.extend_from_slice(dir);
    path.push(b'/');
    path.extend_from_slice(name);
    path
}

fn is_ignore_name(name: &[u8]) -> bool {
    name == IGNORE_FILE.as_bytes()
        || name == LEGACY_IGNORE_FILE.as_bytes()
        || name == b".gitignore".as_slice()
}

fn listed_entries(dir: &Path) -> Result<Entries, Error> {
    let mut entries: Entries = fs::read_dir(dir)?
        .collect::<Result<Vec<_>, _>>()?
        .iter()
        .map(|entry| (entry.file_name().as_bytes().to_vec(), entry.metadata().ok()))
        .collect();
    entries.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(entries)
}

/// The names a directory holds, taken from the cache instead of the filesystem.
fn cached_names(known: &Index, dir: &[u8]) -> Vec<Vec<u8>> {
    let prefix = if dir.is_empty() {
        Vec::new()
    } else {
        entry_path(dir, b"")
    };
    let mut names = Vec::new();
    let dirs = known
        .dirs()
        .range(prefix.clone()..)
        .map(|(path, _)| path)
        .take_while(|path| path.starts_with(&prefix));
    let files = known
        .files()
        .range(prefix.clone()..)
        .map(|(path, _)| path)
        .take_while(|path| path.starts_with(&prefix));
    for path in dirs.chain(files) {
        let rest = &path[prefix.len()..];
        // The directory's own key is in the map and names nothing.
        if rest.is_empty() {
            continue;
        }
        let name = rest.split(|&byte| byte == b'/').next().unwrap_or(rest);
        names.push(name.to_vec());
    }
    names.sort();
    names.dedup();
    names
}

/// Flattens a tree into path-keyed entries.
pub fn flatten(tree: Oid, store: &dyn ObjectStore) -> Result<Files, Error> {
    let mut files = Files::new();
    flatten_into(tree, &mut Vec::new(), store, &mut files)?;
    Ok(files)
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
