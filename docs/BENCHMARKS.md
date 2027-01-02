# Benchmarks

Numbers, so that the claims can be checked. One machine, one shape at a time.
Most of this page measures etymon against itself; the section *Against git and
jj* is the exception, and it says exactly what it compared.

## Method

```sh
cargo build --release -p etymon-cli
benches/generate.sh /tmp/etymon-bench 200 20   # synthetic repository
benches/run.sh /tmp/etymon-bench
```

`hyperfine` runs each command several times after a warmup and reports the mean.
Cold measurements delete `.etymon/semantic` before every run, which is what a fresh
clone looks like.

Two shapes were measured:

| Shape | Files | Source |
|---|---|---|
| Synthetic | 204 | 956K — 200 small modules that import and call each other, 3 files of 400 functions |
| Real | 77 | 772K — etymon's own crates, copied into a repository and committed twice |

## Results, 2026-11-21

| Command | Synthetic | Real |
|---|---|---|
| `semantic-diff`, cold | 115 ms | 106 ms |
| `semantic-diff`, warm | 13 ms | 7.6 ms |
| `callers`, warm | 7.3 ms | — |
| `impact`, warm | 7.8 ms | 4.6 ms |
| `log`, whole history | 1.6 ms | — |

| Disk | Synthetic | Real |
|---|---|---|
| Working tree | 956K | 772K |
| Objects | 2.5M | 1.3M |
| Extract cache | 2.4M | 756K |

The disk table predates format 2 compression and reports raw object bytes.

## Semantic move and rename corpus

```sh
benches/semantic-corpus.sh
```

Measured 2026-12-31 with the corpus in
`crates/etymon-semantic/tests/corpus.rs`. The corpus has 14 cases and 19
hand-labelled move, rename, shifted or split symbols:

| Metric | Value |
|---|---|
| Precision | 1.000 |
| Recall | 1.000 |
| Exact classification | 1.000 |

Precision is the number of predicted move, rename, shifted or split pairs that
match a label divided by every such prediction. Recall is the number of labels
matched divided by all labels. Exact classification additionally requires the
matcher to choose the same category as the label (`moved`, `renamed`, `shifted` or
`split`). A split labels each part against the symbol that became them.

The corpus is deliberately small and is a regression floor, not a claim about
all repositories. The `frame.rs` case is a real file rename from commit
`1000c43`; its old and new revisions were read and every surviving symbol was
labelled. The other cases use real functions from this repository with one
hand-written transformation each. Negative cases cover ambiguous identical
bodies, unrelated symbols and comment-only changes; the newer cases move two real
helpers from `etymon-semantic` into one module with an edit, and swap two
functions between files, which is the case where a matcher has two equally good
candidates and must still pair each function with its own. The split case is one
function cut in two, labelled twice, once per part. Expand the corpus
before quoting a precision or recall figure for a release.

## Signature corpus

```sh
benches/signature-corpus.sh
```

Measured 2026-12-16 with the corpus in
`crates/etymon-semantic/tests/signatures_corpus.rs`. The corpus has 19 cases
across Rust, Python, Go, Java, C, Ruby, TypeScript, Scala, Kotlin and Haskell:
parameters, return types, visibility, default values, receiver types, a body-only
edit, a rename, a comment-only edit, a struct field, and expression bodies.

| Metric | Value |
|---|---|
| Cases | 19 |
| Correct | 19 |

Each case is a hand-written source pair with one label: `signature` when the
declaration prefix changes, `body` when only the body does, `renamed` for a
rename and `unchanged` for a comment-only edit. The Haskell case is the
documented fallback: without a body field the whole declaration is the
signature, so a body edit is reported as a signature change. Scala and Kotlin
give the body a field, so their expression bodies are body-only. A TypeScript
arrow function is not a symbol today and is not a case.

## Semantic lineage

```sh
benches/lineage.sh
FILES=50000 COMMITS=20 RUNS=3 benches/lineage.sh
WARM=0 FILES=50000 COMMITS=20 RUNS=1 benches/lineage.sh
```

Measured 2026-12-16 with the release binary on the shape `benches/generate.sh`
builds: 50 000 modules, 20 revisions touching five modules each, three files of
400 functions, and `src/big1.rs` touched after the history. `history` follows
`tokenize`, which no revision touches; `blame` attributes the 400 symbols of
`src/big1.rs`; `semantic-diff --worktree` edits one module.

| Measurement | Before, cold | After, cold | After, warm |
|---|---|---|---|
| `history tokenize` | 18.4 s | 18.7 s | 2.3 s |
| `blame src/big1.rs` | 275.3 s | 1.2 s | 1.3 s |
| `semantic-diff --worktree` | 8.3 s | 7.8 s | 7.1 s |

The cold `history` is the one-time tree-cache build over 21 trees of 50 000
paths; the warm run reads that cache. `blame` used to extract and compare the
changed paths once per symbol, which is O(symbols²) on a file with many symbols:
the 400-symbol file took 275.3 s. It now shares one comparison and one commit
read per parent edge across the symbols of a run, which is 1.2 s, a 226x
improvement. The `--worktree` numbers are the repository root, which scans and
folds the 50 000 paths; a workspace refreshes its overlay from the daemon
watcher and reads only the dirty paths.

### Call edges resolved

Measured 2026-12-07 with `etymon map --json` on a repository holding the 96
`src/*.rs` files of this workspace, committed once, with `ETYMON_NO_DAEMON=1`.
Before `Self::` and crate-rooted path calls were resolved, the map had 1,444
resolved call edges; after, 1,495, and no edge disappeared. Two of the 51 new
edges cross files, from `crate::`-qualified calls; the other 49 are
`Self::method()` calls inside an `impl`.

## Commit graph

```sh
benches/graph.sh
COMMITS=2000 RUNS=20 benches/graph.sh
```

Measured 2026-11-28, release build, linear history with an empty tree per commit.
The graph is built once, then queried `RUNS` times. The baseline walks the object
store from scratch for each query exactly as the old `merge_base` did.

| Commits | Graph build | Cached query | Object-walk query |
|---|---|---|---|
| 2 000 | 33.4 ms | 0.062 ms | 26.9 ms |
| 10 000 | 156.8 ms | 0.280 ms | 136.2 ms |

At 10 000 commits the cached query is 486× faster than the object walk, but the
build costs about 1.15 object-walk queries. The graph pays from the second query
onward. The workload is deliberately simple: empty trees keep setup out of the
measurement, and the merge base is halfway down a linear history, so no tree or
blob is read by either side.

## Workspace materialization

Measured 2026-11-27 on one ext4 volume (`/dev/nvme0n2`), release build, 204 files
and 188153 bytes from `benches/generate.sh`. Five runs per line; `best` and `mean`
are milliseconds. `benches/workspace.sh` prints the filesystem and the backend it
used, so a run on another filesystem cannot be mistaken for this one.

| Operation | Backend | Best | Mean |
|---|---|---|---|
| `checkout`, auto | `copy_file_range` ×204 | 11 ms | 11 ms |
| `checkout`, forced range | `copy_file_range` ×204 | 11 ms | 11 ms |
| `checkout`, plain | userspace copy ×204 | 12 ms | 12 ms |
| `status` | — | 6 ms | 6 ms |
| 100 concurrent `checkout` | `copy_file_range` | — | 544 ms total |

The ext4 volume has no reflink: detection picks `copy_file_range` directly, and
`FICLONERANGE` would return `EOPNOTSUPP` if it were tried. `materialize` walks the
tree, creates the directories, then copies files with up to eight workers; each
object is opened once and cloned from that descriptor. A checkout into an empty
directory writes the files in place, without a temporary file and rename. The
workspace marker carries the initial branch, base and agent; the initial state
file is a cache of them and is reconstructed if a crash loses it. The 100
concurrent creations completed without a global lock and without losing a
workspace state.

The overlayfs backend is not in the table: it needs `CAP_SYS_ADMIN` and a
filesystem that can host an upper directory. It was exercised manually on ext4
with a two-file tree: `checkout --backend overlayfs main <dir>` mounted the
shared lower, `status` observed two changes, and `commit` advanced the branch
without remounting.

### On btrfs

Measured 2026-11-28 on one btrfs volume (`/dev/nvme0n1p2`), release build, five
runs per line, same shape from `benches/generate.sh`. This is the COW
measurement the ext4 run could not make: the snapshot backend and the 10 ms
creation target are both from this run.

| Operation | Backend | 204 files | 1004 files |
|---|---|---|---|
| `checkout`, auto | `copy_file_range` | 9 ms | 27 ms |
| `checkout`, forced range | `copy_file_range` | 9 ms | 27 ms |
| `checkout`, plain | userspace copy | 9 ms | 28 ms |
| `checkout --backend btrfs` | snapshot ×1 | 8 ms | 9 ms |
| `status` | — | 4 ms | 12 ms |
| 100 concurrent `checkout` | `copy_file_range` | 758 ms total | 3967 ms total |

Creation is under the 10 ms target on a COW filesystem, and the snapshot
backend holds ~9 ms from 204 to 1004 files because it copies nothing: it
snapshots the shared base subvolume in `.etymon/workspaces/btrfs/<commit>` and
the cost is one `btrfs subvolume snapshot` call plus the workspace marker and
state. `status` stays under the 50 ms target through 1004 files; larger trees
are dominated by the one stat per file and are reported below.

`FICLONERANGE` reports `0 reflink` here even though the volume is btrfs: an
object payload starts a few bytes after the header, the ioctl needs a
sector-aligned range, and btrfs returns `EINVAL`, so auto falls back to
`copy_file_range`. Whole-file and aligned clones do share blocks; the header
length would have to become sector-aligned for a payload clone to be one.

`status` was not measured above 1004 files on btrfs. The scan does one `stat`
per file, so its cost is linear in the worktree even when the stat cache is
warm; the 46.7 ms 5000-file ext4 number below is the largest shape measured.
A tree summary under `.etymon/trees-v1/<oid>` is now read before the base map,
so the tree side of `status` is cached, but the worktree scan remains.

## Object compression and dictionaries

Measured 2026-11-26 on the same ext4 volume, release build, five `fsck` runs per
line, with the shape from `benches/generate.sh`: 1000 modules and 50 commits,
1407 objects. `benches/compress.sh MODULES=1000 COMMITS=50` builds the same tree
four times: format 1 raw, format 2 zstd, format 3 zstd, and format 3 with a
16 KiB dictionary trained after the first commit. Dictionary bytes are counted
separately because they live in `.etymon/dicts`, not in the object fanout.

| Format | Objects | Object bytes | Dictionary bytes | Total bytes | `fsck` mean |
|---|---|---|---|---|---|
| 1, raw | 1407 | 2 571 614 | 0 | 2 571 614 | 79.4 ms |
| 2, zstd level 3 | 1407 | 2 158 264 | 0 | 2 158 264 | 81.4 ms |
| 3, zstd level 3 | 1407 | 2 158 244 | 0 | 2 158 244 | 80.2 ms |
| 3, zstd + 16 KiB dictionary | 1407 | 2 158 262 | 16 384 | 2 174 646 | 79.0 ms |

Format 3 saves 16.1% of the object bytes against raw and costs about 1% on the
full `fsck` scan, which reads and verifies every object; the format-2 line costs
2.5%. These are small generated
source files, where zstd has little inter-file history to exploit. A dictionary
trained mid-history does not help this shape: the later objects differ enough
that the frame saved on each one does not repay the dictionary file. The encoder
compares the dictionary and plain frames and keeps the smaller, so the object
bytes never grow.

`benches/repack.sh MODULES=1000 COMMITS=50` measures the two-step migration:

| Case | Objects | Before | After objects | Dictionary | After total |
|---|---|---|---|---|---|
| format 1 raw -> format 3 | 1407 | 2 571 614 | 2 158 264 | 0 | 2 158 264 |
| format 3, train then repack | 1407 | 2 158 253 | 1 455 842 | 16 384 | 1 472 226 |

Training on the whole store and then repacking it is 31.8% smaller than the
no-dictionary compressed store and 42.7% smaller than raw. This is the case the
dictionary is for: many small objects that share the repository's own vocabulary.
It is not evidence that a dictionary trained before the objects exist will help
future commits; the first table says the opposite for this workload.

## Repack at scale

Measured 2026-11-26 with `benches/repack-scale.sh` on incompressible files, so
the run measures the v1 raw -> v3 chunked migration rather than zstd:

| Files | Input | Objects | Bytes before | Bytes after | Time | Max RSS |
|---|---:|---:|---:|---:|---:|---:|
| 64 | 256 MiB | 67 -> 873 | 268 439 212 | 268 470 126 | 1 043 ms | 1 788 KiB |
| 128 | 1 GiB | 131 -> 3 241 | 1 073 748 908 | 1 073 869 117 | 4 262 ms | 1 900 KiB |

Repack streams one object at a time: the maximum resident set stays under 2 MiB
even for a 1 GiB store. A full worker and a resume journal are therefore not
needed. The command is idempotent (a second run rewrites nothing), and the header
is written before the objects, so an interrupted run leaves a valid mixed store.
`--dry-run` reports the work without writing; `--progress` reports the stream;
`--prune` runs the collector after the rewrite.

## Content-defined chunking

Measured 2026-11-28 with `benches/chunk.sh`: four 4 MiB files, three commits, with
4 KiB edited in every file at two offsets between commits. The files are
incompressible, so the saving is chunk reuse rather than zstd.

| Format | Objects | Bytes | `fsck` |
|---|---|---|---|
| 2, whole blobs | 18 | 50 332 813 | 107 ms |
| 3, chunked | 84 | 24 370 900 | 108 ms |

Chunking saves 51.6% of the stored bytes across the three revisions and leaves
`fsck` within 2%. The extra object count is the chunks; the format-3 manifest
files are small. A single commit of the same files has the same size in both
formats apart from manifest overhead, so the gain comes from revisions that share
content.

The generator creates incompressible bytes with a deterministic PRNG, so the
numbers are reproducible but not comparable with older revisions of this script.

### FastCDC window, 4 files

`benches/chunk-params.sh` repeats the same workload for several windows. It
builds a release binary with the measurement-only `chunk-params` feature; a normal
release binary ignores the override variables. The minimum and maximum stay
within the format limits; the average is the cut threshold. Three runs were taken
on 2026-11-28, release build; bytes are stable to one byte and the `fsck` column
is the median.

| Min | Average | Max | Objects | Bytes | `fsck` |
|---:|---:|---:|---:|---:|---:|
| 32 KiB | 128 KiB | 512 KiB | 123 | 21 444 710 | 113 ms |
| 64 KiB | 256 KiB | 1 MiB | 84 | 24 370 900 | 111 ms |
| 128 KiB | 512 KiB | 1 MiB | 62 | 26 795 547 | 110 ms |
| 256 KiB | 1 MiB | 1 MiB | 57 | 31 714 377 | 113 ms |

The 32 KiB window stores 12.0% fewer bytes than the current 64 KiB window on
this workload, but creates 46.4% more objects (123 against 84). The 128 KiB
window creates 26.2% fewer objects than the current window and costs 9.9% more
bytes. At four files, `fsck` is dominated by reading the files and its variation
is within the run-to-run noise; it does not show the object-count cost at this
scale.

### FastCDC window, 32 files

The same comparison with `FILES=32 MIB=8 ROUNDS=3`, measured 2026-11-28 in one
release run, stores 768 MiB of input across three commits. This is large enough
for the object count to reach four digits and for `fsck` to spend visible time on
it.

| Min | Average | Max | Objects | Bytes | `fsck` |
|---:|---:|---:|---:|---:|---:|
| 32 KiB | 128 KiB | 512 KiB | 1 788 | 305 077 272 | 1 555 ms |
| 64 KiB | 256 KiB | 1 MiB | 1 006 | 345 688 718 | 1 447 ms |
| 128 KiB | 512 KiB | 1 MiB | 696 | 370 944 918 | 1 405 ms |
| 256 KiB | 1 MiB | 1 MiB | 570 | 382 457 338 | 1 395 ms |

The format-2 store is 102 objects and 805 310 985 bytes; the current format-3
window saves 57.1% of those bytes. The 32 KiB window saves another 11.7% over the
current window but creates 77.7% more objects. The 128 KiB window creates 30.8%
fewer objects and costs 7.3% more bytes; 256 KiB creates 43.3% fewer and costs
10.6% more. `fsck` is 1.4-1.6 s; the 32 KiB case is about 7.5% slower than the
current window, still small next to the format-2 walk.

The current 64 KiB / 256 KiB / 1 MiB window is retained as the balance between
deduplication and object count. The window is part of the format: a different
window changes chunk boundaries and therefore requires a new major format
version, not a compatibility switch.

## Fuzzing

Measured 2026-11-28 with `cargo-fuzz 0.13.2` and nightly 1.102 on a 120-second
`-max_total_time` per target. The checked-in seeds were copied into the corpus
before each run. No crash, timeout or out-of-memory was reported.

| Target | Executions | Coverage | Features | Corpus | RSS |
|---|---:|---:|---:|---:|---:|
| `format3` | 1 064 393 | 275 | 564 | 111 / 8.9 KiB | 143 MiB |
| `parsers` | 2 220 179 | 1 038 | 2 623 | 788 / 85 KiB | 597 MiB |

The run is a smoke test, not a release gate: it found no failure, but it only
explores for two minutes. The tracked seeds and the exact commands are in
`fuzz/README.md`; the corpus generated by libFuzzer is ignored.

## What the numbers say

**The cache pays.** 8.8× on the synthetic repository, 14× on real code. Without it,
every query pays to parse and fingerprint every file of both revisions.

**Cold cost is parsing.** 0.5 ms per file on the synthetic shape, 1.4 ms on real
code, and it is tree-sitter doing the work. That is the floor for any query that
touches a revision the cache has never seen. The semantic numbers use the Rust
extractor; the generic grammars parse the same way but their per-language cost is
not measured separately yet.

**Graph queries are cheap once extracted.** `callers` and `impact` cost the same as
a warm `semantic-diff` minus the comparison, which is to say almost nothing. The
work is extraction, not traversal.

**The sketch is the expensive part of the cache.** It is 128 bytes per symbol,
written as 256 hex characters, and on the synthetic shape the cache ends up 2.4×
the size of the source. That is the price of recognising a symbol that moved and
changed without keeping its token set. The knob exists (`SKETCH` in
`etymon-semantic`), and it has not been turned: halving it would halve the cache
and make the similarity estimate noisier, and there is no measurement yet that says
which side is worth it.

## Agents writing at once

```sh
benches/daemon.sh                        # 8 agents, 20 commits each, 50 files
AGENTS=16 COMMITS=25 benches/daemon.sh
DAEMON=0 AGENTS=16 COMMITS=25 benches/daemon.sh   # no etyemond, clients lock
```

Each agent gets a branch and a workspace outside the repository, appends a function
to its own file, and commits. The script measures every commit, reports percentiles,
and then replays the log: a throughput number on a log that no longer replays would
be a lie.

Machine: 4 cores, 15 GB. 50 files, 25 commits per agent.

Measured 2026-11-26 after the log moved to the OpenRaft single-node path.

| Agents | Commits/s | p50 | p95 | p99 |
|---|---|---|---|---|
| 1 | 71.0 | 13.4 ms | 17.0 ms | 18.3 ms |
| 4 | 137.7 | 27.2 ms | 40.0 ms | 44.5 ms |
| 8 | 139.6 | 55.2 ms | 77.0 ms | 91.4 ms |
| 16 | 117.7 | 124.4 ms | 200.2 ms | 253.0 ms |
| 32 | 103.2 | 272.4 ms | 437.9 ms | 473.0 ms |

Throughput peaks at four to eight agents and then settles as the single daemon
serialises every append through Raft. Each commit now pays for the Raft entry and
the application entry, both durable before the reply, so the tail grows faster than
it did when the daemon appended directly: p50 is 13 ms alone and 124 ms with 16
agents. The machine still has 4 cores, so clients re-hashing their working trees
compete with that queue as well.

The file count moves the cost, the agent count mostly does not:

| Agents | Files | Commits/s | p50 |
|---|---|---|---|
| 16 | 1 | 135.3 | 105.5 ms |
| 16 | 50 | 117.7 | 124.4 ms |
| 16 | 200 | 94.9 | 156.7 ms |

So the next optimisation was not in the log: it was `record()`, which walked and
hashed the whole workspace on every commit. That is now a stat cache — see the next
section.

## Phase 2 failover and chaos

```sh
cargo test -p etymon-daemon --features chaos --test chaos -- --test-threads=1 --nocapture
```

The suite starts three real `etyemond` processes over localhost, each with its
own repository and a shared TCP Raft cluster. It is opt-in: the default test
suite never pauses or kills a process.

Measured 2026-11-27 on the 4-core sandbox, debug test build, five runs:

| Scenario | Result |
|---|---|
| leader killed, first append on a survivor | 320–382 ms, mean 353 ms |
| two followers paused, append to leader | no commit; `sequence` stays 1 |
| stale application epoch after failover | rejected before commit |
| expired lease token from a dead agent | rejected; no entry written |
| follower killed, append while down, restarted | catches up to the committed state |

The failover number is the whole path: `SIGKILL` the leader, wait until a
survivor reports a new leader, then append and wait for the response. The
election timeout is 100–200 ms, so the result is dominated by the first
election round; the 2 s acceptance limit is not close. The paused-quorum case
uses `SIGSTOP` on both followers; the leader cannot reach a quorum, and the
append is checked before and after `SIGCONT`. A network partition has the same
observable effect on the leader in this harness, but the harness pauses the
process rather than dropping packets.

## The daemon is not an optimisation

| 16 agents | Commits/s | p50 | p95 |
|---|---|---|---|
| through `etyemond` (Raft) | 117.7 | 124.4 ms | 200.2 ms |
| clients appending themselves | 140.2 | 110.4 ms | 153.3 ms |

The direct path is 16% faster on this shape, but it is not a cluster: it has no
consensus, no leader and no replicated state. The daemon pays that cost so that
sixteen writers still produce one gapless log, and it remains the only path that
enforces leases and claims.

The large part is that without it the log was **corrupt**. Sixteen clients each
computed the next sequence from a state they had read a moment earlier, appended
their frame, and the log ended up with two entries claiming the same sequence:
`sequence gap: expected 19, found 18`. The replay stops, so the repository is
unreadable.

Two fixes came out of the benchmark:

- **Writers take the segment lock.** `Log::append_exclusive` locks the segment,
  re-reads the log, corrects the sequence under the lock, then appends. Throughput
  drops slightly against the daemon and the log stays gapless.
- **The writer holds the lock for its lifetime.** A reader that finds a partial tail
  used to truncate it — and would cut off a frame that was still being written, or
  one that landed after it. It now takes the lock before truncating and leaves the
  file alone when a writer holds it. `etyemond` takes the lock when it opens, so a
  second daemon refuses to start: `another writer holds the log`.

## Hashing only what changed

```sh
ETY=/tmp/etymon-before AGENTS=1 COMMITS=10 FILES=1000 benches/daemon.sh
AGENTS=1 COMMITS=10 FILES=1000 benches/daemon.sh
```

A workspace now keeps a `stats` file: path, blob, mode, size, mtime in seconds and
nanoseconds, inode. A scan stats every file and reads only those whose numbers
moved. One agent, so the CPU is not shared and the commit's own cost shows:

| Files | Before p50 | After p50 | Before commits/s | After commits/s |
|---|---|---|---|---|
| 200 | 19.5 ms | 17.2 ms | 48.9 | 54.9 |
| 1000 | 38.0 ms | 28.2 ms | 25.6 | 33.2 |
| 5000 | 128.4 ms | 67.3 ms | 7.4 | 11.8 |

The gain grows with the file count, which is what a scan share should do: 12% at 200
files, 48% at 5000. Under contention it survives — 16 agents, 1000 files: 109.6 to
160.1 commits/s, p50 137 ms to 82 ms.

At 50 files it changes nothing (331 commits/s either way): the commit is process
spawn, one file read, a tree and a log frame, and 50 small files were never the
cost.

The first version of this was **slower than no cache** at 50 files, 330 to 291
commits/s. The cause was the write: `atomic_write` fsyncs the file and its
directory, and paying two fsyncs to save a 6 KB read is a bad trade. The cache is
written with a plain `write`, and a torn cache costs a scan.

Two rules keep the cache honest:

- A stamp taken in the same second as the scan is not trusted. Filesystem
  timestamps are coarser than the clock, so a file rewritten right after a commit
  can look untouched; it is read again instead.
- A missing, corrupt or unreadable `stats` file is not an error. It costs a full
  scan, which is exactly what the cache saves.

### The repository's own working directory

```sh
benches/root.sh
FILES=5000 COMMITS=10 benches/root.sh
ETY=/tmp/etymon-before benches/root.sh
```

`etymon commit` from the repository root has no workspace, so the stamps live in
`.etymon/index`, one file per repository. One file changes per commit, the rest
should not be read:

| Files | Before | After |
|---|---|---|
| 200 | 16.6 ms | 14.6 ms |
| 1000 | 36.9 ms | 18.6 ms |
| 5000 | 127.3 ms | 52.9 ms |

Same shape as the workspace: nothing at 200 files, half the commit at 1000, 58% off
at 5000. The two paths share `scan_files_reusing` and the `Stats` codec, so there is
one place where a stamp is trusted and one place where it is written.

### What the index format is worth

The first version wrote one text line per path, with the identifier in hex. At 5000
files that was 637 KB, half of it the hex of 32-byte hashes. The format is now a
banner, a version, an entry count, then per path: the prefix it shares with the path
before it, the suffix, the mode, the raw identifier, and varints for size, mtime,
mtime in nanoseconds and inode. 270 KB for the same tree, 58% smaller, and about
5 ms off a commit at 5000 files.

Reading and writing it is no longer the cost. Instrumented once, at 5000 files:

| Phase | Time |
|---|---|
| read the index | 1.6 ms |
| filter to the trusted stamps | 0.8 ms |
| scan the working tree | 26.5 ms |
| diff against the base tree | 0.9 ms |
| fold the tree, write the commit | 9.1 ms |
| append to the log | 1.2 ms |
| write the index | 0.6 ms |

And inside the 26.5 ms scan: 4.2 ms listing and sorting directories, **17.7 ms of
`lstat`**, 4.6 ms building the maps. The commit is now syscall-bound. On this
machine an `lstat` costs about 3.5 µs, which is the floor any scan that stats every
file will hit, and no index format changes it.

### A shortcut that did not pay

The obvious next idea was to record the base tree in the index and, when the tip
still matches it, treat the stamps themselves as the delta: no tree to flatten, no
`lstat` comparison against the base. It was built, measured and dropped. Flattening
the base tree costs 0.9 ms at 5000 files, so the shortcut bought nothing, and it
made the index load-bearing for correctness instead of a cache. The measurement is
the only reason to know that; the guess was wrong.

What the numbers do point at is not stat-ing 5000 files at all: a directory mtime
check that skips untouched directories, or a filesystem notification stream
(`fanotify`) feeding the index. Both are larger changes than the ones above, and
both would show up in this same table.

### Directories that have not moved are not listed

A directory's timestamp moves when an entry is added, removed or renamed, so a
directory whose stamp still matches cannot have gained or lost a file. The index
records a stamp per directory, and an unchanged directory is walked from the cached
names instead of being listed. The files inside are still `lstat`-ed: writing to a
file does not touch its directory, so this saves the listing and nothing else.

```sh
FILES=5000 DIRS=500 COMMITS=10 benches/root.sh
FILES=20000 DIRS=2000 COMMITS=6 benches/root.sh
```

| Shape | Before | After |
|---|---|---|
| 1000 files, 1 directory | 20.8 ms | 18.5 ms |
| 5000 files, 1 directory | 51.4 ms | 48.0 ms |
| 5000 files, 500 directories | 65.0 ms | 60.2 ms |
| 20000 files, 2000 directories | 226.2 ms | 203.2 ms |

Five to eleven percent, which is what removing 4.2 ms of listing from a 26.5 ms scan
buys. The scan is still 5000 `lstat` calls in a trench coat.

### The daemon watches the tree instead

`etyemond` puts an inotify watch on every directory it can reach and keeps the paths
the kernel reports, each stamped with a version. A commit asks two questions: "what
is your version now", before it reads anything, and "what moved since my version",
using the version it wrote last time. The paths that come back are read; everything
else keeps the blob the index already names, without a `stat`.

```sh
DAEMON=1 FILES=5000 COMMITS=10 benches/root.sh
DAEMON=0 FILES=5000 COMMITS=10 benches/root.sh
DAEMON=1 FILES=20000 DIRS=2000 COMMITS=6 benches/root.sh
```

| Shape | Scanning | Watched |
|---|---|---|
| 1000 files, 1 directory | 20.2 ms | 16.1 ms |
| 5000 files, 1 directory | 47.8 ms | 23.8 ms |
| 5000 files, 500 directories | 58.6 ms | 31.2 ms |
| 20000 files, 2000 directories | 204.8 ms | 75.6 ms |

The watcher is worth a factor of two at 5000 files and closer to three at 20000, and
it is the only change so far that makes the cost stop growing with the size of the
tree. What is left is the commit itself: folding the entries into trees, writing the
objects, appending the entry. None of that depends on which files changed.

### The index belongs to the daemon

`etyemond` writes `.etymon/index`; a commit hands it the stamps it took. The reason is
not the write, it is the marker: only the process that owns the watch can say a set of
stamps was taken under it, and a client that wrote its own marker could vouch for a
watch it never had.

That leaves the index unwritten whenever no daemon runs, so a commit now starts one
when it finds none: the socket is probed, and if nothing answers, `etymon daemon` is
spawned in its own process group, detached from the client's streams, and the commit
waits for the socket to answer. `ETYMON_NO_DAEMON` opts out, `etymon daemon --stop`
stops it, and a daemon nobody has asked anything for `ETYMON_DAEMON_IDLE` seconds
(600 by default) removes its socket and leaves.

Measured at 5000 files:

| | Before | After |
|---|---|---|
| a daemon is running | 24.8 ms | 27.9 ms |
| the default, whatever that is | 50.8 ms | 31.4 ms |
| `ETYMON_NO_DAEMON=1` | 50.8 ms | 131.0 ms |

The first row is the round trip that carries the index — 270 KB — plus the decode on
the daemon's side. The second is the point of starting one: the default path used to
be the third row, and is now the fastest. The third is what opting out costs, because
nobody else writes the file: every commit reads every file it names. At 1000 files the
same three rows read 16.1 → 18.6, 21.0 → 17.0 and 21.0 → 36.6.

Starting a daemon is not free: it walks the tree to put a watch on every directory,
which took 1.8 s on 20000 files over 2000 directories. That is once per daemon, not
once per commit, and the commits after it are the ones in the table.

The saving only holds while the watch has been continuous. The index records the
watcher's start time and version; a commit that finds a different start time — a
restarted daemon — or an overflowed watcher, scans the tree as it always did. So does
a commit with no daemon at all, which is the default: the watcher is what a machine
running dozens of agents gets, not what one `etymon commit` needs.

## Workspaces are watched too

A workspace is a tree of its own, often outside the repository, and it is the tree the
agents actually commit from. The daemon watches it on request: the client names the
path, the daemon starts a watch for it, keeps up to 64 trees and drops the least
recently asked. The stamps and the watch marker stay in
`.etymon/workspaces/<id>/stats`, written by the client, because that file has one
writer by construction — unlike the shared index.

The first commit in a workspace pays for the watch twice: the daemon walks the tree to
put a watch on it, then the client walks it again to take its stamps. From the second
commit on, the client reads only what the kernel reported. At 5000 files, one agent,
ten commits:

| | Before | After |
|---|---|---|
| p50 | 34.2 ms | 25.4 ms |
| p95, the first commit | 238 ms | 255 ms |

## Two fsyncs per object

Every object used to be written through `atomic_write`: a temporary file, an
`fsync` of it, a rename, an `fsync` of the directory. Four syscalls and two of them
durable, per object. A commit that adds twenty thousand files adds twenty thousand
objects, so the first commit into a large tree was two thirds fsync.

What durability actually requires is not that each object is on disk on its own, but
that all of them are before the log entry that names them. So objects are now written
with a rename and no `fsync` — whole or absent, never torn — and the append flushes
the filesystem once, with `syncfs`, before writing the entry. One syscall per commit
instead of two per object, and the ordering that matters is unchanged: the entry is
durable only after the objects it points at are.

The same applies to the files `checkout` writes: the content is already in the object
store, so a crash costs a checkout, not data.

| 20000 files, 2000 directories | Before | After |
|---|---|---|
| first commit (initial import) | 46.6 s | 2.9 s |
| checkout into a new directory | 39.9 s | 1.7 s |

And the change is not only for large imports: a commit writes a handful of objects
every time, so at 5000 files the daemon path went from 31.4 to 22.1 ms.

## Status on a large worktree

```sh
FILES=5000 DIRS=100 RUNS=10 benches/status.sh
```

`status` is the other half of the stat-cache exit criterion: it must stay
interactive when the tree is large. The warm run keeps `.etymon/index`; the cold
run removes it before every sample, so every file is read and hashed.

Machine: 4 cores, 15 GB. 5000 files over 100 directories, 10 runs each.

| Shape | Mean |
|---|---|
| status, warm | 46.7 ms |
| status, cold (index removed) | 125.0 ms |

A later run on the same shape, with the daemon holding the index and the tree
summary present, measured 32 ms warm and 95 ms cold. The warm number is the cost
that matters for a person or an agent asking what changed: a `stat` per file and
a read only for the paths whose numbers moved. Removing the index costs a full
hash of the tree, which is the correct fallback when no trustworthy stamps exist.
The base tree is read from `.etymon/trees-v1` on both paths, so a warm run does
not walk the tree objects.

## The walk, against git on the same tree

```sh
git archive -o /tmp/cargo.tar HEAD && tar -x -C /workspace/bench/root
ETYMON_NO_DAEMON=1 etymon status      # 9 runs, median
git --git-dir=/workspace/bench/cargo.git --work-tree=/workspace/bench/root status
```

`rust-lang/cargo` at `9f9b934`: 2 988 files and 1 652 directories extracted, the
store built by `etymon git import` of the same repository, warm page cache, 9 runs
each, median.

| What | Before | After | git |
|---|---|---|---|
| `status`, warm index | 84.7 ms | **37.3 ms** | 36.3 ms |
| `commit`, nothing to commit | 84.2 ms | **38.2 ms** | — |

The walk was 73 ms of the 84.7, and a minimal Rust walk over the same entries
costs 29–35 ms whichever way it asks (`read_dir` + `DirEntry::metadata`, or
`dir.join` + `symlink_metadata`), so most of the 73 ms was ours. Four things paid:

- the ignore files that apply to a directory were rebuilt per path — a lock, a
  hash lookup and a clone of every ancestor's patterns, 12 440 times. They are now
  a layer built once per directory, and a pattern is matched without splitting the
  path into a `Vec` (8 ms of `.gitignore` matching before, 3.4 ms after);
- asking a directory for its names and then stat'ing each `dir.join(name)` is two
  syscalls and a path allocation per entry; a listing now carries the metadata
  with the name (`3.4 µs` per entry instead of `5.5`);
- the ignore file of a directory and the workspace marker are read from the
  listing that is already in hand, instead of three failed opens and one `is_file`
  per directory;
- `diff_reusing_with` flattened the base tree a second time, after the index had
  already done it: 13 ms to re-walk 1 652 tree objects. The base is now flattened
  once, through `.etymon/trees-v1`, and handed to the diff.

What is left is one `stat` per file (17 ms), the cached name lists (3.2 ms), the
layer matching (3.4 ms) and two map inserts per file. `git status` on the same
tree spends the same 36 ms in the same syscalls, which is why the two now land
within a millisecond of each other.

## fsck on a history that does not fit in memory

```sh
cd /workspace/bench/g1        # git/git imported, then repacked into bundles
etymon fsck                   # peak RSS from getrusage(RUSAGE_CHILDREN)
cd /workspace/bench/d8        # rust-lang/cargo
etymon fsck
```

`git/git` is 83 404 commits and 427 057 objects, 744 MB on disk and 4.25 GB of
payload once decompressed. `rust-lang/cargo` is 202 122 objects.

| Store | Before | After |
|---|---|---|
| `git/git`, peak RSS | more than 10 GiB, allocation failed | **338 MiB** |
| `git/git`, result | died | 149 s, 427 057 reachable, 0 unreachable |
| `cargo`, peak RSS | 483 MiB | **65 MiB** |
| `cargo`, wall time | 11.6 s | 18.0 s |

fsck used to keep every decoded object in a `BTreeMap<Oid, Object>`, which is the
store held a second time. It only ever asks an object two things — what kind it
is, and what it points at — so the payload is now dropped as soon as those are
read. Keeping the edges as oids is not enough on this history: it holds sixty-one
million tree entries, two gigabytes of thirty-two byte names on their own. The
objects are numbered and the adjacency is a `u32` CSR, which puts the whole walk
in a few hundred megabytes.

The price is a second read: the kinds have to be known before a reference can be
checked, so the store is decoded twice. On `cargo` that is 6.4 s of extra wall
time, and the second pass is where a reference is checked while the object that
makes it is in hand, so a broken tree entry still names the entry instead of
pointing at an oid.

## Integrating two branches

```sh
FILES=200 CHANGED=10 RUNS=5 benches/integrate.sh
FILES=1000 CHANGED=50 RUNS=5 benches/integrate.sh
FILES=5000 CHANGED=50 RUNS=3 benches/integrate.sh
```

Each run builds a fresh repository: `FILES` modules, each with two functions.
`feature` changes `a<i>` in the first `CHANGED` modules and `main` changes `b<i>`
in the same modules, so both sides touch the same files and no symbol overlaps.
The setup is outside the timed region. `etymon integrate feature` runs at the
repository root on the release binary.

Machine: 4 cores, 15 GB, overlayfs on `/tmp`. Version 0.4.0.

| Files | Changed per side | Best | Mean | Peak RSS |
|---|---|---|---|---|
| 200 | 10 | 118.0 ms | 123.9 ms | 11.6 MiB |
| 200 | 50 | 146.5 ms | 149.8 ms | 11.6 MiB |
| 1000 | 10 | 487.1 ms | 500.7 ms | 14.0 MiB |
| 1000 | 50 | 536.1 ms | 539.6 ms | 14.0 MiB |
| 5000 | 50 | 2358.4 ms | 2379.4 ms | 30.9 MiB |

The cost follows the tree, not the changed symbols: at 1000 files, changing 5,
10 or 50 symbols per side stays within about ten percent of 500 ms. `integrate`
writes the merged tree into the root worktree, so every file is materialized;
the semantic check over 50 changed symbols is a small part of the merge at this
shape. Peak RSS is the child process's `ru_maxrss`, measured with
`resource.getrusage(RUSAGE_CHILDREN)` in `benches/integrate.sh`.

## Fifty thousand files

```sh
FILES=50000 DIRS=500 RUNS=2 benches/scale.sh
```

`scale.sh` runs `status.sh` and `root.sh` at the same shape, so the cache and the
workload stay the same as the smaller measurements. `status` is warm with
`.etymon/index` present and cold with it removed; the commit is one modified file
after a base commit, with no daemon (`DAEMON=0`).

Machine: 4 cores, 15 GB, overlayfs on `/tmp`. Version 0.4.0.

| Shape | Mean |
|---|---|
| status, warm | 1231.0 ms |
| status, cold (index removed) | 1179.5 ms |
| one commit | 1212.0 ms |

Both status paths are dominated by one `stat` per file, so the warm and cold
numbers land within noise of each other at this size; the cold path also hashes
the files, which is cheap for these small modules. The 50 000-file commit is
about 1.2 s. The earlier 5000-file status measurement was 46.7 ms warm, but it
used 100 directories and a different cache state, so the two are not a clean
ratio; the shape is linear in files read and hashed, and the per-file cost at
this size is what to watch.

## Against git and jj

`benches/compare.sh` takes one real repository and measures the same operations in
etymon, `git` and `jj`, on a copy each. Nothing here is a claim about the others'
designs: it is what one machine, one afternoon and one shape say.

Shape: `git/git` at 83 404 commits and 4 882 files at HEAD, a bare clone of 330 MB.
The etymon rows are measured on the store the import produced, which already holds
its objects in 28 bundles.
Machine: 15 GiB RAM, 4 cores, overlayfs on a container disk, `git 2.47.3`,
`jj 0.48.0`, etymon built `--release`. Each row is the median of four to six runs
after one warm-up, on an otherwise quiet machine; the adoption rows are one run on
a fresh copy, because they cannot be repeated on the same repository.
`ETYMON_NO_DAEMON=1` for the etymon rows unless the row says otherwise.

| Operation | etymon | git | jj |
|---|---|---|---|
| Adopt the repository | 101 s, 4.0 GB store in 28 files | 1.21 s, 79 MiB | 3.58 s, 230 MiB |
| Then `repack --bundle` | 620 s, 3.5 GB, 28 files | — | — |
| `status`, clean | 341 ms, 99 MiB | 17 ms, 10 MiB | 44 ms, 38 MiB |
| `log --oneline`, whole history | 1 311 ms, 188 MiB | 775 ms, 66 MiB | 41 ms, 37 MiB |
| `diff HEAD~1 HEAD` | 132 ms, 99 MiB | 4 ms, 10 MiB | 48 ms, 39 MiB |
| `commit` ten files | 347 ms, 101 MiB | 17 ms, 16 MiB | 106 ms, 55 MiB |

Read that table with its three traps:

- **"Adopt" is not the same work.** `git clone` copies a pack it already has. `jj`
  copies nothing: it references Git's objects and keeps 9.4 MB of its own state.
  Etymon decodes every object, re-encodes it canonically and writes it into its
  own store. The like-for-like comparison for the write side is `git unpack-objects`
  on the same pack, which takes **317 s** and produces 4.6 GB of loose objects,
  against etymon's 101 s and 4.0 GB in 28 files.
- **The store is 10× the pack.** 330 MB of packed Git becomes 4.0 GB of objects,
  because every version of every file is stored whole where Git keeps deltas.
  Storing many objects per file and delta-ing the versions against each other
  brings it to 3.5 GB (below); the remaining gap is that a delta here is against
  the previous version only, while Git searches its whole window for a base. That
  ratio, not the seconds, is what keeps a large repository out of reach: linux
  (~5.5 GB pack) needs ~60 GB and gecko more, which is issue #106.
- **`status` without an index hashes the whole worktree.** 237 ms is the cold path;
  with an index built by a commit through the daemon it is 104 ms, and git's 18 ms is
  a stat-only path over a warm index. The gap is the same shape: etymon has no
  cheap stamp for a repository it has not committed into yet.

### Bundles: what the rewrite stores, and how it chooses

The first bundle rewrite picked a delta base by size: an object was stored
against one of the four most recent objects of a similar size. Two versions of
one file have no reason to be near each other in that order, so only 24 328 of
427 057 entries on `git.git` were deltas, and it went from 4.25 GB to 3.67 GB.

Each change below was measured alone, in this order, on `rust-lang/cargo`
(202 118 objects; the import writes 440 MB):

| what changed | store | rewrite | deltas |
|---|---|---|---|
| base by size, whole objects | 489 MB | 124 s | 12 347 |
| base by path: one file's versions against its longest | 325 MB | 24 s | 27 940 |
| a window over every object sorted by path | 304 MB | 30 s | 35 048 |
| delta entries compressed like objects | 278 MB | 31 s | 35 303 |
| trees and commits delta-ed too | 233 MB | 40 s | 87 744 |
| chains up to seven links | 195 MB | 89 s | 104 332 |
| base = the version the object replaced | 173 MB | 35 s | — |
| the root tree and every commit against its parent | 159 MB | 36 s | 141 901 |
| stored-size comparison, every whole object as a candidate | **157.8 MB** | 26 s | 141 900 |
| the plan settled topologically, chains cut at the cap, logical sizes | **119.7 MB** | 28 s | 158 207 |

The last two rows are #109 and #112. The plan used to list candidates the
writer could not take: 16 637 times the base it named had not been written
yet, and 15 432 times the base was already seven links deep, so the object
came out whole. Settling the plan in one topological pass fixes both: the
queue starts with the whole objects, a version joins it when its last base is
out, and its depth is read off the bases that are already written. A version
whose bases all sit at the cap has nowhere to go, so it is written whole and
the versions above it start a new chain; cutting the whole chain instead costs
a copy of every object in it. Two versions that name each other as their base
— two paths holding the same two blobs in the opposite order — never come
ready, so one object of the cycle is written whole and the rest of the cycle
follows. On this store 20 046 versions are written whole at a chain cut and 2
028 break a cycle; the writer refuses nothing, and `repack --bundle` counts
158 207 deltas where it counted 152 134 before. The price is 2 s of planning
and no measurable memory (282 MiB).

The last of those deltas depends on a size the plan reads, and the plan read
the stored length — the encoding, not the object. A delta weighs its delta,
the same object whole weighs its frame, so a rewrite of a rewritten store
called other objects small, chose other bases, and wrote another store every
time: 157.8, 158.9, 158.3 MB before #109 and 119.7, 120.1 MB after it. Every
form declares a logical length in its head — a delta its target, a manifest
its total, a frame the length it wraps — so `logical_size` reads a prefix (and
peels one small frame when a delta is itself compressed) and the plan becomes
a function of content alone. Two rewrites in a row now write 119 728 364 bytes
both times, under the same bundle name, and `fsck` reads all 202 122 back. The
logical length is not the compressed one, so the store lands 0.3% above what
the stored length chose (119 393 739); that is the price of a canonical
answer, and the size table is 1.1 s of the plan. A second rewrite takes 38 s
rather than 28 because every object has to be reconstructed through its chain
before it can be written again: the reading grew, the plan did not.

The rewrite is 28 s for 202 122 objects, and most of that is the plan, not the
writing: the plan reads every object's stored size through a syscall, and the
sort asked for it four times per comparison, which is 3.5 million `stat` calls
for 202 122 entries. Reading each size once into a table took the plan from
34.9 s to 24.1 s with the same store written to the byte, so the table (10 MiB)
bought 10 s of kernel time. What the plan spends the rest on is the walk: it
reads every commit and every tree a commit changed, which is how it learns which
path each blob is a version of.

`repack` is a function of its input: two runs on two copies of one store write
the same bytes, compared file by file, which is what makes these rows comparable.
What it must not read is the order a hash map iterates in, and it did: the path
kept for a blob that many names reach, and the order of two paths that start from
one blob, were the walk's hash order, so the same store came out a few kilobytes
apart — up to 2 MB, which is more than most rows above are worth. Both are the
smallest path now (`one_path_per_blob`, `histories_in_order`), and the chain order
is by the oldest version with the path as tiebreak. The chain depth, the order
and the size the plan compares are settled the same way (`settle_plan`,
`logical_size`). The number every row here ends on is 119 728 364 bytes — 119 733
104 once the type rule of the section above drops the blob-against-tree pairs:
two runs on two copies of one store wrote the same bytes, a second rewrite of
that store wrote the same bytes again, and `fsck` reads 202 122 of 202 122 back.

A Git pack of the same repository is 85 MB, so the remaining gap is a factor of
1.4. The shape of the gap, measured rather than guessed: the payload is 1.53 GB
of blobs, 94 MB of trees, 18 MB of commits and 0.1 MB of tags; Git deltas 114 435
trees and 25 139 commits into almost nothing, and searches a window across every
object, where this only pairs a file with itself or with a file of the same
extension.

What each row cost:

- The window is 48 objects wide and tries at most four, within a factor of four
  in size, and requires the same path or the same extension. Widening it is the
  next lever; it costs one delta encode per candidate.
- Compressing a delta needs no new format byte: the object envelope's magic
  already says "inflate me", and a reader that finds a raw delta still reads it.
- Trees and commits are small and always worth a delta, so the size limits that
  guard a blob do not apply to them.
- A chain is what makes a version that is also a base possible. The plan carries
  a depth, the reader refuses more than eight links, and the writer stops at
  seven. Depth three measured 211 MB and depth seven 195 MB, for 77 s and 89 s.
- Reading costs a little more: `etymon diff HEAD~1 HEAD` on the result takes
  0.153 s against 0.132 s for the one-link store.

- The best base is not a neighbour in a sorted order, it is the version the
  object replaced. The walk already knows the parent tree, so every changed blob
  and tree carries the object it supersedes, and that is its first candidate; the
  window is only the fallback for what the history cannot pair. On `cargo` this
  takes the store from 195 MB to 173 MB in 35 s, with the same depth budget.
- Giving the window to an object that the history pass already made a base
  closes cycles in the plan, so those objects are skipped and stay whole.
- A root tree is never an entry of a diff, so the first version of this pass
  left every one of them whole. Naming it against the parent tree takes the
  whole trees from 32 MB to 16 MB. A commit used to be planned only when its
  parent was not, which left half of them whole; the depth cap now decides.
- Where the 157.8 MB sits, measured by kind: 93 MB of whole blobs from 14 277
  objects, 16 MB of whole trees, 6 MB of whole commits, and 29 MB of delta
  payload (22 MB blobs, 7 MB trees, 9 MB commits). Git's 85 MB is mostly won in
  the 93 MB: those blobs have no base at all, and Git pairs them with similar
  files of any name.
- Comparing the two stored forms, and not the two payloads, is worth 1 MB. A
  delta is mostly literal runs of the new object, so it compresses about as well
  as the object does; comparing raw lengths refuses deltas that are smaller on
  disk. Both sides are compressed once in the plan and the winner is compressed
  again by the writer.
- Standing a store-wide index of whole objects in front of the path window is
  worth nothing measurable on its own (158.7 MB to 158.7 MB): it only fires for
  the 1 742 objects the path window cannot reach, and most of those have no near
  twin anywhere in the store.

Where the plan itself loses is now measured too: counting the deltas the writer
throws away shows 16 637 refused because the chosen base had not been written
yet, and 13 158 because it was already the deepest link, so 43 867 of the
195 545 planned objects were written whole. The cause is that the depth a pass
assigns is local — a base another pass finds later can land at the same depth as
the object leaning on it — so the plan is not a topological order and the writer,
which picks its own base among the candidates, can be asked for one too late.

Two repairs were built and both measured worse, so neither is in the tree. Giving
every object a level one above its bases, computed to a fixpoint, cuts the plan's
cycles but drops every object past the cap in one round, which leaves the rest of
each chain unplanned: 440 MB. Visiting the plan in topological order and cutting a
chain locally where it passes the cap is much better but still 225 MB, because
the objects that close a cycle are the big ones — a `Cargo.lock` version left
whole costs its full compressed size. The lever is real, but it needs a plan
that is acyclic from the start: a window candidate must never be an object that is
itself planned, which is what closes the cycles today.

Two orderings were measured and refused. Sorting the plan by the rank of the
oldest commit that names each object, and letting a base only be an object of a
strictly smaller rank, makes the graph acyclic by construction and the depth
exact, but a window keyed to the last object of an extension or a directory
finds far fewer good bases: 248 MB. Letting the depth-capped chain fall back to
the oldest version of the path measured 216 MB, because a very old base encodes a
large delta. The history pairing plus the path window is what wins.

A compression level of 19 instead of 3 was measured and refused: 325 MB to
308 MB for 519 s instead of 24 s.

A window of 200 with eight candidates, and the extension constraint dropped
after the fourth, measured **worse**: 299 MB in 195 s against 195 MB in 89 s. A
mediocre delta taken early spends the depth budget of an object that a later
version would have used better, and it stops being a base. Narrow and strict
wins.

### Chunking the code instead of delta-ing it

The obvious rival to deltas is content-defined chunking: cut every file into
pieces at content boundaries, store each piece once, and a version that changes
one paragraph shares every other piece. The store already does this, but only
above 1 MiB and with a 256 KiB average chunk, so no source file is ever cut.

Measured on a fresh `rust-lang/cargo` import with the threshold at 8 KiB and
chunks between 1 KiB and 4 KiB (the import wrote 299 MB, then the rewrite):

| | deltas | chunks of code |
|---|---|---|
| Store | **195 MB** | 245 MB |
| Objects | 202 118 | 323 379 |
| Rewrite | 89 s | 73 s |
| `diff HEAD~1 HEAD` | 0.153 s | 0.167 s |

Chunking loses, and the reason is structural: FastCDC only shares a region that
is *identical*, while a delta records an insertion and keeps everything after it.
Source edits are insertions, so a 4 KiB chunk that contains one changed line is
stored whole again, and each chunk is compressed on its own, with none of the
context the neighbouring lines would have given it. The 60 % more objects also
make the index and the reads heavier.

The experiment found a latent bug in the delta path: a blob stored as a chunk
manifest cannot be a delta base, because the reader assembles a manifest only at
the top of a read and refuses one link down. The writer now refuses such a base,
both when planning and when it loads one. `git.git` has files above 1 MiB, so
this was reachable before any chunk parameter changed.

### Bundles: the same rows on one file per store

`repack --bundle` moves the store from one file per object to a handful of files,
which is the change that makes the file *count* stop depending on the repository.
Measured on the same shape, with the plan by path and the logical sizes (#107):
427 057 objects in 427 057 files before, 3 bundle files after, **4 253 228 116 to
779 929 561 bytes in 257 s**, peak 497 MiB, nothing left loose. A second rewrite
of that store writes the same 779 929 561 bytes in 204 s, peak 411 MiB, which is
the fixed point of #112 holding at 427 057 objects. `rust-lang/cargo` (202 122
objects) goes from 488 936 043 bytes in 202 122 files to 119 733 104 in 3 bundle
files in 28 s — 4 740 bytes more than the 119 728 364 the plan wrote before the
type rule below, which is what pairing a blob with a tree was worth when it paid:
nothing readable, and a little space.

The pack Git writes for the same repositories is 331 800 761 bytes for `git/git`
and 82 205 777 for `cargo`, so the store costs 2.35× and 1.46×. Where the bytes
sit on `git/git`, measured by reading the bundle indexes: 291.9 MB of blobs
(168 192 entries, 141 736 of them deltas), 414.5 MB of trees (171 005 entries,
147 513 deltas), 39.5 MB of commits and 0.7 MB of tags. **The trees are the
gap**: 23 492 of them are stored whole, 323.3 MB, average 13.7 KB, because a
directory that changes thousands of times restarts a chain every eight versions
and the larger the tree the more each restart costs. The delta payload of the
whole store is 91 MB of trees against 323 MB for the restarts.

The plan was also pairing objects of different types, which `git/git` exposed and
`cargo` never did: a path can be a file in one commit and a directory in the
next, so the versions of that path held a blob and a tree, and the chain pass
stored one against the other. The first rewrite wrote it — the index check after
the write only asks whether an object is present — and the second rewrite failed
reading its own store: `object 4e2afa53… is a Blob delta against a Tree`. The
plan now carries the type of every object its trees name, and the writer walks
past a candidate of another type (#107).

The bundle itself is not faster or slower to read than a loose file once the
descriptor is kept open — on the `cargo` shape `status` takes 62 ms against 75 ms
loose and `diff HEAD~1 HEAD` 47 ms against 62 ms, and on the `git/git` shape,
from the bundled store, `status` 162 ms and `diff HEAD~1 HEAD` 135 ms. What changed is the write side and
the file count.

The import's peak RSS was 8 476 MiB on this shape, up from 4.25 GB of store, and
the suspect the code named — the unwritten batch and one index entry per object —
was not it. The batch is capped at 64 MiB and the map of ids costs about 40 MB;
what grew without a bound was the pack reader's cache of decoded delta bases,
which kept every object it had ever inflated. A 256 MiB budget on that cache puts
the import at **610 MiB** and 85.7 s (from 8 362 MiB and 83.2 s re-measured here,
against the 8 476 MiB recorded when #115 was opened), and `cargo test -p etymon-git`
still round-trips. `fsck` had the same shape of problem and is fixed the same way:
338 MiB on 427 057 objects, where holding decoded objects needed more than 10 GiB
(#114). The rewrite does not share it: its peak is 497 MiB.

`etymon blame` is not in the table on purpose: it attributes *symbols* to the commit
that introduced them, not lines to commits, so putting it beside `git blame` would
compare two different questions.

What etymon answers that the others do not, on the `rust-lang/cargo` shape (24 354
commits, 3 111 files): `semantic-diff HEAD~1 HEAD` 70 ms, `affected-tests HEAD~1
HEAD` 255 ms, `history <symbol>` 65 ms, `names` (3 500 symbols) 41 ms.

### Opening a store: what a command pays before it starts

Measured against git on `rust-lang/cargo` (202 122 objects, 2 988 files, same
worktree, median of five), the 43 ms that every command paid were not the
command: `diff HEAD HEAD`, which compares a tree with itself, took 48 ms while a
one-commit repository answered `status` in 3 ms and the binary starts in 4.7 ms.
`BundleIndex::load` read each index whole (15.8 MB for 202 122 entries of 78
bytes), hashed it, decoded every entry into a vector, sorted it, and a second
pass merged the vectors of every bundle into one.

The index is mapped now and searched in place, and the checksum of the whole
file is `fsck`'s job rather than the opening's:

| opération | git | avant | après |
|---|---|---|---|
| `diff HEAD HEAD` | — | 48 ms | **14.7 ms** |
| `diff HEAD~1 HEAD` | 2 ms | 48 ms | **15.7 ms** |
| `status` | 30 ms | 97–159 ms | **65 ms** |
| `commit` 1 ligne | 15 ms | 122–230 ms | **89.5 ms** |
| `log --oneline` | 200 ms | 559 ms | 534 ms |

The 10 ms left above the 4.8 ms floor is the pass that checks the order and the
types of 202 122 entries, which a binary search depends on; it is the next step.
Deferring the checksum is safe because every object is re-hashed after decoding,
so a wrong entry is an error and never a silent corruption — the test that
damaged an index now asserts exactly that, and `verify_bundles` reports the sum.

### The stamps a status keeps

The same duel showed the other half: `.etymon/index` was written by the daemon
alone, so a `status` that never reached one re-hashed the whole worktree each
time. The client now keeps its own stamps when no daemon answers, without a
watcher marker. On `rust-lang/cargo` a second `status` reads 0 files and lists 0
directories, against 3 110 and 1 652 before — but it still takes 84.7 ms against
86.9, because the walk itself is 73 ms for 4 762 `lstat` calls. `find -type f`
does the same stats in 37 ms including process start, so the 73 ms is ours: path
allocation and a `BTreeMap` lookup per name, not the filesystem. That is the next
measurement.

### An earlier version of this table was wrong

The first run of this comparison was taken on `rust-lang/cargo` before the import
could read that repository: every branch was skipped on a header this format could
not name, so the "etymon" column measured `status`, `log` and `diff` on a
repository with no commits in it. That is why `log` appeared to cost 5 ms and
`status` 174 ms. The numbers above are from a repository that imports completely,
and `benches/compare.sh` now prints `note etymon import failed` and skips the etymon
rows instead of measuring an empty store.

### What a bigger repository taught

The same script on `git/git` found four things that only a real history shows, and
all four are fixed:

- **A stack overflow.** The import recursed once per parent, so a linear history
  overflowed the 8 MiB stack at a few tens of thousands of commits. The walk is now
  an explicit stack over the commit chain (`crates/etymon-git`).
- **A tree mode that is not canonical.** git.git's early history carries `100664`, a
  regular file with the group-write bit set — Git's own `fsck` warns about it and
  reads it as `100644`. The import now reads a mode by its type and execute bit
  instead of matching a string.
- **Metadata this format cannot name.** One commit in 83 404 has a Latin-1 author
  name, and `rust-lang/cargo` has commits with an `HG:extra` header and an identity
  with no email. Each used to refuse a whole branch. They are now carried — Latin-1
  fields are decoded bijectively and marked in `extra`, an unnameable key is stored
  hex-escaped, and an empty email is allowed — and export writes the original bytes
  back, so those commits keep their Git ids.
- **`HEAD` after an import** now follows the branch Git has checked out instead of
  staying on `main`.

## What is not measured

- **Memory at scale.** Peak RSS is measured for `integrate`; `status` and a
  commit at 50 000 files are wall time only.
- **Conflict-heavy merges.** The `integrate` shape has disjoint symbols. A merge
  where both sides change the same symbol, or many symbols, is not measured.
- **Beyond 50 000.** 50 000 is the largest measured shape; 500 000 files and
  multi-repository histories are not.
- **Colocated commits.** `benches/compare.sh` measures a plain repository. A
  colocated one pays the mirror on top, which is a tree walk per commit and is
  described in `docs/GIT.md` rather than measured here.
- **A cold page cache.** Every run above follows a warm-up, so the numbers are
  what a working repository feels like, not what a fresh boot does.
