//! What the filesystem said when each path was last hashed.
//!
//! This is a cache, never a source of truth. Losing it costs a full scan; a stamp
//! that does not match the filesystem is ignored and the path is looked at again.
//!
//! Two maps: one for directories, so a directory whose timestamp did not move can
//! be read from here instead of being listed, and one for files, so a file whose
//! numbers did not move is not read again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use etymon_core::oid::{OID_LEN, Oid};
use etymon_core::tree::EntryMode;

use crate::Error;
use crate::worktree::Stamp;

const MAGIC: &[u8] = b"etymon index\n";
const VERSION: u8 = 2;

/// What the filesystem said about a directory when it was last listed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirStamp {
    /// Modification time, in seconds.
    pub mtime: i64,
    /// Nanoseconds part of the modification time.
    pub mtime_nanos: i64,
}

impl DirStamp {
    /// Reads the stamp from filesystem metadata.
    #[must_use]
    pub fn from_metadata(metadata: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            mtime: metadata.mtime(),
            mtime_nanos: metadata.mtime_nsec(),
        }
    }
}

/// Stamps for the paths of a working tree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Index {
    dirs: BTreeMap<Vec<u8>, DirStamp>,
    files: BTreeMap<Vec<u8>, Stamp>,
    watcher: Option<(i64, u64)>,
}

impl Index {
    /// Returns the directory stamps, sorted by path.
    #[must_use]
    pub fn dirs(&self) -> &BTreeMap<Vec<u8>, DirStamp> {
        &self.dirs
    }

    /// Returns the file stamps, sorted by path.
    #[must_use]
    pub fn files(&self) -> &BTreeMap<Vec<u8>, Stamp> {
        &self.files
    }

    /// Replaces both maps.
    pub fn replace(&mut self, dirs: BTreeMap<Vec<u8>, DirStamp>, files: BTreeMap<Vec<u8>, Stamp>) {
        self.dirs = dirs;
        self.files = files;
        self.watcher = None;
    }

    /// Returns the watcher instance and version these stamps were taken under.
    ///
    /// The daemon's watcher reports paths by version, so a set of stamps is only
    /// cheaper than a scan while the watcher that produced it is still running.
    #[must_use]
    pub fn watcher(&self) -> Option<(i64, u64)> {
        self.watcher
    }

    /// Records the watcher instance and version to ask next time.
    pub fn set_watcher(&mut self, watcher: Option<(i64, u64)>) {
        self.watcher = watcher;
    }

    pub(crate) fn insert_dir(&mut self, path: Vec<u8>, stamp: DirStamp) {
        self.dirs.insert(path, stamp);
    }

    pub(crate) fn insert_file(&mut self, path: Vec<u8>, stamp: Stamp) {
        self.files.insert(path, stamp);
    }

    pub(crate) fn remove_file(&mut self, path: &[u8]) {
        self.files.remove(path);
    }

    /// Returns the stamps taken before `now`, in seconds.
    ///
    /// A path written in the same second as the scan can look unchanged to the
    /// filesystem, whose timestamps are coarser than the clock. Its stamp is not
    /// trusted, so it is looked at again rather than assumed.
    #[must_use]
    pub fn trusted_before(&self, now: i64) -> Self {
        let files: BTreeMap<Vec<u8>, Stamp> = self
            .files
            .iter()
            .filter(|(_, stamp)| stamp.mtime < now)
            .map(|(path, stamp)| (path.clone(), *stamp))
            .collect();
        let mut dirs: BTreeMap<Vec<u8>, DirStamp> = self
            .dirs
            .iter()
            .filter(|(_, stamp)| stamp.mtime < now)
            .map(|(path, stamp)| (path.clone(), *stamp))
            .collect();

        // `walk` takes a directory's names from the cache when its own stamp is
        // trusted. If any path below it was dropped, those names would omit the
        // dropped path, so the directory must be listed instead. Dropping the
        // ancestors is enough; the dropped path itself is absent from the map.
        let mut forced: BTreeSet<Vec<u8>> = BTreeSet::new();
        for path in self.files.keys() {
            if !files.contains_key(path) {
                add_ancestors(path, &mut forced);
            }
        }
        for path in self.dirs.keys() {
            if !dirs.contains_key(path) {
                add_ancestors(path, &mut forced);
            }
        }
        for path in forced {
            dirs.remove(&path);
        }

        Self {
            dirs,
            files,
            watcher: self.watcher,
        }
    }

    /// Encodes the stamps: a banner, then directories, then files.
    ///
    /// Paths are byte strings and neighbours share their directory, so each entry
    /// carries only the part that differs from the entry before it. Identifiers are
    /// raw, not hex: half of a text line per file is the hex of a 32-byte hash.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MAGIC.len() + 8 + self.files.len() * 64);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        match self.watcher {
            Some((started, version)) => {
                out.push(1);
                varint(&mut out, zigzag(started));
                varint(&mut out, version);
            }
            None => out.push(0),
        }

        varint(&mut out, self.dirs.len() as u64);
        let mut previous: &[u8] = b"";
        for (path, stamp) in &self.dirs {
            let shared = common_prefix(previous, path);
            varint(&mut out, shared as u64);
            varint(&mut out, (path.len() - shared) as u64);
            out.extend_from_slice(&path[shared..]);
            varint(&mut out, zigzag(stamp.mtime));
            varint(&mut out, zigzag(stamp.mtime_nanos));
            previous = path;
        }

        varint(&mut out, self.files.len() as u64);
        let mut previous: &[u8] = b"";
        for (path, stamp) in &self.files {
            let shared = common_prefix(previous, path);
            varint(&mut out, shared as u64);
            varint(&mut out, (path.len() - shared) as u64);
            out.extend_from_slice(&path[shared..]);
            out.push(stamp.mode.as_byte());
            out.extend_from_slice(stamp.oid.as_bytes());
            varint(&mut out, stamp.size);
            varint(&mut out, zigzag(stamp.mtime));
            varint(&mut out, zigzag(stamp.mtime_nanos));
            varint(&mut out, stamp.inode);
            previous = path;
        }
        out
    }

    /// Writes the stamps, without the durability the overlay gets.
    ///
    /// A cache that does not survive a crash costs a scan; paying an fsync per
    /// commit for it would cost more than the scan it saves.
    pub fn write(&self, path: &Path) -> Result<(), Error> {
        std::fs::write(path, self.encode())?;
        Ok(())
    }

    /// Reads stamps from disk, falling back to none.
    ///
    /// A missing or unreadable cache costs a full scan and nothing else, so it is
    /// never an error: the file is client state, and a client may lose it.
    #[must_use]
    pub fn read(path: &Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| Self::decode(&bytes).ok())
            .unwrap_or_default()
    }

    /// Decodes stamps, rejecting anything unknown or malformed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let body = bytes
            .strip_prefix(MAGIC)
            .ok_or_else(|| malformed("no banner"))?;
        let (&version, body) = body.split_first().ok_or_else(|| malformed("no version"))?;
        if version != VERSION {
            return Err(Error::UnsupportedStatsVersion(version));
        }

        let mut reader = Reader { bytes: body };

        let watcher = match reader.byte()? {
            0 => None,
            1 => Some((unzigzag(reader.varint()?), reader.varint()?)),
            _ => return Err(malformed("watcher flag")),
        };

        let count = reader.length("directory count")?;
        let mut dirs = BTreeMap::new();
        let mut previous: Vec<u8> = Vec::new();
        for _ in 0..count {
            let path = reader.path(&previous)?;
            let stamp = DirStamp {
                mtime: unzigzag(reader.varint()?),
                mtime_nanos: unzigzag(reader.varint()?),
            };
            dirs.insert(path.clone(), stamp);
            previous = path;
        }

        let count = reader.length("file count")?;
        let mut files = BTreeMap::new();
        let mut previous: Vec<u8> = Vec::new();
        for _ in 0..count {
            let path = reader.path(&previous)?;
            let mode = EntryMode::from_byte(reader.byte()?)?;
            let oid: [u8; OID_LEN] = reader
                .take(OID_LEN)?
                .try_into()
                .map_err(|_| malformed("short identifier"))?;
            let stamp = Stamp {
                oid: Oid::from_bytes(oid),
                mode,
                size: reader.varint()?,
                mtime: unzigzag(reader.varint()?),
                mtime_nanos: unzigzag(reader.varint()?),
                inode: reader.varint()?,
            };
            files.insert(path.clone(), stamp);
            previous = path;
        }

        if !reader.is_empty() {
            return Err(malformed("trailing bytes"));
        }
        Ok(Self {
            dirs,
            files,
            watcher,
        })
    }
}

fn malformed(what: &str) -> Error {
    Error::MalformedStats(what.to_string())
}

fn add_ancestors(path: &[u8], out: &mut BTreeSet<Vec<u8>>) {
    out.insert(Vec::new());
    for (index, &byte) in path.iter().enumerate() {
        if byte == b'/' {
            out.insert(path[..index].to_vec());
        }
    }
}

fn common_prefix(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(a, b)| a == b).count()
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn zigzag(value: i64) -> u64 {
    ((value << 1) ^ (value >> 63)) as u64
}

fn unzigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        if len > self.bytes.len() {
            return Err(malformed("truncated entry"));
        }
        let (taken, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn length(&mut self, what: &str) -> Result<usize, Error> {
        usize::try_from(self.varint()?).map_err(|_| malformed(what))
    }

    fn path(&mut self, previous: &[u8]) -> Result<Vec<u8>, Error> {
        let shared = self.length("shared prefix")?;
        if shared > previous.len() {
            return Err(malformed("shared prefix beyond the previous path"));
        }
        let suffix = self.length("suffix")?;
        let mut path = previous[..shared].to_vec();
        path.extend_from_slice(self.take(suffix)?);
        Ok(path)
    }

    fn varint(&mut self) -> Result<u64, Error> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let byte = self.byte()?;
            if shift > 63 {
                return Err(malformed("varint too long"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_stamp(oid: u8) -> Stamp {
        Stamp {
            oid: Oid::from_bytes([oid; 32]),
            mode: EntryMode::File,
            size: 1_000,
            mtime: 1_700_000_000,
            mtime_nanos: 123_456_789,
            inode: 42,
        }
    }

    fn sample() -> Index {
        let mut index = Index::default();
        index.replace(
            BTreeMap::from([
                (
                    Vec::new(),
                    DirStamp {
                        mtime: 1_700_000_000,
                        mtime_nanos: 1,
                    },
                ),
                (
                    b"src".to_vec(),
                    DirStamp {
                        mtime: 1_700_000_001,
                        mtime_nanos: 2,
                    },
                ),
                (
                    b"src/a".to_vec(),
                    DirStamp {
                        mtime: -3,
                        mtime_nanos: -4,
                    },
                ),
            ]),
            BTreeMap::from([
                (b"src/a.rs".to_vec(), file_stamp(1)),
                (b"src/a/b.rs".to_vec(), file_stamp(2)),
                (b"src/b.rs".to_vec(), file_stamp(3)),
                (b"src/\xff\xfe.bin".to_vec(), file_stamp(4)),
                (
                    b"src/old.rs".to_vec(),
                    Stamp {
                        mtime: -5,
                        mtime_nanos: -1,
                        ..file_stamp(5)
                    },
                ),
            ]),
        );
        index.set_watcher(Some((1_700_000_000, 12)));
        index
    }

    #[test]
    fn a_round_trip_keeps_every_stamp() {
        let index = sample();
        assert_eq!(Index::decode(&index.encode()).expect("decode"), index);
    }

    #[test]
    fn an_empty_cache_is_a_banner_and_a_version() {
        let index = Index::default();
        let bytes = index.encode();
        assert_eq!(bytes.len(), MAGIC.len() + 4);
        assert_eq!(Index::decode(&bytes).expect("decode"), index);
    }

    #[test]
    fn a_truncated_cache_is_rejected() {
        let bytes = sample().encode();
        for cut in MAGIC.len() + 1..bytes.len() {
            assert!(
                Index::decode(&bytes[..cut]).is_err(),
                "a cache cut at {cut} was accepted"
            );
        }
    }

    #[test]
    fn another_version_is_rejected() {
        let mut bytes = sample().encode();
        bytes[MAGIC.len()] = VERSION + 1;
        assert!(matches!(
            Index::decode(&bytes),
            Err(Error::UnsupportedStatsVersion(_))
        ));
    }

    #[test]
    fn a_shared_prefix_beyond_the_previous_path_is_rejected() {
        let mut bytes = MAGIC.to_vec();
        bytes.push(VERSION);
        varint(&mut bytes, 1);
        varint(&mut bytes, 4);
        varint(&mut bytes, 1);
        bytes.push(b'a');
        assert!(matches!(
            Index::decode(&bytes),
            Err(Error::MalformedStats(_))
        ));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(Index::decode(b"not a stats file").is_err());
    }

    #[test]
    fn the_watcher_survives_a_round_trip_and_a_filter() {
        let index = sample();
        assert_eq!(index.watcher(), Some((1_700_000_000, 12)));
        assert_eq!(index.trusted_before(0).watcher(), Some((1_700_000_000, 12)));
        let mut replaced = index.clone();
        replaced.replace(BTreeMap::new(), BTreeMap::new());
        assert_eq!(replaced.watcher(), None, "a fresh scan owes no watcher");
    }

    #[test]
    fn a_stamp_in_the_scan_second_is_not_trusted() {
        let index = sample();

        let trusted = index.trusted_before(1_700_000_002);
        assert!(trusted.dirs().contains_key(&Vec::new()));
        assert!(trusted.dirs().contains_key(b"src".as_slice()));
        assert_eq!(trusted.files().len(), index.files().len());

        // Taken in the same second as the root and the files: not trusted.
        let fresh = index.trusted_before(1_700_000_000);
        assert!(!fresh.dirs().contains_key(&Vec::new()));
        assert!(!fresh.files().contains_key(b"src/a.rs".as_slice()));
    }

    #[test]
    fn a_dropped_file_forces_every_ancestor_to_be_listed() {
        let now = 1_700_000_000;
        let mut index = Index::default();
        index.replace(
            BTreeMap::from([
                (
                    Vec::new(),
                    DirStamp {
                        mtime: now - 10,
                        mtime_nanos: 0,
                    },
                ),
                (
                    b"src".to_vec(),
                    DirStamp {
                        mtime: now - 10,
                        mtime_nanos: 0,
                    },
                ),
            ]),
            BTreeMap::from([(
                b"src/a.rs".to_vec(),
                Stamp {
                    mtime: now,
                    ..file_stamp(1)
                },
            )]),
        );

        let trusted = index.trusted_before(now);
        assert!(trusted.files().is_empty(), "the file is in the scan second");
        assert!(
            trusted.dirs().is_empty(),
            "a cached parent would hide the dropped file"
        );
    }
}
