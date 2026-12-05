<!-- etymon-source: reference/environment.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

Environment variables are read once at the start of a command or a daemon. An
invalid numeric value stops the process rather than being ignored; that is
deliberate, because a typo in a limit should not silently remove the limit.

## Identity

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_NAME` | system user name | author and committer name |
| `ETYMON_EMAIL` | `<name>@localhost` | author and committer email |
| `ETYMON_AGENT` | `ETYMON_HOLDER`, then `local` | agent name for workspaces and stamps |
| `ETYMON_HOLDER` | `pid-<pid>` | fallback holder name for leases and workspaces |

```sh
export ETYMON_NAME="Ada Lovelace"
export ETYMON_EMAIL="ada@example.com"
etymon commit -m "Add the first program"
```

## Workspaces

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_WORKSPACE_BACKEND` | `copy` | default backend for `checkout` |
| `ETYMON_WORKSPACE_MAX` | `64` | active workspaces per agent |
| `ETYMON_WORKSPACE_TTL` | `604800` (7 days) | seconds before an unused workspace is stale; `0` disables |
| `ETYMON_MATERIALIZE` | auto | force `reflink`, `copy_file_range` or `copy` |
| `ETYMON_WORKSPACE` | set by `workspace exec` | workspace root seen by the child |
| `ETYMON_BASE` | set by `workspace exec` | base commit seen by the child |
| `ETYMON_BRANCH` | set by `workspace exec` | branch seen by the child |

`ETYMON_WORKSPACE_BACKEND` accepts `copy`, `overlayfs`, `overlay` and `btrfs`.
The two mount backends are opt-in and never selected implicitly.

## Daemon

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_NO_DAEMON` | unset | do not start a daemon for a commit |
| `ETYMON_DAEMON_IDLE` | `600` | seconds of silence before the daemon leaves; `0` stays |
| `ETYMON_MAX_FRAME_BYTES` | `16777216` (16 MiB) | cap for one control-protocol frame |
| `ETYMON_RATE_LIMIT` | `0` (unlimited) | control requests per second per principal |

```sh
ETYMON_NO_DAEMON=1 etymon commit -m "Scan, do not start a daemon"
ETYMON_DAEMON_IDLE=0 etymon daemon
```

## Authentication

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_AUTH_SECRET` | unset | key for `etymon token` and bearer-token checks |
| `ETYMON_TOKEN` | unset | token for the CAS client |
| `ETYMON_LEASE` | unset | lease token for a commit to a leased ref |
| `ETYMON_CLAIM` | unset | claim token for an integration |

Without `ETYMON_AUTH_SECRET`, the local same-uid path still works and the object
plane is open. A secret is required for `etymon daemon --listen` and for
`etymon cas serve` to accept tokens.

## Object plane

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_CAS_RATE_LIMIT` | `0` (unlimited) | CAS requests per second per principal |

## Limits and quotas

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_MAX_OBJECT_BYTES` | `1073741824` (1 GiB) | maximum payload bytes for one object |
| `ETYMON_MAX_STORE_BYTES` | unlimited | maximum stored bytes in the object store |
| `ETYMON_MAX_LOG_ENTRY_BYTES` | `16777216` (16 MiB) | maximum encoded bytes for one log entry |

A write that would exceed a limit is refused before the bytes are written. The
store counter is a cache next to the object directory; it is rebuilt on the next
write when absent.

## Offline

| Variable | Default | Meaning |
| --- | --- | --- |
| `ETYMON_OFFLINE` | unset | queue commits in the outbox instead of appending |

Presence is enough; the value is ignored.

```sh
ETYMON_OFFLINE=1 etymon commit -m "Queue while the daemon is down"
etymon sync
```

## Cluster (Raft)

The daemon can run as a Raft node. These variables configure it:

| Variable | Meaning |
| --- | --- |
| `ETYMON_RAFT_NODE_ID` | node identifier |
| `ETYMON_RAFT_LISTEN` | Raft listen address |
| `ETYMON_RAFT_PEERS` | peer list |
| `ETYMON_RAFT_BOOTSTRAP` | bootstrap the cluster |
| `ETYMON_RAFT_SECRET` | shared secret for Raft messages |
| `ETYMON_RAFT_TLS_CERT` | Raft TLS certificate |
| `ETYMON_RAFT_TLS_KEY` | Raft TLS key |
| `ETYMON_RAFT_TLS_CA` | Raft TLS CA |
| `ETYMON_RAFT_SNAPSHOT_ENTRIES` | entries between snapshots |

Cluster configuration is for a deployment that needs replication; a single
daemon does not need any of these.

## Testing and tuning

| Variable | Meaning |
| --- | --- |
| `ETYMON_TEST_BTRFS` | run the btrfs backend tests when a btrfs volume is available |
| `ETYMON_CHUNK_MIN` | chunk minimum, only with the `chunk-params` feature |
| `ETYMON_CHUNK_AVG` | chunk target, only with the `chunk-params` feature |
| `ETYMON_CHUNK_MAX` | chunk maximum, only with the `chunk-params` feature |

The chunk parameters are a measurement hook. Production uses the fixed FastCDC
parameters: 64 KiB minimum, 256 KiB target, 1 MiB maximum.

## Precedence

1. A command-line flag.
2. The environment variable.
3. The built-in default.

`ETYMON_OFFLINE` and `--offline` are equivalent. `ETYMON_WORKSPACE_BACKEND` is
overridden by `--backend`. A holder passed with `--holder` overrides
`ETYMON_HOLDER`.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
