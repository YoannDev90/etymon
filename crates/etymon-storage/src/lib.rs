//! Atomic file primitives.
//!
//! Everything that mutates a repository goes through this crate: a temporary
//! file, an `fsync`, an atomic rename, then an `fsync` of the parent directory.
//! A crash leaves either the old file or the new one, never a torn one.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Writes `bytes` to `path` atomically, creating parent directories.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    fs::create_dir_all(parent)?;

    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".etymon-tmp-{}-{counter}", process::id()));

    let result = write_and_rename(&tmp, path, bytes, parent);
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Writes `bytes` to `path` atomically, without asking the disk to keep them.
///
/// The file is whole or absent, never torn, and a reader sees one or the other.
/// What this does not promise is that the write survives a crash: that is
/// [`sync_filesystem`]'s job, once per batch instead of twice per file.
pub fn atomic_write_relaxed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    fs::create_dir_all(parent)?;

    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".etymon-tmp-{}-{counter}", process::id()));

    let result = File::create(&tmp)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Flushes everything written so far to the filesystem holding `dir`.
///
/// One syscall for a whole commit's worth of objects, where an `fsync` per file
/// costs two per object. What has to be true is not that each object is durable on
/// its own, but that all of them are before the log entry that names them.
pub fn sync_filesystem(dir: &Path) -> io::Result<()> {
    let file = File::open(dir)?;
    // SAFETY: `syncfs` takes a file descriptor and no pointer; `file` owns a valid
    // one for the duration of the call.
    #[allow(unsafe_code)]
    let result = unsafe { libc::syncfs(std::os::fd::AsRawFd::as_raw_fd(&file)) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn write_and_rename(tmp: &Path, path: &Path, bytes: &[u8], parent: &Path) -> io::Result<()> {
    let mut file = File::create(tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(tmp, path)?;
    sync_dir(parent)
}

/// Flushes a directory entry so that a rename survives a crash.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// An exclusive lock file, removed when dropped.
///
/// The file records the owning process and its start time. A lock left behind by
/// a process that died is removed on the next acquisition; a live lock, or one
/// whose owner cannot be inspected, is not stolen.
#[derive(Debug)]
pub struct LockFile {
    path: PathBuf,
    owner: String,
}

impl LockFile {
    /// Creates the lock file, recovering one left by a dead process.
    pub fn acquire(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let owner = owner_identity();
        for _ in 0..2 {
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(mut file) => {
                    file.write_all(owner.as_bytes())?;
                    return Ok(Self { path, owner });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    if !stale(&path) {
                        return Err(error);
                    }
                    fs::remove_file(&path)?;
                }
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "lock file could not be recovered",
        ))
    }

    /// Returns the lock file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockFile {
    fn drop(&mut self) {
        let ours = fs::read_to_string(&self.path)
            .map(|contents| contents.trim() == self.owner.trim())
            .unwrap_or(false);
        if ours {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// The current process id and its kernel start time.
fn owner_identity() -> String {
    let pid = process::id();
    match process_start(pid) {
        Some(start) => format!("{pid} {start}\n"),
        None => format!("{pid}\n"),
    }
}

/// Whether the lock file belongs to a process that no longer exists.
fn stale(path: &Path) -> bool {
    let Ok(contents) = fs::read_to_string(path) else {
        // An unreadable lock may belong to someone else: do not steal it.
        return false;
    };
    let mut fields = contents.split_whitespace();
    let Some(pid) = fields.next().and_then(|pid| pid.parse::<u32>().ok()) else {
        // Old lock files were empty. Nothing can own them.
        return true;
    };
    let recorded = fields.next();
    match process_start(pid) {
        Some(start) => recorded.is_some_and(|recorded| recorded != start),
        None => true,
    }
}

/// Reads field 22 (start time) from `/proc/<pid>/stat`.
fn process_start(pid: u32) -> Option<String> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is in parentheses and may contain spaces; fields start
    // after the final ')'.
    let (_, rest) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    fields.get(19).map(|field| (*field).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relaxed_write_replaces_the_file_whole() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("deep/object");

        atomic_write_relaxed(&path, b"first").expect("write");
        assert_eq!(fs::read(&path).expect("read"), b"first");

        atomic_write_relaxed(&path, b"second").expect("write");
        assert_eq!(fs::read(&path).expect("read"), b"second");

        let leftovers: Vec<_> = fs::read_dir(path.parent().expect("parent"))
            .expect("list")
            .filter_map(|entry| entry.ok())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".etymon-tmp-")
            })
            .collect();
        assert!(leftovers.is_empty(), "a temporary file was left behind");
    }

    #[test]
    fn the_filesystem_holding_a_directory_can_be_flushed() {
        // One syscall for a whole commit's objects: if the platform refused it,
        // every append would fail.
        let dir = tempfile::tempdir().expect("tempdir");
        atomic_write_relaxed(&dir.path().join("object"), b"bytes").expect("write");
        sync_filesystem(dir.path()).expect("flush");
    }
}
