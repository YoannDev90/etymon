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
mod limit;
mod peer;
mod server;
mod tls;
mod watch;

pub use client::{call, call_authenticated, ping};
pub use etymon_auth::{Authority, Error as AuthError, Policy, Principal, Scope, current_uid};
pub use etymon_lease::Leases;
pub use etymon_transport::{Claim, Holder, Request, Response, VERSION};
pub use server::{Daemon, serve, serve_with_policy};
pub use tls::{call_tls, serve_tls};
pub use watch::{Snapshot, Watcher, Watches};

/// Errors from the daemon and its protocol.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The socket failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The log refused the entry.
    #[error(transparent)]
    Log(#[from] etymon_log::Error),
    /// The replicated log refused the entry.
    #[error(transparent)]
    Raft(#[from] etymon_log::RaftError),
    /// The repository could not be opened.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// A wire message could not be encoded or decoded.
    #[error(transparent)]
    Transport(#[from] etymon_transport::Error),
    /// The authentication policy could not be loaded.
    #[error(transparent)]
    Auth(#[from] etymon_auth::Error),
    /// The audit key or cadence is invalid.
    #[error(transparent)]
    Audit(#[from] etymon_audit::Error),
    /// TLS could not be configured or completed.
    #[error(transparent)]
    Tls(#[from] rustls::Error),
    /// A TLS certificate or key is malformed.
    #[error("TLS configuration: {0}")]
    TlsConfig(String),
    /// A PEM file could not be read.
    #[error(transparent)]
    Pem(#[from] rustls::pki_types::pem::Error),
    /// The request rate limit is not a number.
    #[error("invalid ETYMON_RATE_LIMIT: {0:?}")]
    RateLimit(String),
    /// The frame limit is not a number.
    #[error("invalid ETYMON_MAX_FRAME_BYTES: {0:?}")]
    FrameLimit(String),
}
