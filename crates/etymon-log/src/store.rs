//! Append-only segments with checksummed frames.
//!
//! A frame carries its own checksum, so a crash in the middle of an append costs
//! at most the entry being written: on open, reading stops at the first bad frame
//! and the file is truncated there.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use etymon_core::varint;

use crate::{Entry, Error, State};

/// Checksum length in bytes.
const CHECKSUM_LEN: usize = 8;

/// An append-only operation log.
#[derive(Debug)]
pub struct Log {
    segment: PathBuf,
    entries: Vec<Entry>,
    state: State,
}

impl Log {
    /// Opens the log in `dir`, recovering from a torn tail and replaying the entries.
    pub fn open(dir: impl AsRef<Path>) -> Result<Self, Error> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        let segment = dir.join("00000000000000000001.log");

        let (entries, state) = match fs::read(&segment) {
            Ok(bytes) => {
                let (payloads, good) = split_frames(&bytes);
                if good < bytes.len() {
                    let file = OpenOptions::new().write(true).open(&segment)?;
                    file.set_len(good as u64)?;
                    file.sync_all()?;
                }
                let mut entries = Vec::with_capacity(payloads.len());
                let mut state = State::default();
                for payload in payloads {
                    let entry = Entry::decode(payload)?;
                    state.apply(&entry)?;
                    entries.push(entry);
                }
                (entries, state)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Vec::new(), State::default())
            }
            Err(error) => return Err(Error::Io(error)),
        };

        Ok(Self {
            segment,
            entries,
            state,
        })
    }

    /// Returns the entries applied so far.
    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Returns the state derived from those entries.
    #[must_use]
    pub fn state(&self) -> &State {
        &self.state
    }

    /// Appends an entry, then applies it. An invalid entry writes nothing.
    pub fn append(&mut self, entry: Entry) -> Result<(), Error> {
        let mut state = self.state.clone();
        state.apply(&entry)?;

        let payload = entry.encode()?;
        append_frame(&self.segment, &payload)?;

        self.state = state;
        self.entries.push(entry);
        Ok(())
    }
}

fn append_frame(path: &Path, payload: &[u8]) -> Result<(), Error> {
    let mut frame = Vec::with_capacity(payload.len() + 20);
    varint::write(&mut frame, payload.len() as u64);
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&blake3::hash(payload).as_bytes()[..CHECKSUM_LEN]);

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
        let start = position + used;
        let end = start + length as usize;
        let end_with_checksum = end + CHECKSUM_LEN;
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
