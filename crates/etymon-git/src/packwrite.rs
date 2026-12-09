//! Packfile writer for export.
//!
//! Objects are streamed to a temporary pack file as they are exported, so the
//! writer never holds the whole history in memory. Objects are stored whole,
//! without deltas: the pack is valid and Git can repack it later. Writing an
//! index beside the pack makes the result usable without running
//! `git index-pack` first.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::ZlibEncoder;
use sha1::{Digest, Sha1};
use sha2::Sha256;

use super::{Error, GitHash, GitKind, GitOid, atomic_write_relaxed};

/// Writes one pack and its index while the exporter walks the object graph.
pub(super) struct PackWriter {
    file: File,
    temp: Option<PathBuf>,
    hash: GitHash,
    entries: Vec<Entry>,
    count: u32,
}

struct Entry {
    oid: GitOid,
    offset: u64,
    crc: u32,
}

impl PackWriter {
    /// Creates a temporary pack file under `<git-dir>/objects/pack`.
    pub(super) fn create(git_dir: &Path, hash: GitHash) -> Result<Self, Error> {
        let directory = git_dir.join("objects").join("pack");
        fs::create_dir_all(&directory)?;
        let (file, temp) = create_temp(&directory)?;
        let mut writer = Self {
            file,
            temp: Some(temp),
            hash,
            entries: Vec::new(),
            count: 0,
        };
        writer.file.write_all(b"PACK")?;
        writer.file.write_all(&2u32.to_be_bytes())?;
        // The object count is known only after the walk; patch it in `finish`.
        writer.file.write_all(&0u32.to_be_bytes())?;
        Ok(writer)
    }

    /// Appends one whole object and returns its Git identifier.
    pub(super) fn add(&mut self, kind: GitKind, payload: &[u8]) -> Result<GitOid, Error> {
        let oid = super::git_object_oid(kind, payload, self.hash);
        let offset = self.file.stream_position()?;
        let mut crc = crc32fast::Hasher::new();
        let mut header = Vec::with_capacity(16);
        write_object_header(&mut header, kind, payload.len() as u64);
        crc.update(&header);
        self.file.write_all(&header)?;
        let mut encoder = ZlibEncoder::new(
            CrcWriter {
                inner: &mut self.file,
                crc: &mut crc,
            },
            Compression::default(),
        );
        encoder.write_all(payload)?;
        encoder.finish()?;
        self.entries.push(Entry {
            oid,
            offset,
            crc: crc.finalize(),
        });
        self.count = self
            .count
            .checked_add(1)
            .ok_or_else(|| Error::Unsupported("too many objects for one pack".to_string()))?;
        Ok(oid)
    }

    /// Patches the count, appends the trailer and writes the index.
    pub(super) fn finish(mut self) -> Result<(), Error> {
        self.file.seek(SeekFrom::Start(8))?;
        self.file.write_all(&self.count.to_be_bytes())?;
        self.file.seek(SeekFrom::End(0))?;

        let checksum = hash_file(&mut self.file, self.hash)?;
        self.file.write_all(checksum.as_bytes())?;
        self.file.sync_all()?;

        let temp = self.temp.take().expect("temporary pack path");
        let directory = temp
            .parent()
            .expect("temporary pack has a parent")
            .to_path_buf();
        let name = checksum.to_hex();
        let pack = directory.join(format!("pack-{name}.pack"));
        fs::rename(&temp, &pack)?;

        let index = build_index(&self.entries, checksum, self.hash);
        if let Err(error) =
            atomic_write_relaxed(&directory.join(format!("pack-{name}.idx")), &index)
        {
            // Leave the target retryable: no pack without its index.
            let _ = fs::remove_file(&pack);
            return Err(error.into());
        }
        Ok(())
    }
}

impl Drop for PackWriter {
    fn drop(&mut self) {
        if let Some(temp) = self.temp.take() {
            let _ = fs::remove_file(temp);
        }
    }
}

struct CrcWriter<'a> {
    inner: &'a mut File,
    crc: &'a mut crc32fast::Hasher,
}

impl Write for CrcWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buffer)?;
        self.crc.update(&buffer[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn create_temp(directory: &Path) -> Result<(File, PathBuf), Error> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_nanos());
    for attempt in 0..100u32 {
        let path = directory.join(format!(
            ".pack-tmp-{}-{nanos}-{attempt}",
            std::process::id()
        ));
        // Read as well as write: `hash_file` reads the pack back to checksum it.
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file, path)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(Error::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot create a temporary pack file",
    )))
}

fn hash_file(file: &mut File, hash: GitHash) -> Result<GitOid, Error> {
    file.seek(SeekFrom::Start(0))?;
    match hash {
        GitHash::Sha1 => {
            let mut hasher = Sha1::new();
            copy_into(file, &mut hasher)?;
            Ok(GitOid::from_bytes(hasher.finalize().into()))
        }
        GitHash::Sha256 => {
            let mut hasher = Sha256::new();
            copy_into(file, &mut hasher)?;
            Ok(GitOid::from_sha256(hasher.finalize().into()))
        }
    }
}

fn copy_into<D: Digest>(file: &mut File, hasher: &mut D) -> Result<(), Error> {
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(());
        }
        hasher.update(&buffer[..read]);
    }
}

fn build_index(entries: &[Entry], checksum: GitOid, hash: GitHash) -> Vec<u8> {
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|left, right| left.oid.as_bytes().cmp(right.oid.as_bytes()));

    let mut index = Vec::new();
    index.extend_from_slice(b"\xfftOc");
    index.extend_from_slice(&2u32.to_be_bytes());
    let mut fanout = [0u32; 256];
    for entry in &sorted {
        fanout[usize::from(entry.oid.as_bytes()[0])] += 1;
    }
    let mut running = 0u32;
    for count in fanout {
        running += count;
        index.extend_from_slice(&running.to_be_bytes());
    }
    for entry in &sorted {
        index.extend_from_slice(entry.oid.as_bytes());
    }
    for entry in &sorted {
        index.extend_from_slice(&entry.crc.to_be_bytes());
    }
    let mut large = Vec::new();
    for entry in &sorted {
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
    index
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
