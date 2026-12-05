<!-- etymon-source: contributing/build-test.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

## Toolchain

The workspace uses Rust edition 2024 and `rust-version = "1.89"`. A `rustup`
toolchain is enough:

```sh
rustup toolchain install 1.89
cargo +1.89 build --workspace --locked
```

`mise.toml` lists the tools the maintainers use. If `mise` is available:

```sh
mise trust
mise install
```

## Build

```sh
cargo build --workspace
cargo build --release --locked
```

The release profile is what the release workflow packages. The debug build is
enough for tests.

## Test

```sh
cargo test --workspace
```

The full suite is the source of truth. A faster local loop:

```sh
cargo test -p etymon-core
cargo test -p etymon-semantic
cargo test -p etymon-cli
cargo test -p etymon-cli --test cli map_writes_a_self_contained_html_view
```

The CLI integration tests create temporary repositories and run the real binary.
They are slower than the unit tests but they exercise the paths users run.

## Golden vectors

`crates/etymon-core/tests/vectors/vectors.txt` is checked in. It pins the
canonical encoding:

- a change to an encoder must update the vectors in the same commit;
- the diff of the vectors is the review;
- a decoder must reject every non-canonical form, not just accept the canonical
  one.

```sh
cargo test -p etymon-core --test vectors
```

Never regenerate the vectors to make a failing test pass. Decide which side is
wrong first: the encoder or the expectation.

## Lints

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
```

`unsafe` is denied workspace-wide. The one exception is the CLI's restore of the
default `SIGPIPE` behaviour, marked with `#[allow(unsafe_code)]` and a comment.
`missing_docs` is a warning; a new public item should have a doc comment.

`cargo deny` checks licenses, advisories, duplicate dependencies and sources.
The configuration is in `deny.toml`.

## Documentation

The site is an Astro/Starlight project under `site/`:

```sh
npm --prefix site install
npm --prefix site run build
npm --prefix site run dev
```

The build writes `site/dist/`. The GitHub Pages workflow publishes it from
`main`. See [Documentation and wiki](Documentation-and-wiki).

## Benchmarks

`benches/daemon.sh` measures agents committing at once. The measured numbers live
in `docs/BENCHMARKS.md`, with the shape of what was measured. Update the document
when a measurement changes; never quote a number without it.

## CI

The CI workflow runs:

- `cargo fmt --all -- --check`;
- `cargo clippy --workspace --all-targets -- -D warnings`;
- `cargo test --workspace`;
- `cargo deny check`;
- the MSRV build with Rust 1.89;
- the conditional btrfs job when `ETYMON_TEST_BTRFS` is set and a btrfs volume
  is available.

A change that passes locally but fails CI is usually a platform difference:
Linux-only APIs, a missing optional tool, or a test that assumes a writable home
directory.

## A pre-push checklist

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
npm --prefix site run build
```

If the change touches the format, update `docs/FORMAT.md` and the vectors. If it
touches a command, update the site page and the wiki source. If it changes a
measurement, update `docs/BENCHMARKS.md`.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
