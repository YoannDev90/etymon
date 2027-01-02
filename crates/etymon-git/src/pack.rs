//! Packfile and pack-index reader.
//!
//! Git stores most reachable objects in packfiles after a clone or a garbage
//! collection. The reader resolves the index to offsets, inflates the requested
//! entry, follows `OFS_DELTA` and `REF_DELTA` bases and applies the delta.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::ZlibDecoder;

use super::{Error, GitHash, GitKind, GitObject, GitOid};

const INDEX_MAGIC: [u8; 4] = [0xff, 0x74, 0x4f, 0x63];
const MAX_DELTA_DEPTH: usize = 128;

/// How much decoded pack payload the reader keeps for delta bases.
///
/// A base is usually shared by the deltas that follow it in the pack, so a cache
/// saves the re-inflation of a chain. It used to keep every object it had ever
/// read, which on `git/git` is the whole 4.25 GB of payload and a peak of 8.5 GiB;
/// this keeps the recent bases and drops the rest.
const CACHE_BYTES: usize = 256 * 1024 * 1024;

/// Every pack under `objects/pack`, indexed by object id.
pub(crate) struct PackSet {
    object_dirs: Vec<PathBuf>,
    hash: GitHash,
    packs: Vec<PackFile>,
    locations: HashMap<GitOid, Location>,
    cache: HashMap<(usize, u64), GitObject>,
    /// Insertion order, so the cache can drop what it has held longest.
    order: VecDeque<(usize, u64)>,
    cached_bytes: usize,
    budget: usize,
}

struct PackFile {
    path: PathBuf,
    /// Kept open: a real repository has one pack and hundreds of thousands of
    /// objects in it, and an open per object costs more than the read.
    handle: Option<File>,
}

#[derive(Clone, Copy)]
struct Location {
    pack: usize,
    offset: u64,
}

impl PackSet {
    /// Scans `objects/pack` and parses every `.idx` it finds.
    pub(crate) fn open(object_dirs: &[PathBuf], hash: GitHash) -> Result<Self, Error> {
        let mut paths = Vec::new();
        for objects in object_dirs {
            let directory = objects.join("pack");
            let mut found = match fs::read_dir(&directory) {
                Ok(entries) => entries
                    .map(|entry| entry.map(|entry| entry.path()))
                    .collect::<Result<Vec<_>, _>>()?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
                Err(error) => return Err(Error::Io(error)),
            };
            paths.append(&mut found);
        }
        paths.sort();
        paths.dedup();

        let mut set = Self {
            object_dirs: object_dirs.to_vec(),
            hash,
            packs: Vec::new(),
            locations: HashMap::new(),
            cache: HashMap::new(),
            order: VecDeque::new(),
            cached_bytes: 0,
            budget: CACHE_BYTES,
        };
        for path in paths {
            if path.extension().and_then(OsStr::to_str) != Some("idx") {
                continue;
            }
            let (entries, checksum) = read_index(&path, hash)?;
            let pack_path = path.with_extension("pack");
            validate_pack(&pack_path, entries.len(), &checksum, hash)?;
            let pack = set.packs.len();
            set.packs.push(PackFile {
                path: pack_path,
                handle: None,
            });
            for (oid, offset) in entries {
                set.locations.insert(oid, Location { pack, offset });
            }
        }
        Ok(set)
    }

    /// Reads and verifies one object, preferring a pack.
    pub(crate) fn read(&mut self, oid: GitOid) -> Result<GitObject, Error> {
        let Some(location) = self.locations.get(&oid).copied() else {
            // A ref-delta base may be loose even when its delta is packed.
            return super::read_loose(&self.object_dirs, oid);
        };
        let object = self.read_at(location.pack, location.offset, 0)?;
        let mut raw = Vec::with_capacity(object.payload.len() + 32);
        raw.extend_from_slice(object.kind.name().as_bytes());
        raw.push(b' ');
        raw.extend_from_slice(object.payload.len().to_string().as_bytes());
        raw.push(0);
        raw.extend_from_slice(&object.payload);
        if self.hash.digest(&raw) != oid {
            return Err(Error::Malformed(format!(
                "packed Git object {} does not hash to its name",
                oid.to_hex()
            )));
        }
        Ok(object)
    }

    fn read_at(&mut self, pack: usize, offset: u64, depth: usize) -> Result<GitObject, Error> {
        if let Some(object) = self.cache.get(&(pack, offset)) {
            return Ok(object.clone());
        }
        if depth > MAX_DELTA_DEPTH {
            return Err(Error::Malformed(
                "Git delta chain is deeper than the supported limit".to_string(),
            ));
        }

        let path = self.packs[pack].path.clone();
        let file = match self.packs[pack].handle.take() {
            Some(file) => file,
            None => File::open(&path)?,
        };
        let mut file = file;
        file.seek(SeekFrom::Start(offset))?;
        let (entry_kind, size, base) = read_entry_header(&mut file, offset, self.hash.byte_len())?;
        let mut decoder = ZlibDecoder::new(file);
        let mut data = Vec::new();
        let inflated = decoder.read_to_end(&mut data);
        // The handle goes back before anything else touches the pack, including
        // the delta recursion below.
        self.packs[pack].handle = Some(decoder.into_inner());
        inflated?;
        if data.len() as u64 != size {
            return Err(Error::Malformed(format!(
                "packed object at {} offset {offset} declares {size} bytes but carries {}",
                path.display(),
                data.len()
            )));
        }

        let object = match entry_kind {
            1 => GitObject {
                kind: GitKind::Commit,
                payload: data,
            },
            2 => GitObject {
                kind: GitKind::Tree,
                payload: data,
            },
            3 => GitObject {
                kind: GitKind::Blob,
                payload: data,
            },
            4 => GitObject {
                kind: GitKind::Tag,
                payload: data,
            },
            6 => {
                let base_offset = match base {
                    Some(Base::Offset(offset)) => offset,
                    _ => {
                        return Err(Error::Malformed(
                            "ofs-delta entry has no base offset".to_string(),
                        ));
                    }
                };
                let base = self.read_at(pack, base_offset, depth + 1)?;
                GitObject {
                    kind: base.kind,
                    payload: apply_delta(&base.payload, &data)?,
                }
            }
            7 => {
                let base_oid = match base {
                    Some(Base::Ref(oid)) => oid,
                    _ => {
                        return Err(Error::Malformed(
                            "ref-delta entry has no base object id".to_string(),
                        ));
                    }
                };
                let base = self.read(base_oid)?;
                GitObject {
                    kind: base.kind,
                    payload: apply_delta(&base.payload, &data)?,
                }
            }
            other => {
                return Err(Error::Unsupported(format!("Git pack object type {other}")));
            }
        };
        self.remember((pack, offset), &object);
        Ok(object)
    }

    /// Keeps a decoded object for later delta bases, within the cache budget.
    fn remember(&mut self, key: (usize, u64), object: &GitObject) {
        if self.cache.contains_key(&key) {
            return;
        }
        self.cached_bytes += object.payload.len();
        self.order.push_back(key);
        self.cache.insert(key, object.clone());
        while self.cached_bytes > self.budget {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(dropped) = self.cache.remove(&oldest) {
                self.cached_bytes -= dropped.payload.len();
            }
        }
    }
}

enum Base {
    Offset(u64),
    Ref(GitOid),
}

fn read_entry_header(
    file: &mut File,
    offset: u64,
    hash_len: usize,
) -> Result<(u8, u64, Option<Base>), Error> {
    let first = read_byte(file)?;
    let kind = (first >> 4) & 0x07;
    let mut size = u64::from(first & 0x0f);
    let mut shift = 4;
    let mut byte = first;
    while byte & 0x80 != 0 {
        if shift >= 64 {
            return Err(Error::Malformed(
                "Git pack object size overflows".to_string(),
            ));
        }
        byte = read_byte(file)?;
        size |= u64::from(byte & 0x7f) << shift;
        shift += 7;
    }

    let base = match kind {
        6 => {
            let mut byte = read_byte(file)?;
            let mut distance = u64::from(byte & 0x7f);
            while byte & 0x80 != 0 {
                byte = read_byte(file)?;
                distance = distance
                    .checked_add(1)
                    .and_then(|value| value.checked_mul(128))
                    .map(|value| value | u64::from(byte & 0x7f))
                    .ok_or_else(|| {
                        Error::Malformed("Git ofs-delta distance overflows".to_string())
                    })?;
            }
            let before = offset.checked_sub(distance).ok_or_else(|| {
                Error::Malformed("Git ofs-delta points before the pack start".to_string())
            })?;
            Some(Base::Offset(before))
        }
        7 => {
            let mut oid = vec![0u8; hash_len];
            file.read_exact(&mut oid)?;
            Some(Base::Ref(GitOid::from_raw(&oid)?))
        }
        _ => None,
    };
    Ok((kind, size, base))
}

fn read_byte(file: &mut File) -> Result<u8, Error> {
    let mut byte = [0u8; 1];
    file.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, Error> {
    let mut pos = 0;
    let base_size = read_varint(delta, &mut pos)?;
    let result_size = read_varint(delta, &mut pos)?;
    if base_size != base.len() as u64 {
        return Err(Error::Malformed(format!(
            "Git delta expects a {base_size}-byte base but receives {}",
            base.len()
        )));
    }
    if result_size > usize::MAX as u64 {
        return Err(Error::Malformed(
            "Git delta result is too large for this platform".to_string(),
        ));
    }
    let mut out = Vec::with_capacity(result_size as usize);
    while pos < delta.len() {
        let opcode = delta[pos];
        pos += 1;
        if opcode & 0x80 != 0 {
            let mut offset = 0u64;
            for index in 0..4 {
                if opcode & (1 << index) != 0 {
                    offset |= u64::from(read_delta_byte(delta, &mut pos)?) << (8 * index);
                }
            }
            let mut size = 0u64;
            for index in 0..3 {
                if opcode & (1 << (4 + index)) != 0 {
                    size |= u64::from(read_delta_byte(delta, &mut pos)?) << (8 * index);
                }
            }
            if size == 0 {
                size = 0x10000;
            }
            let end = offset
                .checked_add(size)
                .ok_or_else(|| Error::Malformed("Git delta copy overflows".to_string()))?;
            let start = usize::try_from(offset)
                .map_err(|_| Error::Malformed("Git delta copy offset is too large".to_string()))?;
            let end = usize::try_from(end)
                .map_err(|_| Error::Malformed("Git delta copy end is too large".to_string()))?;
            let slice = base.get(start..end).ok_or_else(|| {
                Error::Malformed("Git delta copy points outside its base".to_string())
            })?;
            out.extend_from_slice(slice);
        } else if opcode != 0 {
            let length = usize::from(opcode);
            let end = pos
                .checked_add(length)
                .ok_or_else(|| Error::Malformed("Git delta insert overflows".to_string()))?;
            let slice = delta
                .get(pos..end)
                .ok_or_else(|| Error::Malformed("Git delta insert is truncated".to_string()))?;
            out.extend_from_slice(slice);
            pos = end;
        } else {
            return Err(Error::Malformed(
                "Git delta uses the reserved zero opcode".to_string(),
            ));
        }
    }
    if out.len() as u64 != result_size {
        return Err(Error::Malformed(format!(
            "Git delta produced {} bytes instead of {result_size}",
            out.len()
        )));
    }
    Ok(out)
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64, Error> {
    let mut value = 0u64;
    let mut shift = 0;
    loop {
        let byte = read_delta_byte(data, pos)?;
        if shift >= 64 {
            return Err(Error::Malformed("Git delta size overflows".to_string()));
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
    }
}

fn read_delta_byte(data: &[u8], pos: &mut usize) -> Result<u8, Error> {
    let byte = *data
        .get(*pos)
        .ok_or_else(|| Error::Malformed("Git delta is truncated".to_string()))?;
    *pos += 1;
    Ok(byte)
}

type IndexEntries = Vec<(GitOid, u64)>;

fn read_index(path: &Path, hash: GitHash) -> Result<(IndexEntries, Vec<u8>), Error> {
    let bytes = fs::read(path)?;
    let hash_len = hash.byte_len();
    if bytes.len() < 2 * hash_len + 4 {
        return Err(Error::Malformed(format!(
            "pack index {} is too short",
            path.display()
        )));
    }
    let digest = hash.digest(&bytes[..bytes.len() - hash_len]);
    if digest.as_bytes() != &bytes[bytes.len() - hash_len..] {
        return Err(Error::Malformed(format!(
            "pack index {} has a bad checksum",
            path.display()
        )));
    }
    let entries = if bytes.starts_with(&INDEX_MAGIC) {
        read_index_v2(path, &bytes, hash)?
    } else {
        read_index_v1(path, &bytes, hash)?
    };
    let checksum = bytes[bytes.len() - 2 * hash_len..bytes.len() - hash_len].to_vec();
    Ok((entries, checksum))
}

fn read_index_v1(path: &Path, bytes: &[u8], hash: GitHash) -> Result<IndexEntries, Error> {
    let hash_len = hash.byte_len();
    let count = be_u32(bytes, 255 * 4)? as usize;
    let entry_start: usize = 256 * 4;
    let entry_size = 4usize
        .checked_add(hash_len)
        .ok_or_else(|| Error::Malformed("pack index v1 size overflows".to_string()))?;
    let entries_size = count
        .checked_mul(entry_size)
        .ok_or_else(|| Error::Malformed("pack index v1 size overflows".to_string()))?;
    let expected = entry_start
        .checked_add(entries_size)
        .and_then(|value| value.checked_add(2 * hash_len))
        .ok_or_else(|| Error::Malformed("pack index v1 size overflows".to_string()))?;
    if bytes.len() != expected {
        return Err(Error::Malformed(format!(
            "pack index {} v1 has the wrong length",
            path.display()
        )));
    }
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let start = entry_start + index * entry_size;
        let offset = u64::from(be_u32(bytes, start)?);
        let oid = GitOid::from_raw(&bytes[start + 4..start + 4 + hash_len])?;
        entries.push((oid, offset));
    }
    Ok(entries)
}

fn read_index_v2(path: &Path, bytes: &[u8], hash: GitHash) -> Result<IndexEntries, Error> {
    let hash_len = hash.byte_len();
    let version = be_u32(bytes, 4)?;
    if version != 2 {
        return Err(Error::Unsupported(format!(
            "Git pack index version {version}"
        )));
    }
    let count = be_u32(bytes, 8 + 255 * 4)? as usize;
    let oid_start: usize = 8 + 256 * 4;
    let oid_size = count
        .checked_mul(hash_len)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let crc_start = oid_start
        .checked_add(oid_size)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let offset_size = count
        .checked_mul(4)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let offset_start = crc_start
        .checked_add(offset_size)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let large_start = offset_start
        .checked_add(offset_size)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let minimum = large_start
        .checked_add(2 * hash_len)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    if bytes.len() < minimum {
        return Err(Error::Malformed(format!(
            "pack index {} v2 is truncated",
            path.display()
        )));
    }

    let mut offsets = Vec::with_capacity(count);
    let mut large_count = 0usize;
    for index in 0..count {
        let raw = be_u32(bytes, offset_start + index * 4)?;
        if raw & 0x8000_0000 != 0 {
            large_count = large_count.max((raw & 0x7fff_ffff) as usize + 1);
        }
        offsets.push(raw);
    }
    let large_size = large_count
        .checked_mul(8)
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    let expected = large_start
        .checked_add(large_size)
        .and_then(|value| value.checked_add(2 * hash_len))
        .ok_or_else(|| Error::Malformed("pack index v2 size overflows".to_string()))?;
    if bytes.len() != expected {
        return Err(Error::Malformed(format!(
            "pack index {} v2 has the wrong length",
            path.display()
        )));
    }

    let mut entries = Vec::with_capacity(count);
    for (index, raw) in offsets.into_iter().enumerate() {
        let start = oid_start + index * hash_len;
        let oid = GitOid::from_raw(&bytes[start..start + hash_len])?;
        let offset = if raw & 0x8000_0000 != 0 {
            let large = (raw & 0x7fff_ffff) as usize;
            be_u64(bytes, large_start + large * 8)?
        } else {
            u64::from(raw)
        };
        entries.push((oid, offset));
    }
    Ok(entries)
}

fn validate_pack(
    path: &Path,
    entries: usize,
    index_checksum: &[u8],
    hash: GitHash,
) -> Result<(), Error> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let hash_len = hash.byte_len();
    if length < 12 + hash_len as u64 {
        return Err(Error::Malformed(format!(
            "packfile {} is too short",
            path.display()
        )));
    }
    let mut header = [0u8; 12];
    file.read_exact(&mut header)?;
    if &header[..4] != b"PACK" {
        return Err(Error::Malformed(format!(
            "packfile {} has no PACK signature",
            path.display()
        )));
    }
    let version = u32::from_be_bytes(header[4..8].try_into().expect("length checked"));
    if version != 2 && version != 3 {
        return Err(Error::Unsupported(format!("Git pack version {version}")));
    }
    let count = u32::from_be_bytes(header[8..12].try_into().expect("length checked")) as usize;
    if count != entries {
        return Err(Error::Malformed(format!(
            "packfile {} holds {count} objects but its index lists {entries}",
            path.display()
        )));
    }
    file.seek(SeekFrom::End(-(hash_len as i64)))?;
    let mut trailer = vec![0u8; hash_len];
    file.read_exact(&mut trailer)?;
    if trailer.as_slice() != index_checksum {
        return Err(Error::Malformed(format!(
            "packfile {} and its index disagree on the pack checksum",
            path.display()
        )));
    }
    Ok(())
}

fn be_u32(bytes: &[u8], offset: usize) -> Result<u32, Error> {
    let slice = bytes
        .get(offset..offset + 4)
        .ok_or_else(|| Error::Malformed("pack file is truncated".to_string()))?;
    Ok(u32::from_be_bytes(
        slice.try_into().expect("length checked"),
    ))
}

fn be_u64(bytes: &[u8], offset: usize) -> Result<u64, Error> {
    let slice = bytes
        .get(offset..offset + 8)
        .ok_or_else(|| Error::Malformed("pack file is truncated".to_string()))?;
    Ok(u64::from_be_bytes(
        slice.try_into().expect("length checked"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blob(bytes: usize) -> GitObject {
        GitObject {
            kind: GitKind::Blob,
            payload: vec![0; bytes],
        }
    }

    fn empty(budget: usize) -> PackSet {
        PackSet {
            object_dirs: Vec::new(),
            hash: GitHash::Sha1,
            packs: Vec::new(),
            locations: HashMap::new(),
            cache: HashMap::new(),
            order: VecDeque::new(),
            cached_bytes: 0,
            budget,
        }
    }

    #[test]
    fn the_cache_drops_what_it_has_held_longest() {
        let mut set = empty(10);
        set.remember((0, 0), &blob(6));
        set.remember((0, 1), &blob(6));
        assert_eq!(set.cache.len(), 1, "the first entry is evicted");
        assert!(set.cache.contains_key(&(0, 1)));
        assert_eq!(set.cached_bytes, 6);
    }

    #[test]
    fn remembering_a_key_twice_counts_it_once() {
        let mut set = empty(1024);
        set.remember((0, 0), &blob(6));
        set.remember((0, 0), &blob(6));
        assert_eq!(set.cache.len(), 1);
        assert_eq!(set.order.len(), 1);
        assert_eq!(set.cached_bytes, 6);
    }

    #[test]
    fn an_object_larger_than_the_budget_is_not_kept() {
        let mut set = empty(4);
        set.remember((0, 0), &blob(64));
        assert!(set.cache.is_empty());
        assert_eq!(set.cached_bytes, 0);
    }
}
