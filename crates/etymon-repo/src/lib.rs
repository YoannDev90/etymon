//! Repository layout and header.
//!
//! A repository is a `.etymon` directory holding a `repo` header block and an
//! object database. The header fixes the format version and the hash algorithm
//! for the whole repository.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use etymon_core::Error as CoreError;
use etymon_core::commit::Commit;
use etymon_core::header::HeaderBlock;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_graph::{CommitGraph, CommitSource};
use etymon_odb::{BundleBatch, Error as OdbError, ObjectDb};
use etymon_refs::Head;
use etymon_storage::{LockFile, atomic_write};

pub mod commit_builder;
pub mod dag;
pub mod ignore;
pub mod index;
mod materialize;
pub mod tree_builder;
pub mod tree_cache;
pub mod worktree;

pub use commit_builder::create_commit;
pub use dag::merge_base;
pub use ignore::Ignore;
pub use index::{DirStamp, Index};
pub use materialize::{Stats, materialize, materialize_fresh, sync_tree};
pub use tree_builder::{Change, PathChanges, TreeStore, fold};
pub use tree_cache::TreeCache;
pub use worktree::{ObjectStore, diff};

/// Primary ignore file, read at the repository root.
pub const IGNORE_FILE: &str = ".etyignore";
/// Legacy ignore file, still read when the primary is absent.
pub const LEGACY_IGNORE_FILE: &str = ".etymonignore";

/// Current on-disk format version.
pub const FORMAT_VERSION: u32 = 3;

/// Hash algorithm recorded in the header.
pub const HASH_ALGORITHM: &str = "blake3";

/// Errors from the repository layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The directory is already a repository.
    #[error("a repository already exists at {0}")]
    AlreadyExists(PathBuf),
    /// The directory is not a repository.
    #[error("not a repository: {0}")]
    NotARepository(PathBuf),
    /// The path is inside a repository's metadata directory.
    #[error("{0} is a repository metadata directory; run the command from the worktree")]
    MetadataDirectory(PathBuf),
    /// A file is too large to become an object.
    #[error("cannot store {path}: object is {size} bytes, over the {limit}-byte limit")]
    ObjectTooLarge {
        /// Relative path in the worktree.
        path: String,
        /// File size in bytes.
        size: u64,
        /// Configured limit in bytes.
        limit: u64,
    },
    /// The format version is not supported.
    #[error("unsupported format version {0}")]
    UnsupportedFormat(u32),
    /// The hash algorithm is not supported.
    #[error("unsupported hash algorithm {0}")]
    UnsupportedHash(String),
    /// The header is missing a required field.
    #[error("repository header is missing {0}")]
    MissingField(&'static str),
    /// The stats cache version is not supported.
    #[error("unsupported stats version {0}")]
    UnsupportedStatsVersion(u8),
    /// The stats cache is malformed.
    #[error("malformed stats entry: {0}")]
    MalformedStats(String),
    /// A line of the ready list is malformed.
    #[error("malformed ready entry {0:?}")]
    MalformedReady(String),
    /// The object is not a tree.
    #[error("object {0} is not a tree")]
    NotATree(Oid),
    /// The object is not a commit.
    #[error("object {0} is not a commit")]
    NotACommit(Oid),
    /// The object is not a blob.
    #[error("object {0} is not a blob")]
    NotABlob(Oid),
    /// A tree entry uses a mode this version cannot materialise.
    #[error("cannot materialise mode {0:?}")]
    UnsupportedMode(etymon_core::tree::EntryMode),
    /// A path would be both a file and a directory.
    #[error("path conflict at {0:?}")]
    PathConflict(Vec<u8>),
    /// A path is not a valid relative path.
    #[error("invalid path {0:?}")]
    InvalidPath(Vec<u8>),
    /// An encoding error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// An object database error.
    #[error(transparent)]
    Odb(#[from] OdbError),
    /// A ref projection or HEAD error.
    #[error(transparent)]
    Refs(#[from] etymon_refs::Error),
    /// The commit graph could not be built.
    #[error("commit graph: {0}")]
    Graph(String),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The contents of the `repo` header block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoHeader {
    /// Format version.
    pub format: u32,
    /// Hash algorithm name.
    pub hash: String,
    /// Repository identifier, 32 hex characters.
    pub id: String,
    /// Creation time, seconds since the Unix epoch.
    pub created: i64,
    /// Keys this version does not interpret, preserved verbatim.
    pub extra: Vec<(String, String)>,
}

impl RepoHeader {
    /// Creates a header with a fresh identifier.
    #[must_use]
    pub fn new() -> Self {
        Self {
            format: FORMAT_VERSION,
            hash: HASH_ALGORITHM.to_string(),
            id: uuid::Uuid::now_v7().simple().to_string(),
            created: now_seconds(),
            extra: Vec::new(),
        }
    }

    /// Encodes the header block.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("etymon", self.format.to_string())?;
        block.push("hash", self.hash.clone())?;
        block.push("id", self.id.clone())?;
        block.push("created", self.created.to_string())?;
        for (key, value) in &self.extra {
            block.push(key.clone(), value.clone())?;
        }
        Ok(block.encode())
    }

    /// Decodes and validates a header block.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, _) = HeaderBlock::parse(bytes)?;
        let format = block
            .get("etymon")
            .ok_or(Error::MissingField("etymon"))?
            .parse::<u32>()
            .map_err(|_| Error::UnsupportedFormat(0))?;
        if !(1..=FORMAT_VERSION).contains(&format) {
            return Err(Error::UnsupportedFormat(format));
        }
        let hash = block.get("hash").ok_or(Error::MissingField("hash"))?;
        if hash != HASH_ALGORITHM {
            return Err(Error::UnsupportedHash(hash.to_string()));
        }
        let id = block.get("id").ok_or(Error::MissingField("id"))?;
        let created = block
            .get("created")
            .ok_or(Error::MissingField("created"))?
            .parse::<i64>()
            .map_err(|_| Error::MissingField("created"))?;
        let extra = block
            .entries()
            .iter()
            .filter(|(key, _)| !matches!(key.as_str(), "etymon" | "hash" | "id" | "created"))
            .cloned()
            .collect();
        Ok(Self {
            format,
            hash: hash.to_string(),
            id: id.to_string(),
            created,
            extra,
        })
    }
}

impl Default for RepoHeader {
    fn default() -> Self {
        Self::new()
    }
}

/// A change a reviewer marked ready to integrate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ready {
    /// The commit that was approved, which is what makes the mark go stale when the
    /// branch moves.
    pub commit: Oid,
    /// The branch it was on.
    pub branch: String,
    /// Whether the last attempt to integrate it stopped on a merge conflict, which is
    /// what a reviewer has to look at before anything else.
    pub blocked: bool,
    /// The actor that approved this commit, when the approval came from a person or
    /// an agent rather than from an older file with no such field. An `OWNERS.toml`
    /// rule that asks for review is satisfied by a listed owner among these.
    pub approver: Option<String>,
}

/// A shared or exclusive guard against collection.
///
/// Writers hold it shared while they build objects and append the entry that
/// names them; collection holds it exclusively. This closes the window where a
/// collector could remove an object that a commit had written but not yet named.
#[derive(Debug)]
#[must_use = "the lock is released when the guard is dropped"]
pub struct GcLock {
    _file: File,
}

/// An open repository.
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    header: RepoHeader,
    objects: ObjectDb,
    graph: Arc<Mutex<Option<Arc<CommitGraph>>>>,
}

impl Repo {
    /// Returns the `.etymon` directory for a working directory.
    #[must_use]
    pub fn metadata_dir(root: &Path) -> PathBuf {
        root.join(".etymon")
    }

    /// Creates a repository at `root`.
    pub fn init(root: &Path) -> Result<Self, Error> {
        let meta = Self::metadata_dir(root);
        // Two `init`s in one directory must not both see it absent and race to
        // create half a repository. The lock is outside `.etymon`, so it does not
        // make the metadata directory look present.
        let _lock = LockFile::acquire(root.join(".etymon.lock"))?;
        if meta.exists() {
            return Err(Error::AlreadyExists(root.to_path_buf()));
        }
        fs::create_dir_all(meta.join("objects"))?;

        let header = RepoHeader::new();
        atomic_write(&meta.join("repo"), &header.encode()?)?;
        Head::Symbolic(etymon_refs::MAIN.to_string()).write(&meta.join("HEAD"))?;

        Ok(Self {
            root: root.to_path_buf(),
            objects: ObjectDb::open_with_options(
                meta.join("objects"),
                header.format >= 2,
                header.format >= 3,
            ),
            header,
            graph: Arc::new(Mutex::new(None)),
        })
    }

    /// Finds the repository containing `start` and opens it.
    pub fn discover(start: &Path) -> Result<Self, Error> {
        let start = if start.is_absolute() {
            start.to_path_buf()
        } else {
            std::env::current_dir()?.join(start)
        };
        for dir in start.ancestors() {
            if dir
                .file_name()
                .is_some_and(|name| name == OsStr::new(".etymon"))
            {
                return Err(Error::MetadataDirectory(dir.to_path_buf()));
            }
            if Self::metadata_dir(dir).join("repo").is_file() {
                return Self::open(dir);
            }
        }
        Err(Error::NotARepository(start))
    }

    /// Opens an existing repository.
    pub fn open(root: &Path) -> Result<Self, Error> {
        let meta = Self::metadata_dir(root);
        let bytes = match fs::read(meta.join("repo")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotARepository(root.to_path_buf()));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let header = RepoHeader::decode(&bytes)?;
        Ok(Self {
            root: root.to_path_buf(),
            objects: ObjectDb::open_with_options(
                meta.join("objects"),
                header.format >= 2,
                header.format >= 3,
            ),
            header,
            graph: Arc::new(Mutex::new(None)),
        })
    }

    /// Returns the working directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the repository header.
    #[must_use]
    pub fn header(&self) -> &RepoHeader {
        &self.header
    }

    /// Rewrites the repository header in a newer format and reopens the object
    /// database with that format's storage settings.
    ///
    /// A newer format always accepts older object representations, so a caller
    /// can switch the header before rewriting the objects: a crash leaves a
    /// valid mixed repository, never a v1 header naming compressed objects.
    /// The caller must hold the collection lock exclusively.
    pub fn set_format(&mut self, format: u32) -> Result<(), Error> {
        if format < self.header.format || format > FORMAT_VERSION {
            return Err(Error::UnsupportedFormat(format));
        }
        let meta = Self::metadata_dir(&self.root);
        if format != self.header.format {
            let mut header = self.header.clone();
            header.format = format;
            atomic_write(&meta.join("repo"), &header.encode()?)?;
            self.header = header;
        }
        self.objects = ObjectDb::open_with_options(
            meta.join("objects"),
            self.header.format >= 2,
            self.header.format >= 3,
        );
        self.graph = Arc::new(Mutex::new(None));
        Ok(())
    }

    /// Returns the directory holding workspace state.
    #[must_use]
    pub fn workspaces_dir(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("workspaces")
    }

    /// Returns the directory holding portable derived artifacts.
    ///
    /// This is separate from the stat cache (`.etymon/index`) and from source
    /// history: deleting it costs a rebuild, never a commit.
    #[must_use]
    pub fn artifacts_dir(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("artifacts")
    }

    /// Path of the daemon socket.
    #[must_use]
    pub fn socket_path(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("etyemond.sock")
    }

    /// Returns the directory holding the operation log.
    #[must_use]
    pub fn log_dir(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("log")
    }

    /// Returns the directory holding entries an offline client queued.
    #[must_use]
    pub fn outbox_dir(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("outbox")
    }

    /// Path of the local symbolic `HEAD`.
    #[must_use]
    pub fn head_path(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("HEAD")
    }

    /// Returns the stat cache for the repository's own working directory.
    pub fn index_path(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("index")
    }

    /// Returns the list of changes a reviewer marked ready.
    pub fn ready_path(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("ready")
    }

    /// The changes marked ready, in the order they were approved.
    ///
    /// A missing file is an empty list. A line that does not parse is skipped: the
    /// file is a note a reviewer left for themselves, and losing the whole list over
    /// one bad line would be worse than losing the line.
    pub fn read_ready(&self) -> Result<Vec<Ready>, Error> {
        self.read_ready_with(false)
    }

    /// Reads the ready list, treating a malformed line as an error.
    ///
    /// Collection uses this: a line it cannot parse may name a commit that must
    /// survive, so skipping it would make the collector delete a live root.
    pub fn read_ready_strict(&self) -> Result<Vec<Ready>, Error> {
        self.read_ready_with(true)
    }

    fn read_ready_with(&self, strict: bool) -> Result<Vec<Ready>, Error> {
        let bytes = match fs::read(self.ready_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::Io(error)),
        };

        let mut out = Vec::new();
        for line in String::from_utf8_lossy(&bytes).lines() {
            if line.is_empty() {
                continue;
            }
            let Some(ready) = parse_ready_line(line) else {
                if strict {
                    return Err(Error::MalformedReady(line.to_string()));
                }
                continue;
            };
            out.push(ready);
        }
        Ok(out)
    }

    /// Replaces the list of changes marked ready.
    pub fn write_ready(&self, ready: &[Ready]) -> Result<(), Error> {
        let mut bytes = Vec::new();
        for entry in ready {
            bytes.extend_from_slice(entry.commit.to_hex().as_bytes());
            bytes.push(b' ');
            bytes.extend_from_slice(entry.branch.as_bytes());
            if entry.blocked {
                bytes.extend_from_slice(b" blocked");
            }
            if let Some(approver) = &entry.approver {
                bytes.push(if entry.blocked { b',' } else { b' ' });
                bytes.extend_from_slice(b"approved-by=");
                bytes.extend_from_slice(approver.as_bytes());
            }
            bytes.push(b'\n');
        }
        atomic_write(&self.ready_path(), &bytes)?;
        Ok(())
    }

    /// Returns the path of the collection guard.
    #[must_use]
    pub fn gc_lock_path(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("gc.lock")
    }

    /// Takes the collection guard shared: collection waits for this writer.
    pub fn lock_gc_shared(&self) -> Result<GcLock, Error> {
        GcLock::acquire(self.gc_lock_path(), true)
    }

    /// Takes the collection guard exclusively: no writer may run during collection.
    pub fn lock_gc_exclusive(&self) -> Result<GcLock, Error> {
        GcLock::acquire(self.gc_lock_path(), false)
    }

    /// Reads the ignore tree: `.etyignore` (or legacy `.etymonignore`) and
    /// nested ignore files, with `.gitignore` as the fallback.
    pub fn ignore(&self) -> Result<Ignore, Error> {
        Ignore::load(&self.root).map_err(Error::Io)
    }

    /// Returns the object database.
    #[must_use]
    pub fn objects(&self) -> &ObjectDb {
        &self.objects
    }

    /// Returns a commit graph that contains every `tip`, reusing the cached one.
    ///
    /// The cache is shared by clones of this handle and grows only when a tip
    /// is not already present. A commit created after the graph was built makes
    /// the next call rebuild it.
    pub fn commit_graph(&self, tips: &[Oid]) -> Result<Arc<CommitGraph>, Error> {
        let mut cache = self.graph.lock().expect("commit graph cache");
        if let Some(graph) = cache.as_ref()
            && tips.iter().all(|tip| graph.contains(*tip))
        {
            return Ok(Arc::clone(graph));
        }
        let graph = Arc::new(
            CommitGraph::build(self, tips.iter().copied())
                .map_err(|error| Error::Graph(error.to_string()))?,
        );
        *cache = Some(Arc::clone(&graph));
        Ok(graph)
    }

    /// Writes an object and returns its identifier.
    pub fn write_object(&self, object: &Object) -> Result<Oid, Error> {
        Ok(self.objects.write_object(object)?)
    }

    /// Starts a bundle that collects objects into one file.
    ///
    /// A bulk writer — an import, a repack — uses this instead of one file per
    /// object: the bundle is the shape a large repository needs to be adoptable.
    pub fn bundle_batch(&self, limit: u64) -> Result<BundleBatch, Error> {
        Ok(self.objects.bundle_batch(limit)?)
    }

    /// Returns true when the open bundle has reached its size limit.
    #[must_use]
    pub fn bundle_full(&self, batch: &BundleBatch) -> bool {
        self.objects.bundle_full(batch)
    }

    /// Returns how many objects the open bundle holds.
    #[must_use]
    pub fn bundle_objects(&self, batch: &BundleBatch) -> u64 {
        self.objects.bundle_objects(batch)
    }

    /// Returns how many of them are stored as deltas.
    #[must_use]
    pub fn bundle_deltas(&self, batch: &BundleBatch) -> u64 {
        self.objects.bundle_deltas(batch)
    }

    /// Encodes an object for a bundle without writing it.
    pub fn encode_for_bundle(
        &self,
        kind: ObjectType,
        payload: &[u8],
    ) -> Result<(Oid, Vec<u8>), Error> {
        Ok(self.objects.encode_for_bundle(kind, payload)?)
    }

    /// Appends bytes produced by [`Repo::encode_for_bundle`].
    pub fn write_bundle_stored(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        stored: &[u8],
    ) -> Result<Oid, Error> {
        Ok(self.objects.write_bundle_stored(batch, oid, kind, stored)?)
    }

    /// Appends an already-encoded object unconditionally, for a rewrite.
    pub fn bundle_put(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        stored: &[u8],
    ) -> Result<(), Error> {
        Ok(self.objects.bundle_put(batch, oid, kind, stored)?)
    }

    /// Appends an object as a delta unconditionally, for a rewrite.
    pub fn bundle_put_delta(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        base: Oid,
        candidate: &[u8],
    ) -> Result<bool, Error> {
        Ok(self
            .objects
            .bundle_put_delta(batch, oid, kind, base, candidate)?)
    }

    /// Finishes a bundle and returns what was written.
    pub fn finish_bundle(&self, batch: BundleBatch) -> Result<etymon_odb::BundleFinished, Error> {
        Ok(self.objects.finish_bundle(batch)?)
    }

    /// Reads an object, verifying it.
    pub fn read_object(&self, oid: Oid) -> Result<Object, Error> {
        Ok(self.objects.read(oid)?)
    }
}

impl GcLock {
    fn acquire(path: PathBuf, shared: bool) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        if shared {
            file.lock_shared()?;
        } else {
            file.lock()?;
        }
        Ok(Self { _file: file })
    }
}

fn parse_ready_line(line: &str) -> Option<Ready> {
    let (oid, rest) = line.split_once(' ')?;
    let commit = Oid::from_hex(oid).ok()?;
    let (branch, state) = match rest.split_once(' ') {
        Some((branch, state)) => (branch, state),
        None => (rest, ""),
    };
    if branch.is_empty() {
        return None;
    }
    let mut blocked = false;
    let mut approver = None;
    for token in state.split(',').filter(|token| !token.is_empty()) {
        match token {
            "blocked" => blocked = true,
            _ => match token.strip_prefix("approved-by=") {
                Some(actor) if valid_actor(actor) => approver = Some(actor.to_string()),
                _ => return None,
            },
        }
    }
    Some(Ready {
        commit,
        branch: branch.to_string(),
        blocked,
        approver,
    })
}

/// An actor is one token: the log's own names are `uid:1000`, a principal id or
/// `git-import`, and none of them holds a comma or a space.
fn valid_actor(actor: &str) -> bool {
    !actor.is_empty() && !actor.contains([',', ' ', '\n', '\t'])
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl CommitSource for Repo {
    type Error = Error;

    fn commit(&self, oid: Oid) -> Result<Commit, Error> {
        match self.read_object(oid)? {
            Object::Commit(commit) => Ok(commit),
            _ => Err(Error::NotACommit(oid)),
        }
    }
}
