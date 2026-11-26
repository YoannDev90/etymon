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
- every active GC epoch, once epochs are persisted. The leader epoch in the log
  is not a GC root; no GC epoch is persisted yet.

A commit reaches its tree and parents, a tree reaches its entries, and a tag
reaches its target. A missing root or a missing child is an error. Collection
never treats an unreadable root as a reason to drop more objects.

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

`etymon fsck` uses the same root set for its dangling-object report, so an object
that survives collection is not reported as dangling.
