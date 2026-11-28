//! Stored-object compression.
//!
//! The hashed bytes never change. A compressed file wraps them in a small
//! envelope so a reader can tell the two forms apart before decoding:
//!
//! ```text
//! magic (00 44 5a 01) || varint(len) || zstd frame
//! ```
//!
//! `00` is deliberately not an object type, so an uncompressed file can never
//! start with the magic.

use etymon_core::varint;

/// Leading bytes of a compressed object file.
pub(crate) const MAGIC: [u8; 4] = [0x00, b'D', b'Z', 0x01];

/// Objects smaller than this stay uncompressed: the envelope and frame headers
/// cost more than they save.
pub(crate) const MIN_SIZE: usize = 256;

/// Upper bound for the hashed bytes, including the type and length header.
const MAX_RAW: u64 = (1 << 30) + (1 << 20);

const LEVEL: i32 = 3;

/// Returns true when `bytes` start with the compressed-object magic.
pub(crate) fn is_compressed(bytes: &[u8]) -> bool {
    bytes.starts_with(&MAGIC)
}

/// Encodes `raw` as a compressed file, or returns it unchanged when compression
/// would not make it smaller.
pub(crate) fn encode(raw: &[u8]) -> std::io::Result<Vec<u8>> {
    if raw.len() < MIN_SIZE {
        return Ok(raw.to_vec());
    }
    let compressed = zstd::bulk::compress(raw, LEVEL)?;
    let mut out = Vec::with_capacity(MAGIC.len() + 10 + compressed.len());
    out.extend_from_slice(&MAGIC);
    varint::write(&mut out, raw.len() as u64);
    out.extend_from_slice(&compressed);
    if out.len() >= raw.len() {
        return Ok(raw.to_vec());
    }
    Ok(out)
}

/// Decodes a compressed file into the hashed bytes.
pub(crate) fn decode(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if !is_compressed(bytes) {
        return Err("missing compressed-object magic".to_string());
    }
    let rest = &bytes[MAGIC.len()..];
    let (length, used) = varint::read(rest).map_err(|error| error.to_string())?;
    if length > MAX_RAW {
        return Err(format!("declared length {length} exceeds the object limit"));
    }
    let length = usize::try_from(length).map_err(|_| "declared length does not fit".to_string())?;
    let frame = &rest[used..];
    if frame.is_empty() {
        return Err("empty compression frame".to_string());
    }
    let raw = zstd::bulk::decompress(frame, length).map_err(|error| error.to_string())?;
    if raw.len() != length {
        return Err(format!(
            "decompressed {} bytes, declared {length}",
            raw.len()
        ));
    }
    Ok(raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_inputs_stay_raw() {
        let raw = vec![7u8; MIN_SIZE - 1];
        assert_eq!(encode(&raw).expect("encode"), raw);
    }

    #[test]
    fn repetitive_inputs_shrink_and_round_trip() {
        let raw = vec![7u8; 64 * 1024];
        let encoded = encode(&raw).expect("encode");
        assert!(is_compressed(&encoded));
        assert!(encoded.len() < raw.len());
        assert_eq!(decode(&encoded).expect("decode"), raw);
    }

    #[test]
    fn incompressible_inputs_stay_raw() {
        let mut raw = Vec::new();
        let mut state = 0x1234_5678u32;
        for _ in 0..64 * 1024 {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            raw.push(state as u8);
        }
        let encoded = encode(&raw).expect("encode");
        assert_eq!(encoded, raw);
    }
}
