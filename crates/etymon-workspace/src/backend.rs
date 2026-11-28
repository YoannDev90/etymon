//! Materialisation backends.
//!
//! The default is a copy into the workspace root, sharing blocks with the object
//! store through reflink or `copy_file_range` where the filesystem supports it.
//! The overlay backend keeps the tree in a shared lower directory and mounts a
//! writable upper over it, so creating a workspace does not copy the tree at all.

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
}

impl Backend {
    /// Reads the backend from `ETYMON_WORKSPACE_BACKEND`.
    ///
    /// Only `overlayfs` (or `overlay`) selects the mount backend; anything else
    /// keeps the copy default. The mount backend needs `CAP_SYS_ADMIN`, so it is
    /// never selected implicitly.
    #[must_use]
    pub fn from_env() -> Self {
        match std::env::var("ETYMON_WORKSPACE_BACKEND").as_deref() {
            Ok("overlayfs" | "overlay") => Self::Overlay,
            _ => Self::Copy,
        }
    }

    /// Returns the name used in state files and messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Copy => "copy",
            Self::Overlay => "overlayfs",
        }
    }

    /// Parses a backend name, defaulting to the copy backend.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        if name == "overlayfs" || name == "overlay" {
            Self::Overlay
        } else {
            Self::Copy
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
    use super::{Backend, lower_path};
    use etymon_core::oid::Oid;
    use etymon_repo::Repo;

    #[test]
    fn names_round_trip() {
        assert_eq!(Backend::from_name("overlayfs"), Backend::Overlay);
        assert_eq!(Backend::from_name("overlay"), Backend::Overlay);
        assert_eq!(Backend::from_name("copy"), Backend::Copy);
        assert_eq!(Backend::Overlay.as_str(), "overlayfs");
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
}
