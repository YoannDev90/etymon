//! Extracts, kept by language and blob.
//!
//! The key is the language plus the blob identifier, so an entry can never be
//! stale and the same bytes read by two grammars do not collide. Invalidation is
//! not a policy to get right, it is the absence of a possibility.

use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::oid::Oid;

use crate::{Error, Extract};

/// A directory of extracts, one file per blob.
#[derive(Clone, Debug)]
pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    /// Opens the cache in `dir`, creating it when needed.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    /// Returns the extract of a blob in one language, if it was already computed.
    #[must_use]
    pub fn get(&self, blob: Oid, language: &str, version: u32) -> Option<Extract> {
        let bytes = fs::read(self.path(blob, language, version)).ok()?;
        Extract::decode(&bytes).ok()
    }

    /// Stores the extract of a blob.
    pub fn put(&self, blob: Oid, version: u32, extract: &Extract) -> Result<(), Error> {
        let path = self.path(blob, &extract.language, version);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, extract.encode()?)?;
        fs::rename(&temporary, &path)?;
        Ok(())
    }

    /// Returns the file an extract would be stored in.
    #[must_use]
    pub fn path(&self, blob: Oid, language: &str, version: u32) -> PathBuf {
        let hex = blob.to_hex();
        self.dir
            .join(format!("{language}-v{version}"))
            .join(&hex[..2])
            .join(&hex[2..])
    }

    /// Returns the directory holding the extracts.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}
