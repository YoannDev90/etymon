# AGENTS.md

Repository knowledge for future sessions. Keep it short and current.

## What this is

`etymon` is a version control system that understands code, built for humans and
for many parallel agents. Two binaries: `etymon` (CLI, `etymon-cli`) and
`etyemond` (daemon, `etymon-daemon`). Rust workspace, edition 2024.

## Build and test

`mise.toml` lists the tools, but the sandbox home directory has been reset and
`mise` is not installed there any more. A rustup toolchain in `~/.cargo` works
just as well and is what the last sessions used:

```sh
export PATH="$HOME/.cargo/bin:$PATH"
# The workspace volume is 25 GiB and `target/` alone reaches 23 GiB, which makes
# the final link fail with a bare "linking with cc failed". Build elsewhere:
export CARGO_TARGET_DIR=/tmp/etymon-target
git submodule update --init --recursive
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
cargo deny check
```

The opt-in chaos suite starts real daemons and pauses or kills them:

```sh
cargo test -p etymon-daemon --features chaos --test chaos -- --test-threads=1
```

`mise` itself lives in `~/.local/bin/mise` and is installed from the GitHub
release tarball, not from a pipe-to-shell script. The remote checks are in
`.github/workflows/ci.yml`: test, clippy, fmt and deny. The fuzz crate is excluded
and needs a nightly toolchain plus `cargo-fuzz`; a two-minute smoke run is logged
in `docs/BENCHMARKS.md`, not a CI job.

The sandbox home directory has been reset at least once, which removes
`~/.local`, `~/.cargo` and `~/.rustup`. If `cargo` disappears, reinstall: fetch
`mise-<tag>-linux-x64.tar.gz` from the mise GitHub releases, copy `mise/bin/mise`
to `~/.local/bin`, then `mise trust && mise install rust`. The faster route, and
the one that works without mise, is the official rustup distribution:
`curl -sSfLO https://static.rust-lang.org/rustup/dist/x86_64-unknown-linux-gnu/rustup-init`,
then `./rustup-init -y --profile minimal --component clippy,rustfmt`; it takes a
few minutes and leaves the toolchain in `~/.cargo/bin`. The cargo helper tools
(`nextest`, `deny`, `audit`, `machete`) compile for several minutes and can wait.

## Open work

The open design questions are in `docs/OPEN-QUESTIONS.md`; the sequence of what is
left, with the issue that carries each plan, is `docs/ROADMAP.md` (#99, #97, #95,
#96, #98). The release history is in `CHANGELOG.md`. Ownership is settled in `docs/OWNERS.md` (#73): a tracked
root `OWNERS.toml` — not under `.etymon`, which the scan skips — with rules over
changed symbols, `path`/`symbol`/`signature` globs, first match wins, the log's
actors as subjects, and the checker in the core rather than a plugin, because a
plugin can be swapped out of review. `review` needs the approver recorded in
`.etymon/ready`, which is still to be written (#92).

## Where the truth lives

- `docs/FORMAT.md` is normative for every byte on disk. Change it before changing
  an encoder, and regenerate `crates/etymon-core/tests/vectors/vectors.txt`.
- `docs/PLAN.md` holds the architecture and the decisions.
- `docs/OPEN-QUESTIONS.md` holds what is still undecided.
- `docs/SEMANTIC.md` describes the extract format, the cache and the call graph.
- `docs/MIGRATION.md` is the adoption path from Git: init beside `.git`, import,
  work, export back, roll back.
- `docs/GIT.md` describes the Git import/export bridge, its round-trip and its
  current limits.
- `docs/GC.md` describes the roots, the dry-run plan and the writer guard.
- `docs/BENCHMARKS.md` holds the measured numbers, with the shape of what was
  measured. Update it when a measurement changes; never quote a number without it.
- `docs/MCP.md` describes `etymon mcp serve`: the read-only MCP server, its tools
  and its error codes.
- `docs/RISK.md` states the weights and caps of `etymon risk`, the deterministic
  score with named factors.
- `docs/REVIEW.md` describes the review screen: impact, changes, queue.
- `docs/CODE-MAP.md` describes `etymon map`: the JSON graph and its edge
  confidence. `etymon-codegraph` joins plain extracts and has no repository or
  filesystem dependency; the CLI supplies them through the semantic cache.
  `--around` focuses a call neighbourhood; `--html` writes a self-contained
  canvas view with no network dependency.
- `docs/CAS.md` describes the HTTP object plane, its ranges and resumable uploads.
- `docs/INDEX.md` describes the portable derived-artifact store, its key, file and
  manifest formats, and the `etymon index` commands.
- `docs/CI.md` describes `action/action.yml`, the composite action a workflow uses
  to install etymon, import the checkout and run one command as a gate.
- `docs/UPDATE.md` describes the Linux installer, `etymon update` and the
  optional systemd timer.
- `benches/daemon.sh` measures agents committing at once; `benches/compress.sh`,
  `benches/chunk.sh`, `benches/repack.sh` and `benches/repack-scale.sh` measure
  compression, chunk reuse, the migration and repack memory/time.
  `benches/integrate.sh` measures a merge and its peak RSS; `benches/scale.sh` runs
  the 50 000-file status and commit shape. `benches/lineage.sh` measures `history`,
  `blame` and `--worktree` on the 50 000-file shape; `benches/signature-corpus.sh`
  prints the labelled signature corpus; `benches/compare.sh` measures etymon, `git`
  and `jj` on one real repository (median of five runs, peak RSS) and its numbers
  are the *Against git and jj* section of `docs/BENCHMARKS.md`.
  `docs/BENCHMARKS.md` has the numbers and the shape of each run.

## Repository remotes

- `etymon clone|fetch|push|pull` build on a canonical refs document at
  `<store>/refs` (`etymon-refs 1`, one `<oid> <name>` line, sorted). The server
  exposes it as `GET /refs` and `PUT /refs`; the ETag is the BLAKE3 of the
  document and `PUT` requires a matching `If-Match` (`409` when stale). Objects
  are uploaded before the refs move, and `push` refuses a remote tip it has not
  fetched unless `--force` is given.
- `.etymon/remotes` holds `<name> <address>` lines for the configured remotes;
  `clone` writes `origin` there. `push --tags` sends local tags, and a moved
  tag needs `--force` on either side.
- `etymon tag` writes `refs/tags/<name>` through the operation log; annotated
  tags are tag objects, lightweight tags point straight at the target.
- `etymon completion <shell>` uses `clap_complete`; the Debian package and the
  Homebrew formula install the generated scripts.
- `packaging/` has the `.deb` builder and the Homebrew template. The release
  workflow builds x86-64 and arm64 for Linux, generates a CycloneDX SBOM per
  architecture, signs every artifact with Sigstore keyless signing, and renders
  `etymon.rb` from the two archive checksums.
- Colocated mode (#102): `etymon init --git` imports the Git repository beside the
  worktree and writes `.etymon/colocated` (`colocated: 1`, `git: <path>`, and one
  `mirror: <ref> <git id> <etymon id>` line per ref). The recorded pair is what
  makes a mirror cheap (the export starts there) and safe (a ref Git moved is
  refused). A commit mirrors by default through `etymon_git::mirror`, then
  `git reset -q --mixed` refreshes Git's index; `--no-mirror` and
  `ETYMON_COLOCATED_MIRROR=0` skip it, `etymon git mirror`/`sync` are the manual
  repairs. A mirror costs the tree of the new commit, not the history. `.git` is
  metadata: the watcher path in `etymon_repo::worktree::ignored` drops it, and it
  had to — before that, a colocated commit recorded `.git/objects` as content.
- `etymon man [--out DIR]` renders the manual from the `clap` definition
  (`clap_mangen`), one page per command, nested ones named `etymon-git-import.1`;
  the `.deb` installs them compressed. `clap` needs its `string` feature for
  `Command::name(String)`. Symbol completion exists for bash, zsh and fish in
  `crates/etymon-cli/src/completion.rs`, all of it calling `etymon names --prefix`.
- `install.sh` is the Linux installer: it resolves the latest tag (or
  `ETYMON_VERSION`), verifies the archive `.sha256`, and installs `etymon` and
  `etyemond`. `--auto-update` writes `etymon-update.service`/`.timer` for
  systemd, system-wide as root and per-user otherwise.
- `etymon-update` owns the self-update path. `etymon update` reads the GitHub
  release API, compares `semver` versions, downloads the archive and checksum,
  verifies SHA-256, extracts only the two binaries, and renames them into place
  with rollback on failure. `--check`, `--version`, `--dir`, `--force`,
  `--json` and `--quiet` are the switches. `ureq` uses `rustls` with the
  `ring` provider (`rustls-no-provider`), because the default `aws-lc-rs`
  provider needs cmake. `docs/UPDATE.md` is the reference.

## Git-compatible daily-driver commands

`docs/CLI.md` is the reference. `Repo::ignore` reads `.etyignore` at the root
and in every directory, falls back to `.gitignore`, and reads Git's global
`core.excludesFile` and `.git/info/exclude` as lower-priority root sources;
`.etymonignore` remains
the legacy root fallback. A root `.etyignore` wins over a root `.gitignore`, and
a nested `.etyignore` wins over a nested `.gitignore`. `etymon ignore init`
detects languages with the semantic extractor and common manifests, then writes
patterns from the github/gitignore submodule
(`crates/etymon-cli/templates/gitignore`, CC0-1.0); `ignore add`, `detect`,
`list` and `import` complete the command. `ignore import` converts a root
`.gitignore` into `.etyignore`, a nested file into a sibling `.etyignore`, and
`--recursive` converts every `.gitignore` in the repository. Run
the `Update gitignore submodule` workflow
before tagging; it advances the pin to upstream `main`, and the Release
`preflight` job fails if the tag does not carry the latest pin. Initialize the
submodule with `git submodule update --init --recursive` before building.

`config` writes `.etymon/config`
(local) or `~/.config/etymon/config`; identity, editor, aliases and color are
read from it. `stage` keeps `.etymon/stage`; a commit uses it when it is
non-empty and commits the whole worktree otherwise, which keeps the existing
commit-all behaviour. `diff`, `show` and `grep` live in `diff.rs`; `log` grew
`--oneline`, `--graph`, `--all`, `-p`, `--grep` and `--stat`. `switch`,
`reset` and `restore` are in `switch.rs` and `reset.rs`; `stash` is in
`stash.rs`; `merge` writes coarse text markers and a `MERGE_HEAD`/`MERGE_MSG`/
`ORIG_HEAD` state in `merge.rs`; `cherry-pick`, `revert` and `rebase` replay
through the first parent and refuse a conflict; `bisect` is linear over the
first-parent chain. `remote` manages `.etymon/remotes`; `push -u` records
`branch.<name>.remote`/`.merge` in the local config, `push --delete` removes the
remote ref, `fetch --prune` drops stale tracking refs and `pull --rebase`
replays onto the fetched branch. The tests are `tests/git_compat.rs`.

## The agent backplane

Six commands answer the questions an agent asks before it edits, each with the
versioned `--json` envelope and one entry in `docs/CLI.md`:

- `etymon doctor [--deep]` is the cheap health answer: header, HEAD, refs, log
  tail and chain, snapshot, object counter, dictionary pointer, outbox,
  workspaces, daemon, semantic cache and collection lock, each `ok`/`warn`/`fail`.
  Only `fail` sets the exit status and it never repairs.
- `etymon context <symbol>` is one canonical slice: declaration and signature,
  callers, calls, tests, optionally the body and the lineage. Every list is
  sorted and bounded, JSON carries `total` and `truncated`, and the revision is
  the last line so an unrelated commit changes nothing before it.
- `etymon task open <symbol>` / `task close <id>` is the four steps before an
  edit in one command: a workspace under `.etymon/tasks/<id>`, claims on the
  declaring file and its callers and tests, and the `context` slice written to
  `.etymon/workspaces/<id>/context.md`. It prints the environment a runner sets
  and never writes the log; `close` refuses a dirty workspace without `--force`
  and releases the claim tokens.
- `etymon outline` is the skeleton: public declarations only, one line each, no
  bodies, `--max-bytes` stopping at a declaration boundary. Visibility is read
  from the signature the extractor keeps, and a language without a marker is
  reported `all-visible` rather than guessed at.
- `etymon risk <symbol|path>` is a deterministic score with named factors and
  documented weights; `docs/RISK.md` states the weights and caps.
- `etymon mcp serve` is the read-only MCP transport over the queries above;
  `docs/MCP.md` is the reference.

`context`, `task` and `risk` share the semantic helpers in `semantic.rs`
(`collect`, `collect_tests`, `graph`, `resolve`, `changed_paths_between`,
`tree_cache_for`); a new query belongs there rather than in a copy.

## Conventions

- Every non-trivial change starts as a GitHub issue and references it in the
  commit or PR. Behaviour changes, format changes, new dependencies and anything
  spanning more than a few lines count; typos and pure formatting do not. The
  issue keeps the intent and the acceptance criteria visible after the diff is
  forgotten.
- `etymon fsck` walks every loose object, rejects bytes that do not re-encode to the
  canonical payload, checks tree/commit/tag target kinds, treats refs, ready
  branches and change bases/seals as roots, and reports unreachable objects without
  deleting them. It is the integrity command the format document promises. It reads
  the store twice and keeps no payload: the first pass records each object's kind
  and a number for it, the second checks every reference (naming the tree entry
  while the tree is decoded) and fills a `u32` CSR, so the peak follows the number
  of references rather than the size of the store — 338 MiB on `git/git`, where
  holding decoded objects needed more than 10 GiB and died.

- `.etymon/HEAD` is local checkout state: `ref: refs/heads/<branch>` or a detached
  oid. A missing file means `refs/heads/main`, so old repositories keep working.
  `HEAD` is not in the log; the reflog is derived from `ref.updated` operations,
  which already carry the actor, time and sequence.
- A workspace commit whose branch moved rebases the overlay onto the current tip
  through a tree merge. Disjoint changes settle and the worktree is synced to the
  merged tree; a real conflict writes nothing and names the paths.
- `LockFile` records the owner pid and kernel start time, so a lock left by a dead
  process is recovered while a live one is never stolen. `init` takes it.
- Decoder property tests live in `crates/*/tests/property.rs`; `fuzz/` is excluded
  from the workspace and holds the `cargo-fuzz` parser target.

- Workspaces are listed and removed with `etymon workspace list/remove`; a
  workspace is stale when its marker, state or root is gone or its last write is
  older than `ETYMON_WORKSPACE_TTL`. Removal takes the shared collection guard,
  deletes only marker and state, and releases recorded lease/claim tokens.
  `ETYMON_WORKSPACE_MAX` bounds active workspaces per `ETYMON_AGENT`.
- Materialization clones the object payload with `FICLONERANGE`, then
  `copy_file_range`, then a plain write. `ETYMON_MATERIALIZE` forces a path for a
  benchmark. `filesystem` names the target with `statfs`; `Stats` counts reflink,
  range and plain files. `ObjectStore::clone_blob` is the fallback hook. The
  ioctl struct is the kernel's four fields (`src_fd`, `src_offset`,
  `src_length`, `dest_offset`): a `dest_fd` field would put the destination fd
  where the kernel reads `dest_offset`, and `FICLONERANGE` needs a
  sector-aligned range, so a payload a few bytes after the header falls back to
  `copy_file_range` on btrfs.
- `Workspace::create` writes the marker before the state, and `list` keeps a state
  directory without a state for `CREATING_GRACE` seconds. `enforce_limit` removes
  stale workspaces without `--force`, so a concurrent creation wins a race.
- Log schema: `entry: 1` plus the operation names. A new field needs a new
  operation name or entry version; an older reader refuses what it does not know,
  so readers upgrade before the writer. `docs/FORMAT.md` section 14 is normative.
- `entry: 2` chains the log: `previous` is the BLAKE3 of the previous entry's
  canonical bytes, derived by the store like `sequence` and never trusted from a
  client. `entry: 1` stays readable and unlinked, so the chain starts at the first
  chained entry. `Log::open` verifies the tail it replays and `fsck` inherits that,
  naming the sequence where the chain breaks. A version 2 snapshot carries the same
  anchor (`last`); a version 1 one has none, so the first entry after it is written
  unchained. Editing entry N is caught by entry N+1's link, so a log with a single
  entry cannot be checked against itself.
- `etymon-owners` holds the `OWNERS.toml` policy (rules, subjects, `evaluate_trees`,
  `refusal`) and `etymon-changes` the repository-side semantic plumbing it needs;
  the CLI keeps the commands and the printing. The daemon refuses a move of a ref
  `ETYMON_PROTECTED_REFS` matches (default `refs/heads/main,refs/heads/master`,
  empty to disable) when the policy forbids it, judged by the same crate and by the
  same rule the producing command applies: `forbidden` for a commit-shaped move,
  everything unapproved for a merge. A ref that appears (zero oid) and a deletion
  are not judged; `review` therefore guards the merge, not the branch.
  `docs/OWNERS.md` has the limits.
- `etymon undo` reverts ref moves as one entry whose `op: undo sequences=...`
  names them; the `ref.updated` beside it do the work, and `Undo` changes no
  state. The value a ref returns to is the `old` of the earliest chosen entry that
  touched it, so a range nets to where the ref was and an undo of an undo is a
  redo. It refuses a ref that moved since (`--force` leaves it alone) and refuses
  to delete the branch the worktree has checked out; nothing is written before the
  log accepts the append.
- `etymon audit` signs checkpoints: `audit keygen` writes `.etymon/audit.key` and
  `.etymon/audit.pub`, `audit checkpoint` appends `op: audit.checkpoint`
  attesting the state before the entry, and `audit verify` replays from the
  snapshot base. `State::hash` covers `last_checkpoint`, version 3 snapshots carry
  it, and the next checkpoint's state hash binds the previous signature.
  `ETYMON_AUDIT_CHECKPOINT_ENTRIES`/`ETYMON_AUDIT_KEY` drive automatic
  checkpoints from the daemon and the offline append path; `etymon snapshot`
  through the daemon forces one, and `fsck --audit-key` verifies. The key is
  local metadata, never backed up or exported; `docs/AUDIT.md` is the reference.
- Leases expire only on the daemon's monotonic clock; a leader change drops every
  token, and a client that loses the daemon backs off and re-acquires. Claims
  overlap at path-component boundaries and produce a deterministic conflict.
- The CAS object plane terminates TLS with `cas serve --tls-cert/--tls-key`; a
  bearer token is refused on plaintext. Remote clients pin the server with
  `--tls-ca`/`--tls-server-name`. Immutable objects are cached with the oid as
  `ETag`; conditional `GET` returns `304`; errors and writes are `no-store`.
- Portable index manifests can be signed: `etymon index keygen --out <file>`
  writes a 32-byte Ed25519 secret key, `index publish --sign-key` uploads a
  `signed-index: 1` envelope, and `index fetch --verify-key` checks it. The
  envelope is an ordinary blob; the signature covers the canonical manifest
  bytes, not the envelope. `--json` is the machine form; `docs/JSON.md` is the schema. Results carry
  `schema: 1`, `command`, `ok`, and errors carry a stable `code`. `--limit`
  and `truncated` bound `log`, `semantic-diff`, `fsck` and `gc`.
- Encoders are canonical: one logical value, one byte representation. Decoders
  reject anything that is not canonical. The v1 compatibility choices live in
  `docs/FORMAT.md` §12: no feature flags, raw-byte tree names, Linux-only, and a
  format-1 store stays raw and unchunked. Format 3 adds compression, versioned
  dictionaries and chunking without changing object types.
- `State::hash` hashes the replayed log state canonically; deterministic replay
  tests compare it. It is a state name, not an object id.
- Lease and session rules for the single daemon are written in `docs/DAEMON.md`;
  partition and multi-node semantics stay open until the replicated log.
- Unknown headers are preserved; unknown object types and unknown log operations
  are rejected. Never guess.
- `unsafe` is denied workspace-wide. The places it is allowed are spelled out
  with `#[allow(unsafe_code)]` and a comment: the CLI restores the default
  `SIGPIPE` behaviour so that `etymon log | head` stops quietly, and the daemon
  reads `SO_PEERCRED` with `getsockopt` to authenticate the local uid.
- The review screen is a function of `App`: `render_once` draws the same code into a
  `TestBackend`, so a screen is tested as text. The three views keep their own cursor;
  `reach` walks the call graph three steps and stops.
- FastCDC parameters are fixed in format 3: `benches/chunk-params.sh` compares
  windows through the measurement-only `chunk-params` feature. Never enable that
  feature for a release binary; changing a window is a format version change.
  `FILES`, `MIB` and `ROUNDS` scale `benches/chunk.sh`; the large measured shape
  is 32 files, 8 MiB each, three revisions, and it confirmed the current window.
  `format3` in `fuzz/` targets manifests, frames and dictionaries; chunks may not
  themselves be manifests, so cyclic manifests are rejected. Tracked seeds live
  in `fuzz/seeds/`; `fuzz/corpus/` stays ignored.
- `etymon-diff` merges lines by laying each side's hunks over the base and settling the
  regions both sides changed: what they wrote the same is agreed, what is left on one
  side is an addition. A conflict needs both sides to have written something different.
  When the line merge would still conflict, `merge::settled_by_noise` asks
  `etymon_semantic::noise::classify` whether one side's change is layout, comments or
  declaration order only; if so the side with the real edit wins and the dropped change
  is named on stderr. `merge` and `integrate` (`history::refine`) both go through it,
  so they cannot disagree.
  Git conflicts on an edit plus an append to a file that ends with the edited line's
  closing brace; this does not, and there is a test for it in `tests/text.rs`.
- GC epochs are refs under `refs/etymon/gc/<id>`, pointing at a commit whose
  `roots` blob lists the pinned object ids. `etymon gc epoch open/list/close`
  manage them; `etymon_gc::roots` includes their roots. They need no new object
  type or log operation.
- `.etymon/ready` holds the branches a reviewer marked ready, as
  `<commit hex> <branch> [blocked]` per line: the commit is recorded so a branch that
  moves afterwards stops being approved, and `blocked` records that a merge stopped on
  it. `integrate --all` consumes it in order, rewrites it after each merge, and marks
  the entry it stopped on. `history::blockers` says where, by running the merge without
  writing; the queue asks it rather than storing the reason.
- `crates/etymon-semantic/tests/corpus.rs` is the hand-labelled move/rename
  corpus; `benches/semantic-corpus.sh` prints precision, recall and exact
  classification. The frame case is a real rename from commit `1000c43`; the
  other cases are controlled transformations of real functions. Keep labels
  explicit and expand the corpus before quoting a general precision figure.
- The queue compares branches pairwise with `etymon_semantic::conflicts`, but only
  pairs whose changed files intersect: `changed_paths` walks two trees once per commit
  (memoised by tree oid), and the symbol maps are read through the union of all changed
  paths, so every side of every comparison sees the same set of files. `Agreed` is not
  a conflict and is shown apart.
- Test files are not part of the symbol index (`module_of` skips `tests/`), but the
  call graph reads them, with module names `test::<path>` and an import whose first
  segment is a package name tried as `crate::`. That is how a change reaches its tests.
- `map --changed OLD NEW` is `semantic-diff` over both trees, then the new graph
  (the old one for removed symbols) queried one hop backwards. A changed node has
  `distance` 0 and a `status`; a caller has `distance` 1 and `test` when the edge is
  a test edge. Only resolved call and test edges are kept, and the ids are remapped
  so the answer stays small.
- `affected-tests OLD NEW` takes the semantic diff and walks the reverse call
  graph from every changed symbol, counting `Test` edges. A removed symbol is
  looked up in the old graph; only test files present in the new revision are
  reported. `tests/` is the test boundary.
- Extraction is per blob and pure; anything that needs another file (an import, a
  module path) happens at query time in the CLI. A per-blob cache must never hold
  an answer that depends on a file it has not read.
- Semantic extraction is generic: `etymon-semantic::tree::Language` is data (name,
  extensions, grammar function, `tags.scm`, wrappers, fallbacks) and `for_path`
  picks it; Rust keeps its own extractor for `impl` scopes. Built-ins cover every
  parser on the tree-sitter homepage, plus Dart, Elixir, Kotlin, Lua, Swift and
  Zig, plus WGSL; OCaml has a separate interface variant, so 32 values are registered.
  CSS,
  ERB/EJS, HTML, JSDoc, JSON and Regex are parsed and cached but have no symbols.
  `tags.scm` defines declarations, the generic walk finds calls and imports; a
  grammar without tags can use fallbacks. `docs/LANGUAGES.md` maps the homepage
  list to the registered values.
  Imports are parsed for Python, JS/TS, Java, C/C++, C#, Ruby, PHP, Go, Swift,
  Scala, Haskell, Dart, Kotlin and Elixir; elsewhere symbols and same-file links
  still work. The cache is
  `.etymon/semantic/<language>-v<extractor_version>/<blob oid>`: bump
  `SemanticExtractor::version` when a query or grammar changes its answer.
  The cache mirrors every extract into `.etymon/artifacts` as a portable
  `semantic-<language>` artifact; a local miss reads the artifact store, and a
  corrupt artifact is a miss. The Rust extractor is version 3: it scans macro
  token trees and resolves a receiver whose type a parameter, a typed `let` or a
  `Type::new()` value makes obvious; an ambiguous receiver is dropped. It also
  resolves `Self::method()` to the enclosing `impl` and keeps a call written as a
  path from the crate root (`crate::`, `self::`, `super::`) for the repository
  pass, which reads that path once and never applies the package-name fallback
  that imports get.
- A Python, Go or Java call qualified by an imported module, package or class is
  kept when the head is an import local; the repository pass replaces that head
  with the import path once. `self`/`this` resolve to the enclosing type, and any
  other receiver is dropped rather than guessed. Go and Java modules are their
  package directories (a JVM source root is dropped), not file stems, so the
  Python, Go and Java extractors are version 2.
- One symbol becoming several is one change: `Change::Split` and `Change::Joined`,
  detected in `etymon-semantic/src/composition.rs` from sketch *containment* (Jaccard
  punishes the bigger union, so the halves of a function can never add up to it) and
  run over what no earlier pass could explain, before a single pairing is accepted.
  When one part already explains most of the original the others must explain at
  least half of what it left over, which is what keeps shared vocabulary from
  reading as a split. The extract codec stays at 4: a stable id would make one
  blob's extract depend on another file's symbols, and per-blob purity is what the
  cache rests on. `conflicts` groups touches by the symbol they came from and pairs
  inside the group, so two branches that split a function the same way are `Agreed`
  and two that split it differently are one `Structural`.
- `docs/GRAMMARS.md` is the register of grammars that are **not** compiled in: 73
  languages with the crate, version, licence, `queries/tags.scm` and the
  `tree-sitter-language` link, plus the six steps that add one. The facts live in
  `docs/grammars.toml` and the page is rendered from it
  (`ETYMON_WRITE_DOCS=1 cargo test -p etymon-semantic --test register`); the group is
  derived from the flags, never written. 16 could be added as they stand. The tests
  fail when the page drifts from the file, when a crate the file names is already in
  `etymon-semantic/Cargo.toml`, and when the count disagrees with `LANGUAGES.len()`.
  Nine entries were replaced by a maintained grammar that does link 0.25 (Apex, Jinja,
  Angular templates, Astro, Dockerfile, JSON5, SQL, Svelte, Vue); none of the 36
  "declarations by hand" grammars has a `tags.scm` in its repository either.
- `semantic-diff --noise` reports changed files whose only difference is layout,
  comments or top-level declaration order. `etymon-semantic::noise` hashes leaf
  tokens with and without comments; reordering compares top-level symbol
  fingerprints. Added, removed and renamed files and real body edits are not
  noise, and a permutation inside a function is a modification.
- Golden vectors are checked in. An encoding change must update them in the same
  commit, and the diff is the review.
- Raft peers speak TCP. `ETYMON_RAFT_PEERS` (`id@host:port,...`),
  `ETYMON_RAFT_NODE_ID`, `ETYMON_RAFT_LISTEN` and `ETYMON_RAFT_SECRET` configure a
  cluster; `ETYMON_RAFT_BOOTSTRAP=1` on node 1 initializes the membership, and
  without `ETYMON_RAFT_PEERS` the single-node in-memory path is used.
  `etymon raft members` reports every node's address, voter and leader flags;
  `add-node`/`remove-node` change the committed membership through the leader,
  which must have committed an entry in its term first.
  `TcpNetwork` refreshes peer addresses from committed membership, so a new node
  only needs the seed peers.
  Frames are length-prefixed JSON with a keyed BLAKE3 tag. `ETYMON_RAFT_TLS_CERT`,
  `ETYMON_RAFT_TLS_KEY` and `ETYMON_RAFT_TLS_CA` add server-authenticated TLS;
  `ETYMON_RAFT_MTLS` also requires a peer certificate signed by that CA. The
  secret still authorizes peers, and the client derives the TLS server name
  from the peer address. A client write that reaches a follower is retried at the
  leader, up to three hops.
- `etymon-graph` builds a CSR commit DAG from tips, with parent ranges and
  topological generation numbers; it rejects cycles. `Repo::commit_graph`
  caches the graph in the handle and rebuilds it when a queried tip is missing;
  `merge_base` reads through that cache instead of walking objects again.
- The log has one writer. `etyemond` holds the segment lock for its lifetime;
  clients that find no daemon take the lock per append (`append_exclusive`), and a
  reader only truncates a torn tail when it can take the lock itself.
- `etyemond --repos <dir>` serves every repository directly under `<dir>` in one
  process, one thread and socket per repository; they share no state. Each idle
  thread stops only its own repository and the process leaves once every thread
  has returned; a repository that cannot be opened is reported and skipped.
  Plain `etyemond [path]` still serves one repository.
- `etyemond` appends through `etymon_log::RaftNode`, an OpenRaft single-node
  cluster by default. The application log stays canonical: the Raft state machine
  decodes each committed command and appends it with the same encoder, assigning
  the sequence at apply time so every node derives the same one. OpenRaft metadata
  lives in `.etymon/log/raft/` and is internal. `RaftNode::open_single` takes the
  segment lock, so a second daemon is refused. A follower forwards an append to
  the leader through the in-memory network; the production transport and
  snapshots are implemented through the same body (`.etymon/log/snapshot`), and
  `etymon snapshot` forces one; the production transport and chaos suite are #8.
- The MSRV is 1.89: `File::lock` and let-chains are used in the log and the
  extractor.
- Authentication has two paths: local Unix `SO_PEERCRED` (only the daemon's uid,
  with every scope) and short-lived bearer tokens for TLS remote clients. The
  token is an authenticated header block with a keyed BLAKE3 MAC; `etymon-auth`
  owns principals, scopes and the format. The daemon records the authenticated
  principal as `Entry.actor`, never the client-supplied actor; the CLI's offline
  path records `uid:<uid>`. `read`, `append`
  and `admin` are checked before the request touches the log, leases or index;
  every refusal is the same `not authorized` answer so a ref's existence does
  not leak. The object plane applies the same `read`/`append` scopes on
  `GET`/`HEAD` and `PUT`/`PATCH`/`POST`.
- A flattened tree is cached under `.etymon/trees-v1/<oid>` by
  `etymon_repo::TreeCache`, recursively and keyed by tree oid. It stores paths,
  blobs and modes only; `status` and the semantic pass read through it, and a
  new commit reads only the trees on the path to a changed file. It is a cache:
  missing or corrupt entries fall back to a walk.
  It mirrors the same bytes as a portable `tree` artifact, so another clone can
  reuse a flattened tree without walking it.
- The object store keeps a `store-bytes` counter beside `objects/`; a quota write
  reserves bytes under `store-bytes.lock` before the object is written, and `gc`
  subtracts on removal. The counter is a cache, not durable state; a missing or
  unreadable value is rebuilt from the files, and a crash can only overcount.
- A scan walks the tree with one listing per directory and one `stat` per file.
  A listing carries each entry's metadata with its name (`DirEntry::metadata`),
  the ignore files that apply are a `Layer` built once per directory rather than
  resolved per path, and the workspace marker and the directory's own ignore file
  are read from the listing instead of stat'ed again. The base tree is flattened
  once through `.etymon/trees-v1` and handed to `diff_against`; a caller must not
  make `diff_reusing_with` flatten it a second time. `status` on the 2 988-file
  cargo shape is 37.3 ms against `git status` at 36.3 ms (#119, `docs/BENCHMARKS.md`).
- A workspace keeps a `stats` cache next to its overlay, and the repository keeps
  `.etymon/index` for its own working directory; a stamp is trusted only if the
  filesystem numbers still match and the file is older than the scan. These are
  caches: written without fsync, read leniently, never an error to lose them. The
  format is binary (prefix-shared paths, raw identifiers, varints) and versioned; an
  unknown version is a cache miss, not an error. It holds a stamp per directory as
  well as per file, so a directory that has not moved is not listed again. A stamp
  in the scan's second is not trusted, and dropping one file drops every ancestor
  directory's listing: otherwise a cached parent would hide that file.
- Scanning skips anything that is not a regular file or a symlink, so a FIFO cannot
  block a commit, and skips `.etymon`, `.etymon-workspace` and `.git` at any depth.
  The Git database is metadata, as Git itself treats it, so `etymon init` in a Git
  checkout cannot record it. A
  nested workspace is content of its own, never content of its parent. A file
  larger than `ETYMON_MAX_OBJECT_BYTES` is rejected from its metadata before it
  is read, and the error names the path; `Repo::discover` refuses a directory
  inside `.etymon` rather than treating the parent as the worktree.
- `etymon-client` holds the offline buffer: one file per entry id, written with
  `atomic_write` and replayed in UUIDv7 order. The daemon remembers the entry ids
  it has appended, so replaying a buffered entry is idempotent; a duplicate id
  returns `Appended` without a second log line.
- `etymon commit --offline` (or `ETYMON_OFFLINE=1`) writes the objects, syncs the
  object filesystem, then queues the entry in `.etymon/outbox`; it does not touch
  the log or the index. `etymon sync` replays the queue through the daemon, or
  appends locally when there is none, and removes an entry only after it is
  accepted. A stale ref precondition stops the sync and leaves the entry queued.
  Online commits refuse while the outbox is non-empty. An offline commit builds
  on `Outbox::replay`, which skips entries already in the log, so two queued
  commits chain and a sync that crashed after the append does not duplicate.
- `etyemond` watches the working tree with inotify and answers `Watching` (its start
  time and version) and `Dirty` (paths touched after a version). The index records
  the pair it was built under; when the pair no longer matches — restarted daemon,
  overflowed watcher, no daemon — the commit scans instead. Both paths must produce
  the same tree, which is what the tests compare. A watched scan also stats every
  known file before trusting the watcher: an event can still be queued when the
  snapshot is taken, and only a stat closes that race. With no trusted file stamps,
  or a directory touched in the scan second, the commit scans instead, because the
  watcher can only add to an index and may not have named a new entry yet.
- `etymon-gc` marks from the roots every active epoch can still see and removes
  what they do not reach. A missing root or child is an error, never a reason to
  drop an object; `ObjectDb::oids` ignores files that do not have the fanout
  shape, so a crashed temporary write cannot confuse the sweep.
- `etymon-cas` is the object plane. `Store` verifies an object before writing it
  (decode, hash, canonical re-encode) and syncs the object directory before it
  acknowledges. Interrupted uploads live in `partials/<oid>`; the final chunk is
  verified before it becomes visible, and a mismatch removes the partial. The
  HTTP surface is `GET`/`HEAD`/`PUT`/`PATCH /objects/{oid}` with `Range`,
  `Content-Range`, `ETag`, `X-Total` and the `X-Partial-Length`/`X-Received`/
  `X-Expected-Offset` headers; `POST` finalizes a complete partial. `etymon cas serve|fetch|publish` is the client
  side. `ETYMON_AUTH_SECRET` adds bearer tokens and requires
  `--tls-cert`/`--tls-key`, so a token never travels in clear; without a secret
  the server is open and belongs on loopback.
- `etymon-transport` owns the wire format: a header block followed by a body, and
  a decimal-length frame around each message. The daemon re-exports its request
  and response types, so there is one encoder and one decoder. The wire is never
  the log: entries are decoded and re-encoded canonically before appending.
- `etymon-lease` owns the ephemeral lease and claim state. Every mutation carries the
  leader epoch, and `advance` drops every token from the previous term before it
  accepts the new one. Claims are advisory path prefixes and overlap only at path
  component boundaries. The daemon exposes both through `Request::Acquire`/`Claim`;
  `etymon lease` and `etymon claim` are the client side. The daemon starts at epoch
  1 and `Request::Advance` moves it forward, dropping both tables; `etymon raft
  epoch [--advance N]` is the client side and needs an `admin` principal. An
  election advances the epoch through the same request; no CLI starts one.
- `.etymon/index` is written by the daemon when one answers (`Record`, because only
  it can attest the watcher marker the stamps were taken under) and by the client
  itself when none does (`remote::remember`): those stamps travel without a watcher,
  so the next scan trusts them from the filesystem numbers alone. Before that a
  `status` with no daemon re-hashed the whole worktree every time. A commit still
  starts a daemon when it finds none (`remote::ensure`), so the watcher path is the
  default; `ETYMON_NO_DAEMON` opts out and the client keeps its own stamps.
  `ETYMON_DAEMON_IDLE` is how many seconds of silence the daemon allows itself
  before it leaves (600 by default, 0 to stay). `etymon daemon --stop` asks it to
  leave now.
- `etymon-hooks` runs repository hooks like Git's: `pre-commit`, `commit-msg`,
  `post-commit`, `pre-push` and `post-merge`, as executable files under
  `.etymon/hooks/`. `pre-commit` and `commit-msg` abort the commit, `pre-push`
  aborts the push, and the post hooks only warn. The runner derives everything
  from the file (`installed` = regular file with an execute bit); `--no-verify`
  skips the aborting hooks of one command and `ETYMON_NO_HOOKS` skips all of
  them. `commit-msg` gets `.etymon/COMMIT_EDITMSG` and may rewrite it. Hooks are
  local metadata: never cloned, exported, backed up or fsck'd, and they are code
  running with the caller's permissions, not a boundary. `docs/HOOKS.md` is the
  reference.
- `crates/etymon-plugin` is the WASM host: `Linker::new(&engine)` is never given a
  host function, so a guest that imports anything is refused by name, and
  `allow_start_fn(false)` means loading runs no code. `wasmi` needs `auto-dispatch`
  and `deterministic`: without them the interpreter recurses per instruction and a
  looping guest aborts the host with a stack overflow instead of running out of
  fuel. ABI 1 is four exports (`memory`, `etymon_alloc(len) -> ptr`,
  `etymon_manifest() -> (ptr << 32) | len`, `etymon_run(ptr, len) -> (ptr << 32) |
  len`) over two JSON documents; the request carries `kind`, so a second kind is
  another request shape and not another host. `etymon plugin list|check [PATH...]
  [--plugin PATH] [--json]` runs the checkers in `.etymon/plugins/`; the walk reads
  files instead of hashing them, so a check never writes to the object store, and
  requests are batched to stay under `ETYMON_PLUGIN_BYTES`. A problem naming a file
  the host did not send is a broken answer. Plugins are local metadata: never
  cloned, exported, backed up, packed or fsck'd. `examples/plugins/no-unwrap.wat`
  is a checker in the text format (the host accepts it) and the CLI tests run that
  shipped text. `benches/plugin-overhead.sh` measures the boundary: 0.6 us empty,
  2.1 us for 2.8 KiB, 29 us for 56 KiB, 0.3 ms to load. `docs/PLUGINS.md` holds the
  runtime comparison against `wasmtime` (10 crates and 4.6 MB against 64 and
  20.5 MB; the JIT is 5.9x faster on a tight loop and needs executable memory).
- Ownership (`docs/OWNERS.md`, #73) is a tracked root `OWNERS.toml` evaluated
  against changed symbols: `path`, `symbol` and `signature` globs, first match
  wins, the log's actor as the subject, and `auto`/`review`/`forbidden` actions.
  The checker is core, not a plugin: `.etymon/plugins/` is local metadata outside
  review, so a policy there could be swapped by whoever can write it. `forbidden`
  refuses integration, not the object. `etymon owners list|check|who` is in
  `crates/etymon-cli/src/owners.rs`; `check` compares a revision with its first
  parent (or `--base`, or `--worktree`) through `semantic::changes_between` and
  `semantic::changed_path_names`, and fails only on `forbidden`. `commit` calls
  the same evaluator and refuses only `forbidden` (`--no-verify` skips it), and
  `merge_into` — so `integrate` and `integrate --all` — refuses `forbidden` and
  unapproved `review` on `base..theirs` before the fast-forward shortcut;
  `--force` is about conflicts and never about policy. The approvers are the
  `approved-by=` actors `.etymon/ready` recorded for that exact commit, and a
  `review` rule refuses the author's own approval unless it sets `self = true`.
  The evaluator takes `owners::Subjects { actor, approvers, authors }`: the authors
  are the log actors of the entries that sealed the commits `base..tip` brings
  (`history::authors_of`), never the Git `author` line, and a commit with no
  sealing entry (a Git import) has no author, which disqualifies nobody. `check`,
  the merge gate and the review queue pass the same three lists, so the queue's
  `⚖ policy` marker cannot disagree with `integrate`.
- `etymon backup <dir>` copies the durable `.etymon` state (header, HEAD, ready,
  Git sidecar, objects, dictionaries, log, outbox) and `.etymon/submodules` as
  nested child repositories, with a BLAKE3 manifest;
  `etymon restore-backup <dir> <target>` verifies every digest and length before it
  creates `.etymon`, then `etymon fsck` checks the restored parent; run
  `etymon fsck --recursive` for the children. The unit is one repository tree,
  and workspaces/caches/locks are excluded. See `docs/BACKUP.md`.
- The daemon enforces `ETYMON_RATE_LIMIT` requests per second per principal (0,
  the default, is unlimited). It is a fixed one-second window, not a billing
  meter; an invalid value stops the daemon. A connection reads one frame capped
  by `ETYMON_MAX_FRAME_BYTES` (16 MiB by default) and carries one request, so its
  memory is bounded.
- Limits are environment-scoped and enforced at the write path: `ETYMON_MAX_OBJECT_BYTES`
  (1 GiB default), `ETYMON_MAX_STORE_BYTES` (unlimited default, counted from stored
  object files), `ETYMON_MAX_LOG_ENTRY_BYTES` (16 MiB default) and
  `ETYMON_MAX_FRAME_BYTES` (16 MiB default) on both ends of the control
  protocol. `ETYMON_WORKSPACE_MAX`
  is the per-agent workspace quota. Invalid limit values fail the write instead of
  being ignored.
- A connection that fails is the client's problem, not the daemon's: `serve` logs and
  carries on, and a client that hangs up before the answer is ignored.
- The Git bridge records the source object format in `.etymon/git` (`etymon-git: 1`,
  `hash: sha1|sha256`). Pack indices, refs, trees and gitlinks are sized from it;
  an unknown format or a mismatched identifier length is refused. The sidecar is
  part of a repository backup.
- `etymon workspace exec [id] -- <program> [args...]` runs a command with the
  workspace root as its directory, sets `ETYMON_WORKSPACE`, `ETYMON_AGENT`,
  `ETYMON_BASE` and `ETYMON_BRANCH`, and exits with the child's status. Without
  an id it uses the workspace containing the current directory. `--sandbox`
  requires `bwrap` and binds the workspace root at its own host path with a
  read-only host, no network, new PID/IPC/UTS namespaces and a temporary `/tmp`;
  `--timeout`, `--memory-mb` and `--procs` wrap it with `timeout` and `prlimit`.
  The runner is not a security boundary without `--sandbox`; the sandbox is
  best-effort and reports its failure rather than silently falling back.
- Workspaces are watched on request: `Watching` and `Dirty` carry the tree root in
  the frame body, empty meaning the repository's own directory. `Watches` keeps up to
  64 trees, least recently asked dropped first. A workspace's stamps and its marker
  live in `.etymon/workspaces/<id>/stats` and are written by the client, because that
  file has one writer by construction; only the shared `.etymon/index` is the daemon's.
  A workspace commit prepares its overlay in memory and only writes it after the log
  accepts the append, so a refused commit leaves nothing to retry.
- `integrate` at the repository root writes the result into the root worktree. It
  refuses when the root holds work no commit knows about, but allows a root that
  matches the branch being merged (the usual way to build a branch). `integrate --all`
  at a root syncs once, after every ready branch merged.
- Ref names are checked before they reach the log (`etymon_log::validate_ref_name`)
  and again on decode; a name with a space once wrote a line the next replay could
  not read. The daemon binary is `etyemond` from `etymon-daemon`. `status` at the
  root reports the root against the branch `HEAD` follows, because the root has no
  workspace state.
- `etymon gc` keeps refs, `HEAD`, both sides of every reflog entry, ready
  branches, change bases and sealed commits, workspace bases and overlay blobs,
  and queued outbox entries. A missing root is an error, never a reason to drop
  more. `--dry-run` and collection share one plan. The collector takes
  `.etymon/gc.lock` exclusively and the log writer lock; writers take the same
  file shared, and a running daemon holds the log writer, so collection refuses
  until it stops. `docs/GC.md` is the reference.
- `materialize` walks the tree first, creates the directories, then copies files
  with up to eight workers; each object is opened once and cloned from that
  descriptor, which is why `ObjectStore` is `Sync`. `materialize_fresh` is for an
  empty checkout and writes in place; it has already created every directory, so
  the clone path does not create parents again. The other path keeps the temporary
  file and rename so a re-materialised file is never half written.
- Checkout has three backends: copy by default, and two opt-in ones
  (`etymon checkout --backend overlayfs|btrfs`, or `ETYMON_WORKSPACE_BACKEND`).
  The overlay materialises each base once under `.etymon/workspaces/lower/<commit>`,
  mounts an empty upper and work per workspace, and keeps the original lower when
  a commit advances the base because the upper already holds every difference.
  The btrfs backend materialises each base once as a subvolume under
  `.etymon/workspaces/btrfs/<commit>` and snapshots it into the workspace root,
  so creation is one snapshot call whatever the tree weighs; a non-empty target
  is refused, and removal uses `remove_dir_all` because the unprivileged
  `btrfs subvolume delete` is refused. Both prune what no workspace state
  references through `prune_lowers` (under the exclusive collection guard).
  CI has a conditional `btrfs` job: it creates a loopback btrfs volume when the
  runner supports one and runs the btrfs tests, otherwise it logs a notice and
  skips, so an ordinary runner still gets a green build.
- Objects can live many to a file. `objects/bundles/<id>.bundle` holds stored
  entries back to back and `<id>.idx` locates them (`docs/FORMAT.md`, "Bundled
  objects"); an entry is either an object's stored bytes or a delta against one
  base; a delta may name another delta, up to eight links, which is what
  `MAX_DEPTH` keeps the plan inside. `bundle_put_stored`
  skips what exists (an import is idempotent), `bundle_put_stored_unconditional`
  is the rewrite. A chunk manifest is never stored as a delta, because the
  collector follows it to the chunks. `repack --bundle` builds the store and
  `--no-delta` stores every entry whole; `repack --bundle --prune` drops the
  bundles the rewrite left with no reachable object. A rewrite must prove every
  object readable under a fresh handle *before* it deletes a file: a version that
  skipped existing objects and then swept them took a store with it.
- The bundle cache is per handle and refreshed when a lookup misses and the
  directory's mtime moved, because a daemon holds one handle while clients write
  bundles from other processes. Descriptors are kept open (`read_exact_at`): an
  entry read is one syscall, not an open, a seek and a read.
- An index is **mapped, not read** (`BundleIndex::open`, `memmap2` behind one
  `#[allow(unsafe_code)]`): the header, the order and the types are checked, an
  entry is decoded only when a binary search finds it, and the checksum of the
  whole file is `verify_bundles`' job, which `fsck` calls. Reading it whole cost
  43 ms on every command at 202 122 objects — `diff HEAD HEAD` took 48 ms for no
  work. Deferring the sum is safe because every object is re-hashed after it is
  decoded, so a wrong entry is an error, never silence. `Bundles::merged` is
  gone: the identifiers are uniform, so each index is searched, and one search is
  a dozen comparisons in a mapping. The verdict of the walk is kept in
  `.etymon/bundle-verdicts/<id>.idx.ok`, keyed by the index's length and
  modification time, so only the first open pays for it; it stays out of
  `objects/`, which `fsck` holds to the pairs it knows. `docs/BENCHMARKS.md` has
  the before and after.
- `fsck` lists objects through `ObjectDb::oids` instead of walking fanout
  directories, so a repacked store is checked like any other.
- `etymon git export` walks with its own stack: the recursive version overflowed
  the thread stack on `rust-lang/cargo` (24 354 commits). Any graph walk over
  history must not recurse.

- Format 3 stores objects larger than 256 bytes in a zstd envelope
  (`00 44 5a 01`, raw length, frame) when it is strictly smaller; the oid is
  always verified against the decompressed bytes. Format 1 and 2 repositories
  are still readable and keep their representation. A blob of 1 MiB or more is
  stored as a FastCDC manifest (`00 43 4b 01`, total, ordered chunk oids and
  lengths); chunks are ordinary blob objects, so trees and object types do not
  change. `gc` and `fsck` follow the manifest.
- Format-3 compressed frames may name a dictionary from `.etymon/dicts/<id>.dict`;
  `dicts/current` names the one used for new frames. Dictionaries are immutable
  and old ids stay on disk, so retraining keeps older frames readable. The
  encoder tries with and without the current dictionary and keeps the smaller.
  `etymon dictionary --train` samples at a deterministic stride and adds a
  dictionary; `--apply` repacks in the same command, the supported order on an
  existing store. `dictionary --prune` removes files no frame names and that are
  not current. `etymon repack` rewrites every object with the current format and
  dictionary, upgrades the header to format 3 first so a crash never leaves a v1
  header naming compressed objects, and offers `--dry-run`, `--progress` and
  `--prune` (the collector after the rewrite). It streams one object at a time;
  it is idempotent and needs no resume journal, and it is reproducible: the plan
  is a function of the objects and never of a hash map's iteration order, so two
  copies of one store are written byte for byte identically. The two places the
  order had leaked are `one_path_per_blob` (a blob many names reach keeps the
  smallest path) and `histories_in_order` (two paths that start from one blob are
  ordered by path); `tests/cli.rs`
  `repack_bundle_writes_the_same_bytes_twice` compares two real stores.
- A delta's base is **the same type** (`same_kind`). A path is not a type: a file
  that becomes a directory leaves one path with a blob in a commit and a tree in
  the next, so the versions of a path disagree and the chain pass paired them.
  The first rewrite wrote such an entry and its own index check passed; the
  second failed reading its own store (`is a Blob delta against a Tree`, #107).
  The plan carries the type of every object its trees name, from the tree entry
  mode, and the writer walks past a candidate of another type instead of trusting
  an assertion. Measured at 427 057 objects: `git/git` rewrites from 4 253 228 116
  to 779 929 561 bytes in 257 s at 497 MiB, then writes the same bytes again
  (204 s); its trees weigh 414.5 MB, of which 323 MB are the 23 492 trees stored
  whole at a chain cut — the next lever, and the reason a full chain has to lean
  on its head rather than start another copy (`docs/BENCHMARKS.md`).
- The plan is settled in one topological pass (`settle_plan`), because a candidate
  the writer cannot take is a candidate that cost a delta: 16 637 times the base
  had not been written yet and 15 432 times it sat at the cap, so 43 363 planned
  deltas were written whole. The queue starts with the whole objects, a version
  joins it when its last base is out, and its depth is read off the bases already
  written, so the writer refuses nothing. A version whose bases all sit at
  `MAX_DEPTH` is written whole and the versions above it start a new chain;
  cutting the whole chain instead costs a copy of every object in it. Two
  versions that name each other as their base never come ready — two paths
  holding the same two blobs in the opposite order do that — so one object of the
  cycle is written whole and the rest of the cycle follows. On `rust-lang/cargo`
  the store went from 157 758 523 to 119 728 364 bytes.
- The plan reads a **logical size**, never a stored one (`ObjectDb::logical_size`).
  Every form declares the length of the object it holds: a delta its `target_len`,
  a chunk manifest its total, a compressed frame the length it wraps, a raw entry
  *is* that length. Reading the stored length made a rewrite depend on the
  encoding the last one chose — a delta weighs its delta — so `repack` had no
  fixed point: 157.8, 158.9, 158.3 MB on the same store. Two rewrites in a row
  now write the same bytes. A delta is usually stored compressed, so its declared
  length is inside the frame: that one is peeled with a decoder this thread keeps
  (`compression::decode_shared`), because creating a zstd context per object costs
  more than the object. A second rewrite is slower than the first (38 s against
  28 on `rust-lang/cargo`), not because of the plan but because every object has
  to be read back through its chain.
- Objects and checked-out files are written with `atomic_write_relaxed` (rename, no
  fsync); `Log::append` calls `etymon_storage::sync_filesystem` once before writing
  the entry, so the objects are durable before the entry that names them. `atomic_write`
  with its two fsyncs is for files that are not backed by the object store and are not
  in a batch: the repository header, a workspace's later state. `Workspace::create`
  writes the marker durably (it carries the initial branch, base and agent) and the
  initial state relaxed; if that state is lost, it is reconstructed from the marker.

## Semantic lineage

- Every symbol carries a normalized declaration signature: the prefix before the
  body, comments dropped, whitespace normalized, the name replaced by `$`.
  `semantic-diff` prints `modified (signature)` and JSON adds
  `signature_changed`/`from_signature`/`to_signature`; `affected-tests
  --breaking` follows only signature changes and removals; `conflicts` has a
  `Signature` verdict and `integrate` refuses it. The extract codec is v4; Rust
  extraction is v4 and Python/Go/Java are v3.
- `etymon history <symbol>` and `etymon blame <path>` live in
  `crates/etymon-cli/src/lineage.rs`. They walk changed paths only, follow the
  first merge parent that still has the symbol, and attribute a symbol introduced
  on a side branch to that branch's commit. `docs/LINEAGE.md` is the reference.
- `semantic-diff --worktree` and `affected-tests --worktree` compare the working
  tree, or a workspace overlay, with `--base` (HEAD by default) without writing a
  commit or a log entry. A workspace refreshes its overlay from the daemon
  watcher first; `--base` is refused inside a workspace.
- `semantic::resolve` accepts a ref, an oid, or a Git-style chain (`HEAD~2^2`);
  `~N` follows first parents and `^N` follows the Nth parent. It backs every
  command that takes a revision.

## Git bridge

- The pack reader caches decoded objects for delta bases under a 256 MiB budget,
  dropping what it has held longest; the import's peak follows that budget rather
  than the size of the history (8.4 GiB to 610 MiB on `git/git`, #115).
- `etymon-git` imports loose and packed SHA-1 and SHA-256 Git objects, follows
  `objects/info/alternates` recursively, expands LFS pointers from the local
  `.git/lfs/objects` cache with `--lfs`, and exports loose or packed objects and
  refs (`--pack`). Gitlinks are preserved, and a checked-out submodule is
  imported as a child repository; `--fetch-submodules` delegates a remote fetch.
  The first import requires an empty Etymon repository;
  later imports update moved refs and delete refs recorded in `.etymon/git` that
  disappeared. Export requires a target that is absent or an empty Git repository.
  Import holds the log writer lock for the whole translation, so it is refused
  with `another writer holds the log` while a daemon runs; `etymon daemon --stop`
  first, and #89 would route it through the daemon instead. An imported commit
  exports back to the same Git identifier.
- Import reads pack index v1/v2 and PACK v2/v3, resolves `OFS_DELTA` and
  `REF_DELTA` chains across local packs and loose bases, and verifies the
  reconstructed object id. Export writes loose objects by default and a PACK v2
  with its index under `--pack`; the pack is streamed to a temporary file, then
  renamed before any ref names it.
- Import translates Git objects into Etymon objects and appends a single
  `ref.updated` log entry; it never writes a commit into the log directly. Export
  rebuilds Git bytes from Etymon objects, so there is no side table to keep in
  sync. The bridge never opens the log for writing: `import_through` hands the
  entry to an `Append` sink, the CLI passes one that talks to a running daemon
  (`remote::append_to`) and falls back to the segment lock, and the plain
  `import*` functions pass `append_exclusive`. An import therefore works while a
  daemon holds the writer, and the actor the daemon records is the principal, not
  `git-import`.
- Git commit and tag headers outside Etymon's model live in `Commit::extra` and
  `Tag::extra`. Export writes them after the standard headers; this is exact for
  Git's canonical order and is the known normalisation otherwise.
- Gitlinks do not exist as Git objects in the repository. Import stores the raw
  Git identifier in the Etymon tree entry, 20 or 32 bytes by format (rest zero);
  export reads it back. A gitlink created by Etymon itself has no raw Git
  identifier and is refused on export.
- Submodules: a gitlink stays in the parent tree, `.gitmodules` is ordinary
  content, and a checked-out submodule is imported into a separate Etymon
  repository under `.etymon/submodules/<sha256(path)>`. Import is recursive; a
  canonical-path stack and a 32-level depth guard stop cycles, and escaping
  paths are refused. `git import --fetch-submodules` delegates remote fetch,
  credentials and LFS smudge to `git submodule update --init --recursive`.
  Export writes each child repository into its path and writes `.gitmodules` in
  a non-bare target; a bare target reports submodules as skipped. Exported
  children use Git's `.git/modules/<path>` layout with a `.git` file. `fsck` and
  `gc` traverse child repositories with `--recursive`, and `backup` includes
  their durable `.etymon` state as nested repositories. A gitlink target outside
  the child refs is imported through `refs/etymon/gitlink/<oid>`.
- Alternates are followed recursively and LFS expansion is opt-in
  (`--lfs`, with `--strict` to fail on a miss). Import is resumable because
  objects are content-addressed: rerun the same command after a crash.
- `docs/GIT.md` has the exact scope and fidelity limits. The round-trip suite is
  `cargo test -p etymon-git`; it shells out to the real `git`.
