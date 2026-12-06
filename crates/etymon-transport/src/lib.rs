//! Wire protocol between clients and the daemon.
//!
//! Requests and responses are header blocks followed by an optional body. A frame
//! is a decimal length, a newline, then exactly that many bytes. The wire is never
//! the log: entries are decoded and re-encoded canonically before appending.

pub mod frame;
mod protocol;

pub use protocol::{Claim, Holder, Member, Request, Response, VERSION};

/// Errors from encoding or decoding a wire message.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The peer speaks another protocol version.
    #[error("unsupported protocol version {0:?}")]
    UnsupportedVersion(String),
    /// A message could not be understood.
    #[error("malformed message: {0}")]
    Malformed(String),
    /// A header block could not be built or read.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
}
