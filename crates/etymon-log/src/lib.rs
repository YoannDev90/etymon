//! The replicated operation log.
//!
//! The log carries only what must survive a crash and be agreed: changes, refs
//! and, later, GC epochs and policy. Leases, workspaces and object writes stay
//! out of it. Refs are a projection of the log, not files of their own.

mod entry;
mod id;
mod state;
mod store;

pub use entry::{Entry, Operation};
pub use id::{ChangeId, EntryId, Id128};
pub use state::{ChangeState, State};
pub use store::Log;

/// Errors from the log.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A 128-bit identifier is not 32 lowercase hex characters.
    #[error("{0} is not a 128-bit identifier")]
    InvalidId(String),
    /// An operation line could not be parsed.
    #[error("malformed operation: {0}")]
    MalformedOperation(String),
    /// An operation name is not understood.
    #[error("unknown operation {0}")]
    UnknownOperation(String),
    /// An entry carries no operation.
    #[error("log entry carries no operation")]
    EmptyEntry,
    /// An entry version is not supported.
    #[error("unsupported log entry version {0:?}")]
    UnsupportedEntryVersion(String),
    /// A required header is missing or malformed.
    #[error("log entry is missing {0}")]
    MissingField(&'static str),
    /// An entry skipped a sequence number.
    #[error("sequence gap: expected {expected}, found {found}")]
    SequenceGap {
        /// Next expected sequence.
        expected: u64,
        /// Sequence found in the entry.
        found: u64,
    },
    /// An entry comes from an older leader epoch.
    #[error("epoch regression: previous {previous}, found {found}")]
    EpochRegression {
        /// Current epoch.
        previous: u64,
        /// Epoch of the entry.
        found: u64,
    },
    /// A change was created twice.
    #[error("change {0} already exists")]
    DuplicateChange(ChangeId),
    /// A change was sealed before being created.
    #[error("change {0} does not exist")]
    UnknownChange(ChangeId),
    /// A change was sealed twice.
    #[error("change {0} is already sealed")]
    AlreadySealed(ChangeId),
    /// A ref update did not match the current value.
    #[error("ref {name} is at {found}, not {expected}")]
    RefMismatch {
        /// Ref name.
        name: String,
        /// Value the entry expected.
        expected: etymon_core::oid::Oid,
        /// Current value.
        found: etymon_core::oid::Oid,
    },
    /// A header block is malformed.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
