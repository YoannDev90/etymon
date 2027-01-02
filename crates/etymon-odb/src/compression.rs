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
/// would not make it smaller. A dictionary is optional; a frame written with one
/// records its id and needs the same dictionary to be read.
pub(crate) fn encode(raw: &[u8], dictionary: Option<&[u8]>) -> std::io::Result<Vec<u8>> {
    if raw.len() < MIN_SIZE {
        return Ok(raw.to_vec());
    }
    let plain = compress_frame(raw, None)?;
    let stored = match dictionary.filter(|dict| !dict.is_empty()) {
        Some(dictionary) => {
            let with = compress_frame(raw, Some(dictionary))?;
            if with.len() < plain.len() {
                with
            } else {
                plain
            }
        }
        None => plain,
    };
    if stored.len() >= raw.len() {
        return Ok(raw.to_vec());
    }
    Ok(stored)
}

fn compress_frame(raw: &[u8], dictionary: Option<&[u8]>) -> std::io::Result<Vec<u8>> {
    let compressed = match dictionary {
        Some(dictionary) => {
            zstd::bulk::Compressor::with_dictionary(LEVEL, dictionary)?.compress(raw)?
        }
        None => zstd::bulk::compress(raw, LEVEL)?,
    };
    let mut out = Vec::with_capacity(MAGIC.len() + 10 + compressed.len());
    out.extend_from_slice(&MAGIC);
    varint::write(&mut out, raw.len() as u64);
    out.extend_from_slice(&compressed);
    Ok(out)
}

/// Returns the dictionary id recorded in a compressed envelope, when any.
pub(crate) fn dictionary_id(bytes: &[u8]) -> Option<u32> {
    if !is_compressed(bytes) {
        return None;
    }
    let rest = &bytes[MAGIC.len()..];
    let (_, used) = varint::read(rest).ok()?;
    zstd::zstd_safe::get_dict_id_from_frame(&rest[used..]).map(|id| id.get())
}

thread_local! {
    /// One decoding context per thread: creating one allocates its tables,
    /// which costs more than decoding the small frames a delta lives in.
    static DECODER: std::cell::RefCell<zstd::zstd_safe::DCtx<'static>> =
        std::cell::RefCell::new(zstd::zstd_safe::DCtx::create());
}

/// Decodes a compressed file into the hashed bytes, on a context this thread
/// keeps, for a caller that decodes many small frames in a row.
pub(crate) fn decode_shared(bytes: &[u8], dictionary: Option<&[u8]>) -> Result<Vec<u8>, String> {
    DECODER.with(|decoder| decode_with(&mut decoder.borrow_mut(), bytes, dictionary))
}

/// Decodes a compressed file into the hashed bytes.
pub(crate) fn decode(bytes: &[u8], dictionary: Option<&[u8]>) -> Result<Vec<u8>, String> {
    decode_with(&mut zstd::zstd_safe::DCtx::create(), bytes, dictionary)
}

fn decode_with(
    context: &mut zstd::zstd_safe::DCtx<'_>,
    bytes: &[u8],
    dictionary: Option<&[u8]>,
) -> Result<Vec<u8>, String> {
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
    let mut raw = vec![0u8; length];
    let dict = dictionary.filter(|dict| !dict.is_empty()).unwrap_or(&[]);
    let written = context
        .decompress_using_dict(&mut raw[..], frame, dict)
        .map_err(|error| error.to_string())?;
    raw.truncate(written);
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
        assert_eq!(encode(&raw, None).expect("encode"), raw);
    }

    #[test]
    fn repetitive_inputs_shrink_and_round_trip() {
        let raw = vec![7u8; 64 * 1024];
        let encoded = encode(&raw, None).expect("encode");
        assert!(is_compressed(&encoded));
        assert!(encoded.len() < raw.len());
        assert_eq!(decode(&encoded, None).expect("decode"), raw);
    }

    #[test]
    fn a_dictionary_round_trips() {
        let samples: Vec<Vec<u8>> = (0..64)
            .map(|index| {
                format!("etymon object sample {index} ")
                    .repeat(16)
                    .into_bytes()
            })
            .collect();
        let dictionary = zstd::dict::from_samples(&samples, 2048).expect("train");
        let raw = b"etymon dictionary sample ".repeat(4096);
        let encoded = encode(&raw, Some(&dictionary)).expect("encode");
        assert!(is_compressed(&encoded));
        let id = zstd::zstd_safe::get_dict_id_from_dict(&dictionary)
            .expect("dictionary id")
            .get();
        assert_eq!(dictionary_id(&encoded), Some(id));
        assert_eq!(decode(&encoded, Some(&dictionary)).expect("decode"), raw);
        assert!(decode(&encoded, None).is_err());
        assert!(decode(&encoded, Some(b"not the dictionary")).is_err());
    }

    #[test]
    fn a_frame_declaring_more_than_the_limit_is_rejected() {
        let mut bytes = MAGIC.to_vec();
        varint::write(&mut bytes, MAX_RAW + 1);
        bytes.extend_from_slice(b"whatever");
        assert!(decode(&bytes, None).is_err());
    }

    #[test]
    fn dictionary_ids_require_a_compressed_frame() {
        assert_eq!(dictionary_id(b"plain object"), None);
        let mut bytes = MAGIC.to_vec();
        varint::write(&mut bytes, 4);
        bytes.extend_from_slice(b"bad frame");
        assert_eq!(dictionary_id(&bytes), None);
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
        let encoded = encode(&raw, None).expect("encode");
        assert_eq!(encoded, raw);
    }
}
