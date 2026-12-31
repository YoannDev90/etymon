<!-- etymon-source: concepts/workspaces.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

A workspace is a value, not a copy of the repository:

```text
workspace = (base commit, overlay, leases, sandbox spec)
```

The overlay records only the paths that differ from the base. A workspace
therefore costs a small state file instead of a full checkout, and several
workspaces can share one repository without the bookkeeping `git worktree`
needs.

## Create one

```sh
mkdir ../feature
etymon checkout feature ../feature
```

`checkout` writes the commit into the directory, creates a marker, and records
the workspace under `.etymon/workspaces/<id>/`. The target must be absent or
empty; checkout never destroys work.

The marker tells `etymon` that this directory is a workspace and which
repository it belongs to. A workspace may live outside the repository; the marker
is then the only way to find it.

## Tasks

`etymon task open <symbol>` is the four steps an agent runs before it edits, in
one command: it creates a workspace under `.etymon/tasks/<id>`, claims the file
that declares the symbol plus the files of its callers and tests, and writes the
`etymon context` slice to `.etymon/workspaces/<id>/context.md`.

```sh
etymon task open Parser::parse --agent alice
etymon task close 01a2cca2141c761383c18e15e9c023cf
```

`open` prints the workspace, the branch, the base commit, the claims and the
environment a runner should set (`ETYMON_WORKSPACE`, `ETYMON_AGENT`,
`ETYMON_BASE`, `ETYMON_BRANCH`, `ETYMON_TASK_SYMBOL`). It never writes the log.

A claim that overlaps another holder is reported with the holder, and is not an
error unless `--strict` is given. Without a daemon the claims are skipped and the
answer says so. `close` refuses a workspace with uncommitted changes unless
`--force`, releases every claim token it recorded, and leaves the branch alone:
committing or discarding it stays an explicit choice.

## Commit from one

```sh
cd ../feature
etymon status
etymon commit -m "Add the feature"
```

`commit` records the overlay, folds it onto the base, seals the commit and
advances the branch. The workspace is clean afterwards. If the branch moved
while you were editing, the overlay is rebased onto the current tip through a
tree merge: disjoint changes settle and the worktree is synced to the merged
tree, while a real conflict writes nothing and names the paths.

## Overlay and tombstones

The overlay is a map of changed paths to blobs, with tombstones for deleted
paths. It is persisted atomically. The tree is folded only at seal time, and
conflict markers are rendered only at materialization. A conflict never reaches
the object store.

## Stat cache

Each workspace keeps a `stats` file next to its overlay. It records size, mtime
and inode for every materialized file, including the "racily clean" case where a
file's mtime matches the snapshot's. Without it, `status` would rehash the whole
worktree on every run.

A stamp is trusted only if the filesystem numbers still match and the file is
older than the scan. The cache is written without `fsync`, read leniently, and
never an error to lose.

## Backends

`checkout --backend` selects how the base tree is materialized:

| Backend | What it does | Requirements |
| --- | --- | --- |
| `copy` | Copies or reflinks every file | Default; works everywhere |
| `overlayfs` | One lower tree per commit, an empty upper per workspace | `CAP_SYS_ADMIN`; never implicit |
| `btrfs` | One base subvolume per commit, a snapshot per workspace | btrfs and the `btrfs` tool; never implicit |

`ETYMON_WORKSPACE_BACKEND` sets the default. The copy backend uses
`copy_file_range` or reflinks when the filesystem supports them. The two
copy-on-write mount backends are opt-in because they need host privileges or a
specific filesystem.

## List, remove, execute

```sh
etymon workspace list
etymon workspace remove <id>
etymon workspace exec <id> -- cargo test
etymon workspace exec <id> --timeout 60 --memory-mb 512 --procs 128 -- cargo test
```

`workspace list` shows each workspace with its base, branch, agent, last use and
whether it is active or stale. A workspace is stale when its process or marker is
gone. `workspace remove` deletes only the marker and state, never the files or the
objects, and refuses an active workspace unless `--force` is given.

`workspace exec` runs a command with the workspace root as its working directory
and sets `ETYMON_WORKSPACE`, `ETYMON_AGENT`, `ETYMON_BASE` and `ETYMON_BRANCH`.
It propagates the child's exit status. It is a runner, not a sandbox: `--sandbox`
delegates to `bwrap`, and the resource flags require the host facilities.

## Limits

`ETYMON_WORKSPACE_MAX` bounds active workspaces per `ETYMON_AGENT` (64 by
default). The per-agent workspace quota is separate from the object-store quota
and the log-entry limit.

## Nested workspaces

A directory carrying a marker is skipped by the scan of its parent. Nested
workspaces therefore never leak into a parent commit, and the marker file itself
is metadata rather than content.

## Cleanup

`workspace remove` unmounts an overlay, then removes the state. `etymon gc`
keeps base lower trees and btrfs base subvolumes that a workspace state still
references, and collects the ones nothing references. The objects themselves are
kept or collected by the ordinary reachability rules.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
