# Git-compatible command surface

This document describes the commands that make `etymon` usable for everyday
work without changing its model: the log is still the source of truth, the
object format is unchanged, and every command writes through the same
`Log`/`ObjectStore` paths as the rest of the CLI.

The implementation is split by concern:

| file | commands |
| --- | --- |
| `crates/etymon-repo/src/ignore.rs` | `.etyignore` parsing and matching |
| `crates/etymon-cli/src/ignore_cmd.rs` | `ignore init`, `add`, `detect`, `list`, `import` |
| `crates/etymon-cli/templates/gitignore` | github/gitignore submodule (CC0-1.0) |
| `crates/etymon-cli/src/config.rs` | `config`, identity, editor, aliases, color |
| `crates/etymon-cli/src/plumbing.rs` | `rev-parse`, `ls-files`, `for-each-ref`, `update-ref`, `symbolic-ref`, `check-ignore` |
| `crates/etymon-cli/src/stage.rs` | `add`, `add -p`, `rm`, `mv` |
| `crates/etymon-cli/src/diff.rs` | `diff`, `show`, `grep` |
| `crates/etymon-cli/src/switch.rs` | `switch`, `checkout -b` |
| `crates/etymon-cli/src/reset.rs` | `reset`, `restore` |
| `crates/etymon-cli/src/stash.rs` | `stash` |
| `crates/etymon-cli/src/merge.rs` | `merge` and its conflict state |
| `crates/etymon-cli/src/bisect.rs` | `bisect` |
| `crates/etymon-cli/src/sync.rs` | `remote`, `push -u`, `push --delete`, `fetch --prune`, `pull --rebase` |

The end-to-end tests are `crates/etymon-cli/tests/git_compat.rs`.

## `.etyignore`

`Repo::ignore` reads the ignore tree: `.etyignore` at the root and in any
directory, `.gitignore` as the fallback, Git's global `core.excludesFile`, and
`.git/info/exclude` as fallback root sources. A `.git` file (a worktree or
submodule checkout) is resolved to its gitdir, so `info/exclude` is still read.
Every scan (commit, status, add, diff, merge) filters through it. The syntax is
Git-like:

- blank lines and lines starting with `#` are ignored;
- `!pattern` re-includes a path, and the last matching pattern wins;
- a trailing `/` matches directories only;
- a leading `/` anchors the pattern to the directory holding the ignore file;
- `*`, `?`, `[...]` and `**` work as in Git;
- a pattern without a slash matches at any depth;
- trailing spaces are ignored unless escaped with a backslash, and `\#`/`\!`
  are literal characters.

A root `.etyignore` wins over a root `.gitignore`; in any directory, a nested
`.etyignore` wins over a nested `.gitignore`. `.etymonignore` is still read as a
legacy fallback when `.etyignore` is absent. `etymon ignore add` copies a legacy
file into `.etyignore` before appending, so the old patterns are kept. The ignore
file itself is ordinary repository content and is committed.

## Generating the ignore file

`etymon ignore` uses the semantic extractor and common manifests to detect the
languages in the worktree, then writes patterns from vendored
github/gitignore templates:

- `etymon ignore detect` prints the detected languages and file counts;
- `etymon ignore list` lists template keys, titles and aliases;
- `etymon ignore init` writes `.etyignore` for everything detected;
  `--language rust,python` restricts it, `--print` prints without writing and
  `--force` replaces an existing file;
- `etymon ignore add [LANG...]` appends templates (detected when omitted) and
  deduplicates patterns already present;
- `etymon ignore import [FILE]` converts a root `.gitignore` (or `FILE`) into
  `.etyignore`; a nested `FILE` becomes a sibling `.etyignore` with the same
  base. `--recursive` converts every `.gitignore` in the repository, and
  `--force` replaces existing `.etyignore` files.

The templates are a git submodule of github/gitignore (CC0-1.0) at
`crates/etymon-cli/templates/gitignore`; initialize it with
`git submodule update --init --recursive`. Run the
`Update gitignore submodule` workflow before tagging; it advances the pin to
upstream `main`, and the Release `preflight` job fails when the tag does not
carry the latest pin. Detection uses `etymon_semantic::for_path` for
source files and a small manifest table (`Cargo.toml`, `package.json`,
`pyproject.toml`, `go.mod`, `pom.xml`, `build.gradle[.kts]`, `Gemfile`,
`composer.json`, `mix.exs`, `pubspec.yaml`, `build.sbt`, `Package.swift`,
`stack.yaml`, `CMakeLists.txt`, `*.csproj`, `*.sln`, `*.cabal`). It skips
`.etymon`, `.git`, `target`, `node_modules`, `dist`, `build`, `vendor`,
`venv`, `.venv`, `__pycache__`, `.idea` and `.vscode`.

## Configuration

`etymon config` reads and writes `.etymon/config` (local) or
`~/.config/etymon/config` (global with `--global`). The format is one
`key = value` per line.

```sh
etymon config user.name "Alice"
etymon config user.email alice@example.com
etymon config --global core.editor vim
etymon config --list
etymon config --unset user.email
```

The identity is used by every commit; `ETYMON_NAME`/`ETYMON_EMAIL` override
it. The editor is resolved from `core.editor`, then `ETYMON_EDITOR`, `VISUAL`
and `EDITOR`; `etymon commit` without `-m` opens it on
`.etymon/COMMIT_EDITMSG`. `alias.<name>` expands to a command and is run before
clap parses the arguments. `color.ui = never|auto|always` controls color on a
terminal; `--json` is the machine form.

## Colocated mode

`etymon init --git` creates the repository and imports the Git repository in the
same directory, recording the link in `.etymon/colocated`; `docs/GIT.md` has the
format and the guarantees. From then on `etymon commit` mirrors into Git by
default, `--no-mirror` (or `ETYMON_COLOCATED_MIRROR=0`) skips that, `etymon git
mirror [--branch NAME]` writes the commits by hand, and `etymon git sync` imports
what `git` did. Leaving is `rm -rf .etymon`: no Git object, ref or tracked file is
ever modified by the mode, and `.etymon/` is added to `.git/info/exclude`.

## Staging

`.etymon/stage` holds the paths staged for the next commit, relative to the
HEAD tree.

- `etymon add <path>...` stages worktree changes under the paths; `add -A` or
  `add .` stages everything, still respecting `.etyignore`.
- `etymon add -p <path>` walks the text hunks and asks `y`/`n` for each.
- `etymon rm <path>` stages a deletion and removes the file; `rm --cached`
  only stages the deletion and keeps the file.
- `etymon mv <from> <to>` moves the file and stages both sides.
- `etymon commit` commits the stage when it is non-empty and the whole worktree
  otherwise, so the old commit-all behaviour is preserved. `commit --amend`
  replaces HEAD, keeping its parent and tree when no file changed.
- `etymon diff --cached` shows the stage against HEAD; `etymon restore --staged`
  and `etymon reset -- <path>` unstage paths.

## Inspection

- `etymon diff [--cached] [--stat] [--name-only] [OLD [NEW]]` is the classic
  unified diff. Without revisions it compares HEAD with the worktree; with two
  revisions it compares their trees.
- `etymon show [REV] [--stat] [--json]` prints the commit and its patch.
- `etymon grep [-i] [-n] [-e] PATTERN [REV] [-- PATHS...]` searches the worktree,
  a revision, or the stage (`--cached`). A name that does not resolve as a
  revision is treated as a path, so `grep -n TODO src/lib.rs` works.
- `etymon log` accepts `--oneline`, `--graph`, `--all`, `-p`, `--stat` and
  `--grep TEXT` in addition to `--limit`. `--all` walks every branch and tag;
  `--graph` draws lanes for merges.
- `etymon context <symbol> [--rev REV] [--path FILE] [--body] [--history N]`
  prints one canonical slice around a symbol: the declaration and signature,
  direct callers, direct calls, the tests that reach it, and optionally the body
  and the lineage. Every list is sorted and bounded by `--callers`, `--calls`
  and `--tests` (ten each, zero for no limit), with `total` and `truncated` in
  JSON; the revision is the last line, so an unrelated commit changes nothing
  before it. A name declared twice is refused until `--path` picks one.
- `etymon outline [--rev REV] [--path PREFIX] [--max-bytes N]` prints the
  skeleton: public declarations only, grouped by module and owner, one line per
  declaration, no bodies. Visibility comes from the signature the extractor
  keeps (`pub`, `pub(crate)`, `export`, `public`, a leading underscore, a
  capitalised Go name); a language with no marker is reported `all-visible`
  rather than guessed at. `--max-bytes` stops at a declaration boundary and
  appends `# truncated: N declarations omitted`, and JSON adds `truncated` and
  `omitted` beside a per-module flag.
- `etymon dead-code [REV] [--path PREFIX]` lists the functions and methods no
  resolved call edge reaches, with path, line and kind. It is a candidate list and
  says so: a function called through a trait object, a macro or another crate has
  no edge here. `main`, names starting with `_` and an in-file `tests` module are
  never listed.
- `etymon names [REV] [--prefix TEXT] [--path PREFIX]` prints the symbol names of a
  revision, sorted and deduplicated. `completion <shell> --symbols` appends a block
  that completes the first argument of `context`, `risk`, `history`, `origin`,
  `callers` and `impact` from it, by calling back into `etymon names --prefix`.
  Bash, zsh and fish get a real block; a shell with no wrapper gets a comment
  saying where the query is. `blame` takes a path, so it keeps file completion.
- `etymon man [--out DIR]` renders the manual from the same `clap` definition the
  binary parses with, so a page cannot drift from `--help`. Without `--out` the
  top-level page goes to stdout; with it, one page per command is written, nested
  ones named the way a man database expects (`etymon-git-import.1`). The Debian
  package generates and compresses them into `/usr/share/man/man1` at build time.
- `fsck` warns about `path-collision` when one tree holds two names that differ
  only by ASCII case or Unicode form, because such a tree cannot be checked out on
  a case-insensitive filesystem. The warning does not change the exit status.
- `etymon origin <symbol> [REV] [--threshold 0.6] [--limit 10]` reports the symbols
  whose token sketches resemble the one named, closest first: a copy-paste, a
  rename that the walk did not see, or a generated duplicate. Small symbols are
  never matched, because the sketch cannot tell them apart honestly.
- `etymon audit journal [--symbol NAME] [--actor PRINCIPAL] [--rev REV] [--limit N]`
  writes the attribution journal as JSONL: one object per log entry, or, with
  `--symbol`, one object per commit that changed it, joined to the entry that
  moved the ref and therefore carries the `actor`. `--actor` keeps one principal.
- `etymon api-diff OLD NEW [--path PREFIX] [--check]` compares the public
  skeleton of two revisions: `+` added, `-` removed, `~` signature moved. A
  body-only edit is not drift. `--check` exits `1` when the surface moved, which
  is what a CI gate wants; JSON carries `drift` beside the three lists.
- `etymon risk <symbol|path> [--rev REV] [--churn N]` scores how risky a change
  is, from named factors with documented weights: fan-in, reach, exported,
  untested, churn and young. A path wins over a symbol of the same name, and
  `--json` carries the score with every factor. `docs/RISK.md` states the
  weights and the caps.
- `etymon doctor [--deep] [--json]` is the cheap health answer: it reads the
  header, `HEAD`, the ref projection, the log tail and its chain, the snapshot,
  the object store counter, the dictionary pointer, the outbox, the workspace
  directory, the daemon socket, the semantic cache and the collection lock, and
  reports each as `ok`, `warn` or `fail`. Only `fail` sets the exit status, and
  `--deep` folds the `fsck` object walk into the report. It never repairs; the
  commands that act are `fsck`, `gc`, `dictionary --prune` and `workspace
  remove`.

## Branches, reset and restore

- `etymon switch <branch>` updates HEAD and materialises the target tree in
  place. It refuses staged or worktree changes that would be overwritten.
- `etymon switch -c <branch> [--start <rev>]` and `etymon checkout -b <branch>`
  create the branch and switch to it; `checkout -b <branch> <empty-dir>` still
  materialises into an empty directory.
- `etymon reset [--soft|--mixed|--hard] [REV] [-- PATHS...]` moves the current
  branch (or detached HEAD). `--soft` keeps the worktree and the stage,
  `--mixed` clears the stage, `--hard` rewrites the worktree. With paths it
  unstages them, and `--hard` restores those paths from the target.
- `etymon restore [--staged] [--source REV] <path>...` restores from the stage
  entry when there is one, otherwise from HEAD (or `--source`). `--staged`
  resets the stage entries instead.
- `etymon undo [--dry-run] [--to SEQUENCE] [--actor PRINCIPAL] [--force]` puts
  the refs back where the operation log says they were, as one new entry, and
  syncs the worktree. `--to` takes every entry after a sequence, `--actor` only
  the moves one principal made, `--dry-run` writes nothing, `--json` reports the
  reverted sequences and the moves. The refs are moved as a set, so the value a
  ref returns to is the `old` of the earliest chosen entry that touched it: an
  undo of an undo is a redo. It refuses a ref that moved since (`--force` leaves
  that ref alone instead) and refuses to delete the branch the worktree is
  standing on. `revert` is the other question: it undoes a commit's content by
  writing a commit, where `undo` moves refs and writes none.

## Stash

`etymon stash` (or `stash push -m MESSAGE`) writes the worktree and stage
changes into a stash commit under `refs/stash`, resets the worktree to HEAD,
and records the stack in `.etymon/stash`. `stash list`, `stash apply`,
`stash pop`, `stash drop` and `stash clear` manage the stack. A stash can be
applied only when HEAD is still the commit it was made on; applying onto a
different commit is refused rather than guessed.

## Merge

`etymon merge <branch>` fast-forwards when the current branch is an ancestor,
creates a merge commit when the changes are disjoint, and stops with conflict
markers when both sides changed the same text. The merge state lives in
`.etymon/MERGE_HEAD`, `.etymon/MERGE_MSG` and `.etymon/ORIG_HEAD`.

```sh
etymon merge feature
# fix the files
etymon merge --continue
# or
etymon merge --abort
```

Conflicts on a text file are written as one coarse `<<<<<<< HEAD` / `=======` /
`>>>>>>> <branch>` block around the two versions; a path-level conflict (a
delete against an edit, a binary, a symlink) keeps the current side and is
reported. The merge does not move the branch until `--continue` succeeds.

Before writing markers, the merge asks whether one side's change to the file
carries an edit at all. A branch that only reordered declarations, reformatted or
touched comments cannot disagree with a branch that changed the code, so the side
with the real edit wins and the dropped change is named:

```console
$ etymon merge feature
note: lib.rs: merged; our reordered change was dropped
```

That is `etymon_semantic::noise::classify`, the same judgement `semantic-diff
--noise` makes. A file with no extractor, a binary, and an added or removed file
are not classified, so they keep the behaviour above. Re-applying the dropped
layout on top of the merged result needs a formatter and is not attempted.

## Rewriting

- `etymon cherry-pick <rev>` applies one commit's change on top of HEAD and
  keeps the original author.
- `etymon revert <rev>` creates a commit that undoes one commit.
- `etymon rebase <upstream>` replays the current branch's first-parent commits
  onto the upstream.

These commands use the path-level three-way merge and refuse a conflict: the
branch does not move, and no partial state is left. They are clean-only by
design; `merge` is the command that records an interrupted conflict.

## Bisect

`etymon bisect start [BAD [GOOD]]`, `bisect good [REV]`, `bisect bad [REV]`,
`bisect reset` and `bisect run <command> [-- args]` bisect the first-parent
chain. `run` treats exit 0 as good, any other exit as bad and exit 125 as
unsupported. `bisect reset` returns to the branch or commit recorded at
`start`.

## Remotes

`etymon remote add|login|logout|list|set-url|remove` manages `.etymon/remotes`
(one `<name> <address>` line, plus the `etymon-remotes 1` header). An address is
a bare `host:port` or an HTTP(S) URL whose path is the repository base, such as
`https://etymon.example.com/v1/repos/demo`.

- `etymon fetch --remote <name> [--prune]` updates `refs/remotes/<name>/*`;
  `--prune` removes tracking refs the remote no longer has.
- `etymon push --remote <name> --branch <branch> [-u] [--delete <branch>]`
  uploads objects and moves the remote refs document. `-u` records
  `branch.<branch>.remote` and `branch.<branch>.merge` in the local config.
- `etymon pull --remote <name> [--rebase]` fetches and then merges (or
  rebases onto) the tracking branch.
- `etymon remote login <name>` reads a token on stdin and stores it under the
  remote's canonical address in `.etymon/credentials` (mode `0600`);
  `remote login --token-file <path>` reads a private file instead, and
  `remote logout <name>` removes it.
- A token is discovered from `ETYMON_TOKEN`, then `ETYMON_TOKEN_FILE`, then the
  credentials store. Tokens are only sent over TLS; a token file or credentials
  file readable by group or others is refused.

The remote advertises refs in `<store>/refs` (`etymon-refs 1`, one
`<oid> <name>` line, sorted); the ETag is the BLAKE3 of that document. A push
uploads objects before it writes the refs, and a stale `If-Match` is retried
against a fresh document.

## Agents

`etymon mcp serve [--repository PATH]` speaks the Model Context Protocol on
stdin and stdout for an agent harness. It is read-only: nine tools wrap
`symbols`, `map`, `context`, `callers`, `impact`, `affected-tests`, `history`,
`semantic-diff` and `doctor`, each answering with the same JSON envelope as its
`--json` form; a write verb is refused by name and a path that leaves the
repository is refused. `docs/MCP.md` is the reference.

## Workspaces and tasks

`etymon checkout <rev> <dir>` writes a commit into an empty directory and records
the workspace; `workspace list`, `workspace remove` and `workspace exec` list,
remove or run a command inside one. `workspace exec` sets `ETYMON_WORKSPACE`,
`ETYMON_AGENT`, `ETYMON_BASE` and `ETYMON_BRANCH`, and `--sandbox` wraps the
command in bubblewrap.

`etymon task open <symbol>` is the four steps an agent runs before it edits in
one command: it creates a workspace under `.etymon/tasks/<id>` on the base
revision, claims the declaring file of the symbol plus the files of its callers
and tests, and writes the `etymon context` slice to
`.etymon/workspaces/<id>/context.md`. It prints the environment a runner should
set (`ETYMON_WORKSPACE`, `ETYMON_AGENT`, `ETYMON_BASE`, `ETYMON_BRANCH`,
`ETYMON_TASK_SYMBOL`) and never writes the log. A claim that overlaps another
holder is reported with the holder and is not an error unless `--strict` is
given; without a daemon the claims are skipped and the answer says so.
`etymon task close <id>` refuses a workspace with uncommitted changes unless
`--force`, releases every claim token the task recorded, and leaves the branch
alone.

`etymon claim take <prefix>` claims a path prefix. `claim take --symbol NAME`
says it the way an agent thinks it: it resolves the symbol at `HEAD` through the
semantic index and claims the file that declares it, printing the file it picked
on stderr. A name declared twice is refused with both places, and `--path`
disambiguates. The claim underneath is still a path prefix, so the overlap rule
stays component-based and a symbol claim does not exclude another symbol in the
same file; `docs/DAEMON.md` is the protocol reference.

## Plugins

`etymon plugin list` prints each module in `.etymon/plugins/`: its name, kind, ABI,
version and path. `etymon plugin check [PATH...]` runs every checker over the
working tree, prints `path:line: severity code: message (plugin)`, and exits
non-zero when one reported an error. `--plugin PATH` adds a module that is not in
the directory, `--json` answers with the usual envelope, and `PATH...` narrows the
walk the way `status` does.

## Ownership

`etymon owners list` prints the rules of `OWNERS.toml` in the order the evaluator
reads them, with the default action last. `etymon owners check [REV]` judges what
`REV` changed against its first parent — or `--base`, or `--worktree` for the
working tree — and prints `path: symbol: action: reason (rule)`, exits non-zero
when a `forbidden` change is found, and reports `review` without failing. `--json`
answers with the usual envelope plus `violations` and `blocked`, and `--limit`
bounds the list. `etymon owners who PATH [SYMBOL]` names the rules that apply,
which is the question `CODEOWNERS` answers best. `docs/OWNERS.md` is the
reference.

A rule matches a changed symbol through three optional globs — the path, the
qualified name and the normalized signature — and the first match wins. A file
the extractor finds no symbol in is judged by its path alone, so `path =
"vendor/**"` still speaks about a generated directory. The subject is the actor
the log records (`uid:1000`, a daemon principal, `git-import`), and a rule's
`owners` list trusts subjects, with `uid:*` as a prefix and `*` as anybody.

A plugin is a WebAssembly module with four exports: `memory`,
`etymon_alloc(len) -> ptr`, `etymon_manifest() -> ptr_len` and
`etymon_run(ptr, len) -> ptr_len`, the 64-bit answer packing `(ptr << 32) | len`.
The host links nothing, so the guest has no clock, no randomness, no filesystem
and no network; fuel, memory and request size are bounded. The module is local
metadata: never cloned, exported or backed up. `docs/PLUGINS.md` is the reference.

## Plumbing

`rev-parse` resolves `HEAD`, branches, tags, `refs/remotes/*` and full
object ids, with `--short`, `--show-toplevel`, `--git-dir` and
`--is-inside-work-tree`. `ls-files` lists the HEAD tree (or `--stage`/a
revision), `for-each-ref` prints refs, `update-ref` moves one with an optional
old-value check, `symbolic-ref` reads or writes HEAD, and `check-ignore`
exits 0 when a path is ignored and 1 when it is not.

## Limits

- `.etyignore` and `.gitignore` are read at every depth; `.etymonignore` is the
  legacy root fallback, and `core.excludesFile` plus `.git/info/exclude` are
  lower-priority root sources.
- Language detection is a heuristic: it skips the build directories above and
  reads the templates from the pinned github/gitignore submodule.
- `stash apply` requires the original HEAD.
- `cherry-pick`, `revert` and `rebase` stop on a conflict; use `merge` when a
  conflict needs to be recorded and resumed.
- `merge` markers are coarse per file, not per hunk.
- `bisect` follows the first parent; a merge-heavy history is not bisected.
- The stage is an Etymon file, not Git's index; there is no Git index
  compatibility layer.
