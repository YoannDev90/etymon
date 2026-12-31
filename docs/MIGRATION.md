# Migrating from Git

`etymon git import` and `etymon git export` translate between the two object
models in both directions, and `docs/GIT.md` has the exact fidelity. This page is
the journey: run etymon on a checkout you already have, keep working, and get
back out if you want to.

## Try it beside Git

`etymon init` in a checkout writes `.etymon` next to `.git` and touches nothing
else. The scan skips `.git` at any depth, so the Git database never becomes
repository content.

```sh
cd path/to/checkout
etymon init
etymon config user.name "Your Name"
etymon config user.email you@example.com
etymon git import .git
etymon status
```

`import` reports what it translated — `import 2 blobs, 2 trees, 2 commits, 0
tags, 2 refs, 0 submodules` — and `status` should print `clean`, because the
working tree already matches the tip it just imported. `etymon log --oneline`
and `etymon branch` now answer from the Etymon store.

Lightweight tags arrive as refs and annotated tags as tag objects; `etymon tag`
lists them. The import is resumable: objects are content-addressed, so rerunning
it after a crash continues instead of starting over.

## Work in Etymon

Commits, branches, workspaces, `review`, `map`, `api-diff` and the rest work on
the imported history as if it had been written by etymon. The first commit made
here has no Git identifier yet; `export` assigns one when you publish.

```sh
etymon commit -m "add b"
etymon log --oneline
etymon fsck
```

`fsck` is the integrity command: it re-encodes every reachable object and names
the first one that does not survive, which is the check to run after an import of
something large.

## Publish back to Git

`export` writes a Git repository into a directory that is absent or empty, then
you push from there. The exported `.git` has refs but no checked-out files, so
materialise the worktree before you look at it.

```sh
etymon git export ../publish --pack
cd ../publish
git reset --hard
git fsck --strict
git push origin main
```

`--pack` writes a PACK v2 with its index instead of loose objects. Either way the
result is a normal Git repository: `git fsck --strict` accepts it, and
`git verify-pack -v .git/objects/pack/*.idx` lists what went in. A commit that
was imported and then exported again keeps its Git identifier, so a repository
that only passes through etymon does not rewrite history.

## Take Git changes in later

Fetch in the Git checkout, then import again. A second import updates the refs
that moved and deletes the ones recorded in `.etymon/git` that disappeared:

```sh
git -C path/to/checkout pull --ff-only
etymon daemon --stop
etymon git import path/to/checkout/.git
```

`import` takes the log writer lock for the whole translation, and a running
`etyemond` holds it for its lifetime, so stop the daemon first; the next commit
starts one again. Without a daemon the import is refused with `another writer
holds the log`, which names the problem rather than waiting.

Objects already translated are translated again into the same content-addressed
identifiers, so nothing is duplicated and a rerun after a crash is safe. Import
never writes a commit into the log directly; it appends one `ref.updated` entry.

## Pick one direction per branch

Import and export are translations, not a merge. If a branch moves in both
places, one side loses: import replaces the ref with the Git tip, and export
replaces the Git ref with the Etymon tip. Choose the direction for each branch and
keep it, and do not commit in both between two imports.

The practical split that works:

- Git stays the publishing surface GitHub reads; etymon is where the work happens
  and `export` is the last step before a push;
- or Git stays the source of truth for branches other people push to, and etymon
  is a read side for `map`, `api-diff`, `review` and `conflicts` over history it
  imported.

## What does not translate

From `docs/GIT.md`, the limits worth knowing before a migration:

- grafts and `replace` refs are not read;
- LFS pointers expand from the local `.git/lfs/objects` cache with `--lfs`;
  fetching from a remote LFS server is not part of the bridge;
- a gitlink created by etymon itself has no raw Git identifier and is refused on
  export, while an imported one round-trips exactly;
- a checked-out submodule is imported as a child repository under
  `.etymon/submodules/`; exporting into a bare target reports submodules as
  skipped;
- commit and tag headers outside Etymon's model are kept in `extra` and written
  back after the standard headers, which is exact for Git's canonical order.

## Roll back to Git

Nothing in `.git` was modified, so rolling back is removing what etymon added:

```sh
etymon git export ../final --pack   # optional: publish the work done in etymon
rm -rf .etymon .etyignore
```

The checkout is a plain Git repository again. Export first if you committed in
etymon, because `.etymon` is where those commits live.
