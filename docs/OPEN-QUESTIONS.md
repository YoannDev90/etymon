# Open questions

Questions that still need an answer, grouped by area. Each one is phrased as a
decision, with the trade-off that makes it a decision. Items marked **[blocking]**
must be settled before the corresponding code is written.

## Decisions taken

- [x] **BLAKE3** for object identity, with domain separation (object type and
      length are hashed with the content), the algorithm recorded in the
      repository header, and 128-bit truncated IDs for display only.
- [x] **Two encodings.** Trees are a compact binary layout: sorted entries,
      NUL-terminated names, fixed-size IDs, varint lengths. Commits, tags and
      changes are header blocks whose unknown fields survive verbatim. Derived
      artifacts may use a zero-copy encoding such as `rkyv`, because they are
      rebuildable.
- [x] Own on-disk format from day one, with a **supported** Git import/export
      bridge (`etymon-git`) rather than a throwaway importer.
- [x] References are a projection of the operation log, not a separate store.
- [x] No staging area. The overlay is the change, the stat cache is per workspace,
      and conflicts are objects.
- [x] Git-style plumbing commands are deferred to the last phase.
- [x] Embedded replicated log (`openraft`), single-node cluster first.
- [x] Scope is the CLI and the daemon; the review TUI comes later.

## Blocking the first commit

- [ ] **[blocking] Change identity.** What is a change ID, and how is it generated
      without coordination? UUIDv7, `hash(author, counter, random)`, or a
      monotonic counter per client? It must survive amend and rebase.
- [ ] **[blocking] Operation schema.** The exact set of operations in the log:
      ref update, lease acquire/release, workspace create/destroy, epoch advance,
      attribution.
- [ ] **[blocking] Staging area.** Do we have one at all? Agents write files and
      commit; `jj` has no index. If we drop it, what replaces `status` and partial
      commits?
- [ ] **[blocking] Wire protocol.** gRPC/tonic with protobuf, or custom framing?
      How is streaming done for object fetch?
- [ ] **[blocking] Lease scope.** Paths, globs, symbols, branches? How is a scope
      expressed, and how is it enforced on write?
- [ ] **[blocking] Conflict representation.** How is a concurrent edit
      represented, and who resolves it?
- [ ] **[blocking] Authentication.** Tokens, mTLS, or both? How is an agent
      provisioned, and what identity does it carry into a change?
- [ ] **[blocking] Overlay representation.** A tree delta, a path map, or per-file
      records? How are deletes and renames represented?

## 1. Identity and format

- [ ] Is a "change" the same object as a "commit", or do we adopt the `jj` split
      (a change is a logical unit with a stable ID, a commit is an immutable
      snapshot of it)?
- [ ] Tree ordering: plain byte order, or Git's rule where tree names sort as if
      they end with `/`? We are not Git-compatible, so the only requirement is to
      pick one, document it, and test it.
- [ ] Format versioning: magic bytes, version, feature-flag bits. What does an old
      daemon do when it reads a newer object?
- [ ] Path encoding: UTF-8 only, or arbitrary bytes? How do we handle
      case-insensitive filesystems on macOS and Windows?
- [ ] File modes, symlinks, empty directories, submodules: what is in scope?
- [ ] Large files: streaming hash, chunking, external storage, maximum object
      size.

## 2. Storage

- [ ] CAS layout: sharding scheme, loose versus packed objects, when to pack, pack
      format.
- [ ] Is the CAS global (shared across repositories and agents) or per repository?
      What is the root key, and how is a repository identified?
- [ ] Compression policy: level per object size, dictionary training and
      distribution, when to skip compression.
- [ ] Chunking: FastCDC parameters (min, average, max), inline threshold, manifest
      format.
- [ ] Remote CAS: protocol, integrity, resumability, authentication, caching.
- [ ] GC: what is a root? How is reachability computed with concurrent writers?
      What is an epoch, and who advances it?
- [ ] Quotas: per agent, per repository, per store.
- [ ] Backup and restore: what is the unit, and how is a restore verified?

## 3. Operation log and control plane

- [ ] Log granularity: one global log, or per-branch shards? What ordering
      guarantee does a client get?
- [ ] Determinism: how do we prove that replay is deterministic? Versioned
      operation schemas are the obvious answer, but what is the migration story?
- [ ] Compaction: snapshot format, when to compact, how a new node bootstraps from
      a snapshot plus a log tail.
- [ ] Concurrent ref updates: last-writer-wins, conflict object, or reject? Which
      rule is deterministic and replicated?
- [ ] Fencing: is the fence checked in the log, in the CAS, or both?
- [ ] Lease TTL, renewal, backoff, and behaviour under partition.
- [ ] Session model: persistent connection? What detects a dead agent, and how
      fast?
- [ ] Clock: monotonic only? How are TTLs evaluated across nodes with skew?
- [ ] Membership: static configuration or dynamic join? Quorum size?
- [ ] Authorization: scope model and policy language.
- [ ] Rate limits and quotas per agent.
- [ ] Audit: what is recorded, for how long, and is it tamper-evident?
- [ ] Leader discovery: redirects, client-side retry, or a stable endpoint?
- [ ] Version negotiation and mixed-version clusters.

## 4. Workspaces

- [ ] What is the base: a change, a branch tip, pinned or floating?
- [ ] Rebasing an overlay onto a newer base: automatic or explicit? What happens
      to conflicts during the rebase?
- [ ] Materialization backend: `btrfs` subvolume, `overlayfs`, FUSE, or `reflink`.
      Which is the default, and how is it chosen at runtime?
- [ ] Does an agent see a real filesystem path or a virtual mount?
- [ ] Sandbox: how is the execution environment created, what is mounted, what are
      the network and resource limits?
- [ ] Build caches (`cargo` target, `node_modules`): shared by content? How do
      they interact with workspaces and with their own locking?
- [ ] Cleanup: TTL, maximum workspaces per agent, orphan detection.
- [ ] Hardlink and reflink safety when one workspace mutates a shared inode.
- [ ] How does `status` work without a checkout, and how does it stay correct with
      one?

## 5. Conflicts and concurrency semantics

- [ ] What exactly happens when two agents edit the same symbol concurrently?
- [ ] How is a conflict surfaced and resolved — by the agent or by a human?
- [ ] Can an agent commit offline, and what does "synchronise later" mean
      precisely?
- [ ] What is the read consistency model? A snapshot at a log position?
- [ ] Is there a global "current tip", or only per-branch tips?
- [ ] How are lost updates prevented without blocking?

## 6. Semantic layer

- [ ] Language order: Rust only first? Which extractor — `syn`, `ra_ap_*`, or
      `tree-sitter`?
- [ ] How is certainty (certain versus probable) represented and consumed by
      queries?
- [ ] What makes two symbols "the same" across versions: qualified name,
      structural hash, or both?
- [ ] Impact analysis semantics: transitive depth, test roots, tolerated
      false-positive rate.
- [ ] Cache key: is `(extractor_id, extractor_version, blob_oid)` enough, or does
      configuration belong in the key too?
- [ ] Where does the semantic index live: CAS artifacts, a separate store, or
      both?
- [ ] Query surface: subcommands, a query DSL, or something SQL-like?
- [ ] Output schema: stable JSON, versioned, paginated, token-efficient.
- [ ] What does a human see by default in `etymon diff`?

## 7. Product and operations

- [ ] Deployment: one daemon per machine, per team, or per repository? How do
      agents on a laptop reach a shared daemon?
- [ ] Multi-tenancy: how many repositories per daemon?
- [ ] Upgrades: rolling upgrade, format migration, mixed versions.
- [ ] Observability: which metrics, traces and logs are the minimum?
- [ ] Disaster recovery: what is backed up, and how is a restore verified?
- [ ] Resource limits: memory per connection, maximum object and log entry size.
- [ ] Platforms: Linux only at first? What breaks on macOS and Windows?
- [ ] How does the review TUI later layer on the CLI without duplicating logic?

## 8. Testing and benchmarks

- [ ] Chaos framework: how do we inject partitions, pauses, crashes and clock
      skew?
- [ ] Determinism testing: replay a log and compare state hashes.
- [ ] Fuzzing targets: which decoders and which protocol surfaces?
- [ ] Corpora: which repositories, which sizes, which baselines.
- [ ] Do we keep a corpus of imported repositories in CI, and how large can it
      get before it slows every run?

## 9. Git bridge

- [ ] Scope: submodules, LFS, worktrees, notes, grafts and replace refs — which
      are imported, which are refused?
- [ ] One-shot migration, or incremental synchronisation in both directions?
- [ ] How are signed commits and unknown headers preserved through a round-trip?
- [ ] Do we accept SHA-256 repositories on both import and export?
- [ ] How is a multi-gigabyte import made resumable and incremental?
- [ ] Does export write loose objects, a packfile, or both?
- [ ] What goes into the fidelity report, and how are unrepresentable things
      surfaced to the user?

## Known tensions in the current plan

- [ ] `etymon-refs` and `etymon-repo` were designed before the operation log.
      Refs are now a projection, so `etymon-refs` is a materialised view plus name
      grammar, and `etymon-repo` must not own state that the log owns.
- [ ] `etymon-workspace` now absorbs the stat cache and snapshotting that
      `etymon-index` used to hold. Watch for it growing into three crates.
