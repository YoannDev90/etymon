<!-- etymon-source: guides/gc-repack.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon gc` removes objects no root reaches. `etymon gc --dry-run` computes the
same plan and reports it without touching the object store.

## Roots

The collector keeps everything reachable from:

- every ref in the log, including tags;
- `HEAD`, symbolic or detached;
- both the old and new value of every reflog entry;
- every commit named in `.etymon/ready`, and the current tip of a ready branch
  that moved after approval;
- every change base and sealed commit in the log;
- every workspace base commit and every blob in a workspace overlay;
- every object named by an entry still queued in the offline outbox;
- every root recorded in an active GC epoch.

A commit reaches its tree and parents, a tree reaches its entries except
gitlinks, and a tag reaches its target. A gitlink target lives in the child
repository under `.etymon/submodules`, not in the parent store. A missing root
or child is an error. Collection never treats an unreadable root as a reason to
drop more objects.

## Plan first

```sh
etymon gc --dry-run
etymon gc --dry-run --limit 50
etymon gc --dry-run --json
```

A dry run prints one `would remove <oid>` line per unreachable object and a
summary. It takes the same guards as a real run, because a plan computed against a
moving log is not a plan.

## Collect

```sh
etymon daemon --stop       # collection refuses while a daemon serves the repository
etymon gc
etymon gc --limit 100
etymon gc --json
etymon gc --recursive
```

`--recursive` collects each child repository under `.etymon/submodules` after
the parent; `--json` adds a `repositories` array with one summary per repository.

Collection takes the collection guard (`.etymon/gc.lock`) exclusively and the log
writer lock. Writers hold the collection guard shared while they build objects and
append the entry that names them. If another writer holds the log, `etymon gc`
stops with `another writer holds the log`; it does not wait.

## Epochs

A collection epoch is a durable snapshot of roots that must survive:

```sh
etymon gc epoch open
etymon gc epoch list
etymon gc epoch close <id>
```

`epoch open` takes the shared collection guard, snapshots the repository roots,
writes the root-set blob, tree and commit, and appends the ref update that
activates the epoch. It prints the epoch id, its commit and the number of roots.

The epoch ref is:

```text
refs/etymon/gc/<32-hex-id>
```

It points to a commit with one file, `roots`, containing a header block
(`roots: 1`, `epoch`, `created`) and one object id per line in sorted order. The
commit and tree make the root-set blob reachable, so the epoch is an ordinary
object graph.

`epoch close <id>` appends a `ref.updated` that removes the epoch ref. The update
carries the old value, so a stale close is refused. Closing stops the epoch from
pinning its extra roots, but the epoch commit remains reachable from the reflog
until the log is compacted.

An active epoch's roots are added to the collection roots. A malformed epoch, an
epoch whose ref id does not match its blob, or a missing epoch root is an error;
collection never guesses. `etymon gc` reports the number of active epochs before
its plan.

## Repack

`etymon repack` recompresses every object with the current format and dictionary.

```sh
etymon repack --dry-run
etymon repack --progress
etymon repack --prune
```

`--dry-run` reports what would be rewritten without changing any object.
`--progress` prints progress to stderr. `--prune` runs the same reachability sweep
as `gc` after rewriting, which is how chunks left behind by a format or chunking
change are collected.

## Dictionary

Format 3 can compress with a zstd dictionary stored in `.etymon/dicts/`.

```sh
etymon dictionary --train
etymon dictionary --train --size 32768 --apply
etymon dictionary --apply
etymon dictionary --prune
```

`--train` samples existing objects at a deterministic stride, writes one new
dictionary and points `current` at it. `--apply` runs `repack` in the same
command, which is the useful order: a dictionary trained from an existing store
only helps after those objects are rewritten. `--prune` removes dictionary files
that no object frame names and that are not current.

The encoder tries the frame both with and without the current dictionary and keeps
the smaller one, so a dictionary never makes an object file larger. A frame whose
dictionary id is unavailable is an error, not a guess. A format-2 repository does
not load dictionaries.

## Recommended maintenance

```sh
# Monthly, with no daemon
etymon daemon --stop
etymon gc --dry-run
etymon gc
etymon repack --progress
etymon fsck
```

`fsck` uses the same root set as the collector, so an object that survives
collection is not reported as dangling.

## Safety rules

- Never run `gc` while a daemon is serving the repository.
- Keep an active epoch for any object that must survive but is not reachable from
  a ref, a reflog, a change, a workspace or the outbox.
- Use `--dry-run` first on an unfamiliar repository.
- A backup is not a collection root. Back up before a large collection if the
  repository has no other copy.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
