<!-- etymon-source: reference/cli.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon` is the command-line client. `--json` is parsed everywhere, but only
some commands implement it; those emit the versioned envelope described in
[JSON output](JSON-output). `-h` and `--help` work everywhere.

## Command map

| Command | What it does |
| --- | --- |
| `init` | Create an empty repository |
| `hash-object` | Hash a file as a blob |
| `cat-file` | Inspect an object |
| `write-tree` | Fold a directory into a tree |
| `commit-tree` | Create a commit from a tree |
| `commit` | Record the working directory as a commit |
| `sync` | Send queued offline commits to the daemon |
| `clone` | Clone a remote repository into an empty directory |
| `fetch` | Fetch remote branches and tags without merging |
| `push` | Push the current branch, and optionally tags, to a remote |
| `pull` | Fetch, then merge the remote branch into the current one |
| `git` | Import or export a Git repository |
| `cas` | Serve, fetch or publish content-addressed objects |
| `token` | Issue a short-lived bearer token |
| `branch` | Create a branch, or list them |
| `tag` | Create, list or delete a tag |
| `snapshot` | Write a durable snapshot and compact the log |
| `log` | Walk the commit graph |
| `reflog` | Show how a ref moved |
| `integrate` | Merge another branch into the current one |
| `approve` | Mark a branch ready, or take the mark back |
| `config` | Read or write configuration |
| `rev-parse` | Resolve a revision to an object id |
| `ls-files` | List the paths in a tree |
| `for-each-ref` | List refs |
| `update-ref` | Move a ref |
| `symbolic-ref` | Read or write HEAD |
| `add` | Stage paths |
| `rm` | Remove tracked paths |
| `mv` | Rename a file and stage both sides |
| `remote` | Manage remotes |
| `stash` | Save and restore worktree changes |
| `switch` | Switch to a branch in place |
| `bisect` | Find the first bad commit by bisection |
| `merge` | Merge a branch into the current one |
| `cherry-pick` | Apply one commit on top of HEAD |
| `revert` | Create a commit that undoes one commit |
| `rebase` | Replay the current branch onto another revision |
| `reset` | Move HEAD or the current branch |
| `restore` | Restore paths from the stage or a revision |
| `diff` | Show changes between revisions or against the worktree |
| `show` | Show a commit and its patch |
| `grep` | Search the worktree or a revision |
| `ignore` | Inspect or write the ignore file |
| `check-ignore` | Report paths matched by `.etyignore` |
| `hook` | List or run repository hooks |
| `raft` | Inspect or change the Raft cluster |
| `index` | Inspect, verify, publish or fetch portable artifacts |
| `audit` | Sign a checkpoint, or verify the signed audit trail |
| `history` | List the commits that changed a symbol |
| `blame` | Attribute every symbol of a file to its last change |
| `affected-tests` | List the test files a change reaches |
| `status` | Show what changed in this workspace |
| `symbols` | List the symbols a source file declares |
| `map` | Export modules, files, symbols and calls |
| `semantic-diff` | Report what changed between two revisions, in symbols |
| `conflicts` | Report what two branches did to the same symbols |
| `review` | Review a change by symbol, in a terminal |
| `callers` | List the symbols that call a name |
| `context` | Print one canonical slice around a symbol |
| `risk` | Score how risky a change to a symbol or a file is |
| `outline` | Print a bounded skeleton of the public declarations |
| `api-diff` | Report how the public surface moved between two revisions |
| `dead-code` | List the functions and methods nothing calls |
| `names` | Print the symbol names of a revision, one per line |
| `plugin` | List and run the repository's check plugins |
| `owners` | Report who owns what, and what a change violates |
| `origin` | Report the symbols whose bodies resemble the one named |
| `impact` | List every symbol a change could reach |
| `fsck` | Verify objects, refs and changes |
| `doctor` | Check whether the repository is healthy |
| `backup` | Back up durable state into a verified directory |
| `restore-backup` | Restore a verified backup |
| `gc` | Remove unreachable objects |
| `dictionary` | Inspect, train, apply or prune the zstd dictionary |
| `repack` | Recompress every object |
| `daemon` | Serve this repository |
| `lease` | Take, list or release a lease |
| `claim` | Take, list or release an advisory path claim |
| `workspace` | List, remove or execute in a workspace |
| `task` | Open or close a task: workspace, claims and context |
| `mcp` | Serve the read-only MCP server for agents |
| `checkout` | Write a commit into a directory |
| `completion` | Print a shell completion script |
| `update` | Install a newer release of both binaries |

## Repository commands

### `etymon init`

```sh
etymon init
etymon init /path/to/repo
```

Creates `.etymon/` with a repository header, an object store and `HEAD`. It does
not create a commit. `PATH` defaults to `.`.

### `etymon status`

```sh
etymon status
etymon status --json
```

Compares the working directory with the branch tip. Reports additions,
modifications and deletions. Uses the daemon's stat cache when available and a
full scan otherwise.

### `etymon commit`

```sh
etymon commit -m "Add parser"
etymon commit -m "Queue this" --offline
etymon commit -m "Advance a branch" --branch feature
```

`-m/--message` is required. `-b/--branch` advances the named branch instead of
the branch `HEAD` follows. `--offline` queues the entry in the outbox instead of
appending it now. `--no-verify` skips the `pre-commit` and `commit-msg` hooks.

### `etymon sync`

```sh
etymon sync
```

Sends queued offline commits to the daemon.

### `etymon branch`

```sh
etymon branch
etymon branch feature
etymon branch feature <oid>
etymon branch --contains <oid>
```

Creates a branch at `START`, or lists branches. `--contains` lists branches that
contain a revision.

### `etymon tag`

```sh
etymon tag
etymon tag v1
etymon tag -a v1 -m "Release one"
etymon tag -d v1
etymon tag --json
```

Creates a lightweight tag by default, or an annotated tag when `-m` is given.
`TARGET` defaults to `HEAD`; any revision accepted by `checkout` works. Listing
prints the tag object, its type and, for an annotated tag, the commit it points
at. Deleting removes the ref through the log, like every other ref change.

### `etymon clone`

```sh
etymon clone host:8080 ./copy
etymon clone host:8080 ./copy --branch topic
etymon clone host:8080 ./copy --tls-ca ca.pem --tls-server-name host
```

Creates a repository in an empty directory, downloads every object reachable
from the remote refs, writes the refs, and checks out `main` when it exists or
the first branch otherwise. The remote address is saved as `origin` in
`.etymon/remotes`.

### `etymon fetch`

```sh
etymon fetch
etymon fetch --server host:8080
etymon fetch --remote upstream --force
```

Downloads the objects the remote advertises and updates
`refs/remotes/<remote>/<branch>` plus remote tags. It does not touch the working
directory or the current branch. `--force` replaces a tag that moved.

### `etymon push`

```sh
etymon push
etymon push --server host:8080
etymon push --branch topic --tags
etymon push --force
```

Uploads the objects reachable from the branch, then replaces the remote refs
document with an `If-Match` precondition. A branch that would not fast-forward is
refused unless `--force` is given. `--tags` pushes every local tag. The local
tracking ref is updated after the remote accepts the change. A push that would
move nothing prints `everything up to date` and sends nothing. `--no-verify`
skips the `pre-push` hook.

### `etymon pull`

```sh
etymon pull
etymon pull --server host:8080
etymon pull --branch topic
```

Fetches the remote branch, then integrates it into the current branch. A
fast-forward is used when possible; otherwise the same merge rules as
`etymon integrate` apply. `--force` merges even when the branches disagree about
a symbol.

### `etymon log`

```sh
etymon log
etymon log --limit 10
etymon log <oid>
etymon log --json
```

Walks parents from `HEAD` or the given commit. `--limit 0` means no limit.

### `etymon reflog`

```sh
etymon reflog
etymon reflog main
```

Shows how a ref moved, newest first.

### `etymon snapshot`

```sh
etymon snapshot
```

Writes a durable snapshot and compacts the operation log.

### `etymon hook`

```sh
etymon hook
etymon hook list
etymon hook run pre-commit
etymon hook run commit-msg .etymon/COMMIT_EDITMSG
```

Lists the hooks with whether each one is installed, or runs one by hand and exits
with its status. `--json` reports the same as objects. See
[Repository hooks](/guides/hooks/).

### `etymon fsck`

```sh
etymon fsck
etymon fsck --limit 20
etymon fsck --json
```

Verifies every object, ref and change, and reports unreachable objects. A
dangling object is not corruption.

### `etymon doctor`

```sh
etymon doctor
etymon doctor --deep
etymon doctor --json
```

Reports one line per check as `ok`, `warn` or `fail`: the header, `HEAD`, the
refs, the log tail and its chain, the snapshot, the object store counter, the
dictionary pointer, the outbox, the workspaces, the daemon, the semantic cache
and the collection lock. A warning does not fail the command; only `fail` sets a
non-zero exit status. `--deep` adds the `fsck` object walk to the report.

## History commands

### `etymon integrate`

```sh
etymon integrate feature
etymon integrate --all
etymon integrate feature --force
```

Merges a branch, tag or commit into the current branch. `--all` merges every
branch in `.etymon/ready` in order. `--force` merges even when the branches
disagree about a symbol.

### `etymon approve`

```sh
etymon approve feature
etymon approve --drop feature
```

Marks a branch ready, or takes the mark back.

### `etymon checkout`

```sh
etymon checkout feature
etymon checkout feature ../work
etymon checkout <oid> ../work --backend btrfs
```

Writes a commit into an absent or empty directory and creates a workspace. The
backend defaults to `ETYMON_WORKSPACE_BACKEND`; `copy`, `overlayfs`, `overlay`
and `btrfs` are accepted.

### `etymon workspace`

```sh
etymon workspace list
etymon workspace remove <id>
etymon workspace exec <id> -- cargo test
```

Lists workspaces, removes one, or runs a command inside one. `exec` accepts
`--timeout`, `--memory-mb`, `--procs` and `--sandbox`.

### `etymon task`

```sh
etymon task open Parser::parse --agent alice
etymon task open parse --branch feature --strict
etymon task close <id> --force
```

`open` creates a workspace under `.etymon/tasks/<id>` on the base revision,
claims the declaring file of the symbol plus the files of its callers and its
tests, and writes the `etymon context` slice to
`.etymon/workspaces/<id>/context.md`. It prints the environment a runner should
set: `ETYMON_WORKSPACE`, `ETYMON_AGENT`, `ETYMON_BASE`, `ETYMON_BRANCH` and
`ETYMON_TASK_SYMBOL`. It never writes the log.

A claim that overlaps another holder is reported with the holder and is not an
error unless `--strict` is given; without a daemon the claims are skipped and the
answer says so. `close` refuses a workspace with uncommitted changes unless
`--force`, releases every claim token the task recorded, and leaves the branch
alone.

### `etymon mcp`

```sh
etymon mcp serve
etymon mcp serve --repository /path/to/repository
```

Serves a read-only Model Context Protocol server on stdin and stdout. Nine tools
wrap the queries above and answer with the same JSON envelope as their `--json`
form. Write verbs and paths that leave the repository are refused. See
[Connect an agent over MCP](/guides/mcp/).

### `etymon lease`

```sh
etymon lease acquire main --ttl 60 --holder agent-7
etymon lease list
etymon lease release <token>
```

An exclusive, expiring promise on a name. A commit to a leased ref needs the
token in `ETYMON_LEASE`.

### `etymon claim`

```sh
etymon claim take src/parser --ttl 120 --holder agent-7
etymon claim list
etymon claim release <token>
```

An advisory path prefix. Claims never block a write; an overlap becomes a
conflict at integration.

## Semantic commands

### `etymon symbols`

```sh
etymon symbols src/lib.rs
```

Lists the declarations of one source file.

### `etymon map`

```sh
etymon map
etymon map HEAD --json
etymon map HEAD --html map.html
etymon map HEAD --around parse --depth 3 --direction callers
etymon map --changed <old> <new>
```

Exports the graph of one revision, a focused call neighbourhood, or the symbols
changed between two revisions. See [Read the code map](Read-the-code-map).

### `etymon semantic-diff`

```sh
etymon semantic-diff <old> <new>
etymon semantic-diff <old> <new> --limit 20 --json
```

Pairs symbols by fingerprint, path and name, then similarity. Reports `moved`,
`renamed`, `shifted`, `modified`, `added` and `removed`.

### `etymon callers`

```sh
etymon callers parse
etymon callers crate::parse::Parser::new HEAD --json
```

Lists direct callers of a name at a revision.

### `etymon outline`

```sh
etymon outline
etymon outline --path src/semantic
etymon outline --max-bytes 4000 --json
```

Prints the skeleton of a revision: public declarations only, grouped by module
and owner, one line each, and never a body. Visibility is read from the
declaration signature the extractor keeps; a language whose signatures carry no
marker is reported `all-visible` instead of being guessed at. `--max-bytes` stops
at a declaration boundary and appends `# truncated: N declarations omitted`.

### `etymon plugin`

```sh
etymon plugin list
etymon plugin check
etymon plugin check src/ --json
etymon plugin check --plugin extra.wasm
```

Lists or runs the WebAssembly checkers in `.etymon/plugins/`. A plugin is
instantiated with an empty import set, so it has no clock, no randomness, no
filesystem and no network; fuel, memory and request size are bounded. A problem
prints as `path:line: severity code: message (plugin)` and an error fails the
command. `docs/PLUGINS.md` is the reference, and the guide is
[Check plugins](/guides/plugins/).

### `etymon owners`

```sh
etymon owners list
etymon owners check
etymon owners check HEAD~1 --json
etymon owners check --worktree --limit 20
etymon owners who src/api.rs parse_config
```

Reads the tracked `OWNERS.toml` and judges what a revision changed. A rule
matches a changed symbol through three optional globs — `path`, `symbol` and
`signature` — the first match wins, and the actions are `auto`, `review` and
`forbidden`. `check` exits non-zero on a `forbidden` change and reports `review`
without failing; a file with no symbol in it is judged by its path alone, so a
vendored directory is still covered. `docs/OWNERS.md` is the reference and
[Ownership](/guides/owners/) is the guide.

### `etymon dead-code`

```sh
etymon dead-code
etymon dead-code HEAD~10 --path crates/etymon-diff
```

Lists the functions and methods no resolved call edge reaches. The call graph is
the same one `etymon map` draws, so the answer is exactly as good as it is: a
function called through a trait object, a macro or another crate has no edge and
appears here anyway. Treat it as a candidate list to read, not as a verdict.
`main`, names starting with `_` and an in-file `tests` module are never listed.

### `etymon names` and symbol completion

```sh
etymon names --prefix Ca
etymon completion bash --symbols >> ~/.bashrc
```

`names` prints the symbol names of a revision, sorted and deduplicated. It is
what the completion calls: `completion <shell> --symbols` appends a block that
completes the first argument of `context`, `risk`, `history`, `origin` and
`blame` from the semantic index, falling back to the generated file completion.

The bash block is generated and exercised by the test suite. zsh and fish are
not, so they get a comment pointing here; both recipes call the same query:

```zsh
_etymon_symbols() {
    local -a names
    names=(${(f)"$(command etymon names --prefix "$PREFIX" 2>/dev/null)"})
    (( ${#names} )) && compadd -a names
}
_etymon_dispatch() {
    if (( CURRENT == 3 )) && [[ ${words[2]} == (context|risk|history|origin|blame) ]]; then
        _etymon_symbols
    else
        _etymon
    fi
}
compdef _etymon_dispatch etymon
```

```fish
complete -c etymon -f -n "__fish_seen_subcommand_from context risk history origin blame" \
    -a "(command etymon names --prefix (commandline -ct) 2>/dev/null)"
```

### `etymon origin`

```sh
etymon origin parse
etymon origin Cache::get --threshold 0.8 --json
```

Reports the symbols whose bodies resemble the one named, closest first, with
path, line and similarity. It answers what a line-based diff cannot: is this
function a copy of one that already exists? Every symbol carries a bottom-k
sketch of its token hashes, the same one the rename detection uses, so the
answer is an estimate — `1.00` is an exact copy of the tokens, `0.60` is the
threshold below which two symbols are not the same symbol, and a symbol with too
few distinct tokens is never matched.

### `etymon audit journal`

```sh
etymon audit journal --symbol parse --actor uid:1000
etymon audit journal | jq -r 'select(.operation == "ref.updated") | .actor'
```

Writes one JSON object per line, so the stream is readable with `head` and
`jq`. Without `--symbol` it is one line per log operation, with the principal
that appended the entry. With `--symbol` it is one line per commit that changed
the symbol, joined to the entry that moved the ref, so the line carries
`actor`, `commit`, `change`, `path` and `name` together.

### `etymon api-diff`

```sh
etymon api-diff main feature
etymon api-diff HEAD~5 HEAD --check --json
```

Compares the public skeleton of two revisions, the same one `etymon outline`
prints: `+` added, `-` removed, `~` a signature that moved. A body-only edit is
not drift. `--check` exits `1` when the surface moved, so a CI job can gate on it.

### `etymon risk`

```sh
etymon risk parse
etymon risk src/lib.rs
etymon risk parse --churn 100 --json
```

Scores how much a change to a symbol, or to a whole file, can break. Every point
comes from a named factor with a documented weight: `fan-in` (3 per caller, 50
callers), `reach` (1 per 10 symbols within two reverse call hops, 200 symbols),
`exported` (20), `untested` (25), `churn` (2 per commit in the last `--churn`,
capped at 20) and `young` (10). A path wins over a symbol of the same name.
`docs/RISK.md` is the reference.

### `etymon context`

```sh
etymon context parse
etymon context Parser::parse --body --history 5
etymon context helper --path src/a.rs
etymon context parse --callers 20 --calls 5 --tests 5 --json
```

Prints one canonical slice around a symbol: the declaration and its signature,
direct callers, direct calls, the tests that reach it, and on request the body
(`--body`) and the lineage (`--history N`, off by default because it walks
commits). Lists are sorted and bounded; `--json` reports `total` and `truncated`
per list. A name declared in more than one file is refused until `--path` picks
one. The revision is the last line, so the text before it is stable when an
unrelated commit lands.

### `etymon impact`

```sh
etymon impact parse
etymon impact parse HEAD --json
```

Lists every symbol a change could reach, nearest first, marking tests.

### `etymon conflicts`

```sh
etymon conflicts main feature
etymon conflicts main feature --base <oid>
```

Reports what two branches did to the same symbols. `--base` supplies a common
ancestor when the branches share none.

### `etymon review`

```sh
etymon review
etymon review <old> <new>
etymon review --once --view changes <old> <new>
etymon review --once --json <old> <new>
```

Opens the terminal review screen. `--view` is `impact`, `changes` or `queue`.
`--once` prints one frame; `--json` requires it.

## Storage commands

### `etymon hash-object`

```sh
etymon hash-object file.txt
etymon hash-object --stdin
etymon hash-object file.txt --write
```

Hashes a blob, optionally storing it. `--stdin` reads standard input.

### `etymon cat-file`

```sh
etymon cat-file <oid>
etymon cat-file <oid> --type
etymon cat-file <oid> --size
etymon cat-file <oid> --pretty
```

Inspects an object. Without a mode, prints the payload.

### `etymon write-tree`

```sh
etymon write-tree
etymon write-tree src
```

Folds a directory into a tree object and prints its identifier.

### `etymon commit-tree`

```sh
etymon commit-tree <tree> -m "Message"
etymon commit-tree <tree> -p <parent> -m "Message"
```

Creates a commit from a tree. `-p` may repeat.

### `etymon backup` and `etymon restore-backup`

```sh
etymon backup /backups/repo
etymon backup --stop-daemon /backups/repo
etymon restore-backup /backups/repo /restored
etymon restore-backup /backups/repo /restored --no-verify
```

See [Backup, restore and verify](Backup-restore-and-verify).

### `etymon gc`

```sh
etymon gc --dry-run
etymon gc
etymon gc epoch open
etymon gc epoch list
etymon gc epoch close <id>
```

Removes objects no root reaches. See
[Garbage collection and repacking](Garbage-collection-and-repacking).

### `etymon repack`

```sh
etymon repack --dry-run
etymon repack --progress
etymon repack --prune
```

Recompresses every object with the current format and dictionary.

### `etymon dictionary`

```sh
etymon dictionary --train
etymon dictionary --train --size 32768 --apply
etymon dictionary --apply
etymon dictionary --prune
```

Trains, applies or prunes the zstd dictionary used for compression.

## Network commands

### `etymon git`

```sh
etymon git import ../source
etymon git import ../source --lfs
etymon git import ../source --lfs --strict
etymon git import ../source --fetch-submodules
etymon git export ../exported
etymon git export ../exported --pack
etymon git import ../source --json
```

See [Import and export Git](Import-and-export-Git).

### `etymon cas`

```sh
etymon cas serve
etymon cas serve --listen 127.0.0.1:8080
etymon cas fetch <oid> --server host:8080
etymon cas publish <oid> --server host:8080
```

See [Content-addressed storage](Content-addressed-storage).

### `etymon daemon`

```sh
etymon daemon
etymon daemon --stop
etymon daemon --listen 0.0.0.0:7443 --tls-cert server.pem --tls-key server.key
```

See [Run the daemon](Run-the-daemon).

### `etymon token`

```sh
etymon token --principal agent-7 --scope read --scope append --ttl 600
```

Issues a short-lived bearer token from `ETYMON_AUTH_SECRET`.

## Common options

| Option | Meaning |
| --- | --- |
| `--json` | Emit the versioned JSON result, where the command implements it |
| `-h`, `--help` | Print help |
| `-V`, `--version` | Print the version |

`--json` requires `--once` on `review`. `--html` and `--json` cannot be combined
on `map`. A command without a JSON form returns `unsupported_json`; see the
support table in [JSON output](JSON-output).

### `etymon update`

```sh
etymon update
etymon update --check
etymon update --version 0.4.0 --dir ~/bin
```

Checks GitHub releases and replaces `etymon` and `etyemond` together. The
archive SHA-256 is verified before anything is installed. `--check` only
reports; `--quiet` is for timers; `--json` emits the update result.

### `etymon completion`

```sh
etymon completion bash > ~/.local/share/bash-completion/completions/etymon
etymon completion zsh > ~/.zfunc/_etymon
etymon completion fish > ~/.config/fish/completions/etymon.fish
```

Prints a completion script for the named shell. `bash`, `zsh`, `fish`,
`elvish` and `powershell` are accepted.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
