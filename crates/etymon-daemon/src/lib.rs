//! The repository daemon.
//!
//! Objects are content addressed and immutable, so any process can write them.
//! The log is the only shared mutable state, and this crate makes it have exactly
//! one writer: a client computes objects locally, then sends the entry it wants
//! appended. The daemon assigns the sequence number, applies the entry, and
//! refuses anything that would advance a ref someone holds a lease on.
//!
//! Without a daemon the repository still works: the client appends directly, as
//! it always did. The daemon is what makes dozens of agents safe, not what makes
//! one work.

mod client;
mod frame;
mod lease;
mod protocol;
mod server;
mod watch;

pub use client::call;
pub use lease::Leases;
pub use protocol::{Holder, Request, Response, VERSION};
pub use server::{Daemon, serve};
pub use watch::{Snapshot, Watcher, Watches};

/// Errors from the daemon and its protocol.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The peer speaks another protocol version.
    #[error("unsupported protocol version {0:?}")]
    UnsupportedVersion(String),
    /// A message could not be understood.
    #[error("malformed message: {0}")]
    Malformed(String),
    /// The socket failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The log refused the entry.
    #[error(transparent)]
    Log(#[from] etymon_log::Error),
    /// The repository could not be opened.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// A header block could not be built or read.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
}
