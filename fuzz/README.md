# Fuzz targets

The decoders are the primary attack surface of a repository that accepts objects
from other agents. These targets feed arbitrary bytes to every public parser,
including the daemon wire requests and responses and the CAS HTTP request-head,
`Content-Range` and `Range` parsers.

```sh
cargo install cargo-fuzz
cargo +nightly fuzz run parsers
```

The crate is excluded from the workspace so the normal build and test loop does
not require a nightly toolchain or `libfuzzer-sys`.
