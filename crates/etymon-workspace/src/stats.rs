//! What the filesystem said when each path was last hashed.
//!
//! This is a cache, never a source of truth. Losing it costs a full scan; a stamp
//! that does not match the filesystem is ignored and the file is read again. It
//! lives next to the overlay, in the same directory, under `stats`.

use std::collections::BTreeMap;

use etymon_core::header::HeaderBlock;
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_repo::worktree::Stamp;

use crate::Error;
use crate::hex;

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

    /// Encodes the stamps as a header block followed by one line per path.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("stats", "1")?;

        let mut out = block.encode();
        out.push(b'\n');
        for (path, stamp) in &self.entries {
            let line = format!(
                "put {} {} {} {} {} {} {}\n",
                stamp.mode.as_byte(),
                stamp.oid,
                stamp.size,
                stamp.mtime,
                stamp.mtime_nanos,
                stamp.inode,
                hex::encode(path),
            );
            out.extend_from_slice(line.as_bytes());
        }
        Ok(out)
    }

    /// Writes the stamps, without the durability the overlay gets.
    ///
    /// A cache that does not survive a crash costs a scan; paying an fsync per
    /// commit for it would cost more than the scan it saves.
    pub fn write(&self, path: &std::path::Path) -> Result<(), Error> {
        std::fs::write(path, self.encode()?)?;
        Ok(())
    }

    /// Reads stamps from disk, falling back to none.
    ///
    /// A missing or unreadable cache costs a full scan and nothing else, so it is
    /// never an error: the file is client state, and a client may lose it.
    #[must_use]
    pub fn read(path: &std::path::Path) -> Self {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| Self::decode(&bytes).ok())
            .unwrap_or_default()
    }

    /// Decodes stamps, rejecting anything unknown or malformed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        if block.get("stats") != Some("1") {
            return Err(Error::UnsupportedOverlayVersion(
                block.get("stats").unwrap_or("").to_string(),
            ));
        }

        let mut entries = BTreeMap::new();
        for line in body.split(|&byte| byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(line)
                .map_err(|_| Error::MalformedEntry(String::from_utf8_lossy(line).into_owned()))?;
            let (path, stamp) = decode_line(text)?;
            entries.insert(path, stamp);
        }
        Ok(Self { entries })
    }
}

fn decode_line(text: &str) -> Result<(Vec<u8>, Stamp), Error> {
    let malformed = || Error::MalformedEntry(text.to_string());
    let mut parts = text.split(' ');
    let mut next = || parts.next().ok_or_else(malformed);

    if next()? != "put" {
        return Err(malformed());
    }
    let mode = EntryMode::from_byte(next()?.parse::<u8>().map_err(|_| malformed())?)?;
    let oid = Oid::from_hex(next()?).map_err(|_| malformed())?;
    let size = next()?.parse::<u64>().map_err(|_| malformed())?;
    let mtime = next()?.parse::<i64>().map_err(|_| malformed())?;
    let mtime_nanos = next()?.parse::<i64>().map_err(|_| malformed())?;
    let inode = next()?.parse::<u64>().map_err(|_| malformed())?;
    let path = hex::decode(next()?)?;

    if parts.next().is_some() {
        return Err(malformed());
    }

    Ok((
        path,
        Stamp {
            oid,
            mode,
            size,
            mtime,
            mtime_nanos,
            inode,
        },
    ))
}
