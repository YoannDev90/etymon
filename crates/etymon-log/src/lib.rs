//! The replicated operation log.
//!
//! The log carries only what must survive a crash and be agreed: changes, refs,
//! GC epoch refs and policy. Leases, workspaces and object writes stay out of it. Refs are a projection of the log, not files of their own.

mod entry;
mod id;
mod raft;
mod snapshot;
mod state;
mod store;

pub use entry::{Entry, Operation, Signature};
pub use id::{ChangeId, EntryId, Id128};
pub use openraft::BasicNode;
pub use raft::{MemoryNetwork, RaftCommand, RaftError, RaftNode, RaftResponse, RaftTls};
pub use snapshot::Snapshot;
pub use state::{ChangeState, State};
pub use store::Log;

/// Default maximum encoded bytes for one log entry.
pub const DEFAULT_MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;

/// Environment variable naming the maximum encoded bytes for one log entry.
pub const MAX_ENTRY_BYTES_ENV: &str = "ETYMON_MAX_LOG_ENTRY_BYTES";

/// Validates a full ref name.
///
/// The grammar is deliberately close to Git's: `refs/` followed by path
/// components that are non-empty, do not start with `.`, do not end with
/// `.lock`, and contain none of the characters that make a log line or a shell
/// script ambiguous. A central check keeps a bad name out of the log, where it
/// would otherwise produce a line no reader can parse.
pub fn validate_ref_name(name: &str) -> Result<(), Error> {
    let invalid = || Error::InvalidRefName(name.to_string());
    if name.is_empty() || name.len() > 1024 || !name.starts_with("refs/") {
        return Err(invalid());
    }
    if name.ends_with('/') || name.contains("//") || name == "@" || name.contains("..") {
        return Err(invalid());
    }
    if name.contains("@{") {
        return Err(invalid());
    }
    for character in name.chars() {
        if character.is_control()
            || matches!(
                character,
                ' ' | '~' | '^' | ':' | '?' | '*' | '[' | '\\' | '\u{7f}'
            )
        {
            return Err(invalid());
        }
    }
    for component in name.split('/') {
        if component.is_empty() || component.starts_with('.') || component.ends_with(".lock") {
            return Err(invalid());
        }
    }
    Ok(())
}

/// Validates a policy key and value.
///
/// The line grammar has no quoting, so neither side may contain whitespace or a
/// control character. Keys and values are bounded to keep one entry small.
pub fn validate_policy(key: &str, value: &str) -> Result<(), Error> {
    let invalid = || Error::InvalidPolicy(format!("{key}={value}"));
    if key.is_empty() || value.is_empty() || key.len() > 256 || value.len() > 4096 {
        return Err(invalid());
    }
    if key
        .chars()
        .chain(value.chars())
        .any(|character| character.is_whitespace() || character.is_control() || character == '=')
    {
        return Err(invalid());
    }
    Ok(())
}

/// Errors from the log.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An operation line could not be parsed.
    #[error("malformed operation: {0}")]
    MalformedOperation(String),
    /// A signature is not exactly 128 hex characters.
    #[error("malformed signature {0:?}")]
    MalformedSignature(String),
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
    /// An entry does not link to the one before it.
    #[error("broken chain at sequence {sequence}: expected {expected}, found {found}")]
    BrokenChain {
        /// Sequence of the entry whose link is wrong.
        sequence: u64,
        /// Hash of the entry before it.
        expected: etymon_core::oid::Oid,
        /// Link the entry carries.
        found: etymon_core::oid::Oid,
    },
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
    /// A checkpoint does not attest the entry immediately before it.
    #[error("audit checkpoint attests sequence {found}, expected {expected}")]
    AuditSequence {
        /// Sequence immediately before the checkpoint entry.
        expected: u64,
        /// Sequence the checkpoint names.
        found: u64,
    },
    /// A checkpoint does not link to the previous one.
    #[error("audit checkpoint at sequence {sequence} does not link to the previous checkpoint")]
    AuditChain {
        /// Sequence of the checkpoint entry.
        sequence: u64,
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
    /// A ref name is not in the canonical grammar.
    #[error("invalid ref name {0:?}")]
    InvalidRefName(String),
    /// A policy key or value is not in the canonical grammar.
    #[error("invalid policy {0:?}")]
    InvalidPolicy(String),
    /// An encoded log entry exceeds the configured limit.
    #[error("log entry is {size} bytes, over the {limit}-byte limit")]
    EntryTooLarge {
        /// Encoded entry size in bytes.
        size: u64,
        /// Configured limit in bytes.
        limit: u64,
    },
    /// A limit environment variable is not a number.
    #[error("invalid {name}: {value:?}")]
    InvalidLimit {
        /// Environment variable name.
        name: &'static str,
        /// Rejected value.
        value: String,
    },
    /// A snapshot is malformed.
    #[error("corrupt snapshot: {0}")]
    CorruptSnapshot(&'static str),
    /// A snapshot checksum does not match its body.
    #[error("snapshot checksum does not match")]
    SnapshotChecksum,
    /// A snapshot version is not supported.
    #[error("unsupported snapshot version {0}")]
    UnsupportedSnapshotVersion(u8),
    /// A snapshot is older than the local log.
    #[error("snapshot at {snapshot} is behind local state at {local}")]
    SnapshotBehind {
        /// Local sequence.
        local: u64,
        /// Snapshot sequence.
        snapshot: u64,
    },
    /// A header block is malformed.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}
