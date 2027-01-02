# Changelog

All notable changes are recorded here. The format follows Keep a Changelog, and
the project uses semantic versioning for the command-line tools; the repository
header keeps its own major format version.

## [Unreleased]

- `git import` of `git/git` peaks at 610 MiB instead of 8 476 MiB, with no change
  in time (85.7 s against 83.2 s). The pack reader kept every decoded object it
  had ever inflated as a delta base; it now keeps 256 MiB of them, dropping the
  oldest. The batch and the id map the code had blamed are 64 MiB and 40 MB
  (#115).

- `fsck` no longer keeps the whole store in memory. It reads every object twice —
  once for its kind, once for the references, which are checked while the object
  that makes them is decoded — and stores the adjacency as numbered `u32` edges.
  On `git/git` (427 057 objects, 61 million tree entries) the peak goes from more
  than 10 GiB, where it died, to 338 MiB; on `rust-lang/cargo` from 483 MiB to
  65 MiB for 6.4 s more wall time. `docs/BENCHMARKS.md` has both rows (#114).

- A `status` or a commit on `rust-lang/cargo` (2 988 files) goes from 84.7 ms to
  37.3 ms, level with `git status` at 36.3 ms on the same tree. The walk asks each
  directory once: the listing carries its entries' metadata, the ignore rules that
  apply are a layer built once per directory instead of resolved per path, the
  workspace marker and a directory's own ignore file come from the listing, and a
  pattern is matched without splitting the path into a `Vec`. The base tree is also
  flattened once, through `.etymon/trees-v1`, instead of a second time inside the
  diff. `docs/BENCHMARKS.md` has the row-by-row numbers (#119).

- `repack --bundle` stores far less. The history is walked once, every object is
  sorted by path, and a base is chosen from a window of that order, so a file
  that never changed can lean on a similar one; trees and commits are deltas too,
  a delta's own bytes are compressed, and a chain may be seven links deep.
  `rust-lang/cargo` goes from 489 MB to 195 MB (a Git pack of it is 85 MB) and
  from 12 347 to 104 332 entries stored as deltas. Refs #107.

### Added

- Objects can be stored many to a file. `repack --bundle` rewrites a store into
  bundles: a data file plus a checksummed index deciding where every entry sits,
  with similar versions of a file stored as their difference. Adopting `git.git`
  (427 057 objects, 4.9 GB of payload) went from 427 057 files to 28 lines, from
  4.25 GB to 3.67 GB, and an import now writes 28 files instead of 427 057.
  `repack --bundle --dry-run` reports what it would write, `--no-delta` stores
  every entry whole, and `docs/FORMAT.md` has the byte layout.
- `etymon git export` walks the graph with its own stack. It used to recurse
  through commits and overflowed the stack on `rust-lang/cargo` (24 354 commits);
  it now exports it in 72 s with a clean `git fsck`.
- Git metadata the format cannot hold is now carried instead of refusing a whole
  branch: a header value that is not UTF-8 is decoded as Latin-1 and marked in
  `extra`, a header key outside the grammar (`HG:extra`) is stored hex-escaped as
  `etymon-git-raw-header`, and an identity may have an empty email
  (`Deploy from CI <>`). Export writes the original bytes back, so such a commit
  keeps its Git object id. `git.git` now imports all 1 033 refs including
  `master`, and `rust-lang/cargo` all 225 (#105).
- The import writes objects in parallel batches instead of one at a time, and
  keeps each pack file open instead of opening it per object: adopting `git.git`
  (83 404 commits, 427 041 objects) went from 252 s to 110 s, against 317 s for
  `git unpack-objects` on the same pack; the read path alone went from 20 s to
  13 s on `rust-lang/cargo`.

- Colocated mode: `etymon init --git` imports the Git repository beside the
  worktree and records the link in `.etymon/colocated`, so the repository can be
  tried on real work and left with `rm -rf .etymon` — Git is never rewritten. A
  commit then mirrors into Git by default (objects first, then the branch ref, then
  `git reset --mixed` so `git status` stays clean), `--no-mirror` and
  `ETYMON_COLOCATED_MIRROR=0` turn that off, `etymon git mirror` repairs a commit
  that was not mirrored, and `etymon git sync` brings in a commit made with `git`.
  A mirror refuses a branch Git moved since the last sync instead of overwriting
  it. `.etymon/` is added to `.git/info/exclude`, and the Git database is skipped
  by the scan even when the watcher names it (#102).
- `etymon man [--out DIR]` renders the manual from the `clap` definition the binary
  parses with — the top-level page to stdout, or one page per command into a
  directory, nested ones named `etymon-git-import.1`. The Debian package installs
  them compressed (#104).
- `benches/compare.sh` measures etymon, `git` and `jj` on one real repository —
  import, status, log, diff, commit, peak RSS — and `docs/BENCHMARKS.md` records
  the shape and the numbers for `rust-lang/cargo` (#103).
- Symbol completion reaches zsh and fish, not only bash: `completion <shell>
  --symbols` appends a block that completes the first argument of `context`,
  `risk`, `history`, `origin`, `callers` and `impact` from `etymon names
  --prefix`. `blame` takes a path, so it keeps file completion (#104).

- `docs/GRAMMARS.md`: the register of the grammars that are not compiled in — 73
  languages, the crate that would bring each one, the version and licence seen on
  2026-12-31, whether it ships `queries/tags.scm`, whether it links against
  tree-sitter 0.25, and the six steps that add one. The facts live in
  `docs/grammars.toml` and the page is rendered from it, so a count cannot drift from
  what it counts. A test refuses an entry whose crate is already a dependency, so
  adding a grammar moves it into `docs/LANGUAGES.md` (#100). Nine entries were then
  replaced by a maintained grammar that does link 0.25 — Apex, Jinja, Angular
  templates, Astro, Dockerfile, JSON5, SQL, Svelte and Vue — which took the register
  from 14 to 16 addable today and left three languages with no crate at all.
- WGSL, as the 32nd compiled-in grammar, through `tree-sitter-wgsl-bevy`:
  structs, functions, type aliases and same-file calls, with the tags query written
  here because the crate ships none. `tree-sitter-wgsl` itself is CC0-1.0 and pins
  tree-sitter 0.20, so it could never be linked (#101).
- One symbol becoming several is one change, not a removal plus two additions:
  `semantic-diff` prints `split (2 parts)` and lists them, and `joined (N parts)`
  the other way round. `--json` carries `split_into` / `joined_from` with the name,
  kind and path of every part and the coverage. `history` on either half follows it
  back past the split, `affected-tests` walks from every part, `conflicts` files one
  touch per part, and the review screen shows the parts (#95).
- `etymon undo` puts the refs back where the operation log says they were, as one
  new entry that names what it reverses (`op: undo sequences=...`): `--dry-run`,
  `--to <sequence>`, `--actor <principal>`, `--force` and `--json`. The refs move
  as a set, so an undo of an undo is a redo; it refuses a ref that moved since and
  refuses to delete the branch the worktree is standing on (#97).
- The daemon refuses a move of a protected ref that `OWNERS.toml` forbids, so a
  client that skips its own gate — `--no-verify`, an older build, another
  machine — cannot land the change. `ETYMON_PROTECTED_REFS` is a comma-separated
  list of globs over full ref names, `refs/heads/main,refs/heads/master` by
  default and empty to turn the gate off; `forbidden` is refused for a
  commit-shaped move and everything unapproved for a merge, which is the same rule
  the producing command applies. A ref that appears and a deletion are not judged,
  a policy that cannot be read refuses rather than passes, and the refusal carries
  the rule and the path (#99).
- The policy and the repository-side semantic plumbing are now the `etymon-owners`
  and `etymon-changes` crates, so the CLI, `integrate` and the daemon run the same
  code instead of two versions of it (#99).
- `OWNERS.toml` is now enforced, not just answered: `etymon commit` refuses a
  `forbidden` change (`--no-verify` skips it, like the hooks), and `integrate` /
  `integrate --all` refuse `forbidden` and refuse `review` unless
  `.etymon/ready` holds an approval for that exact commit by one of the rule's
  owners. The merge gate runs before the fast-forward shortcut and `--force`
  never overrides a rule. A change that deletes `OWNERS.toml` is judged by the
  file it deleted (#92).
- A merge settles instead of conflicting when one side's change to a file is
  layout, comments or declaration order only: the side with the real edit wins and
  the dropped change is named on stderr (#94).
- A `review` rule no longer accepts the author's own approval: the approver is
  compared against the actors the log recorded for the commits the change brings,
  and `self = true` on a rule allows it back (#93).
- The review queue marks a branch an `OWNERS.toml` rule would refuse (`⚖ policy`) and
  the detail pane names the rules, worked out by the evaluator the merge runs, with
  the approval that commit already carries (#92).
- `.etymon/ready` records the actor that approved a branch (`approved-by=<actor>`
  next to `blocked`), because an `OWNERS.toml` `review` rule needs to know *who*
  approved, and the file never held it. `etymon approve` writes it, an older line
  keeps working, and `docs/REVIEW.md` has the format (#92).
- `etymon owners list|check|who` reads the tracked `OWNERS.toml` and judges what
  a revision changed: `path`, `symbol` and `signature` globs, first match wins,
  `auto`/`review`/`forbidden`, and the actor the log records as the subject. A
  file the extractor finds no symbol in is judged by its path alone, so
  `path = "vendor/**"` covers generated data as well as functions. `check` fails
  on a `forbidden` change and reports `review` without failing. The commit and
  integration gates follow in #92 (#91).
- `docs/OWNERS.md` settles ownership: a tracked `OWNERS.toml` evaluated against
  the semantic index, with `path`, `symbol` and `signature` selectors, the log's
  actor as the subject, `auto`/`review`/`forbidden` actions, first match wins, and
  the checker in the core rather than in a plugin. Code follows in #91 and #92
  (#73).
- The dependency check ran `cargo deny check --locked`, which cargo-deny 0.22
  rejects (`--locked` is a top-level flag), so the scheduled job had been red
  since it moved. Both workflows now run `cargo deny --locked check`, and CI
  passes the flag too, so a run can never update `Cargo.lock` silently (#66).
- `etymon plugin list|check` runs checkers written as WebAssembly modules from
  `.etymon/plugins/`. The host (`etymon-plugin`) instantiates a guest with an empty
  import set, so determinism is a property of the linker: no clock, no randomness,
  no filesystem, no network. Fuel, memory and request size are bounded, the start
  function is refused, and the ABI is four exports over JSON in linear memory. A
  problem prints as `path:line: severity code: message (plugin)` and an error
  fails the run. Plugins are local metadata, never cloned or backed up (#90).
- `docs/MIGRATION.md` is the adoption path: init beside `.git`, import, work,
  export back with `--pack`, verify with `git fsck --strict`, and roll back by
  removing `.etymon`. Every command on it was run against a scratch checkout
  (#85).
- The scan skips `.git` at any depth, so `etymon init` in a Git checkout never
  records the Git database, and a `.git` file (a submodule pointer) is metadata
  too (#88).
- `action/action.yml` is a composite action: it installs etymon through
  `install.sh`, optionally imports the Git checkout, and runs one command, so a
  workflow gates on `api-diff --check` without writing an install step (#84).
- The MCP server exposes `origin` and `dead-code` as tools, so an agent reaches the
  same queries the CLI has (#87).
- `map` and `outline` accept `--limit`, and `map` reports `truncated` and
  `total_nodes` instead of promising they are always false (#86).
- `etymon dead-code` lists the functions and methods no resolved call edge reaches,
  as a candidate list that names its own blind spots (#83).
- `claim take --symbol NAME` claims the file that declares a symbol, resolving the
  name through the semantic index instead of asking the caller for a path (#82).
- `etymon names` prints the symbol names of a revision, and
  `completion <shell> --symbols` completes them for the commands that take one
  (#81).
- `fsck` warns when one tree holds two names that differ only by case or Unicode
  form: valid objects, unportable checkout (#80).
- `etymon origin <symbol>` exposes the token sketch the rename detection already
  keeps, so a copy-paste is found from either side with a similarity score (#79).
- `etymon audit journal` writes the attribution journal as JSONL: the log entry
  that moved a ref joined to the symbol history, so `actor`, `commit` and
  `change` sit on one line (#77).
- `etymon api-diff OLD NEW` compares the public surface of two revisions, with
  `--check` as the CI gate: a body-only edit is not drift, a changed signature,
  a removed declaration and a new one are (#76).
- `etymon outline` prints the skeleton an agent can afford to read: public
  declarations only, grouped by module and owner, one line each, no bodies.
  Visibility comes from the signature the extractor already keeps, and a
  language without a marker is reported `all-visible` rather than guessed at.
  `--max-bytes` stops at a declaration boundary and says how many it left out
  (#70).
- `etymon mcp serve` is a read-only Model Context Protocol server over stdin and
  stdout: nine tools wrap `symbols`, `map`, `context`, `callers`, `impact`,
  `affected-tests`, `history`, `semantic-diff` and `doctor`, each answering with
  the same JSON envelope as its `--json` form. Write verbs and paths that leave
  the repository are refused, a failing query is an `isError` result rather than
  a dead server, and both line and `Content-Length` framing are accepted (#72).
- `etymon risk <symbol|path>` scores how risky a change is with named factors and
  documented weights: fan-in, reach, exported, untested, churn and young. The
  answer names every factor and its contribution, so the number is auditable
  rather than magic; `docs/RISK.md` states the weights and the caps (#71).
- `etymon task open <symbol>` collapses the four steps an agent runs before it
  edits into one: a workspace under `.etymon/tasks/<id>`, the claims on the
  declaring file and on its callers and tests, and the `context` slice written to
  `.etymon/workspaces/<id>/context.md`. It prints the environment a runner
  should set and never writes the log; an overlapping claim names its holder and
  only fails with `--strict`. `etymon task close <id>` refuses a dirty workspace
  without `--force`, releases the claim tokens and leaves the branch alone (#69).
- `etymon context <symbol>` prints one canonical slice around a symbol for an
  agent to read before editing: the declaration and signature, direct callers,
  direct calls, the tests that reach it, and with `--body` and `--history N` the
  body and the lineage. Lists are sorted and bounded by `--callers`, `--calls`
  and `--tests`, JSON carries `total` and `truncated`, and the revision is the
  last line so the prefix survives an unrelated commit (#68).
- `etymon doctor [--deep]` answers whether a repository is healthy without
  walking every object: it reports the header, `HEAD`, the ref projection, the
  log tail and its chain, the snapshot, the object store counter, the dictionary
  pointer, the outbox, the workspaces, the daemon, the semantic cache and the
  collection lock, each as `ok`, `warn` or `fail`. A warning never fails the
  command, `--deep` adds the `fsck` object walk, and `--json` carries the usual
  envelope (#67).
- Every symbol carries its declaration signature: the prefix before the body,
  with comments dropped, whitespace normalized and the name replaced by `$`.
  `semantic-diff` reports `modified (signature)` with the old and new prefix, and
  JSON adds `signature_changed`, `from_signature` and `to_signature`.
- `etymon affected-tests --breaking` follows only signature changes and removals,
  the changes that break a caller; a body-only edit is not followed.
- `etymon conflicts` reports a `signature` conflict when both branches changed
  one symbol's declaration prefix to different shapes, and `integrate` refuses
  it like a structural conflict.
- `etymon semantic-diff --worktree` and `etymon affected-tests --worktree` read
  the working tree, or a workspace overlay, against `--base` (HEAD by default)
  without writing a commit or a log entry. JSON carries `base`, `revision` and
  `worktree`; inside a workspace the overlay is refreshed first and `--base` is
  refused.
- Every command that takes a revision accepts a Git-style expression: a ref, an
  oid, or a chain such as `HEAD~2^2` (`~N` follows first parents, `^N` the Nth
  parent).
- `etymon blame` shares one semantic diff and one commit read per parent edge
  across the symbols of a run. On the 50 000-file benchmark shape, a 400-symbol
  file went from 275 s to 1.2 s.
- `etymon history <symbol>` follows a symbol through commits, renames and moves,
  and `etymon blame <path>` attributes each symbol to the commit that last
  changed it. Both accept `--rev`, `--limit` and `--json`; `history` also accepts
  `--path` to disambiguate a name declared more than once. The walk reads only
  the paths that changed between two trees and follows the merge parent that
  still has the symbol. See `docs/LINEAGE.md`.

- Git submodules are handled end to end: `etymon backup` includes child
  repositories, `fsck --recursive` and `gc --recursive` traverse them, a
  checked-out submodule is imported into a child Etymon repository even when its
  gitlink target is not named by a child ref, and export uses Git's
  `.git/modules/<path>` layout. The `.gitmodules` parser handles quoted values,
  comments and remote URL cycles.
- Ignore handling reads Git's global `core.excludesFile`, resolves `.git` files
  for `info/exclude`, and supports escaped trailing spaces and literal `\#`/`\!`.
  `etymon ignore import` converts a nested `.gitignore` to a sibling
  `.etyignore`; `--recursive` converts every `.gitignore` in the repository.

### Fixed

- `etymon git import` no longer recurses once per parent: a linear history of a
  few tens of thousands of commits overflowed the stack, which is every real
  repository. The walk is an explicit stack now, and git.git's 83 404 commits
  import in 21 s (#103).
- A Git tree mode is read by type and execute bit, so `100664` — a regular file
  with the group-write bit, present in git.git's early history and only warned
  about by Git's own `fsck` — is imported as a regular file instead of refusing
  the ref (#103).
- `etymon git import` points `HEAD` at the branch Git has checked out when this
  repository has it, so importing a `master` repository no longer reads as empty
  (#103).
- The Git database is metadata even when the daemon's watcher names it: a
  colocated commit used to be able to record `.git/objects`, `.git/index` and the
  reflogs as content, which then made `git reset` refuse the mirrored tree. The
  watcher path now drops a `.git` component at any depth, as the directory walk
  already did (#102).

## [0.5.0] - 2026-12-16

### Added

- Signed audit trail: `etymon audit keygen`, `audit checkpoint` and `audit
  verify`, plus `fsck --audit-key`. A checkpoint is an ordinary `entry: 2` log
  entry carrying `op: audit.checkpoint`; it signs the state hash at the sequence
  before it, and the next checkpoint's state hash binds the previous signature,
  so a writer who rebuilds the entry chain still fails verification. Version 3
  snapshots carry the last signature across compaction.
- `ETYMON_AUDIT_CHECKPOINT_ENTRIES` and `ETYMON_AUDIT_KEY` make the daemon and
  the offline append path write checkpoints automatically; `etymon snapshot`
  forces one before compaction.
- `audit verify` and `fsck --audit-key` fail when the retained log holds no
  checkpoint, rather than reporting an empty trail as verified.
- `etymon map` resolves qualified calls in Python, Go and Java through the
  file's imports (`pkg.mod.fn()`, `pkg.Fn()`, `Helper.run()`); an untyped
  receiver is still dropped. A Go file is named by its package directory and a
  Java file by its package, with the JVM source root removed.
- `etymon semantic-diff --noise` reports changed files whose only difference is
  layout, comments or the order of top-level declarations, separately from
  symbol changes. `--json` carries the same report in a `noise` array.

### Fixed

- `etymon git import` reaches the log through a running daemon, so taking Git
  changes in after a commit no longer needs `etymon daemon --stop`. The bridge
  translates objects and hands its single `ref.updated` entry to a sink: the
  daemon when one answers, the segment lock otherwise. It does not start a daemon,
  and the entry it appends through the daemon records the authenticated principal
  rather than `git-import` (#89).
- The example plugin `no-unwrap.wat` grows its memory for a batch larger than its
  pages, and its backward search stays inside the request, so `plugin check` works
  on a repository of any size (#90).
- `etymon semantic-diff --noise` also compares the parse-tree shape, so moving a
  statement into a block in an indentation-sensitive language is an edit, not
  whitespace.
- `etymon map` resolves a Go dotted call only through the method's receiver
  variable, so a call on another value of a different type no longer links to the
  enclosing type's method.
- `benches/chunk.sh`, `benches/compress.sh`, `benches/repack.sh` and
  `benches/daemon.sh` stop the daemon they start.

## [0.4.0] - 2026-12-10

### Added

- `etymon git export --pack`: writes a PACK v2 file and its index instead of
  loose objects.
- Git import follows `objects/info/alternates` recursively, for loose objects
  and packs.
- `etymon git import --lfs`: expands LFS pointers from the local
  `.git/lfs/objects` cache and reports missing or invalid cached objects;
  `--strict` fails the import instead.
- `ETYMON_RAFT_MTLS`: requires Raft peers to present a certificate signed by
  `ETYMON_RAFT_TLS_CA`, in addition to the shared secret.
- `etymon index keygen`, `index publish --sign-key` and
  `index fetch --verify-key`: Ed25519 signatures over portable index manifests,
  carried by a signed envelope object.
- `etymon raft members`, `raft add-node` and `raft remove-node`: dynamic Raft
  membership through the leader, with peer addresses refreshed from the
  committed configuration. `members` reports whether each node is a voter and
  which one is the leader.
- `etyemond --repos <dir>`: one process serves every repository directly under a
  directory, with one socket and thread per repository; an idle or stopped
  repository no longer takes the others down, and a repository that cannot be
  opened is skipped.
- Repository hooks, as in Git: `pre-commit`, `commit-msg`, `post-commit`,
  `pre-push` and `post-merge` scripts under `.etymon/hooks/`. `pre-commit`,
  `commit-msg` and `pre-push` can abort; the post hooks only warn. Hooks get
  `ETYMON_HOOK`, `ETYMON_ROOT`, `ETYMON_BRANCH` and, for a push,
  `ETYMON_PUSH_OLD`, `ETYMON_PUSH_NEW` and `ETYMON_PUSH_TAGS`. `--no-verify`
  skips the aborting hooks of one command and `ETYMON_NO_HOOKS` skips all.
- `etymon hook` lists each hook with whether it is installed, and `etymon hook
  run <name> [args...]` runs one by hand with the same environment.
- `etymon push` prints `everything up to date` and sends nothing when the branch
  and its tags already match the remote; `--json` reports `up_to_date`.

### Fixed

- `etymon status` and `etymon commit` refuse a working directory inside
  `.etymon` instead of scanning the repository's parent directory.
- A worktree file over `ETYMON_MAX_OBJECT_BYTES` is rejected from its metadata
  before it is read, and the error names the path.
- `git export --pack` streams objects to a temporary pack instead of holding the
  whole history in memory, and writes the pack before any ref names it.
- `index fetch` says whether a signature was checked against `--verify-key`;
  a malformed signed envelope is reported as such instead of as an unsigned
  manifest.

### Security

- Log entries are chained. `entry: 2` carries `previous`, the BLAKE3 of the
  previous entry's canonical bytes, so dropping, reordering or editing an entry
  breaks the chain. `Log::open` verifies it and `fsck` names the sequence where
  it breaks. A version 2 snapshot appends the tail hash it keeps, so replay
  checks the tail against it. Version 1 entries still replay; the first entry
  after a version 1 snapshot is written unlinked and the chain resumes.
- `serde` moves off the yanked `serde_derive` 1.0.229, and `serde_json` moves
  from 1.0.154 to 1.0.157, which closes RUSTSEC-2026-0649, RUSTSEC-2026-0650
  and RUSTSEC-2026-0659: `RawValue` validation, stack use while parsing
  untrusted input, and a non-UTF-8 error message. Raft peer frames and the
  `etymon update` release response are JSON parsed from the network, so the
  stack advisory is reachable.

## [0.3.1] - 2026-12-06

### Added

- `install.sh`: a Linux x86-64/arm64 installer that resolves the latest release
  (or `ETYMON_VERSION`), verifies the archive SHA-256 and installs `etymon` and
  `etyemond`. `--auto-update` installs a daily systemd timer.
- `etymon update`: checks GitHub releases, compares semantic versions, verifies
  the archive checksum and replaces both binaries atomically. `--check`,
  `--version`, `--dir`, `--force`, `--json` and `--quiet` are supported.

## [0.3.0] - 2026-12-05

### Added

- `etymon tag [NAME] [-a] [-m MESSAGE] [-d] [TARGET] [--json]`: create
  lightweight or annotated tags, list them with their target, and delete them
  through the operation log.
- `etymon clone`, `fetch`, `push` and `pull`: a canonical refs document on the
  object plane, guarded by an ETag precondition, with object upload before the
  refs move and fast-forward checks on push. `push --tags` sends local tags.
- `etymon completion <shell>` for Bash, Zsh, Fish, Elvish and PowerShell.
- Release packaging for Linux x86-64 and arm64: archives, Debian packages,
  CycloneDX SBOMs, SHA-256 checksums, Sigstore keyless signatures and a
  rendered Homebrew formula.

### Changed

- `push` refuses a remote branch whose commits are not in the local repository,
  and points at `etymon fetch`, instead of failing inside the commit graph.
- The Debian package and the Homebrew formula install the generated Bash, Zsh
  and Fish completions.

### Fixed

- `HEAD /objects/{oid}` now reports the encoded object length rather than the
  on-disk file length, so a range download of a compressed or chunked object
  resumes at the right offset.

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
