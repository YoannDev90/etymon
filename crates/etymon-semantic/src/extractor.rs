//! The one trait the rest of the system knows about.
//!
//! Extraction is derived and optional: a file whose language has no extractor, or
//! whose parse fails, is simply a file. Nothing in the version control depends on
//! this working.

use std::path::Path;

use crate::{Error, Extract};

/// Reads symbols out of source.
pub trait SemanticExtractor {
    /// Language name, written into the cache.
    fn language(&self) -> &'static str;

    /// Extractor version, so a parser upgrade cannot reuse an old answer.
    ///
    /// Bump this when an extractor or a grammar query changes the shape of what
    /// it returns.
    fn version(&self) -> u32 {
        1
    }

    /// Whether this extractor claims a path.
    fn supports(&self, path: &Path) -> bool;

    /// Extracts the symbols of one blob.
    fn extract(&self, source: &[u8]) -> Result<Extract, Error>;
}
