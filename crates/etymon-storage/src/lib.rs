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

/// How a file range was materialised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloneKind {
    /// The filesystem shared the blocks with the source.
    Reflink,
    /// The kernel copied the bytes without a userspace buffer.
    CopyFileRange,
}

/// Which materialisation path to try.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CloneMode {
    /// Reflink, then a kernel range copy.
    #[default]
    Auto,
    /// Only a reflink; `None` when the filesystem cannot share blocks.
    Reflink,
    /// Only a kernel range copy.
    CopyFileRange,
    /// No clone; the caller writes the bytes.
    Copy,
}

/// A filesystem type that changes how a workspace is materialised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filesystem {
    /// btrfs, where a reflink is the normal copy.
    Btrfs,
    /// XFS with reflink enabled.
    Xfs,
    /// overlayfs; the upper layer decides whether a reflink works.
    Overlay,
    /// ext2, ext3 or ext4, which normally have no reflink.
    Ext4,
    /// tmpfs, which has no reflink.
    Tmpfs,
    /// ZFS.
    Zfs,
    /// F2FS.
    F2fs,
    /// Anything else, carrying the raw `statfs` type.
    Other(i64),
}

impl CloneMode {
    /// Reads `ETYMON_MATERIALIZE`, which forces one path for a benchmark.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        match std::env::var("ETYMON_MATERIALIZE").ok()?.as_str() {
            "reflink" => Some(CloneMode::Reflink),
            "copy_file_range" | "range" => Some(CloneMode::CopyFileRange),
            "copy" | "plain" => Some(CloneMode::Copy),
            _ => None,
        }
    }

    /// Chooses a path from the target filesystem before trying anything.
    ///
    /// ext4 and tmpfs cannot reflink, so skipping the ioctl saves one failed
    /// syscall per file. btrfs, XFS and overlayfs try a reflink first; anything
    /// unknown keeps the full auto fallback.
    #[must_use]
    pub fn for_filesystem(filesystem: Filesystem) -> Self {
        match filesystem {
            Filesystem::Ext4 | Filesystem::Zfs | Filesystem::F2fs => CloneMode::CopyFileRange,
            Filesystem::Tmpfs => CloneMode::Copy,
            Filesystem::Btrfs | Filesystem::Xfs | Filesystem::Overlay | Filesystem::Other(_) => {
                CloneMode::Auto
            }
        }
    }
}

impl Filesystem {
    /// Returns a short name for logs and benchmarks.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Filesystem::Btrfs => "btrfs",
            Filesystem::Xfs => "xfs",
            Filesystem::Overlay => "overlayfs",
            Filesystem::Ext4 => "ext4",
            Filesystem::Tmpfs => "tmpfs",
            Filesystem::Zfs => "zfs",
            Filesystem::F2fs => "f2fs",
            Filesystem::Other(_) => "other",
        }
    }
}

/// Returns the filesystem that holds `path`.
pub fn filesystem(path: &Path) -> io::Result<Filesystem> {
    use std::os::unix::ffi::OsStrExt;

    let path = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: `path` is a valid C string and `stats` points at writable memory.
    #[allow(unsafe_code)]
    let result = unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `statfs` succeeded and initialised the structure.
    #[allow(unsafe_code)]
    let kind = unsafe { stats.assume_init() }.f_type;
    Ok(match kind {
        0x9123_683E => Filesystem::Btrfs,
        0x5846_5342 => Filesystem::Xfs,
        0x794C_7630 => Filesystem::Overlay,
        0x0000_EF53 => Filesystem::Ext4,
        0x0102_1994 => Filesystem::Tmpfs,
        0x2FC1_2FC1 => Filesystem::Zfs,
        0xF2F5_2010 => Filesystem::F2fs,
        other => Filesystem::Other(other),
    })
}

/// Copies `length` bytes from `source` at `offset` into `path` atomically.
///
/// Tries `FICLONERANGE` first, then `copy_file_range`, then returns `None` so the
/// caller can fall back to a plain write. The destination is a temporary file
/// renamed into place, so a failed attempt leaves no partial file.
pub fn clone_file_range(
    path: &Path,
    source: &Path,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    clone_file_range_with(CloneMode::Auto, path, source, offset, length)
}

/// Copies a range using one materialisation path.
pub fn clone_file_range_with(
    mode: CloneMode,
    path: &Path,
    source: &Path,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    if mode == CloneMode::Copy {
        return Ok(None);
    }
    let source = File::open(source)?;
    clone_file_range_from_file(mode, path, &source, offset, length)
}

/// Copies a range straight into `path`, without a temporary file and rename.
///
/// Only for a target that is known to be fresh: a failed attempt can leave a
/// partial file, so callers that replace an existing file use
/// [`clone_file_range_from_file`].
pub fn clone_file_range_from_file_direct(
    mode: CloneMode,
    path: &Path,
    source: &File,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    if mode == CloneMode::Copy {
        return Ok(None);
    }
    // The fresh materialiser has already created every directory in the tree.
    match clone_into(mode, path, source, offset, length) {
        Ok(Some(kind)) => Ok(Some(kind)),
        Ok(None) => {
            let _ = fs::remove_file(path);
            Ok(None)
        }
        Err(error) => {
            let _ = fs::remove_file(path);
            Err(error)
        }
    }
}

/// Copies a range from an already open source file.
pub fn clone_file_range_from_file(
    mode: CloneMode,
    path: &Path,
    source: &File,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    if mode == CloneMode::Copy {
        return Ok(None);
    }
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "path has no parent directory")
    })?;
    fs::create_dir_all(parent)?;

    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".etymon-tmp-{}-{counter}", process::id()));
    let result = clone_into(mode, &tmp, source, offset, length);
    match result {
        Ok(Some(kind)) => {
            fs::rename(&tmp, path)?;
            Ok(Some(kind))
        }
        Ok(None) => {
            let _ = fs::remove_file(&tmp);
            Ok(None)
        }
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

fn clone_into(
    mode: CloneMode,
    tmp: &Path,
    source_file: &File,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    let target = File::create(tmp)?;
    if length == 0 {
        return Ok(Some(CloneKind::CopyFileRange));
    }

    // The kernel's `struct file_clone_range`: the destination is the
    // descriptor this ioctl is called on, so there is no `dest_fd` field, and
    // the kernel copies exactly `_IOC_SIZE(FICLONERANGE)` bytes. A wider struct
    // would leave `dest_offset` reading whatever follows it.
    #[repr(C)]
    struct FileCloneRange {
        src_fd: i64,
        src_offset: u64,
        src_length: u64,
        dest_offset: u64,
    }
    const _: () = assert!(
        std::mem::size_of::<FileCloneRange>() == (libc::FICLONERANGE as usize >> 16) & 0x3FFF
    );

    if mode == CloneMode::CopyFileRange {
        return copy_range(source_file, &target, offset, length);
    }

    // SAFETY: both descriptors are open for the duration of the call and the
    // struct matches the size the ioctl command carries.
    #[allow(unsafe_code)]
    let cloned = unsafe {
        let range = FileCloneRange {
            src_fd: i64::from(std::os::fd::AsRawFd::as_raw_fd(source_file)),
            src_offset: offset,
            src_length: length,
            dest_offset: 0,
        };
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(&target),
            libc::FICLONERANGE,
            &range,
        )
    };
    if cloned == 0 {
        target.set_len(length)?;
        return Ok(Some(CloneKind::Reflink));
    }
    let error = io::Error::last_os_error();
    if !unsupported(&error) {
        return Err(error);
    }
    if mode == CloneMode::Reflink {
        return Ok(None);
    }

    copy_range(source_file, &target, offset, length)
}

fn copy_range(
    source: &File,
    target: &File,
    offset: u64,
    length: u64,
) -> io::Result<Option<CloneKind>> {
    let mut copied = 0u64;
    while copied < length {
        let mut input = i64::try_from(offset + copied).unwrap_or(i64::MAX);
        let mut output = i64::try_from(copied).unwrap_or(i64::MAX);
        // SAFETY: both descriptors are open and the offsets point at valid
        // positions within each file.
        #[allow(unsafe_code)]
        let written = unsafe {
            libc::copy_file_range(
                std::os::fd::AsRawFd::as_raw_fd(source),
                &mut input,
                std::os::fd::AsRawFd::as_raw_fd(target),
                &mut output,
                (length - copied) as usize,
                0,
            )
        };
        if written < 0 {
            let error = io::Error::last_os_error();
            return if unsupported(&error) {
                Ok(None)
            } else {
                Err(error)
            };
        }
        if written == 0 {
            return Ok(None);
        }
        copied += written as u64;
    }
    Ok(Some(CloneKind::CopyFileRange))
}

fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EOPNOTSUPP | libc::ENOTTY | libc::EXDEV | libc::EINVAL | libc::ENOSYS)
    )
}
