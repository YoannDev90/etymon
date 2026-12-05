<!-- etymon-source: start/first-repository.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

This page is a complete first session. Every command is run from the directory
that contains the files you want to track.

## Create the repository

```sh
mkdir hello-etymon
cd hello-etymon
etymon init
```

`init` writes `.etymon/` with a repository header, an empty object store and an
initial `HEAD`. It does not create a commit.

```console
$ ls -la .etymon
HEAD
objects/
repo
```

`HEAD` is a symbolic reference. Until the first commit it points at the branch
name `main`, which has no object yet.

## Write something

```sh
cat > lib.rs <<'RS'
pub fn add(left: u64, right: u64) -> u64 {
    left + right
}

pub fn double(value: u64) -> u64 {
    add(value, value)
}
RS
```

`status` compares the working directory with the branch tip. On a new repository
the tip is empty, so every file is new:

```console
$ etymon status
A lib.rs
```

## Commit

```sh
etymon commit -m "Add add and double"
```

A commit is one log entry containing `change.created`, `change.sealed` and
`ref.updated`. The commit and the ref move that publishes it cannot disagree.

```console
$ etymon log --limit 1
commit 2f3a...
Author: you <you@example.com> 1760000000 +0000

    Add add and double
```

The identifier is BLAKE3 over the canonical commit bytes. It is not a SHA-1 or
SHA-256 Git identifier. The Git bridge keeps the original Git identifier when it
imports history.

## Change one file

```sh
cat >> lib.rs <<'RS'

pub fn triple(value: u64) -> u64 {
    add(double(value), value)
}
RS
etymon status
etymon commit -m "Add triple"
```

`status` shows the path as modified. A second commit that touches one file
rewrites one file and reuses every unchanged subtree by identifier.

## Read the log

```sh
etymon log
etymon log --limit 2
etymon log --json
```

`log` walks parents from `HEAD` by default. `--limit 0` means no limit, which is
also the default. `--json` emits the versioned envelope described in
[JSON output](JSON-output).

## Create a branch

```sh
etymon branch feature
etymon branch
```

`branch feature` starts at the commit `HEAD` follows. It is idempotent: asking
again for the same target succeeds, asking for a different target is refused
rather than silently moving the ref.

## Open a workspace

`checkout` writes a commit into a directory. The target must be absent or empty.

```sh
mkdir ../hello-feature
etymon checkout feature ../hello-feature
cd ../hello-feature
etymon status
```

The new directory carries a workspace marker. `commit` from inside it records an
overlay, folds it onto the base, seals the commit and advances the branch. The
workspace is clean again after the commit.

```sh
cat > notes.md <<'MD'
# Notes
MD
etymon commit -m "Add notes"
etymon log --limit 1
```

## Ask the code what it contains

```sh
etymon symbols lib.rs
etymon callers add
etymon impact add
etymon map HEAD --json > map.json
etymon map HEAD --html map.html
xdg-open map.html
```

`symbols` reads one file. `callers` and `impact` read the graph at a revision.
`map` exports the whole graph; `--html` writes a self-contained page with search,
filters and a details panel.

## Verify the repository

```sh
etymon fsck
```

`fsck` verifies every object, ref and change, and reports unreachable objects.
An unreachable object is not corruption: it is an object that no ref, reflog,
ready branch, change, workspace or epoch reaches. `etymon gc --dry-run` shows
what a collection would remove.

## Where to go next

- [Everyday workflow](Everyday-workflow) for branches, review and
  integration.
- [Objects and identity](Objects-and-identity) for the model behind the
  identifiers.
- [Read the code map](Read-the-code-map) for the graph format.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
