# Backup and restore

A backup is a verified copy of the durable state of one repository:

- `repo`, `HEAD`, `ready` and the Git bridge sidecar;
- `objects/`, `dicts/`, `log/` and `outbox/`.

Workspaces, caches, sockets and lock files are deliberately excluded: they are
rebuildable, process-local or transient. The backup holds one repository, not a
collection of repositories.

## Commands

```sh
etymon backup <directory>
etymon restore <directory> <target>
```

`backup` refuses a non-empty target and takes the collection guard shared, so a
concurrent `etymon gc` cannot remove an object while it is copied. It copies each
file through a BLAKE3 hasher and writes `manifest` last. The order is references,
outbox, log, objects, dictionaries, so a live writer can add entries the backup
does not see but cannot make a copied entry name a missing object. A live backup
is a valid prefix, not a snapshot of one instant; stop the daemon for a strict
point-in-time backup.

```text
etymon-backup: 1
created: <unix seconds>
entries: <count>
bytes: <total>
digest: <BLAKE3 of the body>

<file BLAKE3> <length> <path>
...
```

`restore` verifies the manifest digest, every file digest and length, the entry
count and the byte count before it creates `.etymon`; a tampered backup fails
without leaving a restored repository. Restore into an existing directory only
when its `.etymon` is absent or empty.

After a restore, run:

```sh
etymon fsck
```

The backup is not a substitute for the operation log: a restore is a point in
time. It does not include workspaces, so an agent must recreate them from the
restored repository.
