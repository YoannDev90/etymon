//! Repository layout and header.
//!
//! A repository is a `.etymon` directory holding a `repo` header block and an
//! object database. The header fixes the format version and the hash algorithm
//! for the whole repository.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use etymon_core::Error as CoreError;
use etymon_core::header::HeaderBlock;
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_odb::{Error as OdbError, ObjectDb};
use etymon_refs::Head;
use etymon_storage::{LockFile, atomic_write};

pub mod commit_builder;
pub mod dag;
pub mod index;
mod materialize;
pub mod tree_builder;
pub mod worktree;

pub use commit_builder::create_commit;
pub use dag::merge_base;
pub use index::{DirStamp, Index};
pub use materialize::{Stats, materialize, sync_tree};
pub use tree_builder::{Change, PathChanges, TreeStore, fold};
pub use worktree::{ObjectStore, diff};

/// Current on-disk format version.
pub const FORMAT_VERSION: u32 = 1;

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
        if format != FORMAT_VERSION {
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
}

/// An open repository.
#[derive(Clone, Debug)]
pub struct Repo {
    root: PathBuf,
    header: RepoHeader,
    objects: ObjectDb,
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
            objects: ObjectDb::open(meta.join("objects")),
            header,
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
        Ok(Self {
            root: root.to_path_buf(),
            header: RepoHeader::decode(&bytes)?,
            objects: ObjectDb::open(meta.join("objects")),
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

    /// Returns the directory holding workspace state.
    #[must_use]
    pub fn workspaces_dir(&self) -> PathBuf {
        Self::metadata_dir(&self.root).join("workspaces")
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
        let bytes = match fs::read(self.ready_path()) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::Io(error)),
        };

        let mut out = Vec::new();
        for line in String::from_utf8_lossy(&bytes).lines() {
            let Some((oid, rest)) = line.split_once(' ') else {
                continue;
            };
            let Ok(commit) = Oid::from_hex(oid) else {
                continue;
            };
            let (branch, state) = match rest.split_once(' ') {
                Some((branch, state)) => (branch, state),
                None => (rest, ""),
            };
            if branch.is_empty() {
                continue;
            }
            out.push(Ready {
                commit,
                branch: branch.to_string(),
                blocked: state == "blocked",
            });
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
            bytes.push(b'\n');
        }
        atomic_write(&self.ready_path(), &bytes)?;
        Ok(())
    }

    /// Returns the object database.
    #[must_use]
    pub fn objects(&self) -> &ObjectDb {
        &self.objects
    }

    /// Writes an object and returns its identifier.
    pub fn write_object(&self, object: &Object) -> Result<Oid, Error> {
        Ok(self.objects.write_object(object)?)
    }

    /// Reads an object, verifying it.
    pub fn read_object(&self, oid: Oid) -> Result<Object, Error> {
        Ok(self.objects.read(oid)?)
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
