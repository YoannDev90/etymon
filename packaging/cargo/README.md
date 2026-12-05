# Installing from source with Cargo

The workspace is not published on crates.io yet. Install both binaries from a
checkout or from the Git repository:

```sh
cargo install --git https://github.com/YoannDev90/etymon etymon-cli --locked
cargo install --git https://github.com/YoannDev90/etymon etymon-daemon --locked
```

`etymon-cli` installs `etymon`; `etymon-daemon` installs `etyemond`. The two
binaries are versioned together and should be replaced together.

From a local checkout:

```sh
cargo install --path crates/etymon-cli --locked
cargo install --path crates/etymon-daemon --locked
```

The MSRV is 1.89. `cargo install` uses the toolchain selected by rustup, so
`rustup toolchain install 1.89` is enough on a machine without a newer stable.
