# Release note: format 3

This note is the compatibility and migration reference for the format-3
release. It is deliberately about the on-disk format, not about a semantic
version number: the workspace version comes from `Cargo.toml`, while the
repository header is the contract a tool must satisfy. A format change moves the
header, not necessarily the package version.

## Releasing

Before pushing a `v*` tag, run the `Update gitignore submodule` workflow. It
advances `crates/etymon-cli/templates/gitignore` to upstream `main` and commits
the new pin. The Release workflow's `preflight` job checks the tag against
upstream and fails when the pin is behind, so a release cannot ship stale
templates.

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

## Log entry compatibility (0.4.0)

The operation log gained a chain link in 0.4.0: `entry: 2` carries `previous`,
the BLAKE3 of the previous entry's canonical bytes. The field is part of the
entry schema, so the reader/writer rule is the same as for the object format:

| Reader / writer | `entry: 1` | `entry: 2` |
|---|---|---|
| 0.3.x build | read/write | refuses the unknown entry version |
| 0.4.0 build | reads | read/write, chained |

Upgrade readers before writers: a 0.3.x daemon cannot append to a log that
already holds an `entry: 2` line. A 0.4.0 writer chains the first entry it
appends to the last one it replayed, or to the anchor a version-2 snapshot
carries. A version-1 snapshot has no anchor, so the first entry written after it
is left unchained and the chain resumes with the entry after that. `fsck`
verifies the chain and names the sequence where it breaks.

## Audit checkpoints (0.5.0)

`op: audit.checkpoint` and version-3 snapshots arrive in 0.5.0. A 0.4.x reader
refuses the unknown operation and the unknown snapshot version, so a repository
that holds checkpoints needs 0.5.0 or later. Upgrade readers before the writer
that starts checkpointing; the entry version stays 2.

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

A tag `v*` runs `.github/workflows/release.yml`, which tests the workspace and
builds `etymon` and `etyemond` on Linux x86-64 and arm64. Each architecture gets
a tarball, a Debian package and a CycloneDX SBOM, with SHA-256 checksums and
Sigstore keyless signature bundles. The publish job renders `etymon.rb` from the
two archive checksums. A tag containing `-rc.`, `-beta.` or `-alpha.` is marked
as a prerelease. There is no macOS or Windows package in v1; the packaging
scripts are in `packaging/`.

`install.sh` installs the latest release (or `ETYMON_VERSION`) after verifying
the archive SHA-256. `etymon update` does the same in place for both binaries and
is the upgrade path for a tarball install; `--check` reports without writing.
The installer can add a daily systemd timer with `--auto-update`. See
`docs/UPDATE.md`.

## Verification for a release

The remote workflow is `.github/workflows/ci.yml` and runs:

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
cargo deny check
cargo +1.89.0 test --workspace --locked
```

The fuzz targets are in `fuzz/` and are not part of the workspace because they
need a nightly toolchain and `libfuzzer-sys`. Run `cargo +nightly fuzz run
parsers` and `cargo +nightly fuzz run format3` separately.

## Release checklist

Run this from a clean tree at the commit to tag. A release is not ready while
one item is unchecked.

1. **Version.** Every `Cargo.toml` has the same package version, every internal
   dependency names that version, `Cargo.lock` agrees, and `CHANGELOG.md` has a
   section for it.
2. **Local gates.** Run the five commands above, plus `cargo build --release
   --locked` and `npm --prefix site run build`.
3. **Remote gates.** CI is green on `main` for `Format`, `Clippy`, `Test`,
   `MSRV 1.89`, `Dependencies` and `btrfs backend`. Branch protection should
   require those six contexts.
4. **CLI smoke test.** The two binaries agree on the version, and a repository
   can be created, committed, backed up, restored and checked:

   ```sh
   etymon --version
   etyemond --version

   tmp=$(mktemp -d)
   mkdir "$tmp/repo"
   cd "$tmp/repo"
   etymon init
   printf 'release smoke\n' > smoke.txt
   etymon commit -m smoke
   etymon backup "$tmp/snapshot"
   etymon restore-backup "$tmp/snapshot" "$tmp/restored"
   cd "$tmp/restored"
   etymon fsck
   etymon log --limit 1
   ```

   `restore-backup` must print `fsck clean`, `fsck` must succeed in the restored
   repository, and its single log entry must be the original commit. The backup
   target must be outside the repository.
5. **Format upgrade.** On a format-1 or format-2 fixture, `etymon repack
   --dry-run` reports work, `etymon repack` upgrades it, and `etymon fsck`
   succeeds afterwards. Repeat `etymon repack` and check that it is a no-op.
6. **Daemon and backup.** `etymond <repo>` serves the local socket; `etymon
   daemon --stop` stops it; `etymon backup --stop-daemon` takes a snapshot
   while the daemon is running.
7. **Raft transport.** The opt-in suite starts real daemons, pauses a quorum and
   kills a leader:

   ```sh
   cargo test -p etymon-daemon --features chaos --test chaos -- --nocapture
   ```

8. **Artifact.** After the Release workflow, download the tarball, its checksum
   and its Sigstore bundle from the release page. Verify `sha256sum -c` and
   `cosign verify-blob --bundle <file>.bundle <file>`, extract the tarball and run
   `./etymon --version`. The version must match the tag. The Debian package
   installs both binaries and the Bash, Zsh and Fish completion scripts.

Publish the tag only after items 1–8 pass. A tag containing `-rc.`, `-beta.` or
`-alpha.` is a prerelease; a stable tag such as `v0.1.0` is the public release.
