# Fuzz targets

The decoders are the primary attack surface of a repository that accepts objects
from other agents. These targets feed arbitrary bytes to every public parser,
including the daemon wire requests and responses and the CAS HTTP request-head,
`Content-Range` and `Range` parsers.

`format3` targets the format-3 object envelope: chunk manifests (truncated
counts, out-of-range lengths, duplicate references and trailing bytes), zstd
frames with a missing or mismatched dictionary id, and dictionary bytes used as
both a frame and a dictionary. The manifest decoder is reached only with the
`fuzz` feature, which is why the target depends on `etymon-odb/fuzz`.

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run parsers
cargo +nightly fuzz run format3
```

The checked-in corpus is the empty corpus. Useful seeds are ordinary objects
created by `etymon hash-object -w`, a chunked object created from a file of
1 MiB or more, and the same object with a truncated final byte.

The crate is excluded from the workspace so the normal build and test loop does
not require a nightly toolchain or `libfuzzer-sys`.
