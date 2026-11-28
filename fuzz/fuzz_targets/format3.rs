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

    // Split the input so a frame and its dictionary are both attacker-controlled.
    let middle = data.len() / 2;
    let (frame, dictionary) = data.split_at(middle);
    let _ = decode_compression_frame(frame, Some(dictionary));
    let _ = decode_compression_frame(dictionary, Some(frame));
});
