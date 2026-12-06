//! Packfile writer for export.
//!
//! Objects are stored whole, without deltas: the pack is valid and Git can
//! repack it later. Writing an index beside the pack makes the result usable
//! without running `git index-pack` first.

use std::fs;
use std::io::Write;
use std::path::Path;

use flate2::Compression;
use flate2::write::ZlibEncoder;

use super::{Error, GitHash, GitKind, GitOid, atomic_write_relaxed};

pub(super) fn write_pack(
    git_dir: &Path,
    objects: &mut [(GitOid, GitKind, Vec<u8>)],
    hash: GitHash,
) -> Result<(), Error> {
    objects.sort_by(|left, right| left.0.as_bytes().cmp(right.0.as_bytes()));
    let directory = git_dir.join("objects").join("pack");
    fs::create_dir_all(&directory)?;

    let mut pack = Vec::new();
    pack.extend_from_slice(b"PACK");
    pack.extend_from_slice(&2u32.to_be_bytes());
    pack.extend_from_slice(&(objects.len() as u32).to_be_bytes());
    let mut entries = Vec::with_capacity(objects.len());
    for (oid, kind, payload) in objects.iter() {
        let offset = pack.len() as u64;
        let start = pack.len();
        write_object_header(&mut pack, *kind, payload.len() as u64);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload)?;
        pack.extend_from_slice(&encoder.finish()?);
        entries.push(Entry {
            oid: *oid,
            offset,
            crc: crc32fast::hash(&pack[start..]),
        });
    }
    let checksum = hash.digest(&pack);
    pack.extend_from_slice(checksum.as_bytes());

    let mut index = Vec::new();
    index.extend_from_slice(b"\xfftOc");
    index.extend_from_slice(&2u32.to_be_bytes());
    let mut fanout = [0u32; 256];
    for entry in &entries {
        fanout[usize::from(entry.oid.as_bytes()[0])] += 1;
    }
    let mut running = 0u32;
    for count in fanout {
        running += count;
        index.extend_from_slice(&running.to_be_bytes());
    }
    for entry in &entries {
        index.extend_from_slice(entry.oid.as_bytes());
    }
    for entry in &entries {
        index.extend_from_slice(&entry.crc.to_be_bytes());
    }
    let mut large = Vec::new();
    for entry in &entries {
        if entry.offset < 0x8000_0000 {
            index.extend_from_slice(&(entry.offset as u32).to_be_bytes());
        } else {
            let slot = large.len() as u32;
            large.push(entry.offset);
            index.extend_from_slice(&(0x8000_0000 | slot).to_be_bytes());
        }
    }
    for offset in large {
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(checksum.as_bytes());
    index.extend_from_slice(hash.digest(&index).as_bytes());

    let name = checksum.to_hex();
    atomic_write_relaxed(&directory.join(format!("pack-{name}.pack")), &pack)?;
    atomic_write_relaxed(&directory.join(format!("pack-{name}.idx")), &index)?;
    Ok(())
}

struct Entry {
    oid: GitOid,
    offset: u64,
    crc: u32,
}

fn write_object_header(out: &mut Vec<u8>, kind: GitKind, size: u64) {
    let mut remaining = size;
    let mut byte = (kind.pack_code() << 4) | (remaining & 0x0f) as u8;
    remaining >>= 4;
    while remaining > 0 {
        out.push(byte | 0x80);
        byte = (remaining & 0x7f) as u8;
        remaining >>= 7;
    }
    out.push(byte);
}
