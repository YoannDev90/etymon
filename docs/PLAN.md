# Etymon — design and roadmap

This document is the working plan: what Etymon is, how it is built, and in what
order. It is expected to change.

## Goal

Make an AI agent's questions about a very large repository cheap to answer.

Concretely: an agent should be able to ask "where is this defined", "who calls
this", "what does this change break" and "what moved" on a repository with
millions of objects, get a machine-readable answer in milliseconds, and never pay
to rebuild an index that someone else already built.

Etymon reaches that by sitting beside a normal Git repository and publishing
derived data into a content-addressed sidecar store, shared across agents,
machines, CI runs and clones.

## Non-goals

- Replacing Git's write path before the read path earns its place.
- Git wire-protocol compatibility.
- Semantic three-way merge.
- Multi-language semantic extraction before Rust is excellent.

## Architecture

| Crate | Role |
| --- | --- |
| `etymon-core` | `Oid` newtypes, `Blob`/`Tree`/`Commit`/`Tag`, hashing, canonical serialization, format versioning |
| `etymon-git` | Read-only Git backend: loose objects, packfiles, refs, `packed-refs`, index. Lets Etymon index a repository without converting it |
| `etymon-odb` | Object database abstraction over backends (Git, native, pack, chunked) |
| `etymon-sidecar` | Content-addressed artifact store: immutable indexes keyed by subject OID, local cache and remote transport |
| `etymon-storage` | Content-defined chunking, compression, `mmap`, reflink, durability primitives |
| `etymon-refs` | References, reflog, ref transactions (standalone mode) |
| `etymon-index` | Worktree index with stat cache (standalone mode) |
| `etymon-graph` | Commit DAG: CSR layout, generation numbers, merge-base, filters |
| `etymon-diff` | Text diff, rename and permutation detection, three-way merge |
| `etymon-semantic-api` | `SemanticExtractor` / `SemanticProvider` traits; keeps `diff` and `semantic` decoupled |
| `etymon-semantic` | Extractors, symbol and link graph, impact analysis |
| `etymon-query` | Query evaluation, JSON schema, stable output |
| `etymon-cli` | Command-line interface, `fsck`, benchmarks |

`etymon-semantic-api` exists so `etymon-diff` can consume semantic information
through a trait object without depending on `etymon-semantic`, and vice versa.

## The sidecar model

An artifact is immutable, content-addressed, and keyed by the thing it describes:

| Artifact | Contents | Key |
| --- | --- | --- |
| `commit-graph` | parent links, generation numbers, commit metadata | commit OID |
| `changed-paths` | Bloom filter of paths touched against the first parent | commit OID |
| `symbols` | definitions, references, resolved edges for a tree | tree OID + extractor version |
| `chunks` | content-defined chunk manifest for a large blob | blob OID |
| `impact` | caller and test closure for a symbol | symbol key + graph version |

The key is always `(artifact kind, subject OID, schema version)`. That tuple is
the entire consistency story: two agents asking about the same commit read the
same bytes, and there is nothing to lock because nothing is ever mutated.

**Layout.** A sharded local cache under `$XDG_CACHE_HOME/etymon`, or a directory
of the user's choosing. Never inside `.git` by default.

**Transport.** Optional. A remote may be any store that maps a key to bytes:
HTTP, S3, an OCI registry, a shared NFS directory. Fetch is a lookup, and a miss
falls back to building locally.

**Garbage collection.** Reachability from the refs of repositories that use the
store, plus an LRU cap. An artifact that is unreachable is simply deleted; it can
always be rebuilt.

**Trust.** An index fetched from a remote is untrusted input. Decoders are fuzzed,
artifacts are verified against the subject OID they declare, and an artifact can
never cause a write to the worktree. Signing is an open decision.

## Phases

### Phase 0 — Read-only Git backend

The entry point. Everything else is worthless if Etymon cannot read a real
repository exactly as Git does.

- Loose objects (zlib), packfiles v2 with `ofs` and `ref` delta chains, `refs/`,
  `packed-refs`, index v2–v4.
- Both object formats: SHA-1 and SHA-256.
- Zero writes. `etymon verify` differential-tests every object against
  `git cat-file --batch` on real repositories.
- Fuzzing on the packfile and index decoders from the first commit.

*Exit:* byte-identical reads of every object in `linux` and `rust-lang/rust`.

### Phase 1 — Object model, DAG and integrity

- `Oid` newtypes over fixed-size arrays, validated at every parse boundary.
- Explicit, versioned serialization for each object type, with the hash domain
  (type tag plus length) fixed by the format version.
- Canonical tree ordering, documented and tested.
- DAG traversal and merge-base.
- `fsck`: content matches name, trees well-formed, refs resolve, unreachable
  objects reported.
- Atomic writes for the standalone path: temp file, `fsync`, `rename`, directory
  `fsync`, lockfile with stale-lock recovery.
- Property-based round-trip tests and golden vectors for every serializer.

*Exit:* `fsck` passes on an imported real repository; no `unsafe` in the parsers.

### Phase 2 — Sidecar store, storage and graph optimizations

- Content-addressed artifact store with the keying above, sharded, with an LRU
  and a reachability GC.
- Remote transport with integrity verification and a local fallback.
- Durability: one file per artifact, checksummed, atomic replace. No
  general-purpose write-ahead log; the rare multi-file operation gets a small
  checksummed journal with a recovery pass.
- Content-defined chunking (FastCDC, fixed gear seed) with immutable manifests,
  chunked before compression, inline for small blobs.
- `zstd`, with a dictionary trained on the repository's own small objects.
- Read-only `mmap` for hashing and scanning, with the SIGBUS hazard documented and
  benchmarked against a reused read buffer.
- `FICLONE` → `copy_file_range` → plain copy, benchmarked per filesystem.
- Commit graph: `u32` node indices, CSR parent layout, generation numbers
  (corrected commit date) so merge-base and containment stop being linear.
- Changed-path Bloom filters built against the first parent, with renames
  recorded under both paths. Measured against plain tree walks before adoption.

*Exit:* on a huge repository, a cold query is dominated by fetch, not by build;
publishing an index makes the next agent's cold start a lookup.

### Phase 3 — Semantic layer and agent queries

- `SemanticExtractor`: `extract(path, content) -> Result<Document, Error>`,
  registered by file type. Cached under
  `(extractor_id, extractor_version, blob_oid)`; the version component is not
  optional.
- Incremental extraction: a tree's summary is derived from its children and
  recomputed only for files that changed.
- Moved and modified functions: an exact structural fingerprint (Merkle hash over
  a normalized AST) for moves without changes, plus token-sequence similarity for
  moves with edits. Normalization is stated explicitly: comments and formatting
  are dropped; identifiers and literals are not silently rewritten.
- Rename detection combining content similarity, structural similarity, directory
  proximity and lineage evidence.
- Syntactic noise and permutations reported separately from real edits, always
  visibly, never silently.
- Symbol and link graph: entities (file, module, function, type) and relations
  (`Defines`, `Calls`, `Imports`, …), with a hard distinction between certain
  edges (resolved by a compiler) and probable edges (name heuristics). Rust
  resolution comes from `ra_ap_*` or `stack-graphs`.
- Impact analysis as a query: given a signature change, which call sites, modules
  and tests are affected.
- Semantic conflict warnings for branch comparisons.

*Exit:* measured precision and recall on a hand-labelled dataset of real renames
and moves, mined from `git log --follow` and verified manually.

### Phase 4 — Benchmarks

Benchmarks are shaped like agent workloads, not like `git log`:

- Cold start: time to first correct answer, with and without a published index.
- Concurrency: N readers against one store, and the absence of lock contention.
- Query latency: p50 and p99 per query kind, on repositories from 10⁵ to 10⁷
  objects.
- Build cost: linear in new commits, never in total history.
- Size: artifact bytes per commit, and total store size against repository size.
- Fetch cost: bytes moved per cold start.

Tooling: `criterion` for timing, `iai-callgrind` for instruction counts to gate CI
regressions, `hyperfine` for comparisons against `git` and `gix`, `dhat` and
`heaptrack` for peak memory. Every number is reported against a baseline; a
result without a baseline is not a result.

## Beyond: a standalone VCS

Once the read path and the sidecar prove their value, Etymon can grow its own
object store, refs, reflog, GC and transport — the full alternative to Git. That
work is deliberately last, because it is the part that is already solved and the
part that does not differentiate.

## Open decisions

- Artifact encoding: a versioned, self-describing format. Zero-copy `rkyv` is
  attractive for `mmap`, but only after the schema is stable.
- Remote transport: HTTP first; S3 and OCI as adapters.
- Trust model for shared indexes: verification only, or signed artifacts.
- Language priority: Rust first, then tree-sitter for breadth.

## Success criteria

These are targets to validate, not promises:

- Cold query on a repository with 10⁶ commits answers in under 100 ms once the
  index is present.
- Building an index for a new commit costs time proportional to that commit, not
  to history.
- Ten concurrent agents share one store with no locking and no duplicated work.
- Adding Etymon to a repository changes nothing inside `.git`.
