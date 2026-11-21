//! Workspaces: working directories without worktrees.
//!
//! A workspace is a directory, a base commit and an overlay. The overlay records
//! only the paths that differ from the base, so a workspace costs one small file
//! rather than a copy of the repository state, and several workspaces can share
//! one repository without any of the bookkeeping `git worktree` needs.
//!
//! The overlay is client state. It is folded onto the base when a change is
//! sealed, so the log never carries a partial tree.

mod hex;
mod marker;
mod overlay;
mod stats;
mod workspace;

pub use marker::Marker;
pub use overlay::Overlay;
pub use stats::Stats;
pub use workspace::{Status, Workspace};

/// Errors from the workspace layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The overlay version is not supported.
    #[error("unsupported overlay version {0:?}")]
    UnsupportedOverlayVersion(String),
    /// A required header is missing.
    #[error("overlay is missing {0}")]
    MissingField(&'static str),
    /// A line of the overlay is malformed.
    #[error("malformed overlay entry {0:?}")]
    MalformedEntry(String),
    /// The stats cache version is not supported.
    #[error("unsupported stats version {0}")]
    UnsupportedStatsVersion(u8),
    /// The stats cache is malformed.
    #[error("malformed stats entry: {0}")]
    MalformedStats(String),
    /// A core encoding error.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// A repository error.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
