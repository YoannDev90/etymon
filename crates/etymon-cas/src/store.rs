//! The local content-addressed store behind the object plane.
//!
//! Every write verifies the object before it becomes visible: the bytes must
//! decode, hash to the requested identifier, and re-encode canonically. A write
//! is acknowledged only after the object directory has been flushed.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use etymon_core::error::Error as CoreError;
use etymon_core::hash::{decode_object, encode_object, hash_payload};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_odb::{Error as OdbError, ObjectDb};
use etymon_storage::sync_filesystem;

/// Largest object the store accepts, in bytes.
pub const MAX_OBJECT_SIZE: u64 = 1 << 30;

/// Largest chunk a single upload request may carry, in bytes.
pub const MAX_CHUNK_SIZE: usize = 64 << 20;

/// Errors from the store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The object is not present.
    #[error("object {0} not found")]
    NotFound(Oid),
    /// The bytes hash to a different identifier.
    #[error("object {expected} does not match the identifier it declares")]
    Mismatch {
        /// Identifier the client requested.
        expected: Oid,
    },
    /// The encoded object is not the canonical form of its payload.
    #[error("object {0} is not canonically encoded")]
    NonCanonical(Oid),
    /// The object is larger than the store allows.
    #[error("object is too large: {0} bytes")]
    TooLarge(u64),
    /// A resumed chunk starts at the wrong offset.
    #[error("upload starts at {found}, expected {expected}")]
    Offset {
        /// Offset the partial file has.
        expected: u64,
        /// Offset the request supplied.
        found: u64,
    },
    /// A range is empty, inverted or past the end.
    #[error("invalid byte range")]
    InvalidRange,
    /// The upload lock was poisoned by a previous panic.
    #[error("the store lock is poisoned")]
    Poisoned,
    /// An object encoding error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// An object database error.
    #[error(transparent)]
    Odb(#[from] OdbError),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// The result of appending one upload chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Upload {
    /// More bytes are needed; this is how many have arrived.
    Incomplete {
        /// Total bytes stored so far.
        received: u64,
    },
    /// The object was verified and committed.
    Complete,
}

/// One interrupted upload on disk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Partial {
    /// Object the upload will become.
    pub oid: Oid,
    /// Bytes received so far.
    pub bytes: u64,
    /// Last modification time.
    pub modified: SystemTime,
}

/// A content-addressed store rooted at a directory.
///
/// `root/objects` is the object database; `root/partials` holds interrupted
/// uploads. A partial file is only a staging area: it is never visible as an
/// object until it hashes correctly.
#[derive(Debug)]
pub struct Store {
    root: PathBuf,
    objects: ObjectDb,
    lock: Mutex<()>,
}

impl Store {
    /// Opens a store, creating neither directory until a write needs it.
    #[must_use]
    pub fn open(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            objects: ObjectDb::open(root.join("objects")),
            root,
            lock: Mutex::new(()),
        }
    }

    /// Returns the store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the object database.
    #[must_use]
    pub fn objects(&self) -> &ObjectDb {
        &self.objects
    }

    /// Returns true when a complete object file exists.
    #[must_use]
    pub fn has(&self, oid: Oid) -> bool {
        self.objects.contains(oid)
    }

    /// Returns the exact stored bytes for an object, verifying them first.
    pub fn get(&self, oid: Oid) -> Result<Vec<u8>, Error> {
        let (kind, payload) = match self.objects.read_raw(oid) {
            Ok(found) => found,
            Err(OdbError::NotFound(_)) => return Err(Error::NotFound(oid)),
            Err(error) => return Err(Error::Odb(error)),
        };
        Ok(encode_object(kind, &payload))
    }

    /// Returns the stored file length, without reading the object.
    pub fn size(&self, oid: Oid) -> Result<u64, Error> {
        match fs::metadata(self.objects.path_for(oid)) {
            Ok(metadata) => Ok(metadata.len()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(Error::NotFound(oid)),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Verifies an encoded object against `oid` without writing it.
    pub fn verify(oid: Oid, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() as u64 > MAX_OBJECT_SIZE {
            return Err(Error::TooLarge(bytes.len() as u64));
        }
        let (kind, payload) = decode_object(bytes)?;
        if hash_payload(kind, payload) != oid {
            return Err(Error::Mismatch { expected: oid });
        }
        if encode_object(kind, payload) != bytes {
            return Err(Error::NonCanonical(oid));
        }
        if kind != ObjectType::Blob {
            let canonical = Object::decode(kind, payload)?.encode_payload()?;
            if canonical != payload {
                return Err(Error::NonCanonical(oid));
            }
        }
        Ok(())
    }

    /// Writes one encoded object after verifying it against `oid`.
    ///
    /// A mismatched or non-canonical object is rejected before any file is
    /// created. The acknowledgement is durable: the object directory is synced
    /// before this returns.
    pub fn put_encoded(&self, oid: Oid, bytes: &[u8]) -> Result<(), Error> {
        let _guard = self.lock.lock().map_err(|_| Error::Poisoned)?;
        self.put_encoded_locked(oid, bytes)
    }

    fn put_encoded_locked(&self, oid: Oid, bytes: &[u8]) -> Result<(), Error> {
        Self::verify(oid, bytes)?;
        if self.objects.contains(oid) {
            match self.get(oid) {
                Ok(existing) if existing == bytes => {
                    let _ = fs::remove_file(self.partial_path(oid));
                    sync_filesystem(self.objects.root())?;
                    return Ok(());
                }
                Ok(_) => return Err(Error::Mismatch { expected: oid }),
                Err(Error::NotFound(_)) => {}
                Err(Error::Odb(OdbError::Corrupt { .. } | OdbError::Mismatch(_))) => {
                    self.objects.remove(oid)?;
                }
                Err(error) => return Err(error),
            }
        }
        let (kind, payload) = decode_object(bytes)?;
        self.objects.write_raw(kind, payload)?;
        // A complete put supersedes any interrupted upload for the same id.
        let _ = fs::remove_file(self.partial_path(oid));
        sync_filesystem(self.objects.root())?;
        Ok(())
    }

    /// Returns how many bytes of an interrupted upload are on disk.
    pub fn partial_offset(&self, oid: Oid) -> Result<u64, Error> {
        match fs::metadata(self.partial_path(oid)) {
            Ok(metadata) => Ok(metadata.len()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Appends one chunk to an upload and commits it when the object is complete.
    ///
    /// `start` must equal the current partial length. The chunk is written and
    /// synced before the answer, so a client that retries after a lost response
    /// resumes from the offset the server reports.
    pub fn append(&self, oid: Oid, start: u64, total: u64, chunk: &[u8]) -> Result<Upload, Error> {
        if total > MAX_OBJECT_SIZE {
            return Err(Error::TooLarge(total));
        }
        if chunk.len() > MAX_CHUNK_SIZE {
            return Err(Error::TooLarge(chunk.len() as u64));
        }
        let end = start
            .checked_add(chunk.len() as u64)
            .ok_or(Error::InvalidRange)?;
        if end > total {
            return Err(Error::InvalidRange);
        }

        let _guard = self.lock.lock().map_err(|_| Error::Poisoned)?;
        let current = self.partial_offset(oid)?;
        if start != current {
            return Err(Error::Offset {
                expected: current,
                found: start,
            });
        }

        let path = self.partial_path(oid);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        file.write_all(chunk)?;
        file.sync_data()?;
        drop(file);

        if end == total {
            let bytes = fs::read(&path)?;
            match self.put_encoded_locked(oid, &bytes) {
                Ok(()) => {
                    let _ = fs::remove_file(&path);
                    Ok(Upload::Complete)
                }
                Err(error) => {
                    // A wrong object must not leave a poisoned partial behind:
                    // retrying the same bytes would fail forever.
                    let _ = fs::remove_file(&path);
                    Err(error)
                }
            }
        } else {
            Ok(Upload::Incomplete { received: end })
        }
    }

    /// Verifies a partial upload whose bytes are all present and commits it.
    ///
    /// This is the recovery path for a crash after the last chunk was written
    /// but before the final verification. The partial must already hold `total`
    /// bytes.
    pub fn finalize(&self, oid: Oid, total: u64) -> Result<(), Error> {
        if total > MAX_OBJECT_SIZE {
            return Err(Error::TooLarge(total));
        }
        let _guard = self.lock.lock().map_err(|_| Error::Poisoned)?;
        let current = self.partial_offset(oid)?;
        if current != total {
            return Err(Error::Offset {
                expected: current,
                found: total,
            });
        }
        let bytes = match fs::read(self.partial_path(oid)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(oid));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        match self.put_encoded_locked(oid, &bytes) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(self.partial_path(oid));
                Err(error)
            }
        }
    }

    /// Removes an interrupted upload. Returns false when it was already absent.
    pub fn discard_partial(&self, oid: Oid) -> Result<bool, Error> {
        let _guard = self.lock.lock().map_err(|_| Error::Poisoned)?;
        match fs::remove_file(self.partial_path(oid)) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(Error::Io(error)),
        }
    }

    /// Lists interrupted uploads.
    pub fn partials(&self) -> Result<Vec<Partial>, Error> {
        let root = self.root.join("partials");
        let entries = match fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::Io(error)),
        };
        let mut partials = Vec::new();
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            for file in fs::read_dir(entry.path())? {
                let file = file?;
                let metadata = file.metadata()?;
                if !metadata.is_file() {
                    continue;
                }
                let name = file.file_name().to_string_lossy().into_owned();
                let fanout = entry.file_name().to_string_lossy().into_owned();
                let hex = format!("{fanout}{name}");
                let Ok(oid) = Oid::from_hex(&hex) else {
                    continue;
                };
                partials.push(Partial {
                    oid,
                    bytes: metadata.len(),
                    modified: metadata.modified()?,
                });
            }
        }
        partials.sort_by_key(|partial| partial.modified);
        Ok(partials)
    }

    /// Removes abandoned uploads by age and keeps the rest under the byte and
    /// count limits. Returns the number removed.
    pub fn prune_partials(
        &self,
        max_age: Duration,
        max_bytes: u64,
        max_count: u64,
    ) -> Result<usize, Error> {
        let _guard = self.lock.lock().map_err(|_| Error::Poisoned)?;
        let now = SystemTime::now();
        let mut partials = self.partials()?;
        let mut removed = 0;
        let mut bytes = partials.iter().map(|partial| partial.bytes).sum::<u64>();
        let mut remaining = Vec::new();
        for partial in partials.drain(..) {
            let expired = !max_age.is_zero()
                && now
                    .duration_since(partial.modified)
                    .is_ok_and(|age| age > max_age);
            if expired {
                fs::remove_file(self.partial_path(partial.oid))?;
                bytes = bytes.saturating_sub(partial.bytes);
                removed += 1;
            } else {
                remaining.push(partial);
            }
        }
        let index = 0;
        while index < remaining.len() {
            let over_bytes = max_bytes > 0 && bytes > max_bytes;
            let over_count = max_count > 0 && remaining.len() as u64 > max_count;
            if !over_bytes && !over_count {
                break;
            }
            let partial = remaining.remove(index);
            fs::remove_file(self.partial_path(partial.oid))?;
            bytes = bytes.saturating_sub(partial.bytes);
            removed += 1;
        }
        Ok(removed)
    }

    fn partial_path(&self, oid: Oid) -> PathBuf {
        let hex = oid.to_hex();
        self.root.join("partials").join(&hex[..2]).join(&hex[2..])
    }
}

#[cfg(test)]
mod tests {
    use etymon_core::hash::{encode_object, hash_payload};
    use etymon_core::object::ObjectType;
    use etymon_core::oid::Oid;

    use super::*;

    fn blob(bytes: &[u8]) -> (Oid, Vec<u8>) {
        let encoded = encode_object(ObjectType::Blob, bytes);
        (hash_payload(ObjectType::Blob, bytes), encoded)
    }

    #[test]
    fn a_verified_object_round_trips() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, bytes) = blob(b"hello\n");
        store.put_encoded(oid, &bytes).expect("put");
        assert!(store.has(oid));
        assert_eq!(store.get(oid).expect("get"), bytes);
    }

    #[test]
    fn a_mismatched_object_is_not_written() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, _) = blob(b"other\n");
        let (_, wrong) = blob(b"hello\n");
        assert!(matches!(
            store.put_encoded(oid, &wrong),
            Err(Error::Mismatch { .. })
        ));
        assert!(!store.has(oid));
        assert!(matches!(store.get(oid), Err(Error::NotFound(_))));
    }

    #[test]
    fn a_malformed_object_is_rejected_before_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let oid = Oid::from_bytes([3; 32]);
        assert!(matches!(
            store.put_encoded(oid, b"\x01\x05abc"),
            Err(Error::Core(_))
        ));
        assert!(!store.has(oid));
    }

    #[test]
    fn an_interrupted_upload_resumes_at_its_offset() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, bytes) = blob(b"0123456789");
        assert_eq!(
            store
                .append(oid, 0, bytes.len() as u64, &bytes[..4])
                .expect("append"),
            Upload::Incomplete { received: 4 }
        );
        assert_eq!(store.partial_offset(oid).expect("offset"), 4);
        assert_eq!(
            store
                .append(oid, 4, bytes.len() as u64, &bytes[4..])
                .expect("append"),
            Upload::Complete
        );
        assert_eq!(store.partial_offset(oid).expect("offset"), 0);
        assert_eq!(store.get(oid).expect("get"), bytes);
    }

    #[test]
    fn a_chunk_at_the_wrong_offset_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, bytes) = blob(b"0123456789");
        store
            .append(oid, 0, bytes.len() as u64, &bytes[..4])
            .expect("append");
        assert!(matches!(
            store.append(oid, 0, bytes.len() as u64, &bytes[4..]),
            Err(Error::Offset {
                expected: 4,
                found: 0
            })
        ));
    }

    #[test]
    fn a_wrong_object_discards_the_partial_upload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, _) = blob(b"expected\n");
        let (_, wrong) = blob(b"wrong\n");
        assert!(matches!(
            store.append(oid, 0, wrong.len() as u64, &wrong),
            Err(Error::Mismatch { .. })
        ));
        assert_eq!(store.partial_offset(oid).expect("offset"), 0);
        assert!(!store.has(oid));
    }

    #[test]
    fn partial_pruning_removes_expired_and_excess_uploads() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (first, first_bytes) = blob(b"first partial\n");
        let (second, second_bytes) = blob(b"second partial\n");
        store
            .append(first, 0, first_bytes.len() as u64, &first_bytes[..2])
            .expect("first");
        store
            .append(second, 0, second_bytes.len() as u64, &second_bytes[..2])
            .expect("second");
        assert_eq!(store.partials().expect("partials").len(), 2);

        assert_eq!(
            store
                .prune_partials(Duration::ZERO, 0, 1)
                .expect("prune count"),
            1
        );
        assert_eq!(store.partials().expect("partials").len(), 1);
        std::thread::sleep(Duration::from_millis(2));
        assert_eq!(
            store
                .prune_partials(Duration::from_nanos(1), 0, 0)
                .expect("prune age"),
            1
        );
        assert!(store.partials().expect("partials").is_empty());
    }

    #[test]
    fn a_complete_put_discards_a_partial_upload() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, bytes) = blob(b"0123456789");
        store
            .append(oid, 0, bytes.len() as u64, &bytes[..4])
            .expect("append");
        store.put_encoded(oid, &bytes).expect("put");
        assert_eq!(store.partial_offset(oid).expect("offset"), 0);
        assert_eq!(store.get(oid).expect("get"), bytes);
    }

    #[test]
    fn a_complete_partial_can_be_finalized() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let (oid, bytes) = blob(b"0123456789");
        // The client announced one more byte than it sent, so the chunk is
        // staged but not finalized.
        assert_eq!(
            store
                .append(oid, 0, bytes.len() as u64 + 1, &bytes)
                .expect("append"),
            Upload::Incomplete {
                received: bytes.len() as u64
            }
        );
        store.finalize(oid, bytes.len() as u64).expect("finalize");
        assert_eq!(store.partial_offset(oid).expect("offset"), 0);
        assert_eq!(store.get(oid).expect("get"), bytes);
    }

    #[test]
    fn a_too_large_object_is_refused_before_writing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let oid = Oid::from_bytes([7; 32]);
        assert!(matches!(
            store.append(oid, 0, MAX_OBJECT_SIZE + 1, b"x"),
            Err(Error::TooLarge(_))
        ));
        assert!(!store.has(oid));
    }
}

#[cfg(test)]
mod dictionary_tests {
    use std::fs;

    use etymon_core::hash::{encode_object, hash_payload};
    use etymon_core::object::ObjectType;

    use super::*;

    fn store_with_dictionary(dir: &tempfile::TempDir) -> Store {
        let store = Store::open(dir.path());
        for index in 0..64 {
            let bytes = format!("remote dictionary sample {index}\n")
                .repeat(16)
                .into_bytes();
            store
                .objects()
                .write_object(&etymon_core::object::Object::Blob(bytes))
                .expect("sample");
        }
        let (id, dictionary) = store.objects().train_dictionary(2048).expect("train");
        let directory = store.objects().dictionary_dir();
        fs::create_dir_all(&directory).expect("dictionary directory");
        fs::write(directory.join(format!("{id:08x}.dict")), &dictionary).expect("dictionary");
        fs::write(directory.join("current"), format!("{id:08x}\n")).expect("current");
        Store::open(dir.path())
    }

    #[test]
    fn a_chunked_dictionary_object_round_trips_through_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_dictionary(&dir);
        let payload = b"remote dictionary sample text ".repeat(64 * 1024);
        let oid = hash_payload(ObjectType::Blob, &payload);
        let encoded = encode_object(ObjectType::Blob, &payload);
        store.put_encoded(oid, &encoded).expect("put");
        assert!(store.has(oid));
        assert_eq!(store.get(oid).expect("get"), encoded);
        assert!(store.size(oid).expect("size") < encoded.len() as u64);
        let chunked = store.objects().chunk_oids(oid).expect("chunks");
        assert!(!chunked.is_empty());
        assert!(chunked.iter().all(|chunk| store.has(*chunk)));
    }
}
