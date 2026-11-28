//! Object database.
//!
//! One file per object under a two-hex-character fanout directory. Every read is
//! verified against the identifier it was requested by, so a damaged file is an
//! error and never silent corruption.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use etymon_core::error::Error as CoreError;
use etymon_core::hash::{decode_object, encode_object, hash_payload};
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::varint;
use etymon_storage::atomic_write_relaxed;

mod compression;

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
    /// A compressed object frame is malformed.
    #[error("object {oid} has a corrupt compression frame: {message}")]
    Compression {
        /// Identifier the object was requested by.
        oid: Oid,
        /// Detail from the frame decoder.
        message: String,
    },
    /// An encoding error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// A content-addressed object database rooted at a directory.
#[derive(Clone, Debug)]
pub struct ObjectDb {
    root: PathBuf,
    compression: bool,
}

impl ObjectDb {
    /// Opens the database rooted at `root`. The directory is created on first write.
    #[must_use]
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            compression: true,
        }
    }

    /// Opens the database with an explicit stored-object compression setting.
    ///
    /// A format-1 repository passes `false` so new objects keep the v1 byte
    /// representation; a format-2 repository passes `true`.
    #[must_use]
    pub fn open_with_compression(root: impl Into<PathBuf>, compression: bool) -> Self {
        Self {
            root: root.into(),
            compression,
        }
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
    /// A compressed object has no contiguous span and returns `Error::Compressed`.
    pub fn payload_span(&self, oid: Oid) -> Result<(ObjectType, PathBuf, u64, u64), Error> {
        if self.is_compressed(oid)? {
            return Err(Error::Compressed(oid));
        }
        let (kind, _, offset, length) = self.open_payload(oid)?;
        Ok((kind, self.path_for(oid), offset, length))
    }

    fn is_compressed(&self, oid: Oid) -> Result<bool, Error> {
        let mut file = File::open(self.path_for(oid)).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::NotFound(oid)
            } else {
                Error::Io(error)
            }
        })?;
        let mut head = [0u8; 4];
        let read = file.read(&mut head)?;
        Ok(read == head.len() && compression::is_compressed(&head))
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
        if self.is_compressed(oid)? {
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

    /// Returns true when the object file exists.
    #[must_use]
    pub fn contains(&self, oid: Oid) -> bool {
        self.path_for(oid).is_file()
    }

    /// Writes a decoded object and returns its identifier.
    pub fn write_object(&self, object: &Object) -> Result<Oid, Error> {
        self.write_raw(object.kind(), &object.encode_payload()?)
    }

    /// Writes a payload, rejecting anything that is not canonical.
    pub fn write_raw(&self, kind: ObjectType, payload: &[u8]) -> Result<Oid, Error> {
        if kind != ObjectType::Blob {
            let canonical = Object::decode(kind, payload)?.encode_payload()?;
            if canonical != payload {
                return Err(Error::NonCanonical { kind });
            }
        }
        let oid = hash_payload(kind, payload);
        if self.contains(oid) {
            return Ok(oid);
        }
        let raw = encode_object(kind, payload);
        let stored = if self.compression {
            compression::encode(&raw)?
        } else {
            raw
        };
        atomic_write_relaxed(&self.path_for(oid), &stored)?;
        Ok(oid)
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
        out.sort_unstable();
        Ok(out)
    }

    /// Removes an object file. Returns false when it was already absent.
    pub fn remove(&self, oid: Oid) -> Result<bool, Error> {
        match fs::remove_file(self.path_for(oid)) {
            Ok(()) => Ok(true),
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
        let bytes = match fs::read(self.path_for(oid)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(oid));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let bytes = if compression::is_compressed(&bytes) {
            compression::decode(&bytes).map_err(|message| Error::Compression { oid, message })?
        } else {
            bytes
        };
        let (kind, payload) =
            decode_object(&bytes).map_err(|source| Error::Corrupt { oid, source })?;
        if hash_payload(kind, payload) != oid {
            return Err(Error::Mismatch(oid));
        }
        Ok((kind, payload.to_vec()))
    }
}
