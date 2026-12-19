<!-- etymon-source: guides/backup-restore.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

A backup is a verified copy of the durable state of one repository, including
its checked-out submodule child repositories:

- `repo`, `HEAD`, `ready` and the Git bridge sidecar;
- `objects/`, `dicts/`, `log/` and `outbox/`;
- `.etymon/submodules`, one child repository per checked-out submodule.

Workspaces, caches, sockets and lock files are excluded: they are rebuildable,
process-local or transient. The backup holds one repository tree, not a
collection of unrelated repositories.

## Back up

```sh
etymon backup /backups/etymon-2026-12-05
etymon backup --stop-daemon /backups/etymon-point-in-time
```

`backup` refuses a non-empty target. It takes the collection guard shared, so a
concurrent `etymon gc` cannot remove an object while it is copied. Each file goes
through a BLAKE3 hasher and the `manifest` is written last.

The order is references, outbox, log, objects, dictionaries, then child
repositories. A live writer can add entries the backup does not see, but cannot
make a copied entry name a missing object. A live backup is therefore a valid prefix, not a snapshot of one instant.

`--stop-daemon` stops the local daemon first, which gives a strict point-in-time
backup. The daemon stays stopped; start it again when the backup is done.

## Manifest

```text
etymon-backup: 1
created: 1795000000
entries: 42
bytes: 1234567
digest: <BLAKE3 of the body>

<file BLAKE3> <length> <path>
...
```

`digest` covers the body, not the header. A restore verifies the manifest digest,
every file digest and length, the entry count and the byte count.

## Restore

```sh
mkdir /restored
etymon restore-backup /backups/etymon-2026-12-05 /restored
```

The target's `.etymon` must be absent or empty. Restore verifies everything before
it creates `.etymon`; a tampered backup fails without leaving a restored
repository.

After the files are in place, restore runs `fsck` on the restored parent and
reports `fsck clean`. Run `etymon fsck --recursive` when child repositories need
the same check. Use `--no-verify` only when the caller will verify later; a failed
fsck is reported as a failed restore, though the restored `.etymon` is kept for
inspection.

## What is not in the backup

- workspaces and their overlays;
- `.etymon/index` and per-workspace `stats`;
- sockets and lock files;
- the `store-bytes` counter and its lock.

The counter and lock are caches, not durable state: they are rebuilt on the next
write when absent. A restore is a point in time, not a replacement for the
operation log. An agent must recreate its workspaces from the restored repository.

## A safe routine

```sh
# Nightly, with a quiescent daemon
etymon backup --stop-daemon /backups/etymon-$(date +%F)

# Verify the copy in a scratch directory
rm -rf /tmp/etymon-restore
etymon restore-backup /backups/etymon-$(date +%F) /tmp/etymon-restore
cd /tmp/etymon-restore
etymon fsck
```

## Live backup versus stopped backup

| Mode | Consistency | Daemon |
| --- | --- | --- |
| `backup TARGET` | valid prefix; a concurrent writer may add entries the backup misses | stays running |
| `backup --stop-daemon TARGET` | point in time | stopped before the copy; start it again afterwards |

Use the live mode when the backup window matters more than exact point-in-time
consistency. Use `--stop-daemon` before a release, a migration or any operation
where "the state at this instant" is the requirement.

## Failure modes

**The target is not empty.** `backup` and `restore-backup` refuse rather than merge.

**The manifest does not verify.** The backup is corrupt or was modified. Restore
creates nothing.

**`fsck` fails after restore.** The files are in place and kept for inspection.
The backup verified, so the failure is a repository bug; keep the restored
directory and the manifest.

**A workspace is missing.** Workspaces are intentionally not backed up. Recreate
them with `etymon checkout` from the restored refs.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
