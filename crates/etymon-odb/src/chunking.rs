//! Content-defined chunking and the chunk manifest.
//!
//! A large blob is stored as a small manifest object plus ordinary blob objects
//! for each chunk. The manifest is the stored file for the chunked blob; the
//! blob's identity is still computed over the whole payload.

use etymon_core::oid::{OID_LEN, Oid};
use etymon_core::varint;

/// Magic that starts a chunk manifest file.
pub(crate) const MAGIC: [u8; 4] = [0x00, b'C', b'K', 0x01];

/// Blobs at or above this size are split into chunks.
pub(crate) const THRESHOLD: usize = 1 << 20;

const MIN_SIZE: usize = 64 * 1024;
const MAX_SIZE: usize = 1 << 20;
const MASK: u64 = (1 << 18) - 1;
const MAX_CHUNKS: u64 = 1 << 20;
const MAX_TOTAL: u64 = 1 << 30;

/// The cut window. Kept in one place so a measurement can override it without
/// changing the production defaults.
#[derive(Clone, Copy)]
struct Parameters {
    min: usize,
    max: usize,
    mask: u64,
}

fn default_parameters() -> Parameters {
    Parameters {
        min: MIN_SIZE,
        max: MAX_SIZE,
        mask: MASK,
    }
}

#[cfg(feature = "chunk-params")]
fn parameters() -> Parameters {
    use std::env;

    let read =
        |name: &str| -> Option<usize> { env::var(name).ok().and_then(|value| value.parse().ok()) };
    let min = read("ETYMON_CHUNK_MIN").unwrap_or(MIN_SIZE);
    let average = read("ETYMON_CHUNK_AVG").unwrap_or((MASK as usize) + 1);
    let max = read("ETYMON_CHUNK_MAX").unwrap_or(MAX_SIZE);
    if min == 0 || average == 0 || max < min || max > MAX_SIZE || average > max {
        return default_parameters();
    }
    let mask = average.next_power_of_two().saturating_sub(1) as u64;
    Parameters { min, max, mask }
}

#[cfg(not(feature = "chunk-params"))]
fn parameters() -> Parameters {
    default_parameters()
}

/// Returns true when `bytes` start with the chunk-manifest magic.
pub(crate) fn is_chunked(bytes: &[u8]) -> bool {
    bytes.starts_with(&MAGIC)
}

/// Splits a payload at content-defined boundaries.
///
/// The cut points depend only on the bytes, not on the file name or the previous
/// content, so inserting bytes near the start of a file does not move every
/// later chunk.
pub(crate) fn split(data: &[u8]) -> Vec<&[u8]> {
    split_with(data, parameters())
}

fn split_with(data: &[u8], parameters: Parameters) -> Vec<&[u8]> {
    if data.is_empty() {
        return Vec::new();
    }
    let gear = gear_table();
    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut hash = 0u64;
    for (index, byte) in data.iter().enumerate() {
        hash = (hash << 1).wrapping_add(gear[usize::from(*byte)]);
        let length = index + 1 - start;
        if length >= parameters.min && ((hash & parameters.mask) == 0 || length >= parameters.max) {
            chunks.push(&data[start..=index]);
            start = index + 1;
            hash = 0;
        }
    }
    if start < data.len() {
        chunks.push(&data[start..]);
    }
    chunks
}

fn gear_table() -> [u64; 256] {
    let mut table = [0u64; 256];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for slot in &mut table {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *slot = state;
    }
    table
}

/// Encodes a manifest for `total` bytes and the ordered chunks.
pub(crate) fn encode(total: usize, chunks: &[(Oid, usize)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + 10 + chunks.len() * (OID_LEN + 10));
    out.extend_from_slice(&MAGIC);
    varint::write(&mut out, total as u64);
    varint::write(&mut out, chunks.len() as u64);
    for (oid, length) in chunks {
        out.extend_from_slice(oid.as_bytes());
        varint::write(&mut out, *length as u64);
    }
    out
}

/// Decodes a manifest, rejecting a non-canonical or inconsistent one.
pub(crate) fn decode(bytes: &[u8]) -> Result<(usize, Vec<(Oid, usize)>), String> {
    if !is_chunked(bytes) {
        return Err("missing chunk-manifest magic".to_string());
    }
    let mut cursor = MAGIC.len();
    let total = read_varint(bytes, &mut cursor)?;
    if total > MAX_TOTAL {
        return Err(format!("chunked length {total} exceeds the object limit"));
    }
    let total = usize::try_from(total).map_err(|_| "chunked length does not fit".to_string())?;
    let count = read_varint(bytes, &mut cursor)?;
    if count == 0 || count > MAX_CHUNKS {
        return Err(format!("invalid chunk count {count}"));
    }
    let mut chunks = Vec::with_capacity(count as usize);
    let mut sum = 0usize;
    for _ in 0..count {
        let end = cursor
            .checked_add(OID_LEN)
            .filter(|end| *end <= bytes.len())
            .ok_or_else(|| "truncated chunk identifier".to_string())?;
        let oid = Oid::from_bytes(bytes[cursor..end].try_into().expect("32 bytes"));
        cursor = end;
        if oid == Oid::ZERO {
            return Err("zero chunk identifier".to_string());
        }
        let length = read_varint(bytes, &mut cursor)?;
        let length =
            usize::try_from(length).map_err(|_| "chunk length does not fit".to_string())?;
        if length == 0 || length > MAX_SIZE {
            return Err(format!("chunk length {length} is outside the format limit"));
        }
        sum = sum
            .checked_add(length)
            .ok_or_else(|| "chunk lengths overflow".to_string())?;
        chunks.push((oid, length));
    }
    if cursor != bytes.len() {
        return Err("trailing bytes in a chunk manifest".to_string());
    }
    if sum != total {
        return Err(format!("chunks sum to {sum} bytes, manifest says {total}"));
    }
    Ok((total, chunks))
}

fn read_varint(bytes: &[u8], cursor: &mut usize) -> Result<u64, String> {
    let (value, used) =
        varint::read(&bytes[*cursor..]).map_err(|error| format!("invalid varint: {error}"))?;
    *cursor += used;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_deterministic_and_cover_the_input() {
        let data: Vec<u8> = (0..(5 << 20)).map(|index| (index % 251) as u8).collect();
        let first = split(&data);
        let second = split(&data);
        assert!(first.len() > 4);
        assert_eq!(first, second);
        let joined: Vec<u8> = first
            .iter()
            .flat_map(|chunk| chunk.iter().copied())
            .collect();
        assert_eq!(joined, data);
        assert!(first.iter().all(|chunk| !chunk.is_empty()));
    }

    #[test]
    fn an_insertion_only_changes_nearby_chunks() {
        let mut state = 0x1234_5678u32;
        let data: Vec<u8> = (0..(6 << 20))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let mut changed = data.clone();
        changed.splice(1000..1000, b"inserted".iter().copied());
        let before = split(&data);
        let after = split(&changed);
        let common = before.iter().filter(|chunk| after.contains(chunk)).count();
        assert!(before.len() > 4);
        assert!(
            common >= before.len() - 2,
            "common={common} of {}",
            before.len()
        );
    }

    #[test]
    fn a_manifest_round_trips() {
        let chunks = vec![
            (Oid::from_bytes([1; 32]), 100usize),
            (Oid::from_bytes([2; 32]), 200usize),
        ];
        let bytes = encode(300, &chunks);
        assert_eq!(decode(&bytes).expect("decode"), (300, chunks));
    }

    #[test]
    fn a_non_canonical_manifest_is_rejected() {
        let chunks = vec![(Oid::from_bytes([1; 32]), 100usize)];
        let mut bytes = encode(100, &chunks);
        bytes.push(0);
        assert!(decode(&bytes).is_err());

        let bad_total = encode(101, &chunks);
        assert!(decode(&bad_total).is_err());
    }

    fn raw_manifest(total: u64, chunks: &[(Oid, u64)]) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        varint::write(&mut out, total);
        varint::write(&mut out, chunks.len() as u64);
        for (oid, length) in chunks {
            out.extend_from_slice(oid.as_bytes());
            varint::write(&mut out, *length);
        }
        out
    }

    #[test]
    fn a_truncated_manifest_is_rejected_at_every_field() {
        let chunk = Oid::from_bytes([1; 32]);
        let bytes = encode(100, &[(chunk, 100)]);
        for end in 0..bytes.len() {
            assert!(
                decode(&bytes[..end]).is_err(),
                "accepted a manifest truncated at {end}"
            );
        }
        assert!(decode(&bytes).is_ok());
    }

    #[test]
    fn manifest_limits_are_enforced() {
        let chunk = Oid::from_bytes([1; 32]);
        assert!(decode(&raw_manifest(MAX_TOTAL + 1, &[])).is_err());
        assert!(decode(&raw_manifest(0, &[])).is_err());
        assert!(decode(&raw_manifest(0, &[(Oid::ZERO, 0)])).is_err());
        assert!(decode(&raw_manifest(0, &[(chunk, 0)])).is_err());
        assert!(decode(&raw_manifest(0, &[(chunk, MAX_SIZE as u64 + 1)])).is_err());
        assert!(decode(&raw_manifest(1, &[(chunk, 2)])).is_err());
    }

    #[test]
    fn duplicate_chunk_references_are_canonical() {
        let chunk = Oid::from_bytes([1; 32]);
        let bytes = raw_manifest(200, &[(chunk, 100), (chunk, 100)]);
        let (total, chunks) = decode(&bytes).expect("duplicate references are allowed");
        assert_eq!(total, 200);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].0, chunks[1].0);
    }

    #[test]
    fn alternative_parameters_still_cover_the_input() {
        let data: Vec<u8> = (0..(2 << 20)).map(|index| (index % 251) as u8).collect();
        for parameters in [
            Parameters {
                min: 32 * 1024,
                max: 512 * 1024,
                mask: (1 << 17) - 1,
            },
            Parameters {
                min: 128 * 1024,
                max: MAX_SIZE,
                mask: (1 << 19) - 1,
            },
        ] {
            let chunks = split_with(&data, parameters);
            assert!(chunks.len() > 1);
            let joined: Vec<u8> = chunks
                .iter()
                .flat_map(|chunk| chunk.iter().copied())
                .collect();
            assert_eq!(joined, data);
            assert!(chunks.iter().all(|chunk| chunk.len() <= parameters.max));
        }
    }
}
