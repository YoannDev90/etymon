//! Writing a tree into a working directory.
//!
//! Every file is written to a temporary name, flushed, then renamed, so an
//! interrupted checkout leaves either the old file or the new one. Modes come
//! from the tree, never from the ambient umask.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_storage::{CloneKind, CloneMode, atomic_write_relaxed};

use crate::Error;
use crate::worktree::{ObjectStore, flatten};

/// What a materialisation wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Regular files written.
    pub files: u64,
    /// Directories created.
    pub directories: u64,
    /// Symbolic links created.
    pub symlinks: u64,
    /// Bytes written for regular files.
    pub bytes: u64,
    /// Files materialised with a reflink.
    pub reflinks: u64,
    /// Files materialised with a kernel range copy.
    pub range_copies: u64,
    /// Files written from a userspace buffer.
    pub copies: u64,
}

/// Writes the tree `root` into `target`.
pub fn materialize(root: Oid, target: &Path, store: &dyn ObjectStore) -> Result<Stats, Error> {
    let mut stats = Stats::default();
    fs::create_dir_all(target)?;
    let mode = CloneMode::from_env().unwrap_or_else(|| {
        etymon_storage::filesystem(target).map_or(CloneMode::Auto, CloneMode::for_filesystem)
    });
    write_tree(root, target, store, mode, &mut stats)?;
    Ok(stats)
}

fn write_tree(
    root: Oid,
    directory: &Path,
    store: &dyn ObjectStore,
    clone_mode: CloneMode,
    stats: &mut Stats,
) -> Result<(), Error> {
    fs::create_dir_all(directory)?;

    for entry in store.read_tree(root)?.entries() {
        let path = directory.join(OsStr::from_bytes(&entry.name));
        match entry.mode {
            EntryMode::Tree => {
                stats.directories += 1;
                write_tree(entry.oid, &path, store, clone_mode, stats)?;
            }
            EntryMode::Symlink => {
                let link_target = PathBuf::from(OsStr::from_bytes(&store.read_blob(entry.oid)?));
                if fs::symlink_metadata(&path).is_ok() {
                    fs::remove_file(&path)?;
                }
                std::os::unix::fs::symlink(link_target, &path)?;
                stats.symlinks += 1;
            }
            EntryMode::Gitlink => return Err(Error::UnsupportedMode(EntryMode::Gitlink)),
            mode => {
                let written = match store.clone_blob_with(entry.oid, &path, clone_mode)? {
                    Some((kind, length)) => {
                        match kind {
                            CloneKind::Reflink => stats.reflinks += 1,
                            CloneKind::CopyFileRange => stats.range_copies += 1,
                        }
                        length
                    }
                    None => {
                        let content = store.read_blob(entry.oid)?;
                        atomic_write_relaxed(&path, &content)?;
                        stats.copies += 1;
                        content.len() as u64
                    }
                };
                let permissions = if mode == EntryMode::Executable {
                    0o755
                } else {
                    0o644
                };
                fs::set_permissions(&path, fs::Permissions::from_mode(permissions))?;
                stats.files += 1;
                stats.bytes += written;
            }
        }
    }
    Ok(())
}

/// Writes `root` into `target`, then removes files that `previous` had and `root`
/// does not. This is how a workspace catches up after a merge.
pub fn sync_tree(
    root: Oid,
    previous: Oid,
    target: &Path,
    store: &dyn ObjectStore,
) -> Result<Stats, Error> {
    let stats = materialize(root, target, store)?;
    let current = flatten(root, store)?;

    for path in flatten(previous, store)?.keys() {
        if current.contains_key(path) {
            continue;
        }
        match fs::remove_file(join(target, path)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::Io(error)),
        }
    }
    Ok(stats)
}

fn join(root: &Path, path: &[u8]) -> PathBuf {
    let mut out = root.to_path_buf();
    for component in path.split(|&byte| byte == b'/') {
        out.push(OsStr::from_bytes(component));
    }
    out
}
