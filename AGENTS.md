# AGENTS.md

Repository knowledge for future sessions. Keep it short and current.

## What this is

`etymon` is a version control system that understands code, built for humans and
for many parallel agents. Two binaries: `etymon` (CLI, `etymon-cli`) and
`etymond` (daemon, `etymon-control`). Rust workspace, edition 2024.

## Build and test

`mise.toml` lists the tools, but the sandbox home directory has been reset and
`mise` is not installed there any more. A rustup toolchain in `~/.cargo` works
just as well and is what the last sessions used:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo deny check
```

`mise` itself lives in `~/.local/bin/mise` and is installed from the GitHub
release tarball, not from a pipe-to-shell script.

The sandbox home directory has been reset at least once, which removes
`~/.local`, `~/.cargo` and `~/.rustup`. If `cargo` disappears, reinstall: fetch
`mise-<tag>-linux-x64.tar.gz` from the mise GitHub releases, copy `mise/bin/mise`
to `~/.local/bin`, then `mise trust && mise install rust`. The cargo helper tools
(`nextest`, `deny`, `audit`, `machete`) compile for several minutes and can wait.

## Where the truth lives

- `docs/FORMAT.md` is normative for every byte on disk. Change it before changing
  an encoder, and regenerate `crates/etymon-core/tests/vectors/vectors.txt`.
- `docs/PLAN.md` holds the architecture and the decisions.
- `docs/OPEN-QUESTIONS.md` holds what is still undecided.
- `docs/SEMANTIC.md` describes the extract format, the cache and the call graph.
- `docs/BENCHMARKS.md` holds the measured numbers, with the shape of what was
  measured. Update it when a measurement changes; never quote a number without it.
- `docs/REVIEW.md` describes the review screen: impact, changes, queue.
- `benches/daemon.sh` measures agents committing at once; `docs/BENCHMARKS.md` has
  the numbers.

## Conventions

- Encoders are canonical: one logical value, one byte representation. Decoders
  reject anything that is not canonical.
- Unknown headers are preserved; unknown object types and unknown log operations
  are rejected. Never guess.
- `unsafe` is denied workspace-wide. The one place it is allowed is spelled out
  with `#[allow(unsafe_code)]` and a comment: the CLI restores the default
  `SIGPIPE` behaviour so that `etymon log | head` stops quietly.
- The review screen is a function of `App`: `render_once` draws the same code into a
  `TestBackend`, so a screen is tested as text. The three views keep their own cursor;
  `reach` walks the call graph three steps and stops.
- `etymon-diff` merges lines by laying each side's hunks over the base and settling the
  regions both sides changed: what they wrote the same is agreed, what is left on one
  side is an addition. A conflict needs both sides to have written something different.
  Git conflicts on an edit plus an append to a file that ends with the edited line's
  closing brace; this does not, and there is a test for it in `tests/text.rs`.
- `.etymon/ready` holds the branches a reviewer marked ready, as
  `<commit hex> <branch> [blocked]` per line: the commit is recorded so a branch that
  moves afterwards stops being approved, and `blocked` records that a merge stopped on
  it. `integrate --all` consumes it in order, rewrites it after each merge, and marks
  the entry it stopped on. `history::blockers` says where, by running the merge without
  writing; the queue asks it rather than storing the reason.
- The queue compares branches pairwise with `etymon_semantic::conflicts`, but only
  pairs whose changed files intersect: `changed_paths` walks two trees once per commit
  (memoised by tree oid), and the symbol maps are read through the union of all changed
  paths, so every side of every comparison sees the same set of files. `Agreed` is not
  a conflict and is shown apart.
- Test files are not part of the symbol index (`module_of` skips `tests/`), but the
  call graph reads them, with module names `test::<path>` and an import whose first
  segment is a package name tried as `crate::`. That is how a change reaches its tests.
- Extraction is per blob and pure; anything that needs another file (an import, a
  module path) happens at query time in the CLI. A per-blob cache must never hold
  an answer that depends on a file it has not read.
- Golden vectors are checked in. An encoding change must update them in the same
  commit, and the diff is the review.
- The log has one writer. `etyemond` holds the segment lock for its lifetime;
  clients that find no daemon take the lock per append (`append_exclusive`), and a
  reader only truncates a torn tail when it can take the lock itself.
- The MSRV is 1.89: `File::lock` and let-chains are used in the log and the
  extractor.
- A workspace keeps a `stats` cache next to its overlay, and the repository keeps
  `.etymon/index` for its own working directory; a stamp is trusted only if the
  filesystem numbers still match and the file is older than the scan. These are
  caches: written without fsync, read leniently, never an error to lose them. The
  format is binary (prefix-shared paths, raw identifiers, varints) and versioned; an
  unknown version is a cache miss, not an error. It holds a stamp per directory as
  well as per file, so a directory that has not moved is not listed again.
- `etyemond` watches the working tree with inotify and answers `Watching` (its start
  time and version) and `Dirty` (paths touched after a version). The index records
  the pair it was built under; when the pair no longer matches — restarted daemon,
  overflowed watcher, no daemon — the commit scans instead. Both paths must produce
  the same tree, which is what the tests compare.
- The daemon owns `.etymon/index`: clients send stamps with `Record`, and only the
  daemon writes the file, because only it can attest the watcher marker the stamps
  were taken under. Because of that, a commit starts a daemon when it finds none
  (`remote::ensure`), so the index exists by default; `ETYMON_NO_DAEMON` opts out and
  then nothing writes the index, and commits scan. `ETYMON_DAEMON_IDLE` is how many
  seconds of silence the daemon allows itself before it leaves (600 by default, 0 to
  stay). `etymon daemon --stop` asks it to leave now.
- A connection that fails is the client's problem, not the daemon's: `serve` logs and
  carries on, and a client that hangs up before the answer is ignored.
- Workspaces are watched on request: `Watching` and `Dirty` carry the tree root in
  the frame body, empty meaning the repository's own directory. `Watches` keeps up to
  64 trees, least recently asked dropped first. A workspace's stamps and its marker
  live in `.etymon/workspaces/<id>/stats` and are written by the client, because that
  file has one writer by construction; only the shared `.etymon/index` is the daemon's.
- Objects and checked-out files are written with `atomic_write_relaxed` (rename, no
  fsync); `Log::append` calls `etymon_storage::sync_filesystem` once before writing
  the entry, so the objects are durable before the entry that names them. `atomic_write`
  with its two fsyncs is for files that are not backed by the object store and are not
  in a batch: the repository header, a workspace's state.
