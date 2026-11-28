# Release note: format 3

This note is the compatibility and migration reference for the format-3
release. It is deliberately about the on-disk format, not about a semantic
version number: the workspace version is `0.1.0-rc.1`, while the repository header is
the contract a tool must satisfy. A format change moves the header, not
necessarily the package version.

## Compatibility

| Reader / writer | Format 1 | Format 2 | Format 3 |
|---|---|---|---|
| v1-only build | read/write raw | refuses compressed frames | refuses compressed or chunked frames |
| v2-only build | reads | read/write raw or compressed | refuses chunked objects and dictionary frames |
| current build | reads | reads | read/write chunks and dictionaries |

A writer opened on a format-1 or format-2 repository keeps that representation.
It does not silently upgrade the header. The only migration is the explicit
`etymon repack` command. A reader refuses a newer major format; it never guesses
what an unknown object type or envelope means.

Unknown header keys are preserved and re-emitted in their original order. A
format change, including a FastCDC parameter change, is a new major version,
never a silent switch.

## Migration

1. Stop writers, or let the daemon become idle. `repack` takes the collection
   lock and rewrites objects in place.
2. Inspect the work without writing:

   ```sh
   etymon repack --dry-run
   ```

3. Upgrade the store:

   ```sh
   etymon repack
   ```

4. On the format-3 store, optionally train a dictionary and apply it in one
   pass:

   ```sh
   etymon dictionary --train --apply
   ```

5. Optionally remove objects and chunks no root reaches:

   ```sh
   etymon repack --prune
   ```

The header is written before the objects. Every object replacement is atomic,
so an interrupted migration leaves a valid mixed store. A second `repack` is a
no-op for files that already have the desired bytes. `--progress` prints the
rewrite stream to `stderr`; `--json` is available for automation.

A format-3 store is not a format-2 store with a different header: it can contain
chunk manifests and dictionary frames that older readers must refuse. Keep a
backup if a mixed-version fleet still needs the old reader.

## Limits and known behaviour

- One logical object is at most 1 GiB. The object plane accepts 64 MiB per HTTP
  request and uses `PATCH` for larger uploads.
- A format-3 blob of 1 MiB or more may be stored as a manifest. Chunks are
  ordinary blobs, not a new object type; trees and commit identities do not
  change.
- The current FastCDC window is 64 KiB minimum, 256 KiB target and 1 MiB
  maximum. It is fixed in the format. `benches/chunk-params.sh` measures other
  windows; changing one requires a format version change.
- A chunk is a raw or compressed blob, not another manifest. A nested or cyclic
  manifest is rejected.
- Dictionaries are limited to 128 KiB. `etymon dictionary --train` samples
  existing objects at a deterministic stride; it requires a format-3 store, and
  training is explicit, not automatic. `dicts/current` selects the dictionary for new frames.
- A frame records the dictionary id it used. Retraining keeps old frames
  readable, provided their dictionary file remains. A missing or corrupt
  dictionary is an error, never a guessed decode.
- `etymon dictionary --prune` removes only dictionary files that no object
  frame names and that are not `current`. `etymon repack --prune` runs the
  collector after the rewrite; it does not remove dictionary files.
- `fsck` follows manifests and verifies chunk lengths, identifiers and hashes.
  A missing, wrong-length or non-blob chunk is an error.
- Format 3 has no minor versions or feature-flag bits. Readers reject a newer
  major format and unknown object types rather than partially applying them.

## Versioning and artifacts

The command-line tools use semantic versioning (`MAJOR.MINOR.PATCH`), with
`-rc.N` for a release candidate. The repository header has its own integer major
and is not bumped by a package release. A package release never silently changes
the format; a format migration is still `etymon repack`.

A tag `v*` runs `.github/workflows/release.yml`, which tests the workspace, builds
`etymon` and `etyemond` for Linux x86_64, and publishes a release with a tarball
and its SHA-256. A tag containing `-rc.`, `-beta.` or `-alpha.` is marked as a
prerelease. There is no signed binary, macOS package or Windows package in v1.

## Verification for a release

The remote workflow is `.github/workflows/ci.yml` and runs:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check
```

The fuzz targets are in `fuzz/` and are not part of the workspace because they
need a nightly toolchain and `libfuzzer-sys`. Run `cargo +nightly fuzz run
parsers` and `cargo +nightly fuzz run format3` separately.
