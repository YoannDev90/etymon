//! Materialisation backends.
//!
//! The default is a copy into the workspace root, sharing blocks with the object
//! store through reflink or `copy_file_range` where the filesystem supports it.
//! The overlay backend keeps the tree in a shared lower directory and mounts a
//! writable upper over it, so creating a workspace does not copy the tree at all.
//! The btrfs backend materialises the base once as a subvolume and snapshots it
//! into the workspace root, so creation costs one snapshot call whatever the
//! tree weighs.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use etymon_core::id::Id128;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_repo::{Repo, materialize_fresh};

use crate::Error;

/// How a workspace gets its files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Backend {
    /// Copy the base tree into the workspace directory.
    #[default]
    Copy,
    /// Mount an overlayfs union over a shared lower tree.
    Overlay,
    /// Snapshot a shared base subvolume into the workspace directory.
    Btrfs,
}

impl Backend {
    /// Reads the backend from `ETYMON_WORKSPACE_BACKEND`.
    ///
    /// Only `overlayfs` (or `overlay`) and `btrfs` select a mount backend;
    /// anything else keeps the copy default. Both need more than a plain
    /// filesystem — `CAP_SYS_ADMIN` for the mount, a btrfs volume for the
    /// snapshot — so neither is ever selected implicitly.
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("ETYMON_WORKSPACE_BACKEND").as_deref() {
            Ok("overlayfs" | "overlay") => Self::Overlay,
            Ok("btrfs") => Self::Btrfs,
            _ => Self::Copy,
        }
    }

    /// Returns the name used in state files and messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Overlay => "overlayfs",
            Self::Btrfs => "btrfs",
        }
    }

    /// Parses a backend name, defaulting to the copy backend.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        match name {
            "overlayfs" | "overlay" => Self::Overlay,
            "btrfs" => Self::Btrfs,
            _ => Self::Copy,
        }
    }
}

/// The directories an overlay workspace mounts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayMount {
    /// Mount point: the workspace root.
    pub root: PathBuf,
    /// Shared read-only base tree.
    pub lower: PathBuf,
    /// Per-workspace writable directory.
    pub upper: PathBuf,
    /// Per-workspace overlay work directory.
    pub work: PathBuf,
}

impl OverlayMount {
    /// Builds the paths for a workspace without mounting anything.
    #[must_use]
    pub fn new(root: PathBuf, lower: PathBuf, upper: PathBuf, work: PathBuf) -> Self {
        Self {
            root,
            lower,
            upper,
            work,
        }
    }

    /// Mounts the overlay at `root`.
    pub fn mount(&self) -> Result<(), Error> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(&self.upper)?;
        fs::create_dir_all(&self.work)?;
        let options = format!(
            "lowerdir={},upperdir={},workdir={}",
            self.lower.display(),
            self.upper.display(),
            self.work.display()
        );
        let status = Command::new("mount")
            .args(["-t", "overlay", "overlay", "-o", &options])
            .arg(&self.root)
            .status()
            .map_err(|error| Error::Overlay(format!("mount overlay: {error}")))?;
        if !status.success() {
            return Err(Error::Overlay(format!(
                "mount overlay on {} failed with {status}",
                self.root.display()
            )));
        }
        Ok(())
    }

    /// Unmounts `root`. An already unmounted root is not an error.
    pub fn unmount(&self) -> Result<(), Error> {
        if !is_mount(&self.root)? {
            return Ok(());
        }
        // Lazy unmount is deliberate: `workspace remove` can run while an agent
        // still has the workspace as its working directory, and the upper must
        // not keep the removal from finishing.
        let status = Command::new("umount")
            .args(["-l"])
            .arg(&self.root)
            .status()
            .map_err(|error| Error::Overlay(format!("umount overlay: {error}")))?;
        if !status.success() {
            return Err(Error::Overlay(format!(
                "umount -l {} failed with {status}",
                self.root.display()
            )));
        }
        Ok(())
    }
}

/// Returns the shared lower directory for `base` under a repository.
#[must_use]
pub fn lower_path(repo: &Repo, base: Oid) -> PathBuf {
    repo.workspaces_dir().join("lower").join(base.to_hex())
}

/// Makes sure the shared lower tree for `base` exists, materialising it once.
pub fn ensure_lower(repo: &Repo, base: Oid) -> Result<PathBuf, Error> {
    let lower = lower_path(repo, base);
    if lower.is_dir() {
        return Ok(lower);
    }
    fs::create_dir_all(lower.parent().expect("lower parent"))?;
    let temporary = lower
        .parent()
        .expect("lower parent")
        .join(format!(".building-{}", Id128::now().to_hex()));
    let tree = if base == Oid::ZERO {
        None
    } else {
        match repo.read_object(base)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => return Err(Error::Repo(etymon_repo::Error::NotACommit(base))),
        }
    };
    let result = (|| {
        fs::create_dir_all(&temporary)?;
        if let Some(tree) = tree {
            materialize_fresh(tree, &temporary, repo.objects())?;
        }
        match fs::rename(&temporary, &lower) {
            Ok(()) => Ok(lower.clone()),
            Err(error) if lower.is_dir() => {
                let _ = fs::remove_dir_all(&temporary);
                let _ = error;
                Ok(lower.clone())
            }
            Err(error) => Err(Error::Io(error)),
        }
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temporary);
    }
    result
}

/// Returns the shared btrfs base subvolume for `base` under a repository.
#[must_use]
pub fn btrfs_base_path(repo: &Repo, base: Oid) -> PathBuf {
    repo.workspaces_dir().join("btrfs").join(base.to_hex())
}

/// Makes sure the shared base subvolume for `base` exists, materialising it once.
///
/// The base is a subvolume so that a workspace can be a snapshot of it: the
/// tree is read once, in batches, and every workspace after the first is one
/// snapshot call. It is built under a temporary name and renamed into place, so
/// a crashed run leaves either no base or a complete one.
pub fn ensure_btrfs_base(repo: &Repo, base: Oid) -> Result<PathBuf, Error> {
    let target = btrfs_base_path(repo, base);
    if target.is_dir() {
        return Ok(target);
    }
    let parent = target.parent().expect("btrfs base parent");
    fs::create_dir_all(parent)?;
    let temporary = parent.join(format!(".building-{}", Id128::now().to_hex()));
    let tree = if base == Oid::ZERO {
        None
    } else {
        match repo.read_object(base)? {
            Object::Commit(commit) => Some(commit.tree),
            _ => return Err(Error::Repo(etymon_repo::Error::NotACommit(base))),
        }
    };
    let result = (|| {
        let name = temporary.to_string_lossy().into_owned();
        btrfs(&["subvolume", "create", &name])?;
        if let Some(tree) = tree {
            materialize_fresh(tree, &temporary, repo.objects())?;
        }
        match fs::rename(&temporary, &target) {
            Ok(()) => Ok(target.clone()),
            Err(error) if target.is_dir() => {
                // Another checkout won the race and built the same base.
                let _ = fs::remove_dir_all(&temporary);
                let _ = error;
                Ok(target.clone())
            }
            Err(error) => Err(Error::Io(error)),
        }
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&temporary);
    }
    result
}

/// Snapshots the shared base subvolume `base` onto `root`, which becomes the
/// workspace directory.
///
/// `root` must be absent or an empty directory: btrfs creates a snapshot
/// inside an existing directory rather than replacing it, so an empty target
/// is removed first and a non-empty one is an error. The snapshot shares every
/// extent with the base until a write, which is what keeps a mutation in one
/// workspace away from the base, the object store and every other workspace.
pub fn snapshot_btrfs(base: &Path, root: &Path) -> Result<(), Error> {
    prepare_btrfs_target(root)?;
    let source = base.to_string_lossy().into_owned();
    let target = root.to_string_lossy().into_owned();
    btrfs(&["subvolume", "snapshot", &source, &target])
}

/// Makes `root` usable as a snapshot target: its parents exist and it is
/// either absent or an empty directory, which is then removed.
///
/// Calling it twice in a row is harmless, so a caller can prepare the target
/// before the expensive part and let `snapshot_btrfs` prepare it again.
pub fn prepare_btrfs_target(root: &Path) -> Result<(), Error> {
    if let Some(parent) = root.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::read_dir(root) {
        Ok(mut entries) => {
            if entries.next().is_some() {
                return Err(Error::Btrfs(format!("{} is not empty", root.display())));
            }
            fs::remove_dir(root)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }
    Ok(())
}

/// Runs `btrfs` with `arguments`, failing with its stderr when it does.
fn btrfs(arguments: &[&str]) -> Result<(), Error> {
    let output = Command::new("btrfs")
        .args(arguments)
        .output()
        .map_err(|error| Error::Btrfs(format!("run btrfs: {error}")))?;
    if !output.status.success() {
        return Err(Error::Btrfs(format!(
            "btrfs {} failed with {}: {}",
            arguments.join(" "),
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

fn is_mount(path: &Path) -> Result<bool, Error> {
    let mounts = fs::read_to_string("/proc/self/mountinfo")
        .map_err(|error| Error::Overlay(format!("read mountinfo: {error}")))?;
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    Ok(mounts.lines().any(|line| {
        line.split_whitespace()
            .nth(4)
            .is_some_and(|mount| Path::new(mount) == target)
    }))
}

#[cfg(test)]
mod tests {
    use super::{Backend, btrfs_base_path, lower_path};
    use etymon_core::oid::Oid;
    use etymon_repo::Repo;

    #[test]
    fn names_round_trip() {
        assert_eq!(Backend::from_name("overlayfs"), Backend::Overlay);
        assert_eq!(Backend::from_name("overlay"), Backend::Overlay);
        assert_eq!(Backend::from_name("btrfs"), Backend::Btrfs);
        assert_eq!(Backend::from_name("copy"), Backend::Copy);
        assert_eq!(Backend::Overlay.as_str(), "overlayfs");
        assert_eq!(Backend::Btrfs.as_str(), "btrfs");
        assert_eq!(Backend::Copy.as_str(), "copy");
    }

    #[test]
    fn lower_path_is_keyed_by_the_commit() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let a = lower_path(&repo, Oid::from_bytes([1; 32]));
        let b = lower_path(&repo, Oid::from_bytes([2; 32]));
        assert_ne!(a, b);
        assert!(a.starts_with(repo.workspaces_dir().join("lower")));
    }

    #[test]
    fn btrfs_base_path_is_keyed_by_the_commit_and_apart_from_lowers() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let a = btrfs_base_path(&repo, Oid::from_bytes([1; 32]));
        let b = btrfs_base_path(&repo, Oid::from_bytes([2; 32]));
        assert_ne!(a, b);
        assert!(a.starts_with(repo.workspaces_dir().join("btrfs")));
        assert_ne!(a, lower_path(&repo, Oid::from_bytes([1; 32])));
    }
}
