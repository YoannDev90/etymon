<!-- etymon-source: guides/daemon.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

Objects are content-addressed and immutable, so any process may write them. The
log is the only shared mutable state, and the daemon exists to give it exactly one
writer.

The daemon is optional. Without it, a client appends to the log itself, which is
what one agent needs. With it, sequences are assigned in one place, and a ref that
someone holds a lease on cannot be advanced by anyone else.

## Start and stop

```sh
etymon daemon
etyemond [path]          # same thing, separate binary
etymon daemon --stop
```

`etymon daemon` serves the current repository. `etyemond [path]` serves the
repository at `path` (or the current one). The socket is:

```text
<repo>/.etymon/etyemond.sock
```

The socket is removed when the daemon stops cleanly. If a daemon is killed, the
leftover file makes the client fall back to a local append with a warning,
because nothing is listening and so nothing is coordinating.

A commit starts a daemon when it finds none, so the index exists by default.
`ETYMON_NO_DAEMON` opts out; then nothing writes the index and commits scan.
`ETYMON_DAEMON_IDLE` is how many seconds of silence the daemon allows itself
before it leaves (600 by default; 0 means stay).

## Remote TLS

```sh
etymon daemon --listen 0.0.0.0:7443 \
  --tls-cert server.pem \
  --tls-key server.key
```

The same protocol is served over TLS. There are no Unix peer credentials on that
transport, so every request must carry a bearer token and `ETYMON_AUTH_SECRET` is
required. The daemon never trusts a client-supplied actor: it records the
principal the kernel or the token names. For Raft peer TLS, `ETYMON_RAFT_MTLS`
also requires a peer certificate signed by `ETYMON_RAFT_TLS_CA`.

## Tokens

```sh
ETYMON_AUTH_SECRET=... etymon token --principal agent-7 --scope append --ttl 600
```

A token is short-lived and names a principal and one or more scopes. The same
policy is enforced at append and on PUT from the same source. A token cannot be
used to advance a ref or stop the daemon unless it has the matching scope.

## Leases

A lease is a promise, not a lock. It says who may advance a name for a while, and
it expires on its own, so a client that dies cannot wedge the repository.

```sh
etymon lease acquire main --ttl 60 --holder agent-7
etymon lease list
etymon lease release <token>
```

- Acquiring a name another holder holds is refused.
- Acquiring a name you already hold returns the same token and extends it.
- An append touching a leased ref is refused unless it carries the token.
- A lease expires after its TTL; no cleanup process is needed.

## Path claims

Claims are advisory path prefixes. They never block a write; they are checked
when a change is integrated, and an overlap becomes a conflict object.

```sh
etymon claim take src/parser --ttl 120 --holder agent-7
etymon claim list
etymon claim release <token>
```

A claim is a hint to other agents, not a mutex. A merge that finds overlapping
claims reports the conflict instead of silently choosing a side.

## Watching the tree

`etyemond` watches the working tree with inotify and answers:

- `Watching` — its start time and version;
- `Dirty` — paths touched after a version.

The index records the pair it was built under. When the pair no longer matches
(restarted daemon, overflowed watcher, no daemon), the commit scans instead. Both
paths must produce the same tree, which is what the tests compare.

Workspaces are watched on request: `Watching` and `Dirty` carry the tree root in
the frame body, empty meaning the repository's own directory. `Watches` keeps up
to 64 trees, least recently asked dropped first.

A workspace's stamps and marker live in `.etymon/workspaces/<id>/stats` and are
written by the client, because that file has one writer by construction. Only the
shared `.etymon/index` is the daemon's.

## The index is the daemon's

The daemon owns `.etymon/index`. Clients send stamps with `Record`, and only the
daemon writes the file, because only it can attest the watcher marker the stamps
were taken under. A commit therefore starts a daemon when it finds none.

## Framing and limits

One request per connection. A frame is a decimal length, a newline, then exactly
that many bytes:

```text
<length>\n<payload>
```

`ETYMON_MAX_FRAME_BYTES` caps one frame before it is allocated; the default is
16 MiB. The daemon reads one frame per connection and answers it before accepting
the next connection, so this is also the per-connection memory bound. The remote
client reads the same variable for the answer frame.

`ETYMON_RATE_LIMIT` caps requests per second per principal in fixed one-second
windows. `0` or unset means unlimited. The check runs after authentication and
before dispatch, so an over-limit caller receives `rate limit exceeded` without
touching the log or leases. An invalid value stops the daemon.

## Probes

After authentication:

| Probe | Answer |
| --- | --- |
| `ping` | `pong` |
| `leader` | current Raft leader id |
| `epoch` | current lease epoch |

These three are the observability surface of v1, with stderr diagnostics and the
versioned JSON output of commands. There is no metrics exporter or trace
collector.

## What the daemon does not do

It does not compute commits, trees or merges. Clients do that locally, because
those are pure functions of the object database, and pushing them through one
process would make the daemon a bottleneck for no gain.

## A multi-agent setup

```sh
# One daemon for the repository
etymon daemon

# Each agent takes a lease before moving a branch
etymon lease acquire feature/a --ttl 300 --holder agent-a

# Each agent works in its own workspace
etymon checkout feature/a ../work-a
etymon workspace exec <id> -- cargo test

# Commit and release
etymon commit -m "Agent A change"
etymon lease release <token>
```

`ETYMON_AGENT` names the agent in workspace limits and stamps.
`ETYMON_WORKSPACE_MAX` bounds active workspaces per agent (64 by default).

## Troubleshooting

**`etymon: not a repository`.** The daemon and the client discover `.etymon/repo`
from the current directory. Run from inside the repository or one of its
workspaces.

**A stale socket.** The client falls back to a local append with a warning. Stop
the old process, remove the socket if no process owns it, and start the daemon
again.

**The daemon leaves after ten minutes.** Set `ETYMON_DAEMON_IDLE=0` to keep it,
or `ETYMON_DAEMON_IDLE=<seconds>` for a different idle timeout.

**A remote request is refused.** Check `ETYMON_AUTH_SECRET`, the token's
principal and scopes, and the TLS certificate and key.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
