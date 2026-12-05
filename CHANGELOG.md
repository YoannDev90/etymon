# Changelog

All notable changes are recorded here. The format follows Keep a Changelog, and
the project uses semantic versioning for the command-line tools; the repository
header keeps its own major format version.

## [Unreleased]

## [0.2.0] - 2026-12-05

### Added

- `etymon map [REVISION]` and `etymon map --json`: one revision as a graph of
  crates, modules, files, symbols, imports and calls. `--around` keeps the
  resolved call neighbourhood of one symbol, `--changed OLD NEW` keeps changed
  symbols and their direct callers, and `--html` writes a self-contained 3D
  view. See `docs/CODE-MAP.md`.
- Semantic extraction for the remaining tree-sitter parsers: Agda, Julia, OCaml,
  Verilog and SystemVerilog. CSS, ERB/EJS, HTML, JSDoc, JSON and Regex are
  parsed and cached without symbols. `docs/LANGUAGES.md` records the audit.

## [0.1.0] - 2026-11-28

First stable release. The format-3 contract and the feature set are the same as
`0.1.0-rc.1`.

### Added

- `etyemond --version`, `-V`, `--help` and `-h`; extra arguments are rejected.

### Changed

- The object-plane client waits up to five minutes for a response, because a
  `PUT` answers only after the store flushes the filesystem.
- The three-node Raft test retries leader changes and waits for convergence
  instead of failing on election timing.

## [0.1.0-rc.1] - 2026-11-26

First release candidate.

### Added

- Content-addressed object store with format 1, 2 and 3 readers; chunking,
  zstd compression and versioned dictionaries.
- Operation log, refs, leases, claims, offline outbox and snapshot compaction.
- Local daemon over a Unix socket and remote control plane over TLS with
  short-lived bearer tokens.
- Copy, overlayfs and btrfs workspaces, sandboxed execution, status and impact
  analysis.
- Structure-aware diff, call graph and review screen across 20 languages.
- Git import/export bridge for loose and packed SHA-1 and SHA-256 objects,
  with incremental and resumable import.
- Verified backup and restore, with `--stop-daemon` and post-restore `fsck`.
- Configurable object, store, log-entry and frame limits, plus per-principal
  control-plane and object-plane rate limits.

### Changed

- The object-store quota uses a persisted `store-bytes` counter instead of
  walking the store on every write.
- The daemon and remote client read `ETYMON_MAX_FRAME_BYTES` from the same
  environment variable.

### Security

- The sandbox binds the workspace at its real path, so it works on a read-only
  root and reports failure instead of falling back.
- The object plane has its own `ETYMON_CAS_RATE_LIMIT`.

[0.1.0]: https://github.com/YoannDev90/etymon/releases/tag/v0.1.0
[0.1.0-rc.1]: https://github.com/YoannDev90/etymon/releases/tag/v0.1.0-rc.1
