# etymon — design and roadmap

**Version control that understands your code — for humans and agents alike.**

Etymon is a version control system built on a simple idea: a diff should tell you
what changed in your code, not which lines moved. It stores objects by content
hash, walks history through a compact commit DAG, and — unlike line-based tools —
tracks symbols and structure, so a function that moved to another file or was
renamed is still recognized as the same function.

The name comes from philology: an *etymon* is the ancestral form of a word, the
root that later forms descend from. That is what Etymon tries to preserve for your
codebase — lineage, not just snapshots.

## Objective

Etymon is meant to be used by humans and by AI agents as first-class users, and
everything is optimized for that: heavy workflows, gigantic codebases, and the
sharing of derived intelligence.

- **Scale.** Every operation stays usable on repositories with millions of
  objects, with no full-history scan on the hot path.
- **Concurrency.** Many readers, no lock contention, no duplicated work.
- **Sharing.** Derived data is portable and content-addressed, so an index
  computed once is reused by the next user instead of rebuilt.

## Why

Line-based version control answers the wrong question. It tells you that 40 lines
were deleted in one file and 40 added in another; it does not tell you that a
function was moved. It reports a rename as a delete plus an add and guesses
afterwards. It treats a reordered pair of independent blocks as a total rewrite.
It has no notion of a symbol, a call site, or an import, so it cannot answer
"what breaks if I change this signature?".

Etymon keeps the parts of Git's model that are genuinely good — a content-addressed
object store and a directed acyclic graph of commits — and rebuilds the layers
above them around structure rather than lines.

## Design principles

- **The object store is a trait, not a directory layout.** Loose objects, packfiles
  and chunked storage are interchangeable backends from day one.
- **The semantic layer is derived and optional.** If a parser fails or a file type
  is unsupported, the VCS keeps working. Semantics are an accelerator, never a
  prerequisite.
- **Every cache is keyed by content hash and versioned.** A parser upgrade must
  never silently reuse stale results.
- **Writes are atomic.** Temporary file, `fsync` the file, `rename`, `fsync` the
  directory. No operation leaves a half-written repository behind.
- **Measure, do not assume.** Every optimization lands with a benchmark and a
  baseline, or it does not land.
- **Built for humans and agents.** Output is readable by default and
  machine-readable on request, with a stable schema. A query is a first-class
  operation, not a side effect of a porcelain command.
- **Scale is a feature, not a tuning pass.** Hot paths stay sub-linear in history
  and bounded in memory; anything that walks the whole repository to answer a
  narrow question is a bug.
- **Derived intelligence is shared, not hoarded.** Work done once on a repository
  benefits every later user of that repository.

## Architecture

| Crate | Role |
| --- | --- |
| `etymon-core` | `Blob`, `Tree`, `Commit`, `Tag`; hashing; canonical serialization |
| `etymon-odb` | Object database backends: loose objects, packfiles, chunked storage |
| `etymon-storage` | Content-defined chunking, compression, `mmap`, reflink, durability |
| `etymon-refs` | Ref projection over the operation log: name grammar, refspecs, reflog |
| `etymon-graph` | In-memory commit DAG: compact CSR layout, generation numbers, LCA, filters |
| `etymon-diff` | Text diff, rename detection, permutation detection, three-way merge |
| `etymon-semantic-api` | `SemanticExtractor` / `SemanticProvider` traits; keeps `diff` and `semantic` decoupled |
| `etymon-semantic` | Extractors, symbol and link graph, content-addressed cache, impact analysis |
| `etymon-repo` | Repository handle tying objects, refs and workspaces together |
| `etymon-git` | Import and export bridge to Git repositories |
| `etymon-cas` | Content-addressed store: local cache and remote transport |
| `etymon-log` | Replicated operation log: append, deterministic replay, snapshots |
| `etymon-lease` | Fenced leases, advisory path claims, expiry |
| `etymon-daemon` | Daemon: log, refs, leases, watches and the index hand-off |
| `etymon-client` | Agent SDK: overlay, local cache, offline buffer |
| `etymon-workspace` | Overlays, stat cache, snapshotting, copy-on-write materialization |
| `etymon-transport` | Wire protocol between clients and the daemon |
| `etymon-gc` | Epoch-based reachability and reclamation |
| `etymon-hooks` | Repository hooks: the five hook points, installation test and the runner |
| `etymon-update` | GitHub release lookup, checksum verification, atomic binary replacement |
| `etymon-cli` | Command-line interface, `fsck`, semantic queries, benchmarks |

`etymon-semantic-api` exists so that `etymon-diff` can consume semantic information
through a trait object without depending on `etymon-semantic`, and vice versa.

## Shared, portable indexes

The expensive artifacts — commit graph, symbol graph, chunk manifests, path
filters — are pure functions of the content they describe. Etymon treats them that
way: each is immutable and keyed by `(artifact kind, subject object ID, schema
version)`.

Two consequences matter at scale:

- **They can be shared.** Two clones of the same repository, ten agents, a CI job
  and a laptop all resolve the same commit to the same artifact. Because the store
  is content-addressed, a computed index can be published once and fetched by
  everyone else instead of rebuilt.
- **They stay out of the way.** By default these artifacts live in a separate
  store, never mixed into the source history. The repository stays clean: no
  derived data in its history, no rewritten refs, and deleting the index store
  leaves the source intact.

Immutability is what makes sharing safe. There is nothing to lock, no staleness
race, and no partial index to reason about: an artifact either exists for that
object ID or it does not.

Because a fetched index is untrusted input, decoders are fuzzed, an artifact is
verified against the object ID it declares, and no artifact can ever cause a write
to the worktree.

## Roadmap

### Phase 1 — Object core, DAG and integrity

The foundation: deterministic, memory-safe, and boring.

- **Content-addressed objects.** Clear enums for `Blob`, `Tree`, `Commit` and `Tag`.
  Identity is **BLAKE3**, hashed over the object type and its length plus the
  content, so a blob and a tree with identical bytes never collide. The algorithm
  is fixed by the on-disk format version, never hardcoded at call sites.
- **Two encodings, chosen by volume and volatility.** Trees use a compact binary
  layout: sorted entries, NUL-terminated names, fixed-size object IDs, varint
  lengths, so a path lookup is a binary search over mapped bytes. Commits, tags and
  changes use header blocks whose unknown fields are preserved verbatim, which
  keeps commit metadata cheap to extend and makes the Git round-trip exact.
  Derived artifacts may use a zero-copy encoding such as `rkyv`, because they are
  rebuildable.
- **Canonical form.** Tree entries are sorted by a documented, tested rule. Object
  IDs are newtypes over fixed-size byte arrays, validated at every parse boundary.
- **Commit DAG and refs.** Symbolic `HEAD`, `refs/heads/*`, `refs/tags/*`, a strict
  ref-name grammar, the ref projection over the log, and a reflog from the start —
  it is the only undo you will have.
- **Stat cache.** A per-workspace record of size, mtime and inode for every
  materialised file, including the "racily clean" case where a file's mtime
  matches the snapshot's. The stage is a separate file; without the stat cache,
  `status` would rehash the whole worktree on every run.
- **Atomic writes.** Temp file, `fsync`, atomic `rename`, directory `fsync`, and a
  lockfile with stale-lock recovery. On Windows, an equivalent replace primitive.
- **Commands.** `init`, `log`, `branch`, `fsck`, and whatever else is needed to
  move objects and history. The low-level plumbing surface (`hash-object`,
  `write-tree`, `commit-tree`) is deliberately left to the last phase, once the
  object model has settled.
- **Integrity checking.** `fsck` verifies that every object's content matches its
  name, that trees are well-formed and uniquely named, that refs point at existing
  objects, and reports unreachable objects.
- **Tests.** Property-based round-trip tests for every serializer, golden vectors
  for the object format, and fuzzing on all parsers. Parsers are the primary attack
  surface of a VCS.

*Exit criteria:* `fsck` passes on a repository with a deep history, and `status`
on a large worktree stays interactive.

### Phase 2 — Distributed control plane

The authoritative mutable state is a replicated operation log. Branch tips,
leases and GC epochs are views over that log, not files on disk; a branch update
is an append, not a rename.

Only a few things need agreement. Everything else stays commutative and outside
the consensus path:

| Replicated | Commutative |
| --- | --- |
| Branch tips, leases, GC epochs, attribution, quotas | Object writes, change creation, workspace creation, overlays, reads |

- **Operation log.** Append, deterministic replay, snapshot and compaction.
- **What the log carries.** Only state that must survive a crash and be agreed:
  changes, refs, GC epochs and policy. Leases, workspaces, object writes and reads
  stay out of it. The log carries references, never payloads.
- **Entry format.** An entry is an atomic batch of operations with a client
  idempotency key, an actor, the leader epoch, a sequence and a leader-assigned
  timestamp. Validation happens once, at append; replay applies without
  re-validating. Unknown operations are never skipped: the log schema is versioned,
  and a new operation is written only once every node understands it.
- **References are projections.** The log records ref updates; the current ref map
  and each reflog are derived from it. A multi-ref update is a single log entry,
  and a compare-and-swap is validated by the leader when the entry is appended.
- **Fenced leases.** Leases are ephemeral: they live in the leader's memory and die
  with its term. Every write carries the leader epoch and a sequence, and storage
  rejects anything from a stale epoch. A TTL alone is not enough, because an agent
  whose lease expired has not necessarily stopped.
- **Advisory claims.** A claim is a path prefix held for a short TTL and advertised
  to other agents. It never blocks a write: it is checked when a change is
  integrated, and an overlap produces a conflict object. Prefixes only, because
  overlap detection must be exact and O(1).
- **Conflicts as values, never on commits.** A conflict is recorded on the change:
  path or symbol, kind, base and every side. The working copy shows deterministic
  markers, which are a materialisation artifact and never enter the object store.
  A change is the intermediary; a commit is sealed only from a clean tree, so
  every commit in the graph can be checked out, exported and merged without a
  special case.
- **Offline first.** An agent can edit and commit without reaching the daemon and
  synchronise later. This follows from an append-only log and change IDs generated
  locally, and it makes partitions uneventful.
- **Epoch-based collection.** An object is deleted only when it is unreachable
  from every active epoch.
- **Two planes.** A length-prefixed framed protocol carries control: sessions,
  leases, appends, watches and queries. Plain HTTP carries objects: `GET`, `HEAD`,
  `PUT`, `PATCH` and `POST` on `/objects/{oid}`, with `Range` for resumption and
  an `ETag` that is the object ID. The wire is never the log: entries are decoded
  and re-encoded canonically before appending.
- **Authentication.** Local agents are identified by the Unix socket peer
  credentials: the kernel already authenticated the process, so no secret is
  involved. Remote agents use a short-lived bearer token over TLS. Every log
  entry carries the principal, and a change carries the whole chain: human,
  agent session, change.
- **Authorization, per scope.** The leader evaluates scopes at append and the data
  plane evaluates them on `PUT`, from the same policy. Agents are untrusted
  clients; they can never install code that runs on behalf of another agent.
- **Failure model, written and tested.** Agent death, node death, partition, clock
  skew.
- **Deployment.** The log is replicated from day one; a single node is the
  default and costs one local binary. Three or five nodes, TCP peers and dynamic
  membership are configuration, not a rewrite.

*Exit criteria:* zero stale writes under a chaos test that pauses a node,
partitions the cluster and kills agents mid-lease; leader failover under two
seconds.

### Phase 3 — Concurrent workspaces

A worktree is a separate directory, not a separate repository: it shares the
object store, the refs, the config and the hooks with every other checkout. That
model does not survive a dozen agents on one codebase. Etymon replaces it with a
workspace that is a value, not a directory:
`workspace = (base_change, overlay, leases, sandbox_spec)`.

Creating one is a metadata operation. The directory only appears when a process
needs POSIX semantics, and then it is copy-on-write (`btrfs` subvolume,
`overlayfs`, `reflink`) and disposable. Three planes stay separate: content
(immutable, shared), workspace (a per-agent overlay), and coordination (leases,
log, integration).

An agent never needs a checkout to read or edit; it needs one only to execute.
The loop is: query from the semantic index, edit into the overlay, materialize a
sandbox to run, commit a change, integrate with conflict prediction before the
merge. `etymon workspace exec` is the execution primitive: without `--sandbox`
it runs a command in an existing workspace and propagates its exit status; with
`--sandbox` it delegates to `bwrap`, binding the workspace at its own host path
over a read-only host, with no network and new PID/IPC/UTS/user namespaces, and
wraps the launch with
`timeout` and `prlimit` when asked. Sandbox availability is a deployment property,
not a silent fallback.

- **No Git index.** A workspace overlay is what will be committed; the CLI stage
  is a separate local file for checkout commits. What Git's index did splits
  three ways: the overlay says what changed, a per-workspace stat cache keeps
  `status` cheap, and conflicts become objects attached to the change.
- **Stat cache.** Each workspace keeps a `stats` file next to its overlay, and the
  repository keeps `.etymon/index` for its own working directory: path, blob, mode,
  size, mtime in seconds and nanoseconds, inode. A scan stats every file and reads
  only the ones whose numbers moved. Both files are caches, so they are written
  without fsync, read leniently, and a stamp taken in the same second as the scan is
  not trusted. The format is binary: paths share a prefix with their predecessor,
  identifiers are raw, and numbers are varints.
- **Overlay.** A per-workspace map of changed paths to blobs, with tombstones for
  deletions, held client-side and persisted atomically. It is already the delta
  against the base: the tree is folded from it only at seal time, and conflict
  markers are rendered at materialisation, never stored.
- **Materialization.** `etymon-storage::filesystem` names the target filesystem
  with `statfs` (btrfs, XFS, overlayfs, ext4, tmpfs, ZFS, F2FS, other). Auto tries
  `FICLONERANGE` on the object payload, then `copy_file_range`, then a plain
  write; `ETYMON_MATERIALIZE=reflink|copy_file_range|copy` forces one path for a
  benchmark or a fallback. The clone reads only the object header and shares the
  immutable payload, so mutating the working file triggers COW. `FICLONERANGE`
  needs a sector-aligned range, so an object whose header is a few bytes long
  falls back to `copy_file_range` on btrfs; reflink-enabled XFS shares the
  blocks directly. `etymon checkout --backend overlayfs` (or
  `ETYMON_WORKSPACE_BACKEND=overlayfs`) is an opt-in mount backend: the base tree
  is materialised once into `.etymon/workspaces/lower/<commit>` and each
  workspace mounts an empty upper over it. It needs `CAP_SYS_ADMIN` and is never
  selected implicitly. `etymon checkout --backend btrfs` (or
  `ETYMON_WORKSPACE_BACKEND=btrfs`) is the other opt-in backend: the base tree is
  materialised once as a subvolume in `.etymon/workspaces/btrfs/<commit>` and
  each workspace is a `btrfs subvolume snapshot` of it, so creation is one
  snapshot call whatever the tree weighs and the root is a real directory. It
  needs a btrfs volume and the `btrfs` tool, and is never selected implicitly.
  A commit advances the base without remounting, because the
  upper carries every difference from the lower. Checkout and removal prune
  lower trees and btrfs base subvolumes that no workspace state references. Every benchmark records the filesystem and the backend counts.
- **Lazy fetch.** Deferred for v1. No backend in this version can serve a base
  tree on demand: the copy backend needs every blob before the workspace is
  usable, the overlay backend needs a complete lower directory, and the btrfs
  backend needs a complete base subvolume before it can snapshot it. Fetching
  pages later would require a FUSE lower or a paging service; the batched path
  is what remains: one tree walk, up to eight workers, one open object
  descriptor per file, and a recursive tree summary that avoids walking an
  unchanged subtree after the first visit.
- **Early conflict detection.** At write time, from leases and from the semantic
  graph, not at merge time.
- **Disposable.** A crashed agent loses only its overlay.
- **Cleanup.** `etymon workspace list` shows each workspace with its base, branch,
  agent, last use and whether it is active or stale. A workspace is stale when its
  marker, state or root is gone, or when its last write is older than
  `ETYMON_WORKSPACE_TTL` seconds (seven days by default; zero disables the TTL).
  `etymon workspace remove <id>` unmounts an overlay, then deletes only the marker
  and state, never the files or the objects, and refuses an active workspace unless `--force` is given. The
  command takes the collection guard shared, so `etymon gc` cannot see a half-removed
  workspace, and releases the lease and claim tokens the workspace recorded.
  `ETYMON_WORKSPACE_MAX` bounds active workspaces per `ETYMON_AGENT` (64 by default;
  zero is unlimited), checked before a checkout materialises anything.

*Exit criteria:* workspace creation under 10 ms on a copy-on-write backend;
status of a 1000-file overlay under 50 ms; a hundred concurrent workspaces with
no global lock. Larger worktrees are measured separately; warm `status` on 5000
files over 100 directories is 46.7 ms on ext4, and the scan remains linear in
the files the stat cache must visit.

### Phase 4 — Low-level optimizations: storage, OS, and graph traversal

Each item here is an experiment with a measurable outcome, not a default.

- **Portable index store.** A content-addressed store for derived artifacts —
  commit graph, symbol graph, chunk manifests, path filters — sharded on disk,
  with an optional remote for publishing and fetching. Artifacts are immutable
  and keyed by `(kind, subject object ID, schema version)`, which is what makes
  them shareable across clones, machines and agents without locking.
  Implemented for semantic extracts (`semantic-<language>`) and flattened trees
  (`tree`); the other kinds fit the same key, file and manifest and are added
  with their consumer. See `docs/INDEX.md`.
- **Content-defined chunking.** Implemented for format 3: FastCDC with a fixed
  gear-table seed, a 64 KiB minimum, a 256 KiB target and a 1 MiB maximum. Blobs
  below 1 MiB stay inline. A chunked blob is a normal blob whose stored file is
  an immutable manifest of ordered chunk oids and lengths; chunks are ordinary
  blob objects, so trees do not change. The collector and `fsck` follow the
  manifest. `benches/chunk.sh` measures the saving on large files that change
  between commits. `benches/chunk-params.sh` compared four windows on a
  32-file, 8 MiB, three-revision workload: 32 KiB is 11.7% smaller but creates
  77.7% more objects, 128 KiB creates 30.8% fewer objects and costs 7.3% more
  bytes, and `fsck` is 1.4-1.6 s. The current window stays; changing it is a
  format version change. Delta compression is not added: chunk reuse is the
  mechanism.
- **Compression and dictionaries.** `zstd` level 3 in a format-2 envelope, with
  raw storage when the frame is not smaller (`docs/FORMAT.md`). Format 3 adds
  versioned dictionaries in `dicts/<id>.dict`, a `dicts/current` pointer, and a
  frame dictionary id so old frames keep decoding after a retraining. The encoder
  tries both frames and keeps the smaller one. `etymon dictionary --train`
  samples existing objects at a deterministic stride; `--apply` repacks in the
  same command, which is the only useful order on an existing store. `--prune`
  removes dictionary files that no frame names and that are not current. `etymon
  repack` also has `--dry-run`, `--progress` and `--prune`; `benches/repack.sh`
  and `benches/repack-scale.sh` measure both stages. A frame is kept only when it
  is strictly smaller, so already-compressed payloads tend to stay raw; explicit
  content sniffing is still future work.
- **Memory-mapped reads.** Read-only `mmap` for hashing and scanning, with
  `madvise(MADV_SEQUENTIAL)` on large files, and a documented SIGBUS hazard when
  a file is truncated concurrently. Benchmarked against a reused read buffer,
  because `mmap` is not always faster on page-cached data.
- **Copy-on-write materialization.** `FICLONE` first, then `copy_file_range`, then
  a plain copy. Gains are filesystem-dependent, so this is benchmarked on ext4,
  btrfs and XFS.
- **Durability.** No general-purpose write-ahead log. Operations compute a new
  state, write one file, `fsync`, and `rename`. The rare multi-file operation (ref
  plus reflog) gets a small checksummed journal with a recovery pass at startup.
- **In-memory DAG.** A commit-graph equivalent: `u32` node indices, CSR parent
  layout, and generation numbers (corrected commit date) so `merge-base` and
  `--contains` stop being linear. The graph is built once and then memory-mapped.
- **Bloom filters.** Changed-path filters per commit, built against the first
  parent, used to prune history during path and symbol searches. Renames are
  recorded under both the old and the new path. Measured against plain tree walks
  before being adopted.

*Exit criteria:* each optimization has a before/after benchmark on at least one
large real repository, and anything that does not pay for itself is removed.

### Phase 5 — Semantic layer, structural tracking, and diff/merge

This is the part that makes Etymon different. It is implemented; the bullets
below describe the design that landed.

- **`SemanticExtractor` trait.** `extract(path, content) -> Result<Document, Error>`,
  registered by file type or content sniffing. Results are cached under
  `(language, extractor_version, blob_oid)`. The version component is not
  optional: without it, upgrading a parser silently poisons the cache.
- **Many languages, one reader.** Tree-sitter grammars are registered as data:
  name, extensions, grammar function, tags query and fallback declarations. The
  built-in set covers Rust, Python, JavaScript, TypeScript/TSX, Go, Java, C, C++,
  C#, Ruby, PHP, Bash, Lua, Swift, Scala, Zig, Elixir, Haskell, Dart and Kotlin.
  Adding another grammar does not change the extractor or the cache format.
- **Incremental extraction.** A tree's semantic summary is derived from its
  children, so it is cached by tree object ID and recomputed only for the files
  that changed between two revisions. The flattened tree itself is cached
  recursively by `etymon_repo::TreeCache`; unchanged subtrees are not walked,
  and unchanged blobs are served by the per-blob extract cache.
- **Moved and modified functions.** Two mechanisms, because one is not enough: an
  exact structural fingerprint (Merkle hash over a normalized AST) catches moves
  without changes, while token-sequence similarity catches moves with edits.
  Normalization is stated explicitly — comments and formatting are removed;
  literals and identifiers are not silently rewritten.
- **Rename detection.** Combine content similarity, structural similarity,
  directory proximity, and lineage evidence, instead of relying on a text diff
  after the fact.
- **Syntactic noise and permutations.** Whitespace, comment-only changes, and
  reordered independent blocks are reported separately from real edits, always
  visibly and never silently. Both views remain available. `semantic-diff
  --noise` reports the first three cases; a permutation inside a function is
  still a modification.
- **Semantic link graph.** Entities (file, module, function, type) and relations
  (`Defines`, `Calls`, `Imports`, …) with a hard distinction between certain edges
  (resolved by a compiler or type checker) and probable edges (name-based
  heuristics). Syntax-only extraction gives definitions and heuristic references;
  real resolution for Rust comes from `ra_ap_*` or `stack-graphs`.
- **Impact analysis.** The defensible killer feature: given a signature change,
  which call sites, modules and tests are affected. Exposed as a query, not as a
  diff heuristic.
- **Semantic conflict warnings.** "Both branches changed this function's
  signature" is useful. Full semantic three-way merge is not attempted here.

*Exit criteria:* measured precision and recall on a hand-labelled dataset of real
renames and moves, mined from `git log --follow` and verified manually. Without
ground truth, "better than Git" is an unfalsifiable claim.

### Phase 6 — Git bridge

Import and export are supported features, not test scaffolding: they are the
migration path, and the way a human can review work with existing tools.

- **Import.** Implemented for loose objects, pack index v1/v2, PACK v2/v3 with
  `ofs` and `ref` deltas, `packed-refs` and symbolic refs, translated into Etymon
  objects. The Git index is not imported; Etymon's stage is its own file.
- **Export.** Implemented into a new or empty Git repository, as loose objects by
  default or as a PACK v2 file and its index with `--pack`; Etymon history is
  rebuilt with the repository's recorded SHA-1 or SHA-256 object identifiers and
  a minimal `HEAD`, refs and config.
- **Exact round-trip.** Unknown commit fields, headers and signatures are preserved
  in `extra` and written back after the standard headers. The round-trip is exact
  for Git's canonical header order; see `docs/GIT.md`.
- **Both object formats.** SHA-1 and SHA-256 are implemented for loose and packed
  objects, refs, trees, commits, tags and gitlinks. The format is recorded in
  `.etymon/git`; an unknown format is refused rather than misread.
- **Fidelity report.** Implemented: every skipped ref or unsupported mode is
  listed, and `--json` exposes the same report.
- **Gitlinks.** Preserved by carrying the raw Git SHA-1 or SHA-256 in the Etymon
  tree entry; export reads it back exactly. A checked-out submodule is imported
  into a separate Etymon repository under `.etymon/submodules/<sha256(path)>`,
  recursively; export writes each child back into its path. `--fetch-submodules`
  delegates remote fetch, credentials and LFS smudge filters to Git. A bare
  parent reports submodules as skipped.

*First-slice exit criterion:* `export(import(repo))` reproduces every reachable
object ID of the source repository, for SHA-1 and SHA-256 repositories, whether
objects are loose or packed, including merge commits, annotated tags, unknown
headers and gitlinks.

### Phase 7 — Measurement, benchmarks, and iteration

- **Micro-benchmarks.** `criterion` for timing and `iai-callgrind` for instruction
  counts. Instruction counts gate regressions in CI because wall-clock time on
  shared runners is noise.
- **End-to-end scenarios.** Repositories with many small files, large binaries
  edited in the middle, and deep histories with crossing branches. Real corpora,
  not toys.
- **Agent-shaped workloads.** Cold start with and without a published index, ten
  concurrent readers against one store, and per-query latency at p50 and p99
  across repositories from 10⁵ to 10⁷ objects. An agent issuing thousands of
  narrow queries is a different load from a human running `git log` once.
- **Distributed behaviour.** Lease acquisition at p99 under a hundred concurrent
  agents, log append latency, leader failover time, and convergence after
  concurrent operations.
- **Baselines.** Every result is compared against the previous commit and against
  `git` itself (`hyperfine`). A baseline-free optimization is not an optimization.
- **Limits.** `ETYMON_MAX_OBJECT_BYTES` (1 GiB default),
  `ETYMON_MAX_STORE_BYTES`, `ETYMON_MAX_LOG_ENTRY_BYTES` and
  `ETYMON_MAX_FRAME_BYTES` are enforced at the write or read path; per-agent
  workspace count is `ETYMON_WORKSPACE_MAX`. The store quota reads a persisted
  `store-bytes` counter instead of walking the object tree.
- **Resources.** Peak RSS (`dhat`, `heaptrack`), logical and physical disk usage
  (physical matters once reflinks are involved), and cold-cache versus warm-cache
  runs.
- **Environments.** At least two filesystems, since chunking, reflink and
  compression gains all depend on the underlying storage.

## Status

Phase 1 is implemented: canonical objects and encoders, the operation log, refs
as a projection with a derived reflog, symbolic `HEAD`, the stat cache, atomic
writes and stale-lock recovery, `init`, `log`, `branch`, `reflog` and `fsck`,
property tests over the decoders and a `cargo-fuzz` target. The exit criteria are
covered by a deep-history `fsck` test and by `benches/status.sh`: on 5000 files
over 100 directories, warm `status` is 46.7 ms and a cold scan is 125.0 ms.

Phase 2 is implemented in the local daemon and its Raft cluster: one writer,
watches, the index hand-off, fenced leases and advisory path claims in
`etymon-lease`, the framed request/response protocol in `etymon-transport`, and
mark-and-sweep collection in `etymon-gc`. `etymon gc` exposes collection with the root policy
in `docs/GC.md`. Leases and claims are reachable from the CLI, and
`etymon-client` backs `etymon commit --offline` and `etymon sync`: the queue is
durable, replay is idempotent, and a stale ref precondition leaves the entry in
the queue. `etymon-cas` serves the object plane over HTTP with verified,
resumable puts and range fetches. Daemon authorization is implemented. The log
now runs through an embedded OpenRaft cluster (single-node by default), and
tests cover election, replication, follower forwarding and restart.
Snapshots and compaction are implemented: the log writes a durable snapshot,
retains the tail and truncates only after the snapshot is durable; the daemon
builds the same snapshot through Raft and `etymon snapshot` triggers it.

The Raft peers now have a real TCP transport, authenticated with a shared
secret, configured by `ETYMON_RAFT_PEERS`, `ETYMON_RAFT_NODE_ID`,
`ETYMON_RAFT_LISTEN` and `ETYMON_RAFT_SECRET`. Peer TLS is optional:
`ETYMON_RAFT_TLS_CERT`, `ETYMON_RAFT_TLS_KEY` and `ETYMON_RAFT_TLS_CA` make the
server present a certificate and clients verify peers against the CA, while the
shared secret keeps authorizing frames. The in-memory network remains the
default for tests and single-node use. The chaos/failover suite is opt-in behind
the `chaos` feature; it starts real daemons, pauses a quorum, kills a leader and
checks failover latency, stale epochs and expired leases. Phase 4 has started:
`etymon-graph` builds a compact CSR commit DAG from a set of tips, assigns
topological generation numbers, rejects cycles, and answers merge-base and
ancestry queries. `Repo` caches the graph for the lifetime of a handle and
rebuilds it when a queried tip is not already present. `benches/graph.sh` measures
the build and the cached query against a fresh object walk; the crossover is the
second query. Format 3 stores large objects in a zstd envelope, may chunk blobs of 1 MiB or
more, and may use a versioned dictionary; `benches/compress.sh`,
`benches/chunk.sh` and `benches/repack.sh` measure the representation, the chunk
reuse and the recompression. Phase 5 is implemented: the semantic extractor,
the per-blob cache, symbol and signature fingerprints, call and test graphs,
noise detection, structural conflicts and the review screen are all in use; a
small hand-labelled move/rename corpus reports precision, recall and exact
classification, with the method and limits in `docs/BENCHMARKS.md`. Phase 6 is implemented for local repositories:
`etymon git import` and `etymon git export` handle loose and packed SHA-1 and SHA-256
objects, pack index v1/v2, `OFS_DELTA`/`REF_DELTA` chains, refs, `HEAD`,
annotated tags, merge commits and gitlinks, with an explicit fidelity report.
Import is incremental and resumable: a second run updates moved or removed refs,
and rerunning after a crash skips content-addressed objects already written.
Alternates and opt-in LFS expansion are implemented. Submodules are imported
into child Etymon repositories when they are checked out; remote fetch is opt-in
through `git import --fetch-submodules`, which delegates to Git.
Phase 7 has started: `benches/integrate.sh` measures a merge and its peak RSS, and
`benches/scale.sh` measures `status` and a commit at 50 000 files; the numbers and
their shape are in `docs/BENCHMARKS.md`.

Phase 3 is implemented: copy, overlayfs and btrfs materialisation, the stat
cache, disposable overlays, workspace cleanup and limits, a hundred concurrent
workspaces, and a conditional btrfs CI job. Lazy base-tree fetch is deferred and
recorded above; the base-tree summary cache is in `etymon-repo` and is shared by
`status` and the semantic pass.

The scope is still two deliverables: the `etymon` command-line interface and the
`etyemond` daemon. The review screen is implemented, but it is not part of the
Phase 1 exit criteria.

## Decisions

- **On-disk format.** Etymon defines its own versioned format from the start. Git
  is an inspiration, not a compatibility target. A supported bridge
  (`etymon-git`) imports and exports Git repositories, both for migration and to
  load real corpora for benchmarks.
- **Consensus implementation.** An embedded replicated log (`openraft`) inside the
  daemon rather than an external etcd, so the product stays a single binary. The
  cluster starts at one node.
- **Hash function.** BLAKE3, with the algorithm recorded in the repository header so
  that a change is a migration rather than a rewrite.
- **Object encoding.** Trees are binary; commits, tags and changes are header
  blocks with unknown fields preserved. Derived artifacts may use `rkyv`.
- **Overlay.** A client-side map of changed paths; the tree is folded at seal time.
- **Authentication.** Unix peer credentials locally, short-lived bearer tokens over
  TLS remotely; authorization by scope, at append and on `PUT`.
- **Conflicts.** Recorded on changes with base and sides; commits are always clean.
  A change is created from a base, accumulates work client-side, and is sealed
  into a commit only when no conflict remains.
- **Lease scope.** A path prefix, advisory, checked at integration rather than on
  write.
- **Object plane TLS and caching.** The CAS HTTP listener terminates TLS when
  given `--tls-cert` and `--tls-key`, and refuses a bearer token on a plaintext
  request. A remote client pins the server with `--tls-ca` and
  `--tls-server-name`. Immutable objects carry `ETag: "<oid>"` and
  `Cache-Control: public, max-age=31536000, immutable`; `If-None-Match` answers
  `304` without a body. Writes, missing objects and authorization failures are
  `no-store`. Certificates are loaded at startup; replace the files and restart
  to reload them in v1.
- **Wire protocol.** Length-prefixed frames for control; plain HTTP,
  content-addressed, for objects.
- **Change identity.** A 128-bit UUIDv7 generated client-side and stored in the
  log, never inside commit bytes, so a commit stays a pure function of its content
  and re-importing a repository deduplicates.
- **Platform scope.** Linux first; the filesystem-specific optimizations are
  documented as such.
- **Trust model.** Agents are untrusted clients of the daemon and are authorized
  per scope. A fetched artifact is untrusted input: decoders are fuzzed and an
  artifact is verified against the object ID it declares. Portable index
  manifests can be signed with Ed25519 (`index keygen`, `publish --sign-key`,
  `fetch --verify-key`); release archives and packages are Sigstore-signed. Log
  entries are chained, and signed audit checkpoints bind the state hash to an
  operator key; per-entry signatures remain a future option.

The full backlog of undecided questions lives in
[OPEN-QUESTIONS.md](OPEN-QUESTIONS.md).

## Backup

`etymon backup` and `etymon restore-backup` cover one repository's durable state,
including checked-out submodule child repositories: the header, `HEAD`, the ready
list, the Git sidecar, objects, dictionaries, the log, the offline outbox and
`.etymon/submodules`. A BLAKE3 manifest names every file with its length and
digest; restore verifies the manifest and every file before it creates `.etymon`,
and runs `etymon fsck` on the restored parent. Run `etymon fsck --recursive`
there when child repositories need the same check. Workspaces, caches, sockets
and locks are excluded. See `docs/BACKUP.md`.

## Control-plane decisions
- One operation log per repository: a branch is a ref, not a shard, so every
  append, lease and GC epoch shares one total order.
- Raft membership is dynamic after bootstrap: `ETYMON_RAFT_PEERS` seeds the
  voters, and `etymon raft add-node` / `remove-node` change the committed
  membership through the leader. Quorum is the majority; deploy 1, 3 or 5 nodes
  and add or replace one at a time.
- Authorization has three fixed scopes: `read`, `append`, `admin`. Tokens carry an
  explicit subset; local uid holds all. There is no wildcard or per-path scope.
- Audit is the operation log: every durable mutation records id, actor, time,
  sequence and operations. Reads and leases are not recorded, retention is
  unbounded until snapshot compaction, and `fsck` verifies the entry chain.
  Signed audit checkpoints add tamper evidence that a writer cannot rebuild
  without the operator key; per-entry signatures remain open.

## P1 decisions
- A workspace pins its base commit; a branch may move, and a commit rebases the
  overlay automatically or stops on a conflict. The worktree is resynchronised
  after a clean rebase.
- The worktree never hardlinks a mutable file to the immutable store. Reflink,
  overlayfs upper and btrfs snapshot all give copy-on-write isolation.
- Each command reads one log position; there is no cross-command snapshot. Only
  per-branch tips exist, and `HEAD` is symbolic.
- Certainty is the `links` (same file) versus `calls` (resolved through imports)
  split. Symbol identity is kind, qualified name, fingerprint and sketch.
  `impact` is a closure to a fixpoint; the review `reach` stops after three steps.
- The semantic index is a rebuildable `.etymon/semantic` cache, not a CAS
  artifact. Queries are subcommands with versioned JSON; there is no DSL.
- One daemon instance serves one repository: local Unix socket or remote TLS with
  a bearer token. `etyemond --repos <dir>` hosts several instances in one process,
  one thread and socket per repository; they share no log or lease state. Build
  caches are per workspace and not shared in v1.
- A connection is one frame capped by `ETYMON_MAX_FRAME_BYTES` (16 MiB by default)
  and one request, served serially. Observability is stderr plus `Ping`, `Leader`,
  `Epoch` and JSON. Linux is the supported platform.
- Cluster upgrades start with readers because peers refuse another protocol.
  Format-changing upgrades stop all nodes. Fuzzing targets and small corpora are
  checked in; large histories stay in `benches/`.

## Non-goals (for now)

- Git wire-protocol compatibility. Object-level import and export are supported
  through a dedicated bridge, but Etymon does not speak Git's protocol.
- A general-purpose graphical interface. The project ships a command-line tool,
  a daemon and the terminal review screen; a full GUI is not planned.
- Semantic three-way merge.
- Compiler-grade resolution for every language. The tree-sitter layer is
  syntactic; certain edges come from same-file symbols, imports and repository
  resolution, not from a type checker.

## License

Released into the public domain under the [Unlicense](../LICENSE).
