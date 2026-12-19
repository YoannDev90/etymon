# Backup and restore

A backup is a verified copy of the durable state of one repository:

- `repo`, `HEAD`, `ready` and the Git bridge sidecar;
- `objects/`, `dicts/`, `log/` and `outbox/`;
- `submodules/`, including each child repository's durable `.etymon` state.

Workspaces, caches, sockets and lock files are deliberately excluded: they are
rebuildable, process-local or transient. A submodule's child repository is
included as a nested repository, not as parent objects.

## Commands

```sh
etymon backup [--stop-daemon] <directory>
etymon restore-backup [--no-verify] <directory> <target>
```

`backup` refuses a non-empty target and takes the collection guard shared, so a
concurrent `etymon gc` cannot remove an object while it is copied. It copies each
file through a BLAKE3 hasher and writes `manifest` last. The order is references,
outbox, log, objects, dictionaries, then child repositories, so a live writer can
add entries the backup does not see but cannot make a copied entry name a missing
object. A live backup is a valid prefix, not a snapshot of one instant; `--stop-daemon` stops the local
daemon first, which gives a strict point-in-time backup. The daemon stays stopped;
start it again when the backup is done.

```text
etymon-backup: 1
created: <unix seconds>
entries: <count>
bytes: <total>
digest: <BLAKE3 of the body>

<file BLAKE3> <length> <path>
...
```

`restore-backup` verifies the manifest digest, every file digest and length, the
entry count and the byte count before it creates `.etymon`; a tampered backup fails
without leaving a restored repository. Restore into an existing directory only
when its `.etymon` is absent or empty.

`restore-backup` runs `fsck` on the restored parent after the files are in place
and reports `fsck clean`. Run `etymon fsck --recursive` in the restored repository
when the child repositories need the same check. Use `--no-verify` only when the
caller will verify later; a failed fsck is reported as a failed restore, though
the restored `.etymon` is kept for inspection.

The `store-bytes` counter and its lock are caches, not durable state: they are
not in the backup and are rebuilt on the next write when absent.

The backup is not a substitute for the operation log: a restore is a point in
time. It does not include workspaces, so an agent must recreate them from the
restored repository.
