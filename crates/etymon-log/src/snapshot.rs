//! A durable snapshot of the replayed state.
//!
//! The snapshot is a canonical binary encoding with a BLAKE3 checksum. It is
//! not an object and is never addressed by oid: it names the state at a
//! sequence, so a node can bootstrap from it and replay the log tail.

use etymon_core::oid::Oid;

use crate::{ChangeState, Entry, Error, Id128, State};

const MAGIC: &[u8] = b"etymon-snapshot";
const VERSION_1: u8 = 1;
const VERSION_2: u8 = 2;
const VERSION_3: u8 = 3;
const CHECKSUM: usize = 32;

/// A snapshot of the log state at a sequence number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    /// State captured at the snapshot boundary.
    pub state: State,
    /// Hash of the last entry the snapshot covers, so the tail after it can be
    /// chained; `None` for a version 1 snapshot, which carries no anchor.
    pub last: Option<Oid>,
}

impl Snapshot {
    /// Captures the current state and the hash of the entry at its sequence.
    #[must_use]
    pub fn capture(state: &State, last: Option<Oid>) -> Self {
        Self {
            state: state.clone(),
            last,
        }
    }

    /// Encodes the snapshot with its checksum.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        match (self.last, self.state.last_checkpoint.is_some()) {
            (Some(last), true) => {
                out.push(VERSION_3);
                encode_state(&mut out, &self.state, true);
                out.extend_from_slice(last.as_bytes());
            }
            (Some(last), false) => {
                out.push(VERSION_2);
                encode_state(&mut out, &self.state, false);
                out.extend_from_slice(last.as_bytes());
            }
            (None, true) => {
                out.push(VERSION_3);
                encode_state(&mut out, &self.state, true);
                out.extend_from_slice(Oid::ZERO.as_bytes());
            }
            (None, false) => {
                out.push(VERSION_1);
                encode_state(&mut out, &self.state, false);
            }
        }
        let checksum = blake3::hash(&out);
        out.extend_from_slice(checksum.as_bytes());
        out
    }

    /// Decodes and verifies a snapshot, rejecting anything non-canonical.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() < MAGIC.len() + 1 + CHECKSUM {
            return Err(Error::CorruptSnapshot("snapshot is too short"));
        }
        let (body, checksum) = bytes.split_at(bytes.len() - CHECKSUM);
        if blake3::hash(body).as_bytes() != checksum {
            return Err(Error::SnapshotChecksum);
        }
        let Some(rest) = body.strip_prefix(MAGIC) else {
            return Err(Error::CorruptSnapshot("snapshot magic is wrong"));
        };
        let (&version, state) = rest
            .split_first()
            .ok_or(Error::CorruptSnapshot("snapshot version is missing"))?;
        let (state, last) = match version {
            VERSION_1 => (state, None),
            VERSION_2 | VERSION_3 => {
                let split = state
                    .len()
                    .checked_sub(32)
                    .ok_or(Error::CorruptSnapshot("snapshot anchor is missing"))?;
                let (state, anchor) = state.split_at(split);
                let anchor: [u8; 32] = anchor.try_into().expect("split at len - 32");
                (state, Some(Oid::from_bytes(anchor)))
            }
            other => return Err(Error::UnsupportedSnapshotVersion(other)),
        };
        Ok(Self {
            state: decode_state(state, version == VERSION_3)?,
            last,
        })
    }

    /// Replays a log tail over the snapshot.
    pub fn replay(&self, entries: &[Entry]) -> Result<State, Error> {
        let mut state = self.state.clone();
        for entry in entries {
            state.apply(entry)?;
        }
        Ok(state)
    }
}

fn encode_state(out: &mut Vec<u8>, state: &State, with_checkpoint: bool) {
    put_u64(out, state.sequence);
    put_u64(out, state.epoch);
    put_u64(out, state.refs.len() as u64);
    for (name, oid) in &state.refs {
        put_string(out, name);
        out.extend_from_slice(oid.as_bytes());
    }
    put_u64(out, state.changes.len() as u64);
    for (change, state) in &state.changes {
        out.extend_from_slice(change.as_bytes());
        out.extend_from_slice(state.base.as_bytes());
        match state.sealed {
            Some(commit) => {
                out.push(1);
                out.extend_from_slice(commit.as_bytes());
            }
            None => out.push(0),
        }
    }
    put_u64(out, state.attribution.len() as u64);
    for (change, actor) in &state.attribution {
        out.extend_from_slice(change.as_bytes());
        put_string(out, actor);
    }
    put_u64(out, state.policy.len() as u64);
    for (key, value) in &state.policy {
        put_string(out, key);
        put_string(out, value);
    }
    if with_checkpoint {
        match state.last_checkpoint {
            Some(signature) => {
                out.push(1);
                out.extend_from_slice(&signature);
            }
            None => out.push(0),
        }
    }
}

fn decode_state(mut input: &[u8], with_checkpoint: bool) -> Result<State, Error> {
    let sequence = take_u64(&mut input)?;
    let epoch = take_u64(&mut input)?;
    let mut state = State {
        sequence,
        epoch,
        ..State::default()
    };

    let mut previous = None;
    for _ in 0..take_len(&mut input)? {
        let name = take_string(&mut input)?;
        crate::validate_ref_name(&name)?;
        if previous.as_ref().is_some_and(|previous| previous >= &name) {
            return Err(Error::CorruptSnapshot("refs are not sorted"));
        }
        let oid = take_oid(&mut input)?;
        previous = Some(name.clone());
        state.refs.insert(name, oid);
    }

    let mut previous = None;
    for _ in 0..take_len(&mut input)? {
        let change = take_id(&mut input)?;
        if previous.is_some_and(|previous| previous >= change) {
            return Err(Error::CorruptSnapshot("changes are not sorted"));
        }
        let base = take_oid(&mut input)?;
        let sealed = match take_byte(&mut input)? {
            0 => None,
            1 => Some(take_oid(&mut input)?),
            _ => return Err(Error::CorruptSnapshot("sealed flag is not 0 or 1")),
        };
        previous = Some(change);
        state.changes.insert(change, ChangeState { base, sealed });
    }

    let mut previous = None;
    for _ in 0..take_len(&mut input)? {
        let change = take_id(&mut input)?;
        if previous.is_some_and(|previous| previous >= change) {
            return Err(Error::CorruptSnapshot("attribution is not sorted"));
        }
        let actor = take_string(&mut input)?;
        previous = Some(change);
        state.attribution.insert(change, actor);
    }

    let mut previous = None;
    for _ in 0..take_len(&mut input)? {
        let key = take_string(&mut input)?;
        if previous.as_ref().is_some_and(|previous| previous >= &key) {
            return Err(Error::CorruptSnapshot("policy is not sorted"));
        }
        let value = take_string(&mut input)?;
        crate::validate_policy(&key, &value)?;
        previous = Some(key.clone());
        state.policy.insert(key, value);
    }

    if with_checkpoint {
        state.last_checkpoint = match take_byte(&mut input)? {
            0 => None,
            1 => Some(take_signature(&mut input)?),
            _ => return Err(Error::CorruptSnapshot("checkpoint flag is not 0 or 1")),
        };
    }

    if !input.is_empty() {
        return Err(Error::CorruptSnapshot("trailing bytes"));
    }
    Ok(state)
}

fn put_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_string(out: &mut Vec<u8>, value: &str) {
    put_u64(out, value.len() as u64);
    out.extend_from_slice(value.as_bytes());
}

fn take_byte(input: &mut &[u8]) -> Result<u8, Error> {
    let (&byte, rest) = input
        .split_first()
        .ok_or(Error::CorruptSnapshot("snapshot ended early"))?;
    *input = rest;
    Ok(byte)
}

fn take_u64(input: &mut &[u8]) -> Result<u64, Error> {
    if input.len() < 8 {
        return Err(Error::CorruptSnapshot("snapshot ended early"));
    }
    let (bytes, rest) = input.split_at(8);
    *input = rest;
    Ok(u64::from_le_bytes(bytes.try_into().expect("eight bytes")))
}

fn take_len(input: &mut &[u8]) -> Result<usize, Error> {
    usize::try_from(take_u64(input)?).map_err(|_| Error::CorruptSnapshot("length is too large"))
}

fn take_string(input: &mut &[u8]) -> Result<String, Error> {
    let length = take_len(input)?;
    if length > input.len() {
        return Err(Error::CorruptSnapshot("string is longer than the snapshot"));
    }
    let (bytes, rest) = input.split_at(length);
    *input = rest;
    std::str::from_utf8(bytes)
        .map(str::to_string)
        .map_err(|_| Error::CorruptSnapshot("string is not UTF-8"))
}

fn take_oid(input: &mut &[u8]) -> Result<Oid, Error> {
    if input.len() < 32 {
        return Err(Error::CorruptSnapshot("snapshot ended early"));
    }
    let (bytes, rest) = input.split_at(32);
    *input = rest;
    Ok(Oid::from_bytes(bytes.try_into().expect("32 bytes")))
}

fn take_id(input: &mut &[u8]) -> Result<Id128, Error> {
    if input.len() < 16 {
        return Err(Error::CorruptSnapshot("snapshot ended early"));
    }
    let (bytes, rest) = input.split_at(16);
    *input = rest;
    Ok(Id128::from_bytes(bytes.try_into().expect("16 bytes")))
}

fn take_signature(input: &mut &[u8]) -> Result<[u8; 64], Error> {
    if input.len() < 64 {
        return Err(Error::CorruptSnapshot("snapshot ended early"));
    }
    let (bytes, rest) = input.split_at(64);
    *input = rest;
    Ok(bytes.try_into().expect("64 bytes"))
}
