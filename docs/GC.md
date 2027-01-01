# Collection

`etymon gc` removes objects no root reaches. `etymon gc --dry-run` computes the
same plan and reports it without touching the object store.

## Roots

The collector keeps everything reachable from:

- every ref in the log, including tags;
- `HEAD`, symbolic or detached;
- both the old and the new value of every reflog entry;
- every commit named in `.etymon/ready`, and the current tip of a ready branch
  that moved after approval;
- every change base and sealed commit in the log;
- every workspace base commit and every blob in a workspace overlay;
- every object named by an entry still queued in the offline outbox;
- every root recorded in an active GC epoch. The leader epoch in the log is not
  a GC root; a collection epoch is a separate, durable root snapshot.

A commit reaches its tree and parents, a tree reaches its entries except
gitlinks, and a tag reaches its target. A gitlink target lives in the child
repository under `.etymon/submodules`, not in the parent object store. A missing
root or a missing child is an error. Collection never treats an unreadable root
as a reason to drop more objects.

## Epochs

A collection epoch is a durable snapshot of the roots that must survive. It is
stored without a new object type or log operation:

- the epoch ref is `refs/etymon/gc/<32-hex-id>`;
- it points to a commit with one file, `roots`, containing a blob;
- the blob is a header block (`roots: 1`, `epoch`, `created`) followed by one
  object id per line, in sorted order;
- the commit and its tree make the root-set blob itself reachable, so the epoch
  is an ordinary object graph.

`etymon gc epoch open` takes the shared collection guard, snapshots the
repository roots, writes the root-set blob, tree and commit, and appends the
ref update that activates the epoch. It deliberately does not copy another
epoch's extra roots: active epochs are a union, so closing an old epoch releases
what only that epoch pinned. It prints the epoch id, its commit and the number
of roots.

`etymon gc epoch list` lists active epochs with their commit and root count.
`etymon gc epoch close <id>` appends a `ref.updated` that removes the epoch ref.
The update carries the old value, so a stale close is refused. Closing an epoch
stops it from pinning its extra roots, but the epoch commit itself remains
reachable from the reflog until the log is compacted.

An active epoch's roots are added to the collection roots. A malformed epoch,
an epoch whose ref id does not match its blob, or a missing epoch root is an
error; collection never guesses. `etymon gc` reports the number of active epochs
before its plan.

## Bundled objects

An object stored inside a bundle (`docs/FORMAT.md`, "Bundled objects") cannot be
removed on its own: the file is shared with its neighbours, and rewriting a
bundle to drop one entry costs a full rewrite of it. `ObjectDb::remove` therefore
reports a bundled object as not removed, and a bundle whose objects are all
unreachable is dropped as a whole — that is what `repack --bundle --prune` does
after the rewrite. A store that has been repacked once keeps its objects in a
handful of files and stops paying a collection pass per object.

## Writer guard

Collection takes the collection guard (`.etymon/gc.lock`) exclusively and the
log writer lock. Writers hold the collection guard shared while they build
objects and append the entry that names them. A daemon holds the log writer for
its lifetime, so collection refuses to run while a daemon is serving the
repository; stop it with `etymon daemon --stop` first. A dry run takes the same
guards, because a plan computed against a moving log is not a plan.

If another writer already holds the log, `etymon gc` stops with `another writer
holds the log`. It does not wait and it does not collect.

## Output

A dry run prints one `would remove <oid>` line per unreachable object and a
summary. A real collection prints `removed <oid>` for each object it removed.
The reachable count is the same in both cases for the same repository state.

`--recursive` collects each child repository under `.etymon/submodules` in turn,
after the parent, and prints one summary per repository. With `--json`, the
envelope carries a `repositories` array with one entry per repository and sums
the counters at the top level.

`etymon fsck` uses the same root set for its dangling-object report, so an object
that survives collection is not reported as dangling. It also ignores gitlink
entries when it walks trees, because their targets are not parent objects.
