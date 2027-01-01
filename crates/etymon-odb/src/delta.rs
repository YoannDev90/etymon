//! Byte deltas between two versions of the same object.
//!
//! Git keeps a pack small by storing similar blobs as a delta against one of
//! them; this is the same idea in the small. The encoding is a list of two
//! operations — copy a span of the base, insert literal bytes — which is all a
//! text file editing itself from one revision to the next needs.
//!
//! The encoder matches 16-byte blocks of the target against a table of the base,
//! then extends each match in both directions, so an edit that shifts the rest of
//! the file still costs one copy and one insert.

use std::collections::HashMap;

use etymon_core::varint;

use crate::Error;

/// Block width used to find matching spans.
const BLOCK: usize = 16;

/// Marker for a copy from the base: offset, length.
const COPY: u8 = 1;

/// Marker for literal bytes: length, then the bytes.
const INSERT: u8 = 2;

/// Returns `delta` when it reconstructs `target` from `base`, and refuses
/// anything that would grow the object or leave the stream unfinished.
pub(crate) fn decode(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, Error> {
    let corrupt = |message: &str| Error::BundleFormat {
        message: format!("corrupt delta: {message}"),
    };
    let (target_len, mut used) = varint::read(delta).map_err(|_| corrupt("no target length"))?;
    let (base_len, read) = varint::read(&delta[used..]).map_err(|_| corrupt("no base length"))?;
    used += read;
    if base_len as usize != base.len() {
        return Err(corrupt(
            "the base is not the length the delta was made against",
        ));
    }
    let mut out = Vec::with_capacity(target_len as usize);
    while used < delta.len() {
        let op = delta[used];
        used += 1;
        match op {
            COPY => {
                let (offset, read) =
                    varint::read(&delta[used..]).map_err(|_| corrupt("no copy offset"))?;
                used += read;
                let (length, read) =
                    varint::read(&delta[used..]).map_err(|_| corrupt("no copy length"))?;
                used += read;
                let start = offset as usize;
                let end = start
                    .checked_add(length as usize)
                    .ok_or_else(|| corrupt("copy runs past the base"))?;
                if end > base.len() {
                    return Err(corrupt("copy runs past the base"));
                }
                out.extend_from_slice(&base[start..end]);
            }
            INSERT => {
                let (length, read) =
                    varint::read(&delta[used..]).map_err(|_| corrupt("no insert length"))?;
                used += read;
                let end = used
                    .checked_add(length as usize)
                    .ok_or_else(|| corrupt("insert runs past the delta"))?;
                if end > delta.len() {
                    return Err(corrupt("insert runs past the delta"));
                }
                out.extend_from_slice(&delta[used..end]);
                used = end;
            }
            other => return Err(corrupt(&format!("unknown operation {other}"))),
        }
        if out.len() > target_len as usize {
            return Err(corrupt("the result is longer than the header says"));
        }
    }
    if out.len() != target_len as usize {
        return Err(corrupt("the result is not the length the header says"));
    }
    Ok(out)
}

/// A candidate base with the block table the encoder needs, built once.
///
/// A rewrite tries the same few bases against every version of a file; building
/// the table per attempt turns that into a quadratic scan of the base.
#[derive(Debug)]
pub struct Base {
    payload: Vec<u8>,
    table: HashMap<u64, usize>,
}

impl Base {
    /// Prepares `payload` as a base.
    #[must_use]
    pub fn new(payload: Vec<u8>) -> Self {
        // One offset per block hash: a later block replaces an earlier one, which
        // keeps the table small and still finds a match when the file is unchanged.
        let mut table: HashMap<u64, usize> = HashMap::with_capacity(payload.len() / BLOCK + 1);
        let mut at = 0;
        while at + BLOCK <= payload.len() {
            table.insert(hash_block(&payload[at..at + BLOCK]), at);
            at += BLOCK;
        }
        Self { payload, table }
    }

    /// Returns the base bytes.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.payload
    }

    /// Returns a delta that [`decode`] turns back into `target` from this base.
    #[must_use]
    pub fn encode(&self, target: &[u8]) -> Vec<u8> {
        encode_with(&self.payload, &self.table, target)
    }
}

/// Returns a delta that `decode` turns back into `target`, given `base`.
///
/// The result is never larger than the target plus a header: a target that shares
/// nothing with the base is one insert.
pub(crate) fn encode(base: &[u8], target: &[u8]) -> Vec<u8> {
    Base::new(base.to_vec()).encode(target)
}

fn encode_with(base: &[u8], table: &HashMap<u64, usize>, target: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(target.len() / 4 + 16);
    varint::write(&mut out, target.len() as u64);
    varint::write(&mut out, base.len() as u64);

    let mut literal_from = 0;
    let mut position = 0;
    while position + BLOCK <= target.len() {
        let Some(&candidate) = table.get(&hash_block(&target[position..position + BLOCK])) else {
            position += 1;
            continue;
        };
        // Extend backwards, then forwards, so an edit above the match does not
        // turn into two.
        let mut start = 0;
        while candidate > start
            && position > literal_from + start
            && base[candidate - start - 1] == target[position - start - 1]
        {
            start += 1;
        }
        let mut length = BLOCK;
        while candidate + length < base.len()
            && position + length < target.len()
            && base[candidate + length] == target[position + length]
        {
            length += 1;
        }
        let copy_from = position - start;
        if copy_from > literal_from {
            out.push(INSERT);
            varint::write(&mut out, (copy_from - literal_from) as u64);
            out.extend_from_slice(&target[literal_from..copy_from]);
        }
        out.push(COPY);
        varint::write(&mut out, (candidate - start) as u64);
        varint::write(&mut out, length as u64);
        position = copy_from + length;
        literal_from = position;
    }
    if literal_from < target.len() {
        out.push(INSERT);
        varint::write(&mut out, (target.len() - literal_from) as u64);
        out.extend_from_slice(&target[literal_from..]);
    }
    out
}

fn hash_block(block: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in block {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(base: &[u8], target: &[u8]) {
        let delta = encode(base, target);
        assert_eq!(decode(base, &delta).expect("decode"), target);
    }

    #[test]
    fn an_edit_in_the_middle_costs_one_copy_and_one_insert() {
        let base = b"0123456789abcdefghijklmnopqrstuvwxyz".repeat(64);
        let mut target = base.clone();
        target[600..604].copy_from_slice(b"EDIT");
        let delta = encode(&base, &target);
        assert!(delta.len() < 128, "delta took {} bytes", delta.len());
        round_trip(&base, &target);
    }

    #[test]
    fn an_append_after_an_edit_reconstructs() {
        let base = b"fn main() {\n    println!(\"hi\");\n}\n".repeat(20);
        let mut target = base.clone();
        target.extend_from_slice(b"// a new line at the end\n");
        round_trip(&base, &target);
    }

    #[test]
    fn nothing_in_common_is_an_insert() {
        let base = b"the quick brown fox jumps over the lazy dog";
        let target = b"zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz";
        round_trip(base, target);
    }

    #[test]
    fn an_empty_target_round_trips() {
        round_trip(b"anything at all, repeated", b"");
    }

    #[test]
    fn a_truncated_delta_is_refused() {
        let base = b"0123456789abcdef0123456789abcdef";
        let mut delta = encode(base, b"0123456789abcdef0123456789abcdef!");
        let last = delta.len();
        delta.truncate(last - 1);
        assert!(decode(base, &delta).is_err());
    }

    #[test]
    fn a_delta_against_another_base_is_refused() {
        let base = b"0123456789abcdef";
        let delta = encode(base, b"0123456789abcdef more");
        assert!(decode(b"a different base entirely", &delta).is_err());
    }
}
