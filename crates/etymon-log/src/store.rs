//! Append-only segments with checksummed frames.
//!
//! A frame carries its own checksum, so a crash in the middle of an append costs
//! at most the entry being written: on open, reading stops at the first bad frame
//! and the file is truncated there.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use etymon_core::oid::Oid;
use etymon_core::varint;

use crate::{DEFAULT_MAX_ENTRY_BYTES, Entry, Error, MAX_ENTRY_BYTES_ENV, Snapshot, State};

/// Checksum length in bytes.
const CHECKSUM_LEN: usize = 8;

/// An append-only operation log.
#[derive(Debug)]
pub struct Log {
    dir: PathBuf,
    segment: PathBuf,
    snapshot: PathBuf,
    entries: Vec<Entry>,
    state: State,
    /// State the retained entries start from: the snapshot's state, or the
    /// default when there is no snapshot.
    base: State,
    /// Hash of the last entry, the link the next entry will carry. `None` when the
    /// log starts at a version 1 snapshot, which has no anchor.
    head: Option<Oid>,
    /// Held when this handle is the writer, so that readers can tell an append is
    /// in progress and leave a partial frame alone.
    writer: Option<File>,
}

impl Log {
    /// Opens the log in `dir`, recovering from a torn tail and replaying the entries.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, Error> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        let snapshot = dir.join("snapshot");
        let (mut state, mut head) = match fs::read(&snapshot) {
            Ok(bytes) => {
                let snapshot = Snapshot::decode(&bytes)?;
                (snapshot.state, snapshot.last)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (State::default(), Some(Oid::ZERO))
            }
            Err(error) => return Err(Error::Io(error)),
        };
        let mut segment = find_segment(dir)?
            .unwrap_or_else(|| segment_path(dir, state.sequence.saturating_add(1)));
        let base = state.clone();

        let (entries, state) = match fs::read(&segment) {
            Ok(bytes) => {
                let (payloads, good) = split_frames(&bytes);
                if good < bytes.len() {
                    // A partial tail is either a crash or a write in progress. Only
                    // truncate when no writer holds the lock, and re-read after
                    // taking it, so that a frame that just landed is not cut off.
                    if let Some(file) = lock_segment(&segment, false)? {
                        let bytes = fs::read(&segment)?;
                        let (payloads, good) = split_frames(&bytes);
                        file.set_len(good as u64)?;
                        file.sync_all()?;
                        return Self::replay(dir, segment, snapshot, state, head, payloads);
                    }
                }
                let entries = apply_payloads(payloads, &mut state, &mut head)?;
                (entries, state)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Vec::new(), state),
            Err(error) => return Err(Error::Io(error)),
        };

        if entries.is_empty() && state.sequence > 0 {
            let next = segment_path(dir, state.sequence.saturating_add(1));
            if next != segment {
                let _ = fs::remove_file(&segment);
                segment = next;
            }
        }

        Ok(Self {
            dir: dir.to_path_buf(),
            segment,
            snapshot,
            entries,
            state,
            base,
            head,
            writer: None,
        })
    }

    /// Opens the log as its writer, holding the segment lock until dropped.
    ///
    /// Fails when another writer holds it: two daemons on one repository would
    /// interleave their appends.
    pub fn open_writer(dir: impl AsRef<Path>) -> Result<Self, Error> {
        let dir = dir.as_ref().to_path_buf();
        let log = Self::open(&dir)?;
        let mut file = None;
        for attempt in 0..50 {
            if let Some(held) = lock_segment(&log.segment, false)? {
                file = Some(held);
                break;
            }
            if attempt == 49 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let Some(file) = file else {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "another writer holds the log",
            )));
        };
        // Re-read under the lock: entries may have landed while we waited for it.
        let mut fresh = Self::open(&dir)?;
        fresh.writer = Some(file);
        Ok(fresh)
    }

    fn replay(
        dir: &Path,
        mut segment: PathBuf,
        snapshot: PathBuf,
        mut state: State,
        mut head: Option<Oid>,
        payloads: Vec<&[u8]>,
    ) -> Result<Self, Error> {
        let base = state.clone();
        let entries = apply_payloads(payloads, &mut state, &mut head)?;
        if entries.is_empty() && state.sequence > 0 {
            let next = segment_path(dir, state.sequence.saturating_add(1));
            if next != segment {
                let _ = fs::remove_file(&segment);
                segment = next;
            }
        }

        Ok(Self {
            dir: dir.to_path_buf(),
            segment,
            snapshot,
            entries,
            state,
            base,
            head,
            writer: None,
        })
    }

    /// Appends an entry while holding the segment lock, so that concurrent writers
    /// queue instead of claiming the same sequence number.
    ///
    /// The log is re-read under the lock: the caller's `sequence` was computed from
    /// a state that another writer may have moved on since.
    pub fn append_exclusive(&mut self, mut entry: Entry) -> Result<(), Error> {
        // A writer handle already holds the lock; taking it twice would deadlock.
        let _lock = if self.writer.is_some() {
            None
        } else {
            lock_segment(&self.segment, true)?
        };

        let fresh = Self::open(&self.dir)?;
        entry.sequence = fresh.state.sequence + 1;
        entry.epoch = fresh.state.epoch.max(1);
        entry.previous = fresh.head;

        let mut state = fresh.state.clone();
        state.apply(&entry)?;

        let payload = entry.encode()?;
        check_entry_size(&payload)?;
        append_frame(&self.segment, &payload)?;
        self.head = Some(entry_hash(&payload));
        self.state = state;
        self.entries.push(entry);
        Ok(())
    }

    /// Returns the entries applied so far.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Returns whether an entry with this id is already in the log.
    #[must_use]
    pub fn contains(&self, id: crate::EntryId) -> bool {
        self.entries.iter().any(|entry| entry.id == id)
    }

    /// Returns the state derived from those entries.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Returns the state the retained entries start from.
    #[must_use]
    pub fn base_state(&self) -> &State {
        &self.base
    }

    /// Captures the state at the current sequence, for a snapshot plus tail.
    #[must_use]
    pub fn snapshot(&self) -> Snapshot {
        Snapshot::capture(&self.state, self.head)
    }

    /// Writes a durable snapshot and removes the entries it covers.
    ///
    /// The snapshot is written with `atomic_write`, which fsyncs it before the
    /// segment is rewritten. A crash between the two leaves the snapshot and the
    /// old segment; opening replays only the tail after the snapshot.
    pub fn compact(&mut self) -> Result<Snapshot, Error> {
        let snapshot = self.snapshot();
        self.install_snapshot(&snapshot)?;
        Ok(snapshot)
    }

    /// Installs a snapshot and keeps only the entries after its sequence.
    ///
    /// This is the bootstrap path: a node can start from a snapshot plus the
    /// retained tail instead of replaying the whole log.
    pub fn install_snapshot(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        if snapshot.state.sequence < self.state.sequence {
            return Err(Error::SnapshotBehind {
                local: self.state.sequence,
                snapshot: snapshot.state.sequence,
            });
        }
        let _lock = if self.writer.is_some() {
            None
        } else {
            lock_segment(&self.segment, true)?
        };

        etymon_storage::atomic_write(&self.snapshot, &snapshot.encode())?;
        let tail: Vec<Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.sequence > snapshot.state.sequence)
            .cloned()
            .collect();
        let mut state = snapshot.state.clone();
        let mut head = snapshot.last;
        for entry in &tail {
            state.apply(entry)?;
            head = Some(entry.hash()?);
        }
        self.state = state;
        self.base = snapshot.state.clone();
        self.head = head;
        self.rewrite_segment(&tail)?;
        self.entries = tail;
        Ok(())
    }

    fn rewrite_segment(&mut self, entries: &[Entry]) -> Result<(), Error> {
        let previous = self.segment.clone();
        if entries.is_empty() {
            let next = segment_path(&self.dir, self.state.sequence.saturating_add(1));
            if next != previous {
                let _ = fs::remove_file(&previous);
                self.segment = next;
            }
        } else {
            let first = entries[0].sequence;
            let path = segment_path(&self.dir, first);
            let mut bytes = Vec::new();
            for entry in entries {
                let payload = entry.encode()?;
                bytes.extend_from_slice(&encode_frame(&payload));
            }
            etymon_storage::atomic_write(&path, &bytes)?;
            if path != previous {
                let _ = fs::remove_file(&previous);
            }
            self.segment = path;
        }
        if self.writer.is_some() && self.segment != previous {
            self.writer = None;
            self.writer =
                Some(lock_segment(&self.segment, true)?.expect("a blocking lock is always held"));
        }
        Ok(())
    }

    /// Appends an entry, then applies it. An invalid entry writes nothing.
    pub fn append(&mut self, mut entry: Entry) -> Result<(), Error> {
        entry.previous = self.head;
        let mut state = self.state.clone();
        state.apply(&entry)?;

        let payload = entry.encode()?;
        check_entry_size(&payload)?;
        append_frame(&self.segment, &payload)?;

        self.head = Some(entry_hash(&payload));
        self.state = state;
        self.entries.push(entry);
        Ok(())
    }

    /// Returns the hash of the last entry, which the next one will link to.
    #[must_use]
    pub fn head(&self) -> Option<Oid> {
        self.head
    }
}

/// Decodes, verifies and applies the frames of one segment, advancing `head`.
fn apply_payloads(
    payloads: Vec<&[u8]>,
    state: &mut State,
    head: &mut Option<Oid>,
) -> Result<Vec<Entry>, Error> {
    let mut entries = Vec::with_capacity(payloads.len());
    for payload in payloads {
        let entry = Entry::decode(payload)?;
        if entry.sequence <= state.sequence {
            continue;
        }
        check_link(&entry, *head)?;
        state.apply(&entry)?;
        *head = Some(entry_hash(payload));
        entries.push(entry);
    }
    Ok(entries)
}

/// Rejects an entry whose link does not name the entry before it.
fn check_link(entry: &Entry, head: Option<Oid>) -> Result<(), Error> {
    let Some(previous) = entry.previous else {
        return Ok(());
    };
    match head {
        Some(head) if head != previous => Err(Error::BrokenChain {
            sequence: entry.sequence,
            expected: head,
            found: previous,
        }),
        _ => Ok(()),
    }
}

fn entry_hash(payload: &[u8]) -> Oid {
    Oid::from_bytes(*blake3::hash(payload).as_bytes())
}

fn check_entry_size(payload: &[u8]) -> Result<(), Error> {
    let limit = match std::env::var(MAX_ENTRY_BYTES_ENV) {
        Ok(value) => value.parse::<u64>().map_err(|_| Error::InvalidLimit {
            name: MAX_ENTRY_BYTES_ENV,
            value,
        })?,
        Err(std::env::VarError::NotPresent) => DEFAULT_MAX_ENTRY_BYTES as u64,
        Err(std::env::VarError::NotUnicode(value)) => {
            return Err(Error::InvalidLimit {
                name: MAX_ENTRY_BYTES_ENV,
                value: value.to_string_lossy().into_owned(),
            });
        }
    };
    let size = payload.len() as u64;
    if size > limit {
        return Err(Error::EntryTooLarge { size, limit });
    }
    Ok(())
}

/// Locks the segment file, blocking or not.
///
/// Returns `None` when the lock is not held, which only happens when `wait` is
/// false and another writer is active.
fn lock_segment(path: &Path, wait: bool) -> Result<Option<File>, Error> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;

    let held = if wait {
        file.lock()?;
        true
    } else {
        // Not being able to tell means somebody else may be writing: leave the
        // file alone rather than truncate a frame that is still arriving.
        file.try_lock().is_ok()
    };

    Ok(held.then_some(file))
}

fn encode_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 20);
    varint::write(&mut frame, payload.len() as u64);
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&blake3::hash(payload).as_bytes()[..CHECKSUM_LEN]);
    frame
}

fn segment_path(dir: &Path, first_sequence: u64) -> PathBuf {
    dir.join(format!("{first_sequence:020}.log"))
}

fn find_segment(dir: &Path) -> Result<Option<PathBuf>, Error> {
    let mut segments = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.ends_with(".log") && name.len() == 24 {
            segments.push(entry.path());
        }
    }
    segments.sort();
    Ok(segments.pop())
}

fn append_frame(path: &Path, payload: &[u8]) -> Result<(), Error> {
    let frame = encode_frame(payload);

    // The objects this entry names were written without fsync. One flush of the
    // filesystem makes all of them durable before the entry that references them,
    // which is the ordering that matters.
    if let Some(dir) = path.parent() {
        etymon_storage::sync_filesystem(dir)?;
    }

    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&frame)?;
    file.sync_data()?;
    Ok(())
}

fn split_frames(bytes: &[u8]) -> (Vec<&[u8]>, usize) {
    let mut frames = Vec::new();
    let mut position = 0;

    while position < bytes.len() {
        let Ok((length, used)) = varint::read(&bytes[position..]) else {
            break;
        };
        let Ok(length) = usize::try_from(length) else {
            break;
        };
        let start = position + used;
        let Some(end) = start.checked_add(length) else {
            break;
        };
        let Some(end_with_checksum) = end.checked_add(CHECKSUM_LEN) else {
            break;
        };
        if end_with_checksum > bytes.len() {
            break;
        }
        let payload = &bytes[start..end];
        if blake3::hash(payload).as_bytes()[..CHECKSUM_LEN] != bytes[end..end_with_checksum] {
            break;
        }
        frames.push(payload);
        position = end_with_checksum;
    }

    (frames, position)
}
