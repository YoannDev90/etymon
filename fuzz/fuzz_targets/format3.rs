#![no_main]

use etymon_odb::fuzz::{
    decode_chunk_manifest, decode_compression_frame, dictionary_id, split_chunks,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // The split is bounded by the input, so this exercises the gear table and
    // the boundary arithmetic on arbitrary bytes without allocating an object.
    let _ = split_chunks(data);

    let _ = decode_chunk_manifest(data);
    let _ = decode_compression_frame(data, None);
    let _ = decode_compression_frame(data, Some(data));
    let _ = dictionary_id(data);

    // Use the first byte as a bounded split point so a frame and its dictionary
    // are both attacker-controlled and can be a valid pair.
    let body = data.get(1..).unwrap_or_default();
    let split = data
        .first()
        .map_or(0, |byte| usize::from(*byte).min(body.len()));
    let (frame, dictionary) = body.split_at(split);
    let _ = decode_compression_frame(frame, Some(dictionary));
    let _ = decode_compression_frame(dictionary, Some(frame));
});
