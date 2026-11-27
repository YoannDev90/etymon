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
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// Writes the tree `root` into an empty `target`.
///
/// The files are written in place, without the temporary file and rename used
/// when replacing an existing checkout, because `checkout` has already checked
/// that the target is empty and writes the workspace marker afterwards.
pub fn materialize_fresh(
    root: Oid,
    target: &Path,
    store: &dyn ObjectStore,
) -> Result<Stats, Error> {
    materialize_with(root, target, store, true)
}

/// Writes the tree `root` into `target`, replacing existing files atomically.
pub fn materialize(root: Oid, target: &Path, store: &dyn ObjectStore) -> Result<Stats, Error> {
    materialize_with(root, target, store, false)
}

fn materialize_with(
    root: Oid,
    target: &Path,
    store: &dyn ObjectStore,
    direct: bool,
) -> Result<Stats, Error> {
    fs::create_dir_all(target)?;
    let mode = CloneMode::from_env().unwrap_or_else(|| {
        etymon_storage::filesystem(target).map_or(CloneMode::Auto, CloneMode::for_filesystem)
    });
    let mut tasks = Vec::new();
    let mut directories = 0;
    collect(root, target, store, &mut tasks, &mut directories)?;

    let mut stats = Stats {
        directories,
        ..Stats::default()
    };
    if tasks.is_empty() {
        return Ok(stats);
    }
    let workers = std::thread::available_parallelism()
        .map_or(1, std::num::NonZeroUsize::get)
        .min(tasks.len())
        .min(8);
    if workers == 1 || tasks.len() < 16 {
        for task in &tasks {
            apply(task, store, mode, direct, &mut stats)?;
        }
        return Ok(stats);
    }

    let next = AtomicUsize::new(0);
    let failure = Mutex::new(None);
    let mut totals = Stats::default();
    std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        for _ in 0..workers {
            handles.push(scope.spawn(|| {
                let mut local = Stats::default();
                loop {
                    if failure.lock().expect("failure lock").is_some() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(task) = tasks.get(index) else {
                        break;
                    };
                    if let Err(error) = apply(task, store, mode, direct, &mut local) {
                        let mut failure = failure.lock().expect("failure lock");
                        if failure.is_none() {
                            *failure = Some(error);
                        }
                        break;
                    }
                }
                local
            }));
        }
        for handle in handles {
            let local = handle.join().expect("materialize worker");
            totals.files += local.files;
            totals.bytes += local.bytes;
            totals.symlinks += local.symlinks;
            totals.reflinks += local.reflinks;
            totals.range_copies += local.range_copies;
            totals.copies += local.copies;
        }
    });
    if let Some(error) = failure.into_inner().expect("failure lock") {
        return Err(error);
    }
    stats.files += totals.files;
    stats.bytes += totals.bytes;
    stats.symlinks += totals.symlinks;
    stats.reflinks += totals.reflinks;
    stats.range_copies += totals.range_copies;
    stats.copies += totals.copies;
    Ok(stats)
}

enum Task {
    File {
        path: PathBuf,
        oid: Oid,
        executable: bool,
    },
    Symlink {
        path: PathBuf,
        oid: Oid,
    },
}

fn collect(
    root: Oid,
    directory: &Path,
    store: &dyn ObjectStore,
    tasks: &mut Vec<Task>,
    directories: &mut u64,
) -> Result<(), Error> {
    fs::create_dir_all(directory)?;
    for entry in store.read_tree(root)?.entries() {
        let path = directory.join(OsStr::from_bytes(&entry.name));
        match entry.mode {
            EntryMode::Tree => {
                *directories += 1;
                collect(entry.oid, &path, store, tasks, directories)?;
            }
            EntryMode::Symlink => tasks.push(Task::Symlink {
                path,
                oid: entry.oid,
            }),
            EntryMode::Gitlink => return Err(Error::UnsupportedMode(EntryMode::Gitlink)),
            mode => tasks.push(Task::File {
                path,
                oid: entry.oid,
                executable: mode == EntryMode::Executable,
            }),
        }
    }
    Ok(())
}

fn apply(
    task: &Task,
    store: &dyn ObjectStore,
    mode: CloneMode,
    direct: bool,
    stats: &mut Stats,
) -> Result<(), Error> {
    match task {
        Task::Symlink { path, oid } => {
            let link_target = PathBuf::from(OsStr::from_bytes(&store.read_blob(*oid)?));
            if fs::symlink_metadata(path).is_ok() {
                fs::remove_file(path)?;
            }
            std::os::unix::fs::symlink(link_target, path)?;
            stats.symlinks += 1;
        }
        Task::File {
            path,
            oid,
            executable,
        } => {
            let cloned = if direct {
                store.clone_blob_direct(*oid, path, mode)?
            } else {
                store.clone_blob_with(*oid, path, mode)?
            };
            let written = match cloned {
                Some((kind, length)) => {
                    match kind {
                        CloneKind::Reflink => stats.reflinks += 1,
                        CloneKind::CopyFileRange => stats.range_copies += 1,
                    }
                    length
                }
                None => {
                    let content = store.read_blob(*oid)?;
                    if direct {
                        fs::write(path, &content)?;
                    } else {
                        atomic_write_relaxed(path, &content)?;
                    }
                    stats.copies += 1;
                    content.len() as u64
                }
            };
            let permissions = if *executable { 0o755 } else { 0o644 };
            fs::set_permissions(path, fs::Permissions::from_mode(permissions))?;
            stats.files += 1;
            stats.bytes += written;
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
