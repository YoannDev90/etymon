//! Object database.
//!
//! One file per object under a two-hex-character fanout directory. Every read is
//! verified against the identifier it was requested by, so a damaged file is an
//! error and never silent corruption.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use etymon_core::error::Error as CoreError;
use etymon_core::hash::{decode_object, encode_object, hash_payload};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::varint;
use etymon_storage::atomic_write_relaxed;

mod bundle;
mod chunking;
mod compression;
mod delta;

pub use delta::Base as DeltaBase;

/// Maximum bytes a trained dictionary may contain.
pub const MAX_DICTIONARY_SIZE: usize = 128 * 1024;

/// Default maximum payload bytes for one object.
pub const DEFAULT_MAX_OBJECT_BYTES: usize = 1024 * 1024 * 1024;

/// A blob at least this large is stored as a manifest of chunks.
///
/// A rewrite must leave such a blob whole: its entry is a manifest, and a delta
/// against a manifest would hide the chunks the collector follows.
pub const CHUNK_THRESHOLD: usize = chunking::THRESHOLD;

/// Environment variable naming the maximum payload bytes for one object.
pub const MAX_OBJECT_BYTES_ENV: &str = "ETYMON_MAX_OBJECT_BYTES";

/// Environment variable naming the maximum stored bytes in this object store.
pub const MAX_STORE_BYTES_ENV: &str = "ETYMON_MAX_STORE_BYTES";

/// Derived byte counter kept beside the object directory.
const STORE_BYTES: &str = "store-bytes";

/// Errors from the object database.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The object is not in the database.
    #[error("object {0} not found")]
    NotFound(Oid),
    /// The stored bytes could not be read as an object.
    #[error("object {oid} is corrupt: {source}")]
    Corrupt {
        /// Identifier the object was requested by.
        oid: Oid,
        /// Underlying decode error.
        source: CoreError,
    },
    /// The stored bytes hash to a different identifier.
    #[error("object {0} does not match its identifier")]
    Mismatch(Oid),
    /// The payload is not in canonical form.
    #[error("refusing to store a non-canonical {kind:?} object")]
    NonCanonical {
        /// Type of the rejected object.
        kind: ObjectType,
    },
    /// The object is not a blob.
    #[error("object {0} is not a blob")]
    NotABlob(Oid),
    /// A compressed object has no contiguous payload span.
    #[error("object {0} is compressed; it has no payload span")]
    Compressed(Oid),
    /// A bundled object has no payload span of its own.
    #[error("object {0} is in a bundle; it has no payload span")]
    Bundled(Oid),
    /// A chunked object has no contiguous payload span.
    #[error("object {0} is chunked; it has no payload span")]
    Chunked(Oid),
    /// A compressed object frame is malformed.
    #[error("object {oid} has a corrupt compression frame: {message}")]
    Compression {
        /// Identifier the object was requested by.
        oid: Oid,
        /// Detail from the frame decoder.
        message: String,
    },
    /// A bundle or its index is malformed.
    #[error("bundle: {message}")]
    BundleFormat {
        /// What is wrong with the bundle.
        message: String,
    },
    /// A chunk manifest is malformed or a chunk is missing or wrong.
    #[error("object {oid} has a corrupt chunk manifest: {message}")]
    Chunking {
        /// Identifier the object was requested by.
        oid: Oid,
        /// Detail from the manifest or chunk reader.
        message: String,
    },
    /// A dictionary could not be trained.
    #[error("cannot train a dictionary: {0}")]
    Dictionary(String),
    /// An object exceeds the configured payload limit.
    #[error("object is {size} bytes, over the {limit}-byte limit")]
    ObjectTooLarge {
        /// Payload size in bytes.
        size: u64,
        /// Configured limit in bytes.
        limit: u64,
    },
    /// The object store exceeds its configured size limit.
    #[error("object store would be {size} bytes, over the {limit}-byte limit")]
    StoreTooLarge {
        /// Size after the write in bytes.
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
    /// An encoding error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Returns the configured maximum object payload size.
pub fn object_limit() -> Result<u64, Error> {
    Ok(max_bytes(MAX_OBJECT_BYTES_ENV)?.unwrap_or(DEFAULT_MAX_OBJECT_BYTES as u64))
}

fn max_bytes(name: &'static str) -> Result<Option<u64>, Error> {
    match std::env::var(name) {
        Ok(value) => value
            .parse::<u64>()
            .map(Some)
            .map_err(|_| Error::InvalidLimit { name, value }),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(value)) => Err(Error::InvalidLimit {
            name,
            value: value.to_string_lossy().into_owned(),
        }),
    }
}

type Dictionaries = Arc<HashMap<u32, Arc<[u8]>>>;

/// A content-addressed object database rooted at a directory.
#[derive(Clone, Debug)]
pub struct ObjectDb {
    root: PathBuf,
    compression: bool,
    chunking: bool,
    dictionary: Option<Arc<[u8]>>,
    dictionaries: Dictionaries,
    bundles: Arc<Mutex<Option<Arc<Bundles>>>>,
    readers: Arc<Mutex<HashMap<PathBuf, Arc<File>>>>,
}

/// The bundles a store holds, loaded once per handle.
#[derive(Debug, Default)]
struct Bundles {
    indexes: Vec<Arc<bundle::BundleIndex>>,
    /// Every entry of every bundle in one sorted list.
    ///
    /// An object's identifier is random, so each bundle covers the whole space
    /// and searching them one by one would compare every bundle for every
    /// object — the import does that a few hundred thousand times.
    merged: Vec<(Oid, u32, bundle::Entry)>,
    /// Modification time of the directory the indexes came from.
    ///
    /// A daemon keeps one handle for its whole life while clients write bundles
    /// from other processes, so a lookup that misses asks the directory whether
    /// anything arrived rather than trusting the cache forever.
    stamp: Option<std::time::SystemTime>,
    problems: Vec<String>,
}

impl Bundles {
    fn rebuild(&mut self) {
        self.merged.clear();
        for (position, index) in self.indexes.iter().enumerate() {
            let position = u32::try_from(position).unwrap_or(u32::MAX);
            self.merged.extend(
                index
                    .entries
                    .iter()
                    .map(|entry| (entry.oid, position, *entry)),
            );
        }
        self.merged.sort_unstable_by_key(|(oid, _, _)| *oid);
    }
}

impl ObjectDb {
    /// Opens the database rooted at `root`. The directory is created on first write.
    ///
    /// Compression and chunking are enabled, and a dictionary next to the object
    /// directory is loaded when present.
    #[must_use]
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self::open_with_options(root, true, true)
    }

    /// Opens the database with an explicit stored-object compression setting.
    ///
    /// A format-1 repository passes `false` so new objects keep the v1 byte
    /// representation and are never chunked.
    #[must_use]
    pub fn open_with_compression(root: impl Into<PathBuf>, compression: bool) -> Self {
        Self::open_with_options(root, compression, false)
    }

    /// Opens the database with explicit compression, chunking and dictionary settings.
    ///
    /// Versioned dictionaries are read from `dicts/` next to the object
    /// directory when both compression and chunking are enabled, which is what
    /// a format-3 repository does.
    #[must_use]
    pub fn open_with_options(root: impl Into<PathBuf>, compression: bool, chunking: bool) -> Self {
        let root = root.into();
        let (dictionary, dictionaries) = if compression && chunking {
            load_dictionaries(&root)
        } else {
            (None, Arc::new(HashMap::new()))
        };
        Self {
            root,
            compression,
            chunking,
            dictionary,
            dictionaries,
            bundles: Arc::new(Mutex::new(None)),
            readers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Returns the directory holding versioned dictionaries.
    #[must_use]
    pub fn dictionary_dir(&self) -> PathBuf {
        dictionary_dir(&self.root)
    }

    /// Returns the dictionary bytes used for new frames, when there is one.
    #[must_use]
    pub fn dictionary(&self) -> Option<&[u8]> {
        self.dictionary.as_deref()
    }

    /// Returns the versioned dictionaries this database can read.
    #[must_use]
    pub fn dictionaries(&self) -> &HashMap<u32, Arc<[u8]>> {
        &self.dictionaries
    }

    /// Trains a dictionary from the raw blocks already in the database.
    ///
    /// Only objects between 64 bytes and 64 KiB are sampled. The result is
    /// returned with its zstd id, without writing it: the caller stores it under
    /// `dicts/<id>.dict` and points `dicts/current` at it. A frame records the
    /// id, so older dictionaries stay readable after a new one is trained.
    pub fn train_dictionary(&self, size: usize) -> Result<(u32, Vec<u8>), Error> {
        if size == 0 || size > MAX_DICTIONARY_SIZE {
            return Err(Error::Dictionary(format!(
                "size {size} is not between 1 and {MAX_DICTIONARY_SIZE}"
            )));
        }
        let mut samples = Vec::new();
        let mut total = 0usize;
        for oid in self.oids()? {
            if samples.len() >= 512 || total >= 16 * 1024 * 1024 {
                break;
            }
            // A chunked outer object is large by construction; its chunks are
            // sampled instead, and assembling it just to discard it would cost
            // the whole payload.
            if !self.chunk_oids(oid)?.is_empty() {
                continue;
            }
            let (kind, payload) = match self.read_raw(oid) {
                Ok(object) => object,
                Err(_) => continue,
            };
            let raw = encode_object(kind, &payload);
            if !(64..=64 * 1024).contains(&raw.len()) {
                continue;
            }
            total += raw.len();
            samples.push(raw);
        }
        if samples.len() < 8 {
            return Err(Error::Dictionary(format!(
                "found {} samples, need 8",
                samples.len()
            )));
        }
        let dictionary = zstd::dict::from_samples(&samples, size)
            .map_err(|error| Error::Dictionary(error.to_string()))?;
        let id = zstd::zstd_safe::get_dict_id_from_dict(&dictionary)
            .ok_or_else(|| Error::Dictionary("trained dictionary has no id".to_string()))?
            .get();
        Ok((id, dictionary))
    }

    /// Returns the directory holding the database.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the path an object is stored at.
    #[must_use]
    pub fn path_for(&self, oid: Oid) -> PathBuf {
        let hex = oid.to_hex();
        self.root.join(&hex[..2]).join(&hex[2..])
    }

    /// Returns the stored type and the byte span of an object's payload.
    ///
    /// Only the header is read; callers that clone the payload must still trust
    /// the store or verify the result. The span is checked against the file size.
    /// A compressed object returns `Error::Compressed`; a chunked one returns
    /// `Error::Chunked`, because neither has the payload contiguously on disk.
    pub fn payload_span(&self, oid: Oid) -> Result<(ObjectType, PathBuf, u64, u64), Error> {
        if self.find_bundled(oid)?.is_some() && !self.path_for(oid).is_file() {
            return Err(Error::Bundled(oid));
        }
        if self.is_chunked(oid)? {
            return Err(Error::Chunked(oid));
        }
        if self.is_compressed(oid)? {
            return Err(Error::Compressed(oid));
        }
        let (kind, _, offset, length) = self.open_payload(oid)?;
        Ok((kind, self.path_for(oid), offset, length))
    }

    fn is_compressed(&self, oid: Oid) -> Result<bool, Error> {
        Ok(self
            .stored_head(oid)?
            .is_some_and(|head| compression::is_compressed(&head)))
    }

    fn is_chunked(&self, oid: Oid) -> Result<bool, Error> {
        Ok(self
            .stored_head(oid)?
            .is_some_and(|head| chunking::is_chunked(&head)))
    }

    fn stored_head(&self, oid: Oid) -> Result<Option<[u8; 4]>, Error> {
        let mut file = match File::open(self.path_for(oid)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some((data, entry)) = self.find_bundled(oid)? else {
                    return Err(Error::NotFound(oid));
                };
                let mut file = File::open(data)?;
                file.seek(SeekFrom::Start(entry.offset))?;
                file
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let mut head = [0u8; 4];
        let read = file.read(&mut head)?;
        Ok((read == head.len()).then_some(head))
    }

    /// Materialises a blob payload with the chosen path.
    ///
    /// The object is opened once, its header is checked and the payload is
    /// cloned from the same descriptor.
    pub fn clone_payload(
        &self,
        mode: etymon_storage::CloneMode,
        target: &Path,
        oid: Oid,
    ) -> Result<Option<(etymon_storage::CloneKind, u64)>, Error> {
        self.clone_payload_with(mode, target, oid, false)
    }

    /// Materialises a blob into a path that does not exist yet.
    pub fn clone_payload_direct(
        &self,
        mode: etymon_storage::CloneMode,
        target: &Path,
        oid: Oid,
    ) -> Result<Option<(etymon_storage::CloneKind, u64)>, Error> {
        self.clone_payload_with(mode, target, oid, true)
    }

    fn clone_payload_with(
        &self,
        mode: etymon_storage::CloneMode,
        target: &Path,
        oid: Oid,
        direct: bool,
    ) -> Result<Option<(etymon_storage::CloneKind, u64)>, Error> {
        if self.find_bundled(oid)?.is_some() && !self.path_for(oid).is_file() {
            // The payload sits inside a shared file, so there is no descriptor to
            // clone from; the caller falls back to copying the bytes.
            return Ok(None);
        }
        if self.is_chunked(oid)? || self.is_compressed(oid)? {
            return Ok(None);
        }
        let (kind, source, offset, length) = self.open_payload(oid)?;
        if kind != ObjectType::Blob {
            return Err(Error::NotABlob(oid));
        }
        let cloned = if direct {
            etymon_storage::clone_file_range_from_file_direct(
                mode, target, &source, offset, length,
            )?
        } else {
            etymon_storage::clone_file_range_from_file(mode, target, &source, offset, length)?
        };
        Ok(cloned.map(|kind| (kind, length)))
    }

    fn open_payload(&self, oid: Oid) -> Result<(ObjectType, File, u64, u64), Error> {
        let path = self.path_for(oid);
        let mut file = File::open(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(oid)
            } else {
                Error::Io(error)
            }
        })?;
        let mut head = [0u8; 11];
        let read = file.read(&mut head)?;
        if read < 2 {
            return Err(Error::Corrupt {
                oid,
                source: CoreError::UnexpectedEof(0),
            });
        }
        let kind =
            ObjectType::from_byte(head[0]).map_err(|source| Error::Corrupt { oid, source })?;
        let (length, used) =
            varint::read(&head[1..read]).map_err(|source| Error::Corrupt { oid, source })?;
        let offset = 1 + used as u64;
        let actual = file.metadata()?.len().saturating_sub(offset);
        if actual != length {
            return Err(Error::Corrupt {
                oid,
                source: CoreError::LengthMismatch {
                    declared: length,
                    actual: usize::try_from(actual).unwrap_or(usize::MAX),
                },
            });
        }
        Ok((kind, file, offset, length))
    }

    /// Returns true when the object is a loose file or an entry in a bundle.
    #[must_use]
    pub fn contains(&self, oid: Oid) -> bool {
        self.path_for(oid).is_file() || self.find_bundled(oid).ok().flatten().is_some()
    }

    /// Returns the bundles this database can read, loading them on first use.
    ///
    /// The cache is dropped when a bundle is written, so a handle that imported
    /// and then read sees the objects it just stored.
    fn bundles(&self) -> Arc<Bundles> {
        let mut slot = self
            .bundles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(bundles) = slot.as_ref() {
            return bundles.clone();
        }
        let loaded = Arc::new(load_bundles(&self.root));
        *slot = Some(loaded.clone());
        loaded
    }

    /// Reads the indexes again, for a store another process has added to.
    fn refresh_bundles(&self) -> Arc<Bundles> {
        let mut slot = self
            .bundles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let loaded = Arc::new(load_bundles(&self.root));
        *slot = Some(loaded.clone());
        loaded
    }

    /// Adds a written bundle to the cache instead of dropping it.
    ///
    /// A bulk write finishes a bundle every few hundred megabytes; reloading
    /// every index each time would make the import quadratic in bundle count.
    fn add_bundle(&self, index: Arc<bundle::BundleIndex>) {
        let mut slot = self
            .bundles
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match slot.as_mut() {
            Some(bundles) => {
                let mut indexes = bundles.indexes.clone();
                indexes.push(index);
                let mut next = Bundles {
                    indexes,
                    merged: Vec::new(),
                    stamp: bundles.stamp,
                    problems: bundles.problems.clone(),
                };
                next.rebuild();
                *slot = Some(Arc::new(next));
            }
            None => *slot = None,
        }
    }

    /// Finds a bundled entry, refusing a store whose index cannot be read.
    fn find_bundled(&self, oid: Oid) -> Result<Option<(PathBuf, bundle::Entry)>, Error> {
        let bundles = self.bundles();
        let found = Self::lookup(&bundles, oid)?;
        if found.is_some() {
            return Ok(found);
        }
        if bundles_dir_stamp(&self.root) == bundles.stamp {
            return Ok(None);
        }
        let refreshed = self.refresh_bundles();
        Self::lookup(&refreshed, oid)
    }

    fn lookup(bundles: &Bundles, oid: Oid) -> Result<Option<(PathBuf, bundle::Entry)>, Error> {
        if let Some(problem) = bundles.problems.first() {
            return Err(Error::BundleFormat {
                message: problem.clone(),
            });
        }
        match bundles
            .merged
            .binary_search_by_key(&oid, |(key, _, _)| *key)
        {
            Ok(position) => {
                let (_, bundle, entry) = bundles.merged[position];
                let data = bundles.indexes[bundle as usize].data.clone();
                Ok(Some((data, entry)))
            }
            Err(_) => Ok(None),
        }
    }

    /// Returns the length of one object's encoding, whatever the store holds.
    ///
    /// Every representation declares this number in its head: a delta names the
    /// length it produces, a chunk manifest its total, an envelope the length it
    /// wraps, and a raw entry *is* that length. The number is a property of the
    /// object and not of the store, so a rewrite that plans on it is a function
    /// of content alone — planning on the stored length made a second rewrite of
    /// one store write different bytes (#112).
    pub fn logical_size(&self, oid: Oid) -> Result<u64, Error> {
        let loose = self.path_for(oid);
        match File::open(&loose) {
            Ok(file) => {
                let stored = file.metadata().map_err(Error::Io)?.len();
                let head = read_head(&file, 0)?;
                Ok(whole_size(&head, stored))
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some((data, entry)) = self.find_bundled(oid)? else {
                    return Err(Error::NotFound(oid));
                };
                if entry.flags & bundle::FLAG_DELTA == 0 {
                    let file = self.bundle_reader(&data)?;
                    let head = read_head(&file, entry.offset)?;
                    return Ok(whole_size(&head, u64::from(entry.length)));
                }
                // A delta is usually stored inside an envelope, and the length
                // it produces sits inside the frame, so this one has to be
                // peeled. A delta is small, which is why it is a delta.
                let stored = self.bundled_bytes(&data, entry)?;
                let raw = if compression::is_compressed(&stored) {
                    let dictionary = match compression::dictionary_id(&stored) {
                        Some(id) => self
                            .dictionaries
                            .get(&id)
                            .map(|dictionary| dictionary.as_ref()),
                        None => None,
                    };
                    compression::decode_shared(&stored, dictionary)
                        .map_err(|message| Error::Compression { oid, message })?
                } else {
                    stored
                };
                varint::read(&raw)
                    .map(|(produces, _)| encoded_len(produces))
                    .map_err(|_| Error::BundleFormat {
                        message: format!("delta of {oid} has no target length"),
                    })
            }
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Returns the stored bytes of one object, from a loose file or a bundle.
    fn stored_object_bytes(&self, oid: Oid) -> Result<Option<Vec<u8>>, Error> {
        match fs::read(self.path_for(oid)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some((data, entry)) = self.find_bundled(oid)? else {
                    return Ok(None);
                };
                // A delta entry holds bytes a reader cannot decode on its own,
                // but it is neither a chunk manifest nor a compressed frame, so
                // the callers that look for those are right to see them as they are.
                Ok(Some(self.bundled_bytes(&data, entry)?))
            }
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Reads a bundled entry's bytes, without decoding them.
    fn bundled_bytes(&self, data: &Path, entry: bundle::Entry) -> Result<Vec<u8>, Error> {
        let file = self.bundle_reader(data)?;
        let mut bytes = vec![0u8; entry.length as usize];
        file.read_exact_at(&mut bytes, entry.offset)?;
        Ok(bytes)
    }

    /// Returns a descriptor for a bundle file, kept open across reads.
    ///
    /// A diff or a log reads thousands of entries from the same few bundles;
    /// opening and seeking the file for each one costs more than reading it.
    fn bundle_reader(&self, data: &Path) -> Result<Arc<File>, Error> {
        let mut readers = self
            .readers
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        if let Some(file) = readers.get(data) {
            return Ok(file.clone());
        }
        let file = Arc::new(File::open(data)?);
        readers.insert(data.to_path_buf(), file.clone());
        Ok(file)
    }

    /// Writes a decoded object and returns its identifier.
    pub fn write_object(&self, object: &Object) -> Result<Oid, Error> {
        self.write_raw(object.kind(), &object.encode_payload()?)
    }

    /// Writes a payload, rejecting anything that is not canonical.
    pub fn write_raw(&self, kind: ObjectType, payload: &[u8]) -> Result<Oid, Error> {
        self.write_raw_inner(kind, payload, true)
    }

    fn write_raw_inner(
        &self,
        kind: ObjectType,
        payload: &[u8],
        allow_chunking: bool,
    ) -> Result<Oid, Error> {
        let object_limit = object_limit()?;
        if payload.len() as u64 > object_limit {
            return Err(Error::ObjectTooLarge {
                size: payload.len() as u64,
                limit: object_limit,
            });
        }
        let oid = hash_payload(kind, payload);
        if self.contains(oid) {
            return Ok(oid);
        }
        let stored = self.encode_stored(kind, payload, allow_chunking, true)?;
        let limit = max_bytes(MAX_STORE_BYTES_ENV)?;
        if let Some(limit) = limit {
            self.reserve(stored.len() as u64, limit)?;
        }
        if let Err(error) = atomic_write_relaxed(&self.path_for(oid), &stored) {
            if limit.is_some() {
                let _ = self.release(stored.len() as u64);
            }
            return Err(Error::Io(error));
        }
        Ok(oid)
    }

    /// Returns the bytes occupied by stored objects and chunks.
    ///
    /// The value is kept in a small counter beside the object directory, so a
    /// write does not walk the whole store. A missing or unreadable counter is
    /// rebuilt once from the files; a reservation that outlives a crash can only
    /// overcount, which is safe for a quota.
    pub fn stored_bytes(&self) -> Result<u64, Error> {
        if let Some(bytes) = self.read_counter() {
            return Ok(bytes);
        }
        self.with_counter(|_| Ok(()))?;
        Ok(self.read_counter().unwrap_or(0))
    }

    /// Rebuilds the counter from the files and returns the result.
    pub fn recount(&self) -> Result<u64, Error> {
        self.with_counter(|current| {
            *current = self.scan_stored_bytes()?;
            Ok(())
        })?;
        Ok(self.read_counter().unwrap_or(0))
    }

    fn scan_stored_bytes(&self) -> Result<u64, Error> {
        let mut total = 0u64;
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Ok(0);
        };
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_dir()
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_none_or(|name| {
                        name.len() != 2 || !name.bytes().all(|byte| byte.is_ascii_hexdigit())
                    })
            {
                continue;
            }
            for object in fs::read_dir(path)? {
                let object = object?;
                if object.file_type()?.is_file() {
                    total = total.saturating_add(object.metadata()?.len());
                }
            }
        }
        if let Ok(bundles) = fs::read_dir(self.root.join("bundles")) {
            for entry in bundles.flatten() {
                if entry
                    .file_type()
                    .map(|kind| kind.is_file())
                    .unwrap_or(false)
                {
                    total = total.saturating_add(entry.metadata()?.len());
                }
            }
        }
        Ok(total)
    }

    fn counter_path(&self) -> PathBuf {
        self.root.parent().unwrap_or(&self.root).join(STORE_BYTES)
    }

    fn counter_lock_path(&self) -> PathBuf {
        self.root
            .parent()
            .unwrap_or(&self.root)
            .join(format!("{STORE_BYTES}.lock"))
    }

    fn read_counter(&self) -> Option<u64> {
        fs::read_to_string(self.counter_path())
            .ok()?
            .trim()
            .parse()
            .ok()
    }

    fn with_counter<T>(
        &self,
        update: impl FnOnce(&mut u64) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if let Some(parent) = self.counter_lock_path().parent() {
            fs::create_dir_all(parent)?;
        }
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.counter_lock_path())?;
        lock.lock()?;
        let mut current = match self.read_counter() {
            Some(bytes) => bytes,
            None => self.scan_stored_bytes()?,
        };
        let result = update(&mut current)?;
        if self.read_counter() != Some(current) {
            atomic_write_relaxed(&self.counter_path(), current.to_string().as_bytes())?;
        }
        drop(lock);
        Ok(result)
    }

    fn reserve(&self, bytes: u64, limit: u64) -> Result<(), Error> {
        self.with_counter(|current| {
            let size = current.saturating_add(bytes);
            if size > limit {
                return Err(Error::StoreTooLarge { size, limit });
            }
            *current = size;
            Ok(())
        })
    }

    fn release(&self, bytes: u64) -> Result<(), Error> {
        if self.read_counter().is_none() {
            // No counter yet: the next `stored_bytes` scans the real files.
            return Ok(());
        }
        self.with_counter(|current| {
            *current = current.saturating_sub(bytes);
            Ok(())
        })
    }

    fn adjust(&self, delta: i128) -> Result<(), Error> {
        if delta == 0 {
            return Ok(());
        }
        self.with_counter(|current| {
            if delta > 0 {
                *current = current.saturating_add(delta as u64);
            } else {
                *current = current.saturating_sub((-delta) as u64);
            }
            Ok(())
        })
    }

    fn encode_stored(
        &self,
        kind: ObjectType,
        payload: &[u8],
        allow_chunking: bool,
        write_chunks: bool,
    ) -> Result<Vec<u8>, Error> {
        self.encode_stored_with(kind, payload, allow_chunking, write_chunks, true)
    }

    /// Encodes stored bytes, and can skip the canonical check.
    ///
    /// A bulk writer produces the payload with `Object::encode_payload`, so the
    /// round-trip check only re-walks a tree or a commit it has just built; a
    /// real history is a few hundred thousand of those.
    fn encode_stored_with(
        &self,
        kind: ObjectType,
        payload: &[u8],
        allow_chunking: bool,
        write_chunks: bool,
        validate: bool,
    ) -> Result<Vec<u8>, Error> {
        if validate && kind != ObjectType::Blob {
            let canonical = Object::decode(kind, payload)?.encode_payload()?;
            if canonical != payload {
                return Err(Error::NonCanonical { kind });
            }
        }
        if allow_chunking
            && self.chunking
            && kind == ObjectType::Blob
            && payload.len() >= chunking::THRESHOLD
        {
            let parts = chunking::split(payload);
            if parts.len() > 1 {
                let mut chunks = Vec::with_capacity(parts.len());
                for part in parts {
                    let chunk = if write_chunks {
                        self.write_raw_inner(ObjectType::Blob, part, false)?
                    } else {
                        hash_payload(ObjectType::Blob, part)
                    };
                    chunks.push((chunk, part.len()));
                }
                return Ok(chunking::encode(payload.len(), &chunks));
            }
        }
        let raw = encode_object(kind, payload);
        if self.compression {
            Ok(compression::encode(&raw, self.dictionary.as_deref())?)
        } else {
            Ok(raw)
        }
    }

    /// Rewrites one object with the database's current storage settings.
    ///
    /// The payload and its oid do not change. Returns true when the file was
    /// replaced, false when it already had the desired representation. The
    /// caller must hold the collection lock exclusively.
    pub fn repack(&self, oid: Oid) -> Result<bool, Error> {
        let (kind, payload) = self.read_raw(oid)?;
        let stored = self.encode_stored(kind, &payload, true, true)?;
        let path = self.path_for(oid);
        let old = fs::metadata(&path)?.len();
        if fs::read(&path)? == stored {
            return Ok(false);
        }
        let new = stored.len() as u64;
        let grew = new.saturating_sub(old);
        let limit = max_bytes(MAX_STORE_BYTES_ENV)?;
        if grew > 0 {
            match limit {
                Some(limit) => self.reserve(grew, limit)?,
                None => self.adjust(grew as i128)?,
            }
        }
        if let Err(error) = atomic_write_relaxed(&path, &stored) {
            if grew > 0 {
                let _ = match limit {
                    Some(_) => self.release(grew),
                    None => self.adjust(-(grew as i128)),
                };
            }
            return Err(Error::Io(error));
        }
        if new < old {
            self.release(old - new)?;
        }
        Ok(true)
    }

    /// Returns true when `repack` would replace the object file.
    ///
    /// This is the no-write form: a chunked object's manifest is computed but the
    /// chunk objects it names are not created. A dry run therefore reports the
    /// outer object as changed without counting the chunks that a real run would
    /// add.
    pub fn would_repack(&self, oid: Oid) -> Result<bool, Error> {
        let (kind, payload) = self.read_raw(oid)?;
        let stored = self.encode_stored(kind, &payload, true, false)?;
        Ok(fs::read(self.path_for(oid))? != stored)
    }

    /// Returns the dictionary ids named by compressed object files.
    ///
    /// Chunks are ordinary objects, so their frames are included. This is the
    /// read side that lets `dictionary --prune` keep every dictionary an
    /// existing object still needs.
    pub fn used_dictionary_ids(&self) -> Result<BTreeSet<u32>, Error> {
        let mut ids = BTreeSet::new();
        for oid in self.oids()? {
            let bytes = match self.stored_object_bytes(oid)? {
                Some(bytes) => bytes,
                None => continue,
            };
            if let Some(id) = compression::dictionary_id(&bytes) {
                ids.insert(id);
            }
        }
        Ok(ids)
    }

    /// Returns the identifiers in a chunked blob's manifest, in order.
    ///
    /// A blob that is stored raw or compressed has no chunks and returns an
    /// empty list. This is the read path the collector uses to keep chunks alive.
    pub fn chunk_oids(&self, oid: Oid) -> Result<Vec<Oid>, Error> {
        let bytes = match self.stored_object_bytes(oid)? {
            Some(bytes) => bytes,
            None => return Err(Error::NotFound(oid)),
        };
        if !chunking::is_chunked(&bytes) {
            return Ok(Vec::new());
        }
        let (_, chunks) =
            chunking::decode(&bytes).map_err(|message| Error::Chunking { oid, message })?;
        Ok(chunks.into_iter().map(|(oid, _)| oid).collect())
    }

    /// Lists every object in the database, in identifier order.
    ///
    /// Files that do not have the two-hex fanout and 62-hex name shape are not
    /// objects: they are ignored, so a temporary file left by a crash does not
    /// make the listing fail.
    pub fn oids(&self) -> Result<Vec<Oid>, Error> {
        let mut out = Vec::new();
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
            Err(error) => return Err(Error::Io(error)),
        };
        for fanout in entries {
            let fanout = fanout?;
            if !fanout.file_type()?.is_dir() {
                continue;
            }
            let Some(prefix) = fanout.file_name().to_str().map(str::to_string) else {
                continue;
            };
            if prefix.len() != 2 || !prefix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                continue;
            }
            for object in fs::read_dir(fanout.path())? {
                let object = object?;
                let Some(suffix) = object.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if suffix.len() != 62 || !suffix.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    continue;
                }
                if let Ok(oid) = Oid::from_hex(&format!("{prefix}{suffix}")) {
                    out.push(oid);
                }
            }
        }
        for index in &self.bundles().indexes {
            out.extend(index.entries.iter().map(|entry| entry.oid));
        }
        out.sort_unstable();
        out.dedup();
        Ok(out)
    }

    /// Removes an object file. Returns false when it was already absent.
    pub fn remove(&self, oid: Oid) -> Result<bool, Error> {
        if self.find_bundled(oid)?.is_some() && !self.path_for(oid).is_file() {
            // Removing one entry would rewrite the whole bundle; the collector
            // drops a bundle whose objects are all unreachable instead.
            return Ok(false);
        }
        let length = fs::metadata(self.path_for(oid))
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        match fs::remove_file(self.path_for(oid)) {
            Ok(()) => {
                if length > 0 {
                    self.release(length)?;
                }
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Reads an object, verifying it against its identifier.
    pub fn read(&self, oid: Oid) -> Result<Object, Error> {
        let (kind, payload) = self.read_raw(oid)?;
        Ok(Object::decode(kind, &payload)?)
    }

    /// Reads a payload and its type, verifying both against `oid`.
    pub fn read_raw(&self, oid: Oid) -> Result<(ObjectType, Vec<u8>), Error> {
        self.read_raw_inner(oid, 0)
    }

    fn read_raw_inner(&self, oid: Oid, depth: usize) -> Result<(ObjectType, Vec<u8>), Error> {
        if let Some((kind, payload)) = self.read_bundled(oid, depth)? {
            if hash_payload(kind, &payload) != oid {
                return Err(Error::Mismatch(oid));
            }
            return Ok((kind, payload));
        }
        let bytes = match fs::read(self.path_for(oid)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(oid));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let bytes = self.inflate(oid, bytes, depth)?;
        let (kind, payload) =
            decode_object(&bytes).map_err(|source| Error::Corrupt { oid, source })?;
        if hash_payload(kind, payload) != oid {
            return Err(Error::Mismatch(oid));
        }
        Ok((kind, payload.to_vec()))
    }

    /// Turns stored bytes into the canonical object encoding.
    fn inflate(&self, oid: Oid, bytes: Vec<u8>, depth: usize) -> Result<Vec<u8>, Error> {
        if chunking::is_chunked(&bytes) {
            if depth > 0 {
                return Err(Error::Chunking {
                    oid,
                    message: "a chunk cannot itself be a chunk manifest".to_string(),
                });
            }
            return self.assemble_chunked(oid, &bytes);
        }
        if compression::is_compressed(&bytes) {
            let dictionary = match compression::dictionary_id(&bytes) {
                Some(id) => self
                    .dictionaries
                    .get(&id)
                    .map(|dictionary| dictionary.as_ref()),
                None => None,
            };
            return compression::decode(&bytes, dictionary)
                .map_err(|message| Error::Compression { oid, message });
        }
        Ok(bytes)
    }

    /// Reads a bundled object, following one delta link at most.
    fn read_bundled(&self, oid: Oid, depth: usize) -> Result<Option<(ObjectType, Vec<u8>)>, Error> {
        let Some((data, entry)) = self.find_bundled(oid)? else {
            return Ok(None);
        };
        if depth > 8 {
            return Err(Error::BundleFormat {
                message: format!("delta chain from {oid} is longer than 8 links"),
            });
        }
        let bytes = self.bundled_bytes(&data, entry)?;
        if entry.flags & bundle::FLAG_DELTA != 0 {
            let bytes = if compression::is_compressed(&bytes) {
                self.inflate(oid, bytes, depth)?
            } else {
                bytes
            };
            let (base_kind, base_payload) = self.read_raw_inner(entry.base, depth + 1)?;
            if base_kind != entry.kind {
                return Err(Error::BundleFormat {
                    message: format!(
                        "object {oid} is a {:?} delta against a {base_kind:?}",
                        entry.kind
                    ),
                });
            }
            let payload = delta::decode(&base_payload, &bytes)?;
            return Ok(Some((entry.kind, payload)));
        }
        let raw = self.inflate(oid, bytes, depth)?;
        let (kind, payload) =
            decode_object(&raw).map_err(|source| Error::Corrupt { oid, source })?;
        if kind != entry.kind {
            return Err(Error::BundleFormat {
                message: format!(
                    "object {oid} is a {kind:?}, its index says {:?}",
                    entry.kind
                ),
            });
        }
        Ok(Some((kind, payload.to_vec())))
    }

    fn assemble_chunked(&self, oid: Oid, bytes: &[u8]) -> Result<Vec<u8>, Error> {
        let (total, chunks) =
            chunking::decode(bytes).map_err(|message| Error::Chunking { oid, message })?;
        let mut payload = Vec::with_capacity(total);
        for (chunk_oid, length) in chunks {
            let (kind, chunk) =
                self.read_raw_inner(chunk_oid, 1)
                    .map_err(|error| Error::Chunking {
                        oid,
                        message: format!("chunk {chunk_oid}: {error}"),
                    })?;
            if kind != ObjectType::Blob {
                return Err(Error::Chunking {
                    oid,
                    message: format!("chunk {chunk_oid} is not a blob"),
                });
            }
            if chunk.len() != length {
                return Err(Error::Chunking {
                    oid,
                    message: format!(
                        "chunk {chunk_oid} has {} bytes, manifest says {length}",
                        chunk.len()
                    ),
                });
            }
            payload.extend_from_slice(&chunk);
        }
        if payload.len() != total {
            return Err(Error::Chunking {
                oid,
                message: format!(
                    "chunks assembled {} bytes, manifest says {total}",
                    payload.len()
                ),
            });
        }
        Ok(encode_object(ObjectType::Blob, &payload))
    }
}

/// A bundle that has been written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFinished {
    /// Bytes in the data file.
    pub bytes: u64,
    /// How many entries are stored as deltas.
    pub deltas: u64,
    /// The bundle identifier, which is also its file name.
    pub id: String,
}

/// Returns true when storing `target` as a delta against `base` beats storing it
/// whole, given the length of its stored form.
///
/// This is the one threshold the store applies, so a dry run and a real rewrite
/// agree on what would be written.
#[must_use]
pub fn delta_is_smaller(target: &[u8], base: &[u8], whole_len: usize) -> bool {
    delta::encode(base, target).len() * 5 < whole_len * 3
}

/// A bundle being written.
#[derive(Debug)]
pub struct BundleBatch {
    writer: bundle::BundleWriter,
    objects: u64,
    deltas: u64,
}

impl ObjectDb {
    /// Starts a bundle that holds objects until `limit` bytes are reached.
    pub fn bundle_batch(&self, limit: u64) -> Result<BundleBatch, Error> {
        Ok(BundleBatch {
            writer: bundle::BundleWriter::create(&self.root, limit)?,
            objects: 0,
            deltas: 0,
        })
    }

    /// Returns true when the open bundle has reached its size limit.
    #[must_use]
    pub fn bundle_full(&self, batch: &BundleBatch) -> bool {
        batch.writer.full()
    }

    /// Returns how many objects the open bundle holds.
    #[must_use]
    pub fn bundle_objects(&self, batch: &BundleBatch) -> u64 {
        batch.objects
    }

    /// Returns how many of them are stored as deltas.
    #[must_use]
    pub fn bundle_deltas(&self, batch: &BundleBatch) -> u64 {
        batch.deltas
    }

    /// Appends an object to the open bundle and returns its identifier.
    ///
    /// The object is skipped when the store already holds it, which is what
    /// makes an import idempotent.
    pub fn write_bundle(
        &self,
        batch: &mut BundleBatch,
        kind: ObjectType,
        payload: &[u8],
    ) -> Result<Oid, Error> {
        let (oid, stored) = self.encode_for_bundle(kind, payload)?;
        self.write_bundle_stored(batch, oid, kind, &stored)
    }

    /// Encodes an object for a bundle without writing it.
    ///
    /// The encode is the parallel part of a bulk write — compression and
    /// hashing — while the append itself is one sequential file.
    pub fn encode_for_bundle(
        &self,
        kind: ObjectType,
        payload: &[u8],
    ) -> Result<(Oid, Vec<u8>), Error> {
        let object_limit = object_limit()?;
        if payload.len() as u64 > object_limit {
            return Err(Error::ObjectTooLarge {
                size: payload.len() as u64,
                limit: object_limit,
            });
        }
        let oid = hash_payload(kind, payload);
        // The caller encoded the payload itself, so it is canonical by
        // construction and does not need to be walked again.
        let stored = self.encode_stored_with(kind, payload, true, true, false)?;
        Ok((oid, stored))
    }

    /// Appends bytes produced by [`ObjectDb::encode_for_bundle`].
    pub fn write_bundle_stored(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        stored: &[u8],
    ) -> Result<Oid, Error> {
        if self.contains(oid) {
            return Ok(oid);
        }
        batch.writer.push(oid, kind, stored, None)?;
        batch.objects += 1;
        Ok(oid)
    }

    /// Appends bytes unconditionally, for a rewrite that replaces what is there.
    ///
    /// [`ObjectDb::write_bundle_stored`] skips an object the store already holds,
    /// which is what makes an import idempotent. A repack is the opposite case:
    /// every object exists already and every one must be written into the new
    /// bundle, so it must not ask.
    pub fn bundle_put(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        stored: &[u8],
    ) -> Result<(), Error> {
        batch.writer.push(oid, kind, stored, None)?;
        batch.objects += 1;
        Ok(())
    }

    /// Appends an object as a delta, unconditionally, for a rewrite.
    ///
    /// Returns false when the delta would not pay for itself.
    pub fn bundle_put_delta(
        &self,
        batch: &mut BundleBatch,
        oid: Oid,
        kind: ObjectType,
        base: Oid,
        candidate: &[u8],
    ) -> Result<bool, Error> {
        // A delta is mostly literal runs of the new file, which compress like
        // the file itself; the envelope tells the reader to inflate first.
        let stored = compression::encode(candidate, None)?;
        batch.writer.push(oid, kind, &stored, Some(base))?;
        batch.objects += 1;
        batch.deltas += 1;
        Ok(true)
    }

    /// Appends an object as a delta against `base_payload`, when that is smaller.
    ///
    /// Returns `Ok(None)` when the delta would not pay for itself, so the caller
    /// can store the object whole instead. The base must be an object the store
    /// already holds: a delta names it by identifier and a read follows it.
    pub fn write_bundle_delta(
        &self,
        batch: &mut BundleBatch,
        kind: ObjectType,
        payload: &[u8],
        base: Oid,
        base_payload: &[u8],
    ) -> Result<Option<Oid>, Error> {
        let oid = hash_payload(kind, payload);
        if self.contains(oid) {
            return Ok(Some(oid));
        }
        // A delta that is not clearly smaller is not worth a second read.
        let full = self.encode_stored(kind, payload, true, true)?;
        let candidate = delta::encode(base_payload, payload);
        if candidate.len() * 5 >= full.len() * 3 {
            return Ok(None);
        }
        batch.writer.push(oid, kind, &candidate, Some(base))?;
        batch.objects += 1;
        batch.deltas += 1;
        Ok(Some(oid))
    }

    /// Writes the index, moves the bundle into place and counts its bytes.
    pub fn finish_bundle(&self, batch: BundleBatch) -> Result<BundleFinished, Error> {
        if batch.objects == 0 {
            return Ok(BundleFinished {
                bytes: 0,
                deltas: 0,
                id: String::new(),
            });
        }
        let (bytes, id) = batch.writer.finish()?;
        let index_path = self.root.join("bundles").join(format!("{id}.idx"));
        self.add_bundle(Arc::new(bundle::BundleIndex::load(&index_path)?));
        match max_bytes(MAX_STORE_BYTES_ENV)? {
            Some(limit) => self.reserve(bytes, limit)?,
            None => self.adjust(bytes as i128)?,
        }
        Ok(BundleFinished {
            bytes,
            deltas: batch.deltas,
            id,
        })
    }
}

/// Reads the bundle indexes under `<root>/bundles`.
fn load_bundles(root: &Path) -> Bundles {
    let mut bundles = Bundles::default();
    let directory = root.join("bundles");
    let Ok(entries) = fs::read_dir(&directory) else {
        return bundles;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("idx"))
        .collect();
    paths.sort();
    for path in paths {
        match bundle::BundleIndex::load(&path) {
            Ok(index) => bundles.indexes.push(Arc::new(index)),
            Err(error) => bundles.problems.push(format!("{path:?}: {error}")),
        }
    }
    bundles.stamp = bundles_dir_stamp(root);
    bundles.rebuild();
    bundles
}

/// Returns the modification time of the directory the indexes live in.
fn bundles_dir_stamp(root: &Path) -> Option<std::time::SystemTime> {
    fs::metadata(root.join("bundles"))
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// Decoder entry points for the fuzz crate.
///
/// Enabled only by the `fuzz` feature; the production API is `ObjectDb`.
#[cfg(feature = "fuzz")]
pub mod fuzz {
    use etymon_core::oid::Oid;

    use crate::{chunking, compression};

    /// Decodes a chunk manifest and returns its declared length and chunks.
    pub fn decode_chunk_manifest(bytes: &[u8]) -> Result<(usize, Vec<(Oid, usize)>), String> {
        chunking::decode(bytes)
    }

    /// Decodes a compressed object frame with an optional dictionary.
    pub fn decode_compression_frame(
        bytes: &[u8],
        dictionary: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        compression::decode(bytes, dictionary)
    }

    /// Returns the dictionary id recorded in a compressed frame.
    #[must_use]
    pub fn dictionary_id(bytes: &[u8]) -> Option<u32> {
        compression::dictionary_id(bytes)
    }

    /// Splits a payload with the production FastCDC parameters.
    #[must_use]
    pub fn split_chunks(data: &[u8]) -> usize {
        chunking::split(data).len()
    }
}

fn dictionary_dir(root: &Path) -> PathBuf {
    root.parent().unwrap_or(root).join("dicts")
}

fn load_dictionaries(root: &Path) -> (Option<Arc<[u8]>>, Dictionaries) {
    let mut map = HashMap::new();
    let directory = dictionary_dir(root);
    if let Ok(entries) = fs::read_dir(&directory) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if !name.ends_with(".dict") {
                continue;
            }
            let path = entry.path();
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            if metadata.len() as usize > MAX_DICTIONARY_SIZE {
                continue;
            }
            if let Ok(bytes) = fs::read(&path) {
                let Some(id) = zstd::zstd_safe::get_dict_id_from_dict(&bytes) else {
                    continue;
                };
                map.insert(id.get(), Arc::<[u8]>::from(bytes));
            }
        }
    }
    let current = fs::read_to_string(directory.join("current"))
        .ok()
        .and_then(|text| u32::from_str_radix(text.trim(), 16).ok())
        .and_then(|id| map.get(&id).cloned());
    (current, Arc::new(map))
}

/// Bytes of an entry that hold its declared length: a magic plus the widest
/// varint a `u64` can take.
const LENGTH_HEAD: usize = 16;

/// Reads up to [`LENGTH_HEAD`] bytes of an entry, from `offset`.
fn read_head(file: &File, offset: u64) -> Result<Vec<u8>, Error> {
    let mut bytes = vec![0u8; LENGTH_HEAD];
    let mut filled = 0usize;
    while filled < bytes.len() {
        match file.read_at(&mut bytes[filled..], offset + filled as u64) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(Error::Io(error)),
        }
    }
    bytes.truncate(filled);
    Ok(bytes)
}

/// The length of one object's encoding that starts with `head` and weighs
/// `stored` bytes.
///
/// An envelope declares the length of the object it wraps, and a chunk manifest
/// declares the payload it was cut from, so the manifest's number has to be
/// given the header back. A raw entry is the object itself, header included.
fn whole_size(head: &[u8], stored: u64) -> u64 {
    if head.len() < 5 || !(compression::is_compressed(head) || chunking::is_chunked(head)) {
        return stored;
    }
    match varint::read(&head[4..]) {
        Ok((declared, _)) if chunking::is_chunked(head) => encoded_len(declared),
        Ok((declared, _)) => declared,
        Err(_) => stored,
    }
}

/// The length of `kind, varint(payload), payload` for a payload of `payload`
/// bytes: one byte of type, then the payload and its own varint.
fn encoded_len(payload: u64) -> u64 {
    let mut rest = payload;
    let mut width = 1;
    while rest >= 0x80 {
        rest >>= 7;
        width += 1;
    }
    1 + width + payload
}

#[cfg(test)]
mod counter_tests {
    use super::*;

    #[test]
    fn a_missing_counter_is_scanned_before_reserving_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db = ObjectDb::open(dir.path().join("objects"));
        db.write_object(&Object::Blob(b"an existing object".to_vec()))
            .expect("write");
        let _ = fs::remove_file(db.counter_path());
        let existing = db.scan_stored_bytes().expect("scan");
        assert!(existing > 0);

        let error = db.reserve(1, existing).expect_err("over quota");
        assert!(matches!(error, Error::StoreTooLarge { .. }));
        assert_eq!(db.stored_bytes().expect("stored bytes"), existing);
    }
}
