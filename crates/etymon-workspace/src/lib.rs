//! Workspaces: working directories without worktrees.
//!
//! A workspace is a directory, a base commit and an overlay. The overlay records
//! only the paths that differ from the base, so a workspace costs one small file
//! rather than a copy of the repository state, and several workspaces can share
//! one repository without any of the bookkeeping `git worktree` needs.
//!
//! The overlay is client state. It is folded onto the base when a change is
//! sealed, so the log never carries a partial tree.

mod backend;
mod hex;
mod marker;
mod overlay;
mod workspace;

pub use backend::{
    Backend, OverlayMount, btrfs_base_path, ensure_btrfs_base, ensure_lower, lower_path,
    prepare_btrfs_target, snapshot_btrfs,
};
pub use etymon_repo::Index as Stats;
pub use marker::Marker;
pub use overlay::Overlay;
pub use workspace::{
    DEFAULT_MAX, DEFAULT_TTL, Info, Status, Workspace, agent_from_env, enforce_limit, list,
    max_from_env, prune_lowers, remove, tokens_of, ttl_from_env,
};

/// Errors from the workspace layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The overlay version is not supported.
    #[error("unsupported overlay version {0:?}")]
    UnsupportedOverlayVersion(String),
    /// An overlay mount or unmount failed.
    #[error("overlayfs: {0}")]
    Overlay(String),
    /// A btrfs subvolume operation failed.
    #[error("btrfs: {0}")]
    Btrfs(String),
    /// A required header is missing.
    #[error("overlay is missing {0}")]
    MissingField(&'static str),
    /// A line of the overlay is malformed.
    #[error("malformed overlay entry {0:?}")]
    MalformedEntry(String),
    /// A core encoding error.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// A repository error.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The workspace does not exist.
    #[error("unknown workspace {0}")]
    UnknownWorkspace(etymon_core::id::Id128),
    /// An active workspace was not removed without force.
    #[error("workspace {0} is active; pass --force to remove it")]
    ActiveWorkspace(etymon_core::id::Id128),
    /// The agent already has the maximum number of workspaces.
    #[error("agent {agent} already has {max} workspaces")]
    TooManyWorkspaces {
        /// Agent name.
        agent: String,
        /// Configured maximum.
        max: usize,
    },
}
