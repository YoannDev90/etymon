//! Objects stored many to a file.
//!
//! One file per object costs a create, a write and a rename per object, and that
//! is a floor no encoder can go under: 200 000 small files take 19 s on an
//! ordinary filesystem before any compression happens. A bundle holds many
//! objects in one append-only file with an index beside it, so adopting a
//! repository costs a few large sequential writes instead of one write per
//! object. Loose objects stay readable, so a repository written before bundles
//! existed keeps working and `repack` folds it in.
//!
//! An entry is either the stored form of an object — the same bytes a loose file
//! holds — or a delta against another entry of the same bundle. A base may itself
//! be a delta, so an object is read by following its chain down to a whole entry;
//! `repack` stops the chains at eight links and the reader refuses a longer one.

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use etymon_core::object::ObjectType;
use etymon_core::oid::{OID_LEN, Oid};

use crate::Error;

/// Index magic, version and entry width.
pub(crate) const MAGIC: &[u8; 8] = b"ETYBNDL1";
const VERSION: u32 = 1;
pub(crate) const ENTRY_LEN: usize = OID_LEN + 8 + 4 + 1 + 1 + OID_LEN;

/// The entry holds a delta against `base` instead of the object's payload.
pub(crate) const FLAG_DELTA: u8 = 1;

/// One object's place in a bundle.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Entry {
    /// Object identifier, and the index sort key.
    pub oid: Oid,
    /// Byte offset of the entry in the data file.
    pub offset: u64,
    /// Stored length in bytes.
    pub length: u32,
    /// Object type.
    pub kind: ObjectType,
    /// [`FLAG_DELTA`] when the bytes are a delta against `base`.
    pub flags: u8,
    /// The delta base, or [`Oid::ZERO`] when the entry is whole.
    pub base: Oid,
}

impl Entry {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(self.oid.as_bytes());
        out.extend_from_slice(&self.offset.to_le_bytes());
        out.extend_from_slice(&self.length.to_le_bytes());
        out.push(self.kind.as_byte());
        out.push(self.flags);
        out.extend_from_slice(self.base.as_bytes());
    }

    fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let oid = Oid::from_bytes(bytes[..OID_LEN].try_into().expect("32 bytes"));
        let offset = u64::from_le_bytes(bytes[32..40].try_into().expect("8 bytes"));
        let length = u32::from_le_bytes(bytes[40..44].try_into().expect("4 bytes"));
        let kind = ObjectType::from_byte(bytes[44]).map_err(|_| Error::BundleFormat {
            message: format!("unknown object type {}", bytes[44]),
        })?;
        let flags = bytes[45];
        let base = Oid::from_bytes(bytes[46..].try_into().expect("32 bytes"));
        Ok(Entry {
            oid,
            offset,
            length,
            kind,
            flags,
            base,
        })
    }
}

/// A bundle's index, mapped rather than read.
///
/// Mapping keeps a command that consults two objects from paying for the two
/// hundred thousand it does not: the header is checked, the order and the types
/// are walked once (a search on an unsorted index would answer wrongly), and an
/// entry is decoded only when it is found. The checksum of the whole index is
/// [`BundleIndex::verify_checksum`]'s job, which `fsck` calls; a wrong entry is
/// still caught when the object it points at fails its own hash.
#[derive(Debug)]
pub(crate) struct BundleIndex {
    /// The `.bundle` file this index describes.
    pub data: PathBuf,
    map: memmap2::Mmap,
    count: usize,
    path: PathBuf,
}

impl BundleIndex {
    /// Maps an index file and checks everything a lookup relies on.
    pub fn open(path: &Path) -> Result<Self, Error> {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        let len = metadata.len() as usize;
        if len < 16 + OID_LEN {
            return Err(Error::BundleFormat {
                message: format!("{path:?} is too short to hold an index"),
            });
        }
        // SAFETY: an index is written by `atomic_write_relaxed`, which renames a
        // complete file into place and never edits one, so these bytes cannot
        // change under the mapping even when another process publishes a bundle.
        #[allow(unsafe_code)]
        let map = unsafe { memmap2::Mmap::map(&file) }.map_err(std::io::Error::other)?;
        let bytes: &[u8] = &map;
        if &bytes[..8] != MAGIC {
            return Err(Error::BundleFormat {
                message: format!("{path:?} does not start with the bundle magic"),
            });
        }
        let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes"));
        if version != VERSION {
            return Err(Error::BundleFormat {
                message: format!("{path:?} has index version {version}"),
            });
        }
        let count = u32::from_le_bytes(bytes[12..16].try_into().expect("4 bytes")) as usize;
        let expected = 16 + count * ENTRY_LEN + OID_LEN;
        if bytes.len() != expected {
            return Err(Error::BundleFormat {
                message: format!(
                    "{path:?} holds {} bytes, an index of {count} entries needs {expected}",
                    bytes.len()
                ),
            });
        }
        // Walking every entry is what makes the search sound, and it is also the
        // last millisecond a command pays before it starts. The verdict is kept
        // beside the index under the two numbers that identify the file, and a
        // cache that is missing, stale or unreadable costs one walk.
        if !verdict_matches(path, &metadata) {
            let mut previous: Option<Oid> = None;
            for chunk in bytes[16..16 + count * ENTRY_LEN].as_chunks::<ENTRY_LEN>().0 {
                let oid = Oid::from_bytes(chunk[..OID_LEN].try_into().expect("32 bytes"));
                if previous.is_some_and(|previous| oid <= previous) {
                    return Err(Error::BundleFormat {
                        message: format!("{path:?} is not sorted by object id at {oid}"),
                    });
                }
                previous = Some(oid);
                ObjectType::from_byte(chunk[44]).map_err(|_| Error::BundleFormat {
                    message: format!("{path:?} names an unknown object type {}", chunk[44]),
                })?;
            }
            write_verdict(path, &metadata);
        }
        Ok(Self {
            data: path.with_extension("bundle"),
            map,
            count,
            path: path.to_path_buf(),
        })
    }

    fn chunk(&self, position: usize) -> &[u8] {
        let start = 16 + position * ENTRY_LEN;
        &self.map[start..start + ENTRY_LEN]
    }

    /// Decodes one entry. The position must be below [`BundleIndex::len`].
    #[must_use]
    pub fn entry(&self, position: usize) -> Entry {
        Entry::decode(self.chunk(position)).expect("an index entry is checked at open")
    }

    /// Every object identifier of the index, in order.
    pub fn oids(&self) -> impl Iterator<Item = Oid> + '_ {
        (0..self.count).map(|position| {
            Oid::from_bytes(
                self.chunk(position)[..OID_LEN]
                    .try_into()
                    .expect("32 bytes"),
            )
        })
    }

    /// Finds one object's entry by binary search over the mapped bytes.
    #[must_use]
    pub fn find(&self, oid: Oid) -> Option<Entry> {
        let (mut low, mut high) = (0, self.count);
        let target = oid.as_bytes();
        while low < high {
            let middle = low + (high - low) / 2;
            let chunk = self.chunk(middle);
            match chunk[..OID_LEN].cmp(target.as_slice()) {
                std::cmp::Ordering::Less => low = middle + 1,
                std::cmp::Ordering::Greater => high = middle,
                std::cmp::Ordering::Equal => return Some(self.entry(middle)),
            }
        }
        None
    }

    /// Recomputes the index checksum, which opening the index no longer does.
    pub fn verify_checksum(&self) -> Result<(), Error> {
        let bytes: &[u8] = &self.map;
        let body = 16 + self.count * ENTRY_LEN;
        let checksum = blake3::hash(&bytes[..body]);
        if checksum.as_bytes() != &bytes[body..] {
            return Err(Error::BundleFormat {
                message: format!("{:?} does not match its own checksum", self.path),
            });
        }
        Ok(())
    }
}

/// Writes objects into one bundle file.
#[derive(Debug)]
pub(crate) struct BundleWriter {
    directory: PathBuf,
    temporary: PathBuf,
    file: BufWriter<File>,
    offset: u64,
    hasher: blake3::Hasher,
    entries: Vec<Entry>,
    limit: u64,
}

impl BundleWriter {
    /// Starts a bundle under `<root>/bundles`.
    ///
    /// `limit` bounds the data file; the writer reports [`BundleWriter::full`]
    /// once it is reached so a caller can start the next one.
    pub fn create(root: &Path, limit: u64) -> Result<Self, Error> {
        let directory = root.join("bundles");
        fs::create_dir_all(&directory)?;
        let temporary = directory.join(format!(
            "{}.tmp",
            Oid::from_bytes(*blake3::hash(&std::process::id().to_le_bytes()).as_bytes())
        ));
        let file = File::create(&temporary)?;
        Ok(Self {
            directory,
            temporary,
            file: BufWriter::with_capacity(1 << 20, file),
            offset: 0,
            hasher: blake3::Hasher::new(),
            entries: Vec::new(),
            limit,
        })
    }

    /// Returns true when the data file has reached its size limit.
    #[must_use]
    pub fn full(&self) -> bool {
        self.offset >= self.limit
    }

    /// Appends stored bytes for one object.
    pub fn push(
        &mut self,
        oid: Oid,
        kind: ObjectType,
        stored: &[u8],
        base: Option<Oid>,
    ) -> Result<(), Error> {
        let length = u32::try_from(stored.len()).map_err(|_| Error::BundleFormat {
            message: format!(
                "object {oid} needs {} bytes, more than one entry allows",
                stored.len()
            ),
        })?;
        self.file.write_all(stored)?;
        self.hasher.update(stored);
        self.entries.push(Entry {
            oid,
            offset: self.offset,
            length,
            kind,
            flags: if base.is_some() { FLAG_DELTA } else { 0 },
            base: base.unwrap_or(Oid::ZERO),
        });
        self.offset += stored.len() as u64;
        Ok(())
    }

    /// Writes the index and moves the pair into place.
    ///
    /// Returns the data length and the bundle's identifier, which is the BLAKE3
    /// of its data: two rewrites of the same objects produce the same name.
    pub fn finish(mut self) -> Result<(u64, String), Error> {
        self.file.flush()?;
        let file = self.file.into_inner().map_err(|error| {
            Error::Io(std::io::Error::other(format!("flushing a bundle: {error}")))
        })?;
        // No fsync here: the log entry that names these objects is what makes
        // them durable, and it syncs the filesystem before it is written.
        drop(file);

        let id = Oid::from_bytes(*self.hasher.clone().finalize().as_bytes()).to_hex();
        let mut index = Vec::with_capacity(16 + self.entries.len() * ENTRY_LEN + OID_LEN);
        index.extend_from_slice(MAGIC);
        index.extend_from_slice(&VERSION.to_le_bytes());
        index.extend_from_slice(&(self.entries.len() as u32).to_le_bytes());
        self.entries.sort_unstable_by_key(|entry| entry.oid);
        for entry in &self.entries {
            entry.encode(&mut index);
        }
        index.extend_from_slice(blake3::hash(&index).as_bytes());

        let data_path = self.directory.join(format!("{id}.bundle"));
        let index_path = self.directory.join(format!("{id}.idx"));
        fs::rename(&self.temporary, &data_path)?;
        crate::atomic_write_relaxed(&index_path, &index)?;
        Ok((self.offset, id))
    }
}

/// A validated index remembers the two numbers that identify it.
const VERDICT_MAGIC: &[u8; 8] = b"ETYVRFYD";
const VERDICT_LEN: usize = 8 + 4 + 8 + 8 + 4;

/// Where the verdict of an index lives.
///
/// Beside the store but not in `bundles/`: that directory holds only the pairs
/// `fsck` and `gc` know about, and a cache is not one of them.
fn verdict_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|name| name.to_owned())
        .unwrap_or_default();
    // `<root>/objects/bundles/<id>.idx` -> `<root>/.etymon/bundle-verdicts/<id>.idx.ok`.
    // The store directory is strict about what it holds, and a cache is not an object.
    match path.parent().and_then(Path::parent).and_then(Path::parent) {
        Some(meta) => meta.join("bundle-verdicts").join(name).with_extension("ok"),
        None => path.with_extension("idx.ok"),
    }
}

fn stamp_of(metadata: &fs::Metadata) -> (u64, i64, u32) {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    match modified {
        Some(duration) => (
            metadata.len(),
            duration.as_secs() as i64,
            duration.subsec_nanos(),
        ),
        None => (metadata.len(), -1, 0),
    }
}

/// True when the index file is the one this verdict was written for.
fn verdict_matches(path: &Path, metadata: &fs::Metadata) -> bool {
    let Ok(bytes) = fs::read(verdict_path(path)) else {
        return false;
    };
    if bytes.len() != VERDICT_LEN || &bytes[..8] != VERDICT_MAGIC {
        return false;
    }
    let version = u32::from_le_bytes(bytes[8..12].try_into().expect("4 bytes"));
    let len = u64::from_le_bytes(bytes[12..20].try_into().expect("8 bytes"));
    let secs = i64::from_le_bytes(bytes[20..28].try_into().expect("8 bytes"));
    let nanos = u32::from_le_bytes(bytes[28..32].try_into().expect("4 bytes"));
    version == VERSION && (len, secs, nanos) == stamp_of(metadata)
}

fn write_verdict(path: &Path, metadata: &fs::Metadata) {
    let (len, secs, nanos) = stamp_of(metadata);
    let mut bytes = Vec::with_capacity(VERDICT_LEN);
    bytes.extend_from_slice(VERDICT_MAGIC);
    bytes.extend_from_slice(&VERSION.to_le_bytes());
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(&secs.to_le_bytes());
    bytes.extend_from_slice(&nanos.to_le_bytes());
    // A cache: a store we may not write to simply keeps walking its index.
    let destination = verdict_path(path);
    let _ = destination
        .parent()
        .map_or(Ok(()), fs::create_dir_all)
        .and_then(|()| crate::atomic_write_relaxed(&destination, &bytes));
}
