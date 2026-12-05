<!-- etymon-source: concepts/log.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The operation log is the only shared mutable state in a repository. Objects are
immutable and content-addressed, so any process may write them. Refs are not a
separate database: they are a projection of the log.

## What goes in the log

The log carries only what must survive a crash and be agreed:

- `change.created`
- `change.sealed`
- `ref.updated`
- collection epochs

Leases, workspaces and object writes stay out. A lease is ephemeral and fenced by
the leader epoch. A workspace is a local value. An object is already addressed by
its content.

## Entries

An entry is a header block followed by a body:

```text
version: 3
sequence: 42
actor: uid:1000
timestamp: 1795000000
change.created: <uuid> <base-oid> <branch>
change.sealed: <uuid> <tree-oid>
ref.updated: refs/heads/main <old-oid> <new-oid>

<optional body>
```

Unknown operations are rejected, not skipped. A reader never silently ignores
state it does not understand.

## Atomic batches

A commit is one entry carrying `change.created`, `change.sealed` and
`ref.updated` together. Either every operation takes effect or the state is left
untouched. That is what makes a commit and the ref move that publishes it
impossible to disagree.

Ref moves are compare-and-swap: an update whose old value does not match the
current one is rejected. Concurrent integration is safe without a lock.

## Segments and crash safety

Segments are frames of:

```text
varint length || payload || 8-byte BLAKE3 checksum
```

On open, a torn tail is truncated at the last good frame. A crash costs at most
the entry being written. A reader only truncates when it can take the segment
lock itself.

## One writer

`etyemond` holds the segment lock for its lifetime. Clients that find no daemon
take the lock per append (`append_exclusive`). This gives the common case one
writer and the no-daemon case a safe fallback.

`etymon commit --offline` writes to the outbox instead of appending. `etymon sync`
sends the queued entries through a daemon.

## Snapshots

`etymon snapshot` writes a durable snapshot of the log state and compacts the
operation log. A snapshot is itself content-addressed; the log can be replayed
from it. `fsck` verifies that the projection and the entries agree.

## Refs are a projection

`refs/heads/main`, `refs/tags/v0.3.0` and `HEAD` are computed by replaying the
log. `etymon reflog` shows the same history newest first. Nothing writes a ref
file independently of an entry.

## Inspecting the log

```sh
etymon log --limit 20
etymon log --json
etymon reflog main
etymon snapshot
```

`log` walks commits from `HEAD`; `reflog` walks ref moves. They answer different
questions: "what is the history?" and "how did this name get here?".

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
