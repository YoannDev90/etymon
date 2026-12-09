//! # etymon-index
//!
//! Portable, content-addressed artifacts derived from repository objects.
//!
//! An artifact is keyed by `(kind, subject object id, schema version)`. The key
//! is the lookup path; the bytes are named by their BLAKE3 blob identifier and
//! verified on every read. The store is separate from the object database and
//! from source history, so it can be published, fetched or deleted without
//! touching a commit.
//!
//! A [`Manifest`] is the portable unit: it lists every artifact with the blob
//! identifier a remote content-addressed store already understands.

use std::fs;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use etymon_core::Error as CoreError;
use etymon_core::hash::hash_payload;
use etymon_core::header::HeaderBlock;
use etymon_core::object::ObjectType;
use etymon_core::oid::Oid;
use etymon_storage::atomic_write_relaxed;

/// Version of the artifact file format.
pub const ARTIFACT_FORMAT: u32 = 1;

/// Version of the manifest format.
pub const MANIFEST_FORMAT: u32 = 1;

/// Version of the signed-manifest envelope.
pub const SIGNED_MANIFEST_FORMAT: u32 = 1;

/// Errors from the artifact store.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A header or object encoding error.
    #[error(transparent)]
    Core(#[from] CoreError),
    /// An artifact kind is not a safe path component.
    #[error("invalid artifact kind {0:?}")]
    InvalidKind(String),
    /// The artifact is not present.
    #[error("artifact {0} not found")]
    NotFound(Box<Key>),
    /// The stored bytes do not hash to the identifier they declare.
    #[error("artifact {key} declares {declared} but hashes to {found}")]
    Mismatch {
        /// Key being read.
        key: Box<Key>,
        /// Identifier in the file.
        declared: Oid,
        /// Identifier of the bytes.
        found: Oid,
    },
    /// The key already names different immutable bytes.
    #[error("artifact {key} already names {existing}, not {found}")]
    Conflict {
        /// Key being written.
        key: Box<Key>,
        /// Identifier already stored.
        existing: Oid,
        /// Identifier supplied.
        found: Oid,
    },
    /// The artifact file is not canonical.
    #[error("malformed artifact {0}: {1}")]
    Malformed(Box<Key>, String),
    /// The manifest is not canonical.
    #[error("malformed manifest: {0}")]
    MalformedManifest(String),
    /// The signed manifest is not canonical or its signature does not verify.
    #[error("signature error: {0}")]
    Signature(String),
}

/// What a derived artifact describes.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    kind: String,
    schema: u32,
    subject: Oid,
}

impl Key {
    /// Builds a key, validating the kind as a safe path component.
    pub fn new(kind: impl Into<String>, subject: Oid, schema: u32) -> Result<Self, Error> {
        let kind = kind.into();
        let safe = !kind.is_empty()
            && kind.len() <= 64
            && kind.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'-' | b'_' | b'.')
            });
        if !safe {
            return Err(Error::InvalidKind(kind));
        }
        Ok(Self {
            kind,
            schema,
            subject,
        })
    }

    /// The artifact family, such as `semantic-rust`.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The object the artifact is derived from.
    #[must_use]
    pub fn subject(&self) -> Oid {
        self.subject
    }

    /// The schema version of the artifact body.
    #[must_use]
    pub fn schema(&self) -> u32 {
        self.schema
    }

    fn path(&self, root: &Path) -> PathBuf {
        let hex = self.subject.to_hex();
        root.join(&self.kind)
            .join(format!("v{}", self.schema))
            .join(&hex[..2])
            .join(&hex[2..])
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:v{}", self.kind, self.subject.short(), self.schema)
    }
}

/// One stored artifact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    /// What it describes.
    pub key: Key,
    /// Blob identifier of `bytes`.
    pub oid: Oid,
    /// The artifact body.
    pub bytes: Vec<u8>,
}

/// A directory of artifacts.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// Opens a store rooted at `root`; nothing is created until a write.
    #[must_use]
    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Returns the store root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Stores artifact bytes under a key.
    ///
    /// A key is immutable: writing different valid bytes to an existing key is
    /// a conflict, not an overwrite. A file that no longer verifies is not a
    /// value, so it is replaced. Callers that change an artifact's shape bump
    /// its schema version.
    pub fn put(&self, key: Key, bytes: &[u8]) -> Result<Oid, Error> {
        let oid = hash_payload(ObjectType::Blob, bytes);
        let path = key.path(&self.root);
        if path.exists()
            && let Ok(existing) = self.get(&key)
        {
            if existing.oid == oid {
                return Ok(oid);
            }
            return Err(Error::Conflict {
                key: Box::new(key),
                existing: existing.oid,
                found: oid,
            });
        }

        let mut block = HeaderBlock::new();
        block.push("artifact", ARTIFACT_FORMAT.to_string())?;
        block.push("kind", key.kind.clone())?;
        block.push("subject", key.subject.to_hex())?;
        block.push("schema", key.schema.to_string())?;
        block.push("oid", oid.to_hex())?;
        block.push("length", bytes.len().to_string())?;

        let mut encoded = block.encode();
        encoded.push(b'\n');
        encoded.extend_from_slice(bytes);
        atomic_write_relaxed(&path, &encoded)?;
        Ok(oid)
    }

    /// Stores bytes that a manifest already names, verifying the identifier.
    pub fn put_verified(&self, key: Key, oid: Oid, bytes: &[u8]) -> Result<(), Error> {
        let found = hash_payload(ObjectType::Blob, bytes);
        if found != oid {
            return Err(Error::Mismatch {
                key: Box::new(key),
                declared: oid,
                found,
            });
        }
        let stored = self.put(key.clone(), bytes)?;
        if stored != oid {
            return Err(Error::Mismatch {
                key: Box::new(key),
                declared: oid,
                found: stored,
            });
        }
        Ok(())
    }

    /// Reads and verifies one artifact.
    pub fn get(&self, key: &Key) -> Result<Artifact, Error> {
        let path = key.path(&self.root);
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::NotFound(Box::new(key.clone())));
            }
            Err(error) => return Err(Error::Io(error)),
        };
        decode_artifact(key, &bytes)
    }

    /// Returns true when the key names a file.
    #[must_use]
    pub fn contains(&self, key: &Key) -> bool {
        key.path(&self.root).is_file()
    }

    /// Lists keys, optionally restricted to one kind.
    ///
    /// Listing reads directory names, not artifact bodies, so a corrupt artifact
    /// still appears and is reported by [`Store::verify`].
    pub fn list(&self, kind: Option<&str>) -> Result<Vec<Key>, Error> {
        let mut keys = Vec::new();
        let kinds = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(keys),
            Err(error) => return Err(Error::Io(error)),
        };
        for kind_entry in kinds {
            let kind_entry = kind_entry?;
            if !kind_entry.file_type()?.is_dir() {
                continue;
            }
            let kind_name = kind_entry.file_name().to_string_lossy().into_owned();
            if kind_name.starts_with('.') || kind.is_some_and(|wanted| wanted != kind_name) {
                continue;
            }
            for schema_entry in fs::read_dir(kind_entry.path())? {
                let schema_entry = schema_entry?;
                if !schema_entry.file_type()?.is_dir() {
                    continue;
                }
                let schema_name = schema_entry.file_name().to_string_lossy().into_owned();
                let Some(schema) = schema_name
                    .strip_prefix('v')
                    .and_then(|raw| raw.parse::<u32>().ok())
                else {
                    continue;
                };
                for fanout in fs::read_dir(schema_entry.path())? {
                    let fanout = fanout?;
                    if !fanout.file_type()?.is_dir() {
                        continue;
                    }
                    let prefix = fanout.file_name().to_string_lossy().into_owned();
                    for file in fs::read_dir(fanout.path())? {
                        let file = file?;
                        if !file.file_type()?.is_file() {
                            continue;
                        }
                        let rest = file.file_name().to_string_lossy().into_owned();
                        if prefix.len() != 2 || rest.len() != 62 {
                            continue;
                        }
                        let Ok(subject) = Oid::from_hex(&format!("{prefix}{rest}")) else {
                            continue;
                        };
                        let Ok(key) = Key::new(kind_name.clone(), subject, schema) else {
                            continue;
                        };
                        keys.push(key);
                    }
                }
            }
        }
        keys.sort();
        Ok(keys)
    }

    /// Checks every artifact and returns the ones that do not verify.
    pub fn verify(&self) -> Result<Vec<Problem>, Error> {
        let mut problems = Vec::new();
        for key in self.list(None)? {
            if let Err(error) = self.get(&key) {
                problems.push(Problem {
                    key,
                    message: error.to_string(),
                });
            }
        }
        Ok(problems)
    }
}

/// One artifact that failed verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    /// The key that failed.
    pub key: Key,
    /// Why it failed.
    pub message: String,
}

/// One entry in a portable manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Artifact key.
    pub key: Key,
    /// Blob identifier of the body.
    pub oid: Oid,
    /// Body length in bytes.
    pub length: u64,
}

/// A portable list of artifacts, published as one blob.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    /// Entries, sorted by key.
    pub entries: Vec<Entry>,
}

impl Manifest {
    /// Builds a manifest from every artifact in a store.
    pub fn from_store(store: &Store, kind: Option<&str>) -> Result<Self, Error> {
        let mut entries = Vec::new();
        for key in store.list(kind)? {
            let artifact = store.get(&key)?;
            entries.push(Entry {
                key,
                oid: artifact.oid,
                length: artifact.bytes.len() as u64,
            });
        }
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Self { entries })
    }

    /// Encodes the manifest canonically.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("manifest", MANIFEST_FORMAT.to_string())?;
        block.push("count", self.entries.len().to_string())?;
        let mut body = Vec::new();
        for entry in &self.entries {
            body.extend_from_slice(
                format!(
                    "artifact\t{}\t{}\t{}\t{}\t{}\n",
                    entry.key.kind,
                    entry.key.subject.to_hex(),
                    entry.key.schema,
                    entry.oid.to_hex(),
                    entry.length
                )
                .as_bytes(),
            );
        }
        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes and validates a manifest.
    ///
    /// A manifest is canonical: the header order, the sort order and the exact
    /// bytes are all checked, so two encoders cannot disagree about one value.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        let version = MANIFEST_FORMAT.to_string();
        let count = block
            .get("count")
            .ok_or_else(|| Error::MalformedManifest("count is missing".to_string()))?;
        if !headers_are(&block, &[("manifest", version.as_str()), ("count", count)]) {
            return Err(Error::MalformedManifest("unexpected headers".to_string()));
        }
        let count: usize = count
            .parse()
            .map_err(|_| Error::MalformedManifest("count is not a number".to_string()))?;
        let text = std::str::from_utf8(body)
            .map_err(|_| Error::MalformedManifest("body is not text".to_string()))?;
        let mut entries = Vec::new();
        for line in text.lines() {
            let mut parts = line.split('\t');
            if parts.next() != Some("artifact") {
                return Err(Error::MalformedManifest(format!("unknown line {line:?}")));
            }
            let kind = parts
                .next()
                .ok_or_else(|| Error::MalformedManifest("kind is missing".to_string()))?;
            let subject = parts
                .next()
                .and_then(|raw| Oid::from_hex(raw).ok())
                .ok_or_else(|| Error::MalformedManifest("subject is invalid".to_string()))?;
            let schema = parts
                .next()
                .and_then(|raw| raw.parse::<u32>().ok())
                .ok_or_else(|| Error::MalformedManifest("schema is invalid".to_string()))?;
            let oid = parts
                .next()
                .and_then(|raw| Oid::from_hex(raw).ok())
                .ok_or_else(|| Error::MalformedManifest("oid is invalid".to_string()))?;
            let length = parts
                .next()
                .and_then(|raw| raw.parse::<u64>().ok())
                .ok_or_else(|| Error::MalformedManifest("length is invalid".to_string()))?;
            if parts.next().is_some() {
                return Err(Error::MalformedManifest(format!(
                    "extra fields in {line:?}"
                )));
            }
            entries.push(Entry {
                key: Key::new(kind, subject, schema)?,
                oid,
                length,
            });
        }
        if entries.len() != count {
            return Err(Error::MalformedManifest(format!(
                "declares {count} entries, has {}",
                entries.len()
            )));
        }
        if entries.windows(2).any(|pair| pair[0].key >= pair[1].key) {
            return Err(Error::MalformedManifest(
                "entries are not sorted and unique".to_string(),
            ));
        }
        let manifest = Self { entries };
        if manifest.encode()? != bytes {
            return Err(Error::MalformedManifest(
                "the bytes are not the canonical encoding".to_string(),
            ));
        }
        Ok(manifest)
    }

    /// The blob identifier of the encoded manifest.
    pub fn oid(&self) -> Result<Oid, Error> {
        Ok(hash_payload(ObjectType::Blob, &self.encode()?))
    }
}

/// A manifest plus an Ed25519 signature over its canonical bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedManifest {
    /// Blob identifier of the signed manifest.
    pub manifest: Oid,
    /// Ed25519 public key that produced the signature.
    pub signer: [u8; 32],
    /// Ed25519 signature over the manifest bytes.
    pub signature: [u8; 64],
}

impl SignedManifest {
    /// Signs a manifest with `key`.
    pub fn sign(manifest: &Manifest, key: &SigningKey) -> Result<Self, Error> {
        let bytes = manifest.encode()?;
        let signature = key.sign(&bytes);
        Ok(Self {
            manifest: hash_payload(ObjectType::Blob, &bytes),
            signer: key.verifying_key().to_bytes(),
            signature: signature.to_bytes(),
        })
    }

    /// Encodes the envelope canonically.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("signed-index", SIGNED_MANIFEST_FORMAT.to_string())?;
        block.push("manifest", self.manifest.to_hex())?;
        block.push("signer", hex_encode(&self.signer))?;
        block.push("signature", hex_encode(&self.signature))?;
        Ok(block.encode())
    }

    /// Decodes and validates the envelope's canonical form.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        if !body.is_empty() {
            return Err(Error::Signature("unexpected body".to_string()));
        }
        let version = SIGNED_MANIFEST_FORMAT.to_string();
        let manifest = block
            .get("manifest")
            .and_then(|value| Oid::from_hex(value).ok())
            .ok_or_else(|| Error::Signature("manifest is invalid".to_string()))?;
        let signer = block
            .get("signer")
            .and_then(decode_hex_32)
            .ok_or_else(|| Error::Signature("signer is invalid".to_string()))?;
        let signature = block
            .get("signature")
            .and_then(decode_hex_64)
            .ok_or_else(|| Error::Signature("signature is invalid".to_string()))?;
        let signed = Self {
            manifest,
            signer,
            signature,
        };
        if !headers_are(
            &block,
            &[
                ("signed-index", version.as_str()),
                ("manifest", &signed.manifest.to_hex()),
                ("signer", &hex_encode(&signer)),
                ("signature", &hex_encode(&signature)),
            ],
        ) {
            return Err(Error::Signature("unexpected headers".to_string()));
        }
        if signed.encode()? != bytes {
            return Err(Error::Signature(
                "the bytes are not the canonical encoding".to_string(),
            ));
        }
        Ok(signed)
    }

    /// Verifies the signature over `manifest_bytes`.
    ///
    /// When `expected` is supplied, the envelope's signer must match it.
    pub fn verify(
        &self,
        manifest_bytes: &[u8],
        expected: Option<&VerifyingKey>,
    ) -> Result<Oid, Error> {
        if let Some(expected) = expected
            && expected.to_bytes() != self.signer
        {
            return Err(Error::Signature(
                "the envelope was signed by another key".to_string(),
            ));
        }
        let key = VerifyingKey::from_bytes(&self.signer)
            .map_err(|error| Error::Signature(error.to_string()))?;
        let signature = Signature::from_bytes(&self.signature);
        key.verify(manifest_bytes, &signature)
            .map_err(|error| Error::Signature(error.to_string()))?;
        let oid = hash_payload(ObjectType::Blob, manifest_bytes);
        if oid != self.manifest {
            return Err(Error::Signature(
                "the manifest does not hash to the envelope's oid".to_string(),
            ));
        }
        Ok(oid)
    }
}

/// Whether `bytes` looks like a signed-index envelope, valid or not.
///
/// This distinguishes a malformed envelope from a plain manifest: the former is
/// an error worth reporting, the latter may be fetched without `--verify-key`.
#[must_use]
pub fn is_signed_envelope(bytes: &[u8]) -> bool {
    HeaderBlock::parse(bytes).is_ok_and(|(block, _)| block.get("signed-index").is_some())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

fn decode_hex_32(text: &str) -> Option<[u8; 32]> {
    let bytes = decode_hex(text)?;
    bytes.try_into().ok()
}

fn decode_hex_64(text: &str) -> Option<[u8; 64]> {
    let bytes = decode_hex(text)?;
    bytes.try_into().ok()
}

fn decode_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        let high = char::from(pair[0]).to_digit(16)?;
        let low = char::from(pair[1]).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

fn headers_are(block: &HeaderBlock, expected: &[(&str, &str)]) -> bool {
    block.entries().len() == expected.len()
        && block.entries().iter().zip(expected).all(
            |((key, value), (expected_key, expected_value))| {
                key.as_str() == *expected_key && value.as_str() == *expected_value
            },
        )
}

fn decode_artifact(key: &Key, bytes: &[u8]) -> Result<Artifact, Error> {
    let (block, body) = HeaderBlock::parse(bytes)
        .map_err(|error| Error::Malformed(Box::new(key.clone()), error.to_string()))?;
    let declared = block
        .get("artifact")
        .and_then(|raw| raw.parse::<u32>().ok())
        .ok_or_else(|| {
            Error::Malformed(
                Box::new(key.clone()),
                "artifact version is missing".to_string(),
            )
        })?;
    if declared != ARTIFACT_FORMAT {
        return Err(Error::Malformed(
            Box::new(key.clone()),
            format!("unknown artifact version {declared}"),
        ));
    }
    let stored_kind = block
        .get("kind")
        .ok_or_else(|| Error::Malformed(Box::new(key.clone()), "kind is missing".to_string()))?;
    let stored_subject = block
        .get("subject")
        .and_then(|raw| Oid::from_hex(raw).ok())
        .ok_or_else(|| Error::Malformed(Box::new(key.clone()), "subject is invalid".to_string()))?;
    let stored_schema = block
        .get("schema")
        .and_then(|raw| raw.parse::<u32>().ok())
        .ok_or_else(|| Error::Malformed(Box::new(key.clone()), "schema is invalid".to_string()))?;
    if stored_kind != key.kind || stored_subject != key.subject || stored_schema != key.schema {
        return Err(Error::Malformed(
            Box::new(key.clone()),
            "header does not match its path".to_string(),
        ));
    }
    let oid = block
        .get("oid")
        .and_then(|raw| Oid::from_hex(raw).ok())
        .ok_or_else(|| Error::Malformed(Box::new(key.clone()), "oid is invalid".to_string()))?;
    let length = block
        .get("length")
        .and_then(|raw| raw.parse::<u64>().ok())
        .ok_or_else(|| Error::Malformed(Box::new(key.clone()), "length is invalid".to_string()))?;
    if body.len() as u64 != length {
        return Err(Error::Malformed(
            Box::new(key.clone()),
            format!("declares {length} bytes, has {}", body.len()),
        ));
    }
    let subject = key.subject.to_hex();
    let schema = key.schema.to_string();
    let oid_text = oid.to_hex();
    let length_text = length.to_string();
    if !headers_are(
        &block,
        &[
            ("artifact", "1"),
            ("kind", key.kind.as_str()),
            ("subject", subject.as_str()),
            ("schema", schema.as_str()),
            ("oid", oid_text.as_str()),
            ("length", length_text.as_str()),
        ],
    ) {
        return Err(Error::Malformed(
            Box::new(key.clone()),
            "unexpected headers".to_string(),
        ));
    }
    let found = hash_payload(ObjectType::Blob, body);
    if found != oid {
        return Err(Error::Mismatch {
            key: Box::new(key.clone()),
            declared: oid,
            found,
        });
    }
    Ok(Artifact {
        key: key.clone(),
        oid,
        bytes: body.to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn oid(byte: u8) -> Oid {
        Oid::from_bytes([byte; 32])
    }

    #[test]
    fn artifacts_round_trip_and_are_content_addressed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let key = Key::new("semantic-rust", oid(1), 2).expect("key");
        let first = store.put(key.clone(), b"one").expect("put");
        let second = store.put(key.clone(), b"one").expect("put");
        assert_eq!(first, second);
        let artifact = store.get(&key).expect("get");
        assert_eq!(artifact.bytes, b"one");
        assert_eq!(artifact.oid, first);
    }

    #[test]
    fn a_key_is_immutable() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let key = Key::new("symbol-graph", oid(2), 1).expect("key");
        store.put(key.clone(), b"one").expect("put");
        let error = store.put(key, b"two").expect_err("conflict");
        assert!(matches!(error, Error::Conflict { .. }));
    }

    #[test]
    fn a_corrupt_artifact_is_reported_not_returned() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let key = Key::new("commit-graph", oid(3), 1).expect("key");
        store.put(key.clone(), b"payload").expect("put");
        let path = key.path(dir.path());
        let mut bytes = fs::read(&path).expect("read");
        let last = bytes.last_mut().expect("byte");
        *last ^= 1;
        fs::write(&path, bytes).expect("write");
        assert!(store.get(&key).is_err());
        let problems = store.verify().expect("verify");
        assert_eq!(problems.len(), 1);
        assert_eq!(problems[0].key, key);
    }

    #[test]
    fn a_corrupt_artifact_is_replaced_by_a_verified_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let key = Key::new("commit-graph", oid(8), 1).expect("key");
        store.put(key.clone(), b"payload").expect("put");
        let path = key.path(dir.path());
        fs::write(&path, b"not an artifact").expect("write");
        assert!(store.get(&key).is_err());
        store.put(key.clone(), b"payload").expect("repair");
        assert_eq!(store.get(&key).expect("get").bytes, b"payload");
    }

    #[test]
    fn a_manifest_round_trips_and_is_sorted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        let one = Key::new("semantic-rust", oid(4), 1).expect("key");
        let two = Key::new("semantic-python", oid(5), 1).expect("key");
        store.put(two.clone(), b"python").expect("put");
        store.put(one.clone(), b"rust").expect("put");
        let manifest = Manifest::from_store(&store, None).expect("manifest");
        assert_eq!(manifest.entries.len(), 2);
        assert!(manifest.entries[0].key < manifest.entries[1].key);
        let decoded = Manifest::decode(&manifest.encode().expect("encode")).expect("decode");
        assert_eq!(decoded, manifest);
        assert_eq!(manifest.oid().expect("oid"), decoded.oid().expect("oid"));
    }

    #[test]
    fn a_signed_manifest_round_trips_and_rejects_tampering() {
        use ed25519_dalek::SigningKey;

        let key = SigningKey::from_bytes(&[7u8; 32]);
        let manifest = Manifest::default();
        let signed = SignedManifest::sign(&manifest, &key).expect("sign");
        let encoded = signed.encode().expect("encode");
        let decoded = SignedManifest::decode(&encoded).expect("decode");
        assert_eq!(decoded, signed);
        assert_eq!(
            decoded
                .verify(
                    &manifest.encode().expect("bytes"),
                    Some(&key.verifying_key())
                )
                .expect("verify"),
            manifest.oid().expect("oid")
        );

        let mut tampered = manifest.encode().expect("bytes");
        tampered.push(b'x');
        assert!(
            decoded
                .verify(&tampered, Some(&key.verifying_key()))
                .is_err()
        );
    }

    #[test]
    fn a_manifest_rejects_a_non_canonical_encoding() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        store
            .put(Key::new("semantic-rust", oid(9), 1).expect("key"), b"a")
            .expect("put");
        let manifest = Manifest::from_store(&store, None).expect("manifest");
        let mut bytes = manifest.encode().expect("encode");
        bytes.push(b'\n');
        assert!(Manifest::decode(&bytes).is_err());
    }

    #[test]
    fn listing_can_filter_by_kind() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = Store::open(dir.path());
        store
            .put(Key::new("semantic-rust", oid(6), 1).expect("key"), b"a")
            .expect("put");
        store
            .put(Key::new("semantic-python", oid(7), 1).expect("key"), b"b")
            .expect("put");
        assert_eq!(store.list(None).expect("list").len(), 2);
        assert_eq!(store.list(Some("semantic-rust")).expect("list").len(), 1);
    }
}
