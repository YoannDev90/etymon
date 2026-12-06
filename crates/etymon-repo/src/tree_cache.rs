//! Flattened trees, cached by tree identifier.
//!
//! A tree is immutable, so a flattened form of it is immutable too. The cache is
//! recursive: a child tree whose identifier did not change is read from its own
//! file instead of being walked again, which is what makes a new commit cost the
//! changed subtrees rather than the whole repository.
//!
//! A tree summary holds only paths, blobs and modes. Source extraction stays in
//! `etymon-semantic`, keyed by blob: the two caches answer different questions and
//! neither can become stale.

use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::id::Id128;
use etymon_core::oid::{OID_LEN, Oid};
use etymon_core::tree::EntryMode;
use etymon_index::{Key, Store as ArtifactStore};

use crate::Error;
use crate::worktree::{Files, ObjectStore};

const MAGIC: &[u8] = b"etymon tree cache\n";
const VERSION: u8 = 1;

/// Flattened trees, persisted under `dir`.
#[derive(Clone, Debug)]
pub struct TreeCache {
    dir: PathBuf,
    artifacts: Option<ArtifactStore>,
}

impl TreeCache {
    /// Opens the cache, creating the directory when needed.
    ///
    /// A directory that cannot be created is not an error: reads miss and writes
    /// are dropped, and every caller falls back to walking the tree.
    pub fn open(dir: impl Into<PathBuf>) -> Result<Self, Error> {
        Self::open_with_artifacts(dir, None::<PathBuf>)
    }

    /// Opens the cache and mirrors every summary into a portable artifact store.
    pub fn open_with_artifacts(
        dir: impl Into<PathBuf>,
        artifacts: Option<impl Into<PathBuf>>,
    ) -> Result<Self, Error> {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        Ok(Self {
            dir,
            artifacts: artifacts.map(ArtifactStore::open),
        })
    }

    /// Returns the directory holding the summaries.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns one summary from the cache, or `None` for a miss.
    ///
    /// A missing local file falls back to the portable artifact store. A corrupt
    /// artifact is a miss too: the tree can always be walked again.
    #[must_use]
    pub fn get(&self, tree: Oid) -> Option<Files> {
        if let Some(files) = fs::read(self.path(tree))
            .ok()
            .and_then(|bytes| decode(&bytes))
        {
            return Some(files);
        }
        let key = artifact_key(tree)?;
        let artifact = self.artifacts.as_ref()?.get(&key).ok()?;
        decode(&artifact.bytes)
    }

    /// Stores one summary.
    pub fn put(&self, tree: Oid, files: &Files) -> Result<(), Error> {
        let path = self.path(tree);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = encode(files);
        let temporary = path.with_extension(format!("tmp-{}", Id128::now().to_hex()));
        fs::write(&temporary, &encoded)?;
        fs::rename(&temporary, &path)?;

        // The portable copy is a cache: a read-only or full artifact store must
        // not stop a tree from being flattened.
        if let Some(artifacts) = &self.artifacts
            && let Some(key) = artifact_key(tree)
        {
            let _ = artifacts.put(key, &encoded);
        }
        Ok(())
    }

    /// Returns the file one summary is stored in.
    #[must_use]
    pub fn path(&self, tree: Oid) -> PathBuf {
        let hex = tree.to_hex();
        self.dir.join(&hex[..2]).join(&hex[2..])
    }

    /// Flattens `tree`, reusing summaries for every unchanged subtree.
    ///
    /// The cache is derived and read leniently: a missing, corrupt or unwritable
    /// entry costs a tree walk, never an error for the caller.
    pub fn flatten(&self, tree: Oid, store: &dyn ObjectStore) -> Result<Files, Error> {
        if let Some(files) = self.get(tree) {
            return Ok(files);
        }
        let mut files = Files::new();
        for entry in store.read_tree(tree)?.entries() {
            if entry.mode == EntryMode::Tree {
                let child = self.flatten(entry.oid, store)?;
                for (path, value) in child {
                    let mut full = entry.name.clone();
                    if !path.is_empty() {
                        full.push(b'/');
                        full.extend_from_slice(&path);
                    }
                    files.insert(full, value);
                }
            } else {
                files.insert(entry.name.clone(), (entry.oid, entry.mode));
            }
        }
        let _ = self.put(tree, &files);
        Ok(files)
    }
}

/// The portable key of a flattened tree.
#[must_use]
pub fn artifact_key(tree: Oid) -> Option<Key> {
    Key::new("tree", tree, u32::from(VERSION)).ok()
}

fn encode(files: &Files) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.extend_from_slice(&(files.len() as u32).to_le_bytes());
    for (path, (oid, mode)) in files {
        out.extend_from_slice(&(path.len() as u32).to_le_bytes());
        out.extend_from_slice(path);
        out.extend_from_slice(oid.as_bytes());
        out.push(mode.as_byte());
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Files> {
    let rest = bytes.strip_prefix(MAGIC)?;
    let (&version, rest) = rest.split_first()?;
    if version != VERSION {
        return None;
    }
    let (count, mut rest) = take_u32(rest)?;
    let mut files = Files::new();
    for _ in 0..count {
        let (length, next) = take_u32(rest)?;
        rest = next;
        let length = usize::try_from(length).ok()?;
        let path = rest.get(..length)?;
        rest = &rest[length..];
        let oid = rest.get(..OID_LEN)?;
        rest = &rest[OID_LEN..];
        let (&mode, next) = rest.split_first()?;
        rest = next;
        let oid = Oid::from_bytes(oid.try_into().ok()?);
        let mode = EntryMode::from_byte(mode).ok()?;
        if files.insert(path.to_vec(), (oid, mode)).is_some() {
            return None;
        }
    }
    rest.is_empty().then_some(files)
}

fn take_u32(bytes: &[u8]) -> Option<(u32, &[u8])> {
    let (head, rest) = bytes.split_at_checked(4)?;
    Some((u32::from_le_bytes(head.try_into().ok()?), rest))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use etymon_core::object::Object;
    use etymon_core::oid::Oid;
    use etymon_core::tree::{EntryMode, Tree, TreeEntry};
    use tempfile::tempdir;

    use super::TreeCache;
    use crate::worktree::{Files, ObjectStore};

    fn store() -> (tempfile::TempDir, crate::Repo) {
        let dir = tempdir().expect("tempdir");
        let repo = crate::Repo::init(dir.path()).expect("init");
        (dir, repo)
    }

    fn write_tree(repo: &crate::Repo, entries: Vec<TreeEntry>) -> Oid {
        let tree = Tree::new(entries).expect("tree");
        repo.write_object(&Object::Tree(tree)).expect("write")
    }

    #[test]
    fn a_summary_round_trips_through_the_cache() {
        let (_dir, repo) = store();
        let cache = TreeCache::open(crate::Repo::metadata_dir(repo.root()).join("trees-v1"))
            .expect("cache");
        let tree = write_tree(
            &repo,
            vec![
                TreeEntry::new(EntryMode::File, "a.txt", Oid::from_bytes([1; 32])).expect("entry"),
                TreeEntry::new(EntryMode::Executable, "run.sh", Oid::from_bytes([2; 32]))
                    .expect("entry"),
            ],
        );

        let first = cache.flatten(tree, repo.objects()).expect("flatten");
        let second = cache.get(tree).expect("cached");
        assert_eq!(first, second);
        assert_eq!(
            first.get(b"a.txt".as_slice()),
            Some(&(Oid::from_bytes([1; 32]), EntryMode::File))
        );
        assert_eq!(
            first.get(b"run.sh".as_slice()),
            Some(&(Oid::from_bytes([2; 32]), EntryMode::Executable))
        );
    }

    struct Counting<'a> {
        inner: &'a dyn ObjectStore,
        reads: AtomicUsize,
    }

    impl<'a> Counting<'a> {
        fn new(inner: &'a dyn ObjectStore) -> Self {
            Self {
                inner,
                reads: AtomicUsize::new(0),
            }
        }

        fn reads(&self) -> usize {
            self.reads.load(Ordering::SeqCst)
        }
    }

    impl ObjectStore for Counting<'_> {
        fn read_tree(&self, oid: Oid) -> Result<Tree, crate::Error> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.inner.read_tree(oid)
        }

        fn write_tree(&self, tree: &Tree) -> Result<Oid, crate::Error> {
            self.inner.write_tree(tree)
        }

        fn write_blob(&self, bytes: &[u8]) -> Result<Oid, crate::Error> {
            self.inner.write_blob(bytes)
        }

        fn read_blob(&self, oid: Oid) -> Result<Vec<u8>, crate::Error> {
            self.inner.read_blob(oid)
        }
    }

    #[test]
    fn an_unchanged_child_is_not_read_again() {
        let (_dir, repo) = store();
        let cache = TreeCache::open(crate::Repo::metadata_dir(repo.root()).join("trees-v1"))
            .expect("cache");
        let child = write_tree(
            &repo,
            vec![
                TreeEntry::new(EntryMode::File, "a.txt", Oid::from_bytes([1; 32])).expect("entry"),
            ],
        );
        let first = write_tree(
            &repo,
            vec![
                TreeEntry::new(EntryMode::Tree, "src", child).expect("entry"),
                TreeEntry::new(EntryMode::File, "root", Oid::from_bytes([2; 32])).expect("entry"),
            ],
        );
        cache.flatten(first, repo.objects()).expect("first");

        let second = write_tree(
            &repo,
            vec![
                TreeEntry::new(EntryMode::Tree, "src", child).expect("entry"),
                TreeEntry::new(EntryMode::File, "root", Oid::from_bytes([3; 32])).expect("entry"),
            ],
        );
        let counting = Counting::new(repo.objects());
        cache.flatten(second, &counting).expect("second");

        assert_eq!(counting.reads(), 1, "only the new root is read");
        assert!(cache.get(child).is_some());
        assert!(cache.get(second).is_some());
        let files: Files = cache.get(second).expect("second summary");
        assert_eq!(
            files.get(b"src/a.txt".as_slice()),
            Some(&(Oid::from_bytes([1; 32]), EntryMode::File))
        );
    }

    #[test]
    fn a_corrupt_summary_is_a_miss_not_an_error() {
        let (_dir, repo) = store();
        let cache = TreeCache::open(crate::Repo::metadata_dir(repo.root()).join("trees-v1"))
            .expect("cache");
        let tree = write_tree(&repo, Vec::new());
        let path = cache.path(tree);
        fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        fs::write(&path, b"not a summary").expect("write");
        assert!(cache.get(tree).is_none());
        assert!(cache.flatten(tree, repo.objects()).is_ok());
    }

    #[test]
    fn an_empty_tree_is_cached() {
        let (_dir, repo) = store();
        let cache = TreeCache::open(crate::Repo::metadata_dir(repo.root()).join("trees-v1"))
            .expect("cache");
        let tree = write_tree(&repo, Vec::new());
        let files: BTreeMap<Vec<u8>, (Oid, EntryMode)> =
            cache.flatten(tree, repo.objects()).expect("flatten");
        assert!(files.is_empty());
        assert!(cache.get(tree).is_some());
    }
}
