//! Extracts, kept by language and blob.
//!
//! The key is the language plus the blob identifier, so an entry can never be
//! stale and the same bytes read by two grammars do not collide. Invalidation is
//! not a policy to get right, it is the absence of a possibility.
//!
//! A cache opened with an artifact root writes the same extract into the
//! portable store as well. The local file remains the fast path; the artifact is
//! what `etymon index publish` can share with another clone or agent.

use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::oid::Oid;
use etymon_index::{Key, Store as ArtifactStore};

use crate::{Error, Extract};

/// A directory of extracts, one file per blob.
#[derive(Clone, Debug)]
pub struct Cache {
    dir: PathBuf,
    artifacts: Option<ArtifactStore>,
}

impl Cache {
    /// Opens the cache in `dir`, creating it when needed.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::open_with_artifacts(dir, None::<PathBuf>)
    }

    /// Opens the cache and mirrors every extract into a portable artifact store.
    pub fn open_with_artifacts(
        dir: impl Into<PathBuf>,
        artifacts: Option<impl Into<PathBuf>>,
    ) -> Result<Self, Error> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self {
            dir,
            artifacts: artifacts.map(ArtifactStore::open),
        })
    }

    /// Returns the extract of a blob in one language, if it was already computed.
    ///
    /// A missing local file falls back to the portable artifact store. A
    /// corrupt artifact is a cache miss too: the repository still works without
    /// it, and the next extraction writes a fresh one.
    #[must_use]
    pub fn get(&self, blob: Oid, language: &str, version: u32) -> Option<Extract> {
        if let Some(extract) = self.get_local(blob, language, version) {
            return Some(extract);
        }

        let key = artifact_key(blob, language, version)?;
        let artifact = self.artifacts.as_ref()?.get(&key).ok()?;
        let extract = Extract::decode(&artifact.bytes).ok()?;
        (extract.language == language).then_some(extract)
    }

    fn get_local(&self, blob: Oid, language: &str, version: u32) -> Option<Extract> {
        let bytes = fs::read(self.path(blob, language, version)).ok()?;
        Extract::decode(&bytes).ok()
    }

    /// Stores the extract of a blob.
    pub fn put(&self, blob: Oid, version: u32, extract: &Extract) -> Result<(), Error> {
        let path = self.path(blob, &extract.language, version);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = extract.encode()?;
        let temporary = path.with_extension("tmp");
        fs::write(&temporary, &encoded)?;
        fs::rename(&temporary, &path)?;

        // The portable copy is a cache too: a read-only or full artifact store
        // must not stop extraction from answering.
        if let Some(artifacts) = &self.artifacts
            && let Some(key) = artifact_key(blob, &extract.language, version)
        {
            let _ = artifacts.put(key, &encoded);
        }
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

    /// Returns the portable store, when this cache mirrors into one.
    #[must_use]
    pub fn artifacts(&self) -> Option<&ArtifactStore> {
        self.artifacts.as_ref()
    }
}

/// The portable key of an extract.
#[must_use]
pub fn artifact_key(blob: Oid, language: &str, version: u32) -> Option<Key> {
    Key::new(format!("semantic-{language}"), blob, version).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract() -> Extract {
        Extract {
            language: "rust".to_string(),
            symbols: Vec::new(),
            links: Vec::new(),
            imports: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn artifact_path(root: &Path, blob: Oid) -> PathBuf {
        let hex = blob.to_hex();
        root.join("semantic-rust")
            .join("v2")
            .join(&hex[..2])
            .join(&hex[2..])
    }

    #[test]
    fn a_missing_local_file_falls_back_to_the_artifact_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let artifacts = dir.path().join("artifacts");
        let cache =
            Cache::open_with_artifacts(dir.path().join("local"), Some(&artifacts)).expect("cache");
        let blob = Oid::from_bytes([7; 32]);

        cache.put(blob, 2, &extract()).expect("put");
        fs::remove_file(cache.path(blob, "rust", 2)).expect("remove local");

        let found = cache.get(blob, "rust", 2).expect("artifact fallback");
        assert_eq!(found.language, "rust");
    }

    #[test]
    fn a_corrupt_artifact_is_a_cache_miss() {
        let dir = tempfile::tempdir().expect("tempdir");
        let artifacts = dir.path().join("artifacts");
        let cache =
            Cache::open_with_artifacts(dir.path().join("local"), Some(&artifacts)).expect("cache");
        let blob = Oid::from_bytes([9; 32]);

        cache.put(blob, 2, &extract()).expect("put");
        fs::remove_file(cache.path(blob, "rust", 2)).expect("remove local");
        fs::write(artifact_path(&artifacts, blob), b"not an artifact").expect("corrupt");

        assert!(cache.get(blob, "rust", 2).is_none());
    }
}
