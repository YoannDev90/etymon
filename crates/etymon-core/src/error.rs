use thiserror::Error;

/// Errors produced while encoding or decoding.
#[derive(Debug, Error)]
pub enum Error {
    /// The input ended before the structure did.
    #[error("unexpected end of input at byte {0}")]
    UnexpectedEof(usize),
    /// The type byte is not a known object type.
    #[error("unknown object type {0}")]
    UnknownObjectType(u8),
    /// The mode byte is not a known tree entry mode.
    #[error("unknown tree entry mode {0}")]
    UnknownMode(u8),
    /// Tree entries must be sorted by name.
    #[error("tree entries are not sorted: {0:?} before {1:?}")]
    UnsortedTree(Vec<u8>, Vec<u8>),
    /// Two tree entries share a name.
    #[error("duplicate tree entry {0:?}")]
    DuplicateEntry(Vec<u8>),
    /// A tree entry name violates the naming rules.
    #[error("invalid tree entry name {0:?}")]
    InvalidName(Vec<u8>),
    /// A required header is absent.
    #[error("missing required header {0}")]
    MissingHeader(&'static str),
    /// A header appears where at most one is allowed.
    #[error("duplicate header {0}")]
    DuplicateHeader(String),
    /// A header key violates the grammar.
    #[error("invalid header key {0:?}")]
    InvalidHeaderKey(String),
    /// A header line has no `key: value` separator.
    #[error("malformed header line {0:?}")]
    MalformedHeader(String),
    /// A line ends with a carriage return.
    #[error("carriage return is not allowed")]
    CarriageReturn,
    /// A hex string is not a valid object ID.
    #[error("invalid hex object ID")]
    InvalidOid,
    /// An identity line does not match `Name <email> <time> <tz>`.
    #[error("invalid identity {0:?}")]
    InvalidIdentity(String),
    /// A 128-bit identifier is not 32 lowercase hex characters.
    #[error("{0} is not a 128-bit identifier")]
    InvalidId(String),
    /// A varint uses more bytes than needed.
    #[error("non-canonical varint")]
    NonCanonicalVarint,
    /// A value does not fit its field.
    #[error("value out of range")]
    OutOfRange,
    /// A declared length exceeds a documented limit.
    #[error("limit exceeded: {0}")]
    LimitExceeded(&'static str),
    /// A declared length does not match the input.
    #[error("declared length {declared} does not match {actual} bytes")]
    LengthMismatch {
        /// Length written in the object header.
        declared: u64,
        /// Length actually present.
        actual: usize,
    },
}
