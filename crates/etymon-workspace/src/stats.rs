//! What the filesystem said when each path was last hashed.
//!
//! This is a cache, never a source of truth. Losing it costs a full scan; a stamp
//! that does not match the filesystem is ignored and the file is read again. It
//! lives next to the overlay, in the same directory, under `stats`.

use std::collections::BTreeMap;
use std::path::Path;

use etymon_core::oid::{OID_LEN, Oid};
use etymon_core::tree::EntryMode;
use etymon_repo::worktree::Stamp;

use crate::Error;

const MAGIC: &[u8] = b"etymon stats\n";
const VERSION: u8 = 2;

/// Stamps for the paths of a workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    entries: BTreeMap<Vec<u8>, Stamp>,
}

impl Stats {
    /// Returns the stamps, sorted by path.
    #[must_use]
    pub fn entries(&self) -> &BTreeMap<Vec<u8>, Stamp> {
        &self.entries
    }

    /// Replaces every stamp.
    pub fn replace(&mut self, entries: BTreeMap<Vec<u8>, Stamp>) {
        self.entries = entries;
    }

    /// Returns the stamps taken before `now`, in seconds.
    ///
    /// A file written in the same second as the scan can look unchanged to the
    /// filesystem, whose timestamps are coarser than the clock. Its stamp is not
    /// trusted, so the file is read again rather than assumed.
    #[must_use]
    pub fn trusted_before(&self, now: i64) -> BTreeMap<Vec<u8>, Stamp> {
        self.entries
            .iter()
            .filter(|(_, stamp)| stamp.mtime < now)
            .map(|(path, stamp)| (path.clone(), *stamp))
            .collect()
    }

    /// Encodes the stamps: a banner, then one entry per path, sorted.
    ///
    /// Paths are byte strings and neighbours share their directory, so each entry
    /// carries only the part that differs from the entry before it. Identifiers are
    /// raw, not hex: half of a text line per file is the hex of a 32-byte hash.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(MAGIC.len() + 1 + self.entries.len() * 64);
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        varint(&mut out, self.entries.len() as u64);

        let mut previous: &[u8] = b"";
        for (path, stamp) in &self.entries {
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
        let count = reader.length("count")?;
        let mut entries = BTreeMap::new();
        let mut previous: Vec<u8> = Vec::new();
        for _ in 0..count {
            let shared = reader.length("shared prefix")?;
            if shared > previous.len() {
                return Err(malformed("shared prefix beyond the previous path"));
            }
            let suffix = reader.length("suffix")?;

            let mut path = previous[..shared].to_vec();
            path.extend_from_slice(reader.take(suffix)?);

            let mode = EntryMode::from_byte(reader.byte()?)?;
            let oid: [u8; OID_LEN] = reader
                .take(OID_LEN)?
                .try_into()
                .map_err(|_| malformed("short identifier"))?;
            let oid = Oid::from_bytes(oid);
            let stamp = Stamp {
                oid,
                mode,
                size: reader.varint()?,
                mtime: unzigzag(reader.varint()?),
                mtime_nanos: unzigzag(reader.varint()?),
                inode: reader.varint()?,
            };
            entries.insert(path.clone(), stamp);
            previous = path;
        }
        if !reader.is_empty() {
            return Err(malformed("trailing bytes"));
        }
        Ok(Self { entries })
    }
}

fn malformed(what: &str) -> Error {
    Error::MalformedStats(what.to_string())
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

    fn stamp(oid: u8) -> Stamp {
        Stamp {
            oid: Oid::from_bytes([oid; 32]),
            mode: EntryMode::File,
            size: 1_000,
            mtime: 1_700_000_000,
            mtime_nanos: 123_456_789,
            inode: 42,
        }
    }

    fn sample() -> Stats {
        let mut stats = Stats::default();
        stats.replace(BTreeMap::from([
            (b"src/a.rs".to_vec(), stamp(1)),
            (b"src/a/b.rs".to_vec(), stamp(2)),
            (b"src/b.rs".to_vec(), stamp(3)),
            (b"src/\xff\xfe.bin".to_vec(), stamp(4)),
            (
                b"src/old.rs".to_vec(),
                Stamp {
                    mtime: -5,
                    mtime_nanos: -1,
                    ..stamp(5)
                },
            ),
        ]));
        stats
    }

    #[test]
    fn a_round_trip_keeps_every_stamp() {
        let stats = sample();
        assert_eq!(Stats::decode(&stats.encode()).expect("decode"), stats);
    }

    #[test]
    fn an_empty_cache_is_a_banner_and_a_version() {
        let stats = Stats::default();
        let bytes = stats.encode();
        assert_eq!(bytes.len(), MAGIC.len() + 2);
        assert_eq!(Stats::decode(&bytes).expect("decode"), stats);
    }

    #[test]
    fn a_truncated_cache_is_rejected() {
        let bytes = sample().encode();
        for cut in MAGIC.len() + 1..bytes.len() {
            assert!(
                Stats::decode(&bytes[..cut]).is_err(),
                "a cache cut at {cut} was accepted"
            );
        }
    }

    #[test]
    fn another_version_is_rejected() {
        let mut bytes = sample().encode();
        bytes[MAGIC.len()] = VERSION + 1;
        assert!(matches!(
            Stats::decode(&bytes),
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
            Stats::decode(&bytes),
            Err(Error::MalformedStats(_))
        ));
    }

    #[test]
    fn garbage_is_rejected() {
        assert!(Stats::decode(b"not a stats file").is_err());
    }
}
