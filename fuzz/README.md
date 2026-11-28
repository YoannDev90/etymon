# Fuzz targets

The decoders are the primary attack surface of a repository that accepts objects
from other agents. These targets feed arbitrary bytes to every public parser,
including the daemon wire requests and responses and the CAS HTTP request-head,
`Content-Range` and `Range` parsers.

`format3` targets the format-3 object envelope: chunk manifests (truncated
counts, out-of-range lengths, duplicate references and trailing bytes), zstd
frames with a missing or mismatched dictionary id, and dictionary bytes used as
both a frame and a dictionary. Its first byte is a bounded split point, so a
frame and its dictionary can be fuzzed as a pair. The manifest decoder is reached
only with the `fuzz` feature, which is why the target depends on
`etymon-odb/fuzz`.

## Seeds and corpus

`fuzz/seeds/` is tracked and holds small, hand-selected inputs:

- `format3/manifest*` — real chunk manifests, a truncated one, one with trailing
  bytes, and a structurally decodable cycle;
- `format3/dictionary-frame*` — a real frame that names a dictionary, plus a
  truncated copy;
- `format3/dictionary*` — a trained dictionary, a truncated copy and zeros;
- `format3/frame-with-dictionary` — the split convention used by the target;
- `format3/compressed-frame`, `raw-object`;
- `parsers/` — every object file from a small repository.

The seeds were produced from a real format-3 repository with `etymon init`,
`etymon commit`, `etymon dictionary --train` and `etymon hash-object -w`; no
repository metadata or credentials are included.

`fuzz/corpus/` is ignored. Copy the seeds into it before a run; libFuzzer adds
the mutations it discovers there. Keep a discovered input only when it covers a
new path and is small enough to review.

```sh
cargo install cargo-fuzz
rustup toolchain install nightly --profile minimal --component rust-src
mkdir -p fuzz/corpus/parsers fuzz/corpus/format3
cp -n fuzz/seeds/parsers/* fuzz/corpus/parsers/
cp -n fuzz/seeds/format3/* fuzz/corpus/format3/
cargo +nightly fuzz run parsers fuzz/corpus/parsers -- -max_total_time=120
cargo +nightly fuzz run format3 fuzz/corpus/format3 -- -max_total_time=120
```

The crate is excluded from the workspace so the normal build and test loop does
not require a nightly toolchain or `libfuzzer-sys`.
