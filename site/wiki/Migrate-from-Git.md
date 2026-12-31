<!-- etymon-source: guides/migrate-from-git.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon git import` and `etymon git export` translate between the two object
models in both directions. This page is the journey.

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

`import` reports what it translated, and `status` prints `clean`, because the
working tree already matches the tip it imported. The import is resumable:
objects are content-addressed, so rerunning it after a crash is safe.

## Work in Etymon

Commits, branches, workspaces, `review`, `map` and `api-diff` work on the
imported history as if etymon had written it. A commit made here has no Git
identifier yet; `export` assigns one when you publish.

```sh
etymon commit -m "add b"
etymon fsck
```

`fsck` re-encodes every reachable object and names the first one that does not
survive, which is the check to run after importing something large.

## Publish back to Git

`export` writes a Git repository into a directory that is absent or empty, and
you push from there. The exported `.git` has refs but no checked-out files.

```sh
etymon git export ../publish --pack
cd ../publish
git reset --hard
git fsck --strict
git push origin main
```

A commit that was imported and exported again keeps its Git identifier, so a
repository that only passes through etymon does not rewrite history.

## Take Git changes in later

Fetch in the Git checkout, then stop the daemon and import again. Import holds
the log writer lock for the whole translation and `etyemond` holds it for its
lifetime, so the daemon has to stop first; the next commit starts one again.

```sh
git -C path/to/checkout pull --ff-only
etymon daemon --stop
etymon git import path/to/checkout/.git
```

A second import updates the refs that moved and deletes the ones recorded in
`.etymon/git` that disappeared.

## Pick one direction per branch

Import and export are translations, not a merge. If a branch moves in both
places, one side loses, so choose the direction for each branch and keep it.
Git can stay the publishing surface GitHub reads while etymon is where the work
happens, or Git can stay the source of truth while etymon answers `map`,
`api-diff`, `review` and `conflicts` over imported history.

## Roll back to Git

Nothing in `.git` was modified, so rolling back removes what etymon added:

```sh
etymon git export ../final --pack
rm -rf .etymon .etyignore
```

Export first if you committed in etymon: `.etymon` is where those commits live.
`docs/GIT.md` lists the fidelity limits, from grafts to remote LFS fetching.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
