<!-- etymon-source: concepts/refs.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

A ref is a name for an object. Branches and tags live under `refs/`; `HEAD` is a
symbolic ref that names the current branch or a detached commit.

## Branch

```sh
etymon branch                  # list
etymon branch feature          # create at HEAD
etymon branch feature <oid>    # create at a commit
etymon branch --contains <oid> # list branches that contain a commit
```

`branch NAME START` is idempotent for the same target. Asking for a different
target is refused rather than silently moving the ref. To move a branch, make a
commit; the log records the compare-and-swap.

## HEAD

`HEAD` is stored as a symbolic ref, for example `ref: refs/heads/main`. A
detached `HEAD` stores an object identifier. `etymon checkout` materializes a
commit into a directory and creates a workspace; it does not move `HEAD` in the
repository.

## Tags

A lightweight tag is a ref under `refs/tags/`. An annotated tag is a tag object
that points at another object. The Git bridge preserves both.

## Reflog

```sh
etymon reflog
etymon reflog main
```

The reflog is a projection of `ref.updated` entries, newest first. It keeps a
commit reachable for collection purposes even after the branch moves. It is not a
separate append-only file that can drift from the log.

## Ready branches

`.etymon/ready` holds the branches a reviewer marked ready:

```text
<commit-hex> <branch> [blocked]
```

The commit is recorded, not only the name, because an approval is about a change.
A branch that moves after it was marked is no longer approved. `blocked` records
that a merge stopped on it.

`etymon approve <branch>` adds an entry. `etymon approve --drop <branch>` removes
it. `etymon integrate --all` consumes the list in order, rewrites it after each
merge, and marks the entry it stopped on. A line that does not parse is skipped:
the file is a note a reviewer left for themselves.

## Internal refs

`refs/etymon/*` are collection refs used by the collector. They are not exported
to Git. `fsck` treats them as roots; `gc` keeps what they reach.

## Finding a revision

Most commands accept:

- `HEAD`;
- a branch name, resolved as `refs/heads/<name>`;
- a tag name, resolved as `refs/tags/<name>`;
- a full 64-character object identifier.

Ancestry syntax is supported: `HEAD~N` follows first parents, `HEAD^N` follows
the Nth parent, and chains such as `HEAD~2^2` work. The same syntax is accepted
wherever a revision is.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
