//! Symbols, extracted from source and cached by blob.
//!
//! This crate is derived from the repository, never required by it. A file whose
//! language has no extractor, or whose parse fails, is still a file: it commits,
//! merges and checks out like any other. What the extractors buy is the ability to
//! say "this function moved" instead of "these lines changed".
//!
//! Extracts are cached by blob identifier, language and extractor version. The
//! blob hash makes a stale answer impossible: a changed file is a different key,
//! so an old entry is another entry, never a wrong one.

pub mod cache;
pub mod compare;
pub mod composition;
pub mod conflicts;
pub mod diff;
pub mod extractor;
pub mod noise;
pub mod register;
pub mod rust;
pub mod similarity;
pub mod symbol;
mod tokens;
pub mod tree;

pub use cache::Cache;
pub use compare::{Change, Symbols, compare};
pub use conflicts::{Conflict, Verdict, conflicts};
pub use diff::{DiffLine, body_diff, body_of};
pub use extractor::SemanticExtractor;
pub use noise::Noise;
pub use register::{Grammar, Readiness, Register};
pub use rust::Rust;
pub use symbol::{Call, Extract, Import, Kind, Link, Symbol};
pub use tree::{Extractor, Language, TreeSitter, for_path};

/// Errors from extraction and its cache.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The source could not be parsed.
    #[error("the source could not be parsed: {0}")]
    Parse(String),
    /// A stored extract could not be read.
    #[error("malformed extract: {0}")]
    Malformed(String),
    /// The cache could not be read or written.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A header block could not be built or read.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// The grammar register could not be read.
    #[error("malformed grammar register: {0}")]
    Register(String),
}
