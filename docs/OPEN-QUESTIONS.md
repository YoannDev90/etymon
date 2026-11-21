# Open questions

Questions that still need an answer, grouped by area. Each one is phrased as a
decision, with the trade-off that makes it a decision. Items marked **[blocking]**
must be settled before the corresponding code is written.

## Blocking the first commit

- [ ] **[blocking] Hash function.** BLAKE3 or SHA-256? BLAKE3 is much faster and
      parallel; SHA-256 has hardware acceleration and is the conservative choice.
      Whichever is chosen is fixed by the format version.
- [ ] **[blocking] Object encoding.** Hand-written binary, `rkyv` (zero-copy,
      `mmap`-friendly, but schema churn), or `bincode`/CBOR (simple, slower)?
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
- [ ] How do we keep the throwaway importer from becoming a supported feature?

## Known tensions in the current plan

- [ ] `etymon-refs` and `etymon-repo` predate the operation log. Are references a
      projection of the log, or a separate store that the log updates? If they are
      a projection, `etymon-refs` shrinks to a cache.
- [ ] `etymon-index` assumes a checkout. If workspaces are overlays, does an index
      still exist, and is it per workspace or per repository?
- [ ] Phase 1 lists Git-style plumbing (`hash-object`, `write-tree`,
      `commit-tree`). With a change model and no index, do these commands still
      make sense as the public surface, or are they internal?
- [ ] The importer is needed for benchmarks and labelled datasets, but it is
      explicitly not a product path. Where does it live so that it cannot drift
      into one?
