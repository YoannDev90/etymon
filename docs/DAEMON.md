# etymon daemon

Objects are content addressed and immutable, so any process may write them. The
log is the only shared mutable state, and the daemon exists to give it exactly one
writer.

The daemon is optional. Without it, a client appends to the log itself, which is
what one agent needs. With it, sequences are assigned in one place, and a ref that
someone holds a lease on cannot be advanced by anyone else.

## Socket

```
<repo>/.etymon/etyemond.sock
```

`etymon daemon` serves the current repository. `etyemond [path]` is the same
thing as a separate binary. `etyemond --repos <dir>` serves every repository
directly under `<dir>` (and `<dir>` itself when it is one) in a single process,
one thread and one socket per repository. The repositories stay isolated: each
has its own log, Raft node and idle timer, and one repository going idle or
stopping removes only its own socket and leaves the others serving. A repository
that cannot be opened is reported and skipped rather than stopping the process.
The socket is removed when the daemon stops cleanly;
if a daemon is killed, the leftover file makes the client fall back to a local
append with a warning, because nothing is listening and so nothing is
coordinating.

`etymon daemon --listen <host:port> --tls-cert <pem> --tls-key <pem>` serves the
same protocol over TLS for remote clients. There are no Unix peer credentials on
that transport, so every request must carry a bearer token and
`ETYMON_AUTH_SECRET` is required. The daemon never trusts a client-supplied
actor: it records the principal the kernel or the token names.

## Framing

One request per connection. A frame is a decimal length, a newline, then exactly
that many bytes. Both directions use the same shape.

```
<length>\n<payload>
```

Payloads are a header block followed by a body, the same shape the repository uses
for its own files.

## Requests

| Request   | Fields                          | Answer                  |
| --------- | ------------------------------- | ----------------------- |
| `ping`    |                                 | `pong`                  |
| `append`  | `token` (optional), body = entry | `appended`              |
| `acquire` | `name`, `holder`, `ttl`         | `granted` + `token`     |
| `renew`   | `token`, `ttl`                  | `renewed`               |
| `release` | `token`                         | `released`              |
| `holders` |                                 | `holders`               |
| `claim`   | `prefix`, `holder`, `ttl`       | `claimed` + `token`     |
| `releaseclaim` | `token`                    | `claim-released`        |
| `claims`  |                                 | `claims`                |
| `advance` | `epoch`                         | `advanced`              |
| `epoch`   |                                 | `epoch`                 |
| `record`  | `stamps`, `watcher`             | `recorded`              |
| `watching`| `root`                          | `watching`              |
| `dirty`   | `since`, `root`                 | `dirty`                 |
| `shutdown`|                                 | `bye`                   |
| `authenticated` | `token`, body = another request | the inner request's answer |

Every request and response carries `protocol: 1`. A peer that speaks another
version is refused rather than guessed at. `authenticated` is a wrapper, not a
second protocol: a remote client wraps the request it wants to make, and the
daemon authorizes the inner request with the token's principal.

The daemon assigns the sequence number of an appended entry. A client does not
have to know it, and cannot get it wrong.

## Leases

A lease is a promise, not a lock. It says who may advance a name for a while, and
it expires on its own, so a client that dies cannot wedge the repository.

- Acquiring a name that another holder holds is refused.
- Acquiring a name you already hold returns the same token and extends it.
- An `append` touching a leased ref is refused unless it carries the token.

A client presents the token with `ETYMON_LEASE`. Without it, a commit to a leased
branch fails with `refs/heads/main is leased`, which is the point: two agents
should not discover their collision after the fact.

### Lease semantics in v1

- A TTL is clamped to `1..=86400` seconds. Acquiring a name you already hold
  returns the same token and extends it; renewing resets the expiry from the
  daemon's current monotonic instant.
- A connection carries one request. There is no persistent session: a dead agent
  is detected by the connection closing and by its lease expiring, not by a
  server-side heartbeat.
- TTLs are evaluated with the daemon's monotonic `Instant`. Wall-clock time is
  only the timestamp written to the log, never the expiry source.
- The leader epoch fences tokens. Advancing the epoch clears every lease and
  claim, and a token from the previous term is refused even if its TTL has not
  elapsed. `etymon raft epoch` prints the epoch; `etymon raft epoch --advance N`
  moves it, is an `admin` request, and refuses an epoch that is not greater than
  the current one.
- Attribution is the authenticated principal. The daemon records that principal
  in the log; it never trusts a client-supplied actor or holder.
- v1 has no automatic renewal loop. A client that needs a longer lease must renew
  before the TTL and retry with bounded backoff when renewal fails.
- A claim covers a path prefix and overlaps another claim only at a path-component
  boundary. An overlapping claim is refused; releasing a claim is explicit.
- A client running inside a workspace records the lease and claim tokens in that
  workspace. `etymon workspace remove` releases them before deleting the state, so
  an abandoned workspace does not leave a lease or claim behind.

### Partition, clock skew and leader change

A single-node deployment has no quorum, so a partition is simply a client that
cannot reach the daemon. With `ETYMON_RAFT_PEERS`, the cluster has a quorum and
the leader epoch follows the term. The rules below hold in both cases and are
the contract the replicated log preserves.

- A client that loses the connection treats the lease as unproven. It retries
  with exponential backoff from 50 ms to 5 s, re-acquires instead of renewing
  blindly, and never appends without a fresh token. The daemon is not asked to
  keep a session alive for it.
- TTLs are evaluated only by the daemon, with its monotonic `Instant`. Wall-clock
  time is the log timestamp, never an expiry source. Followers do not expire
  tokens on their own; a client's clock skew cannot extend or shorten a lease.
- A leader change advances the leader epoch. Every lease and claim from the old
  term is dropped, and an old token is rejected even if its TTL has not elapsed.
  `holders` and `claims` report only the new term, so an old token is never
  listed after failover.
- A dead agent is detected by connection close and by TTL expiry. Nothing waits
  for a heartbeat, so a dead holder cannot block another writer past its TTL.
- A claim overlaps another only at a path-component boundary. An overlap produces
  a deterministic conflict object (held prefix, holder, requested prefix) and
  never blocks a write; integration decides what to do with it.
- Attribution follows the authenticated principal. A lease, claim or change
  created before a failover keeps that principal; the new leader never adopts a
  client-supplied actor.

## Authentication and scopes

Local clients are authenticated by `SO_PEERCRED`: the daemon accepts only the uid
it runs under, and that uid holds `read`, `append` and `admin` without any
configuration. A process running as another uid is refused before the request is
parsed.

Remote clients present a short-lived bearer token, issued with
`etymon token --principal <id> --scope <scope> --ttl <seconds>` from
`ETYMON_AUTH_SECRET`. The daemon reads the same secret. Tokens are authenticated
header blocks with a keyed BLAKE3 MAC; they expire, and a token bound to a uid is
only accepted from that uid.

| scope | allows |
| --- | --- |
| `read` | `holders`, `claims`, `epoch`, `watching`, `dirty`, and object `GET`/`HEAD` |
| `append` | `append`, lease and claim mutation, and object `PUT`/`PATCH`/`POST` |
| `admin` | `advance`, `shutdown`, `record`, and everything `append` allows |

An authorization failure is always the same `not authorized` answer. It does not
say whether a ref, lease or object exists.

`ETYMON_TOKEN` carries a token to the object-plane client; `ETYMON_AUTH_SECRET`
must be set for the daemon and the object plane to accept tokens at all. Without
it, the local same-uid path still works.

## Request frame limit

`ETYMON_MAX_FRAME_BYTES` caps one control-protocol frame, before it is allocated;
the default is 16 MiB. The daemon reads one frame per connection and answers it
before accepting the next connection, so this is also the per-connection memory
bound. The remote client reads the same variable for the answer frame, so a
daemon configured with a larger limit and a client left at the default still
agree on the smaller one. An invalid value stops the daemon or the client.

## Request rate limit

`ETYMON_RATE_LIMIT` caps requests per second per principal. The count is a fixed
one-second window; `0` or an unset variable means unlimited. The limit applies
after authentication and before the request is dispatched, so an over-limit
caller receives `rate limit exceeded` without touching the log or leases. An
invalid value stops the daemon rather than being ignored.

## Raft peer TLS

`ETYMON_RAFT_TLS_CERT`, `ETYMON_RAFT_TLS_KEY` and `ETYMON_RAFT_TLS_CA` wrap Raft
peer frames in server-authenticated TLS. Setting `ETYMON_RAFT_MTLS` additionally
requires every peer to present a certificate signed by that CA; the same
certificate and key are used as the client identity. The shared secret still
authenticates every frame, so mTLS protects the channel and the secret still
keeps an unrelated client from writing Raft messages. All four variables are
read at startup; a partial TLS configuration or `ETYMON_RAFT_MTLS` without TLS
stops the daemon instead of falling back.

## Cluster membership

`ETYMON_RAFT_PEERS` seeds a cluster, but the membership is no longer fixed after
bootstrap. On the leader:

```sh
etymon raft members
etymon raft add-node 4 10.0.0.4:7400
etymon raft remove-node 4
etymon raft epoch
etymon raft epoch --advance 7
```

`members` lists every node with its address, whether it is a voter (a learner
does not vote) and whether it is the current leader. `add-node` registers the
address as a learner, waits for it to catch up, then promotes it to a voter.
`remove-node` removes a voter or a learner; removing the last voter is refused.
Both commands are `admin` requests and must reach the leader. The same holds for
`etymon raft epoch --advance`, which fences the term: it drops every lease and
claim, so run it on the leader after a failover. The CLI talks to
the local daemon, so run the command on the leader; a follower answers
`not the leader; run this command on node <id>`. The leader must have committed
an entry in its current term before a membership change, which `openraft`
enforces with a clear error.

Peers learn addresses from the committed membership, so a new node only needs the
seed peers in `ETYMON_RAFT_PEERS`; the leader supplies its address to the existing
nodes. A node that is removed stops receiving replication but keeps its local
state until an operator deletes it. A removed node cannot be re-added while its
`raft/` directory still records the old membership; wipe it or use a new id.

## Probes

After authentication, `ping` answers `pong`, `leader` returns the current Raft
leader id and `epoch` returns the lease epoch. These three are the observability
surface of v1, together with stderr diagnostics and the versioned JSON output of
commands. There is no metrics exporter or trace collector; a deployment that needs
one scrapes the process from outside.

## Ownership gate

Before an entry is appended, the daemon judges every `ref.updated` in it whose name
`ETYMON_PROTECTED_REFS` matches — a comma-separated list of globs over full ref
names, `refs/heads/main,refs/heads/master` by default, empty to turn the gate off.
The judgement is `etymon-owners`, the same crate the CLI and `integrate` use, so
the daemon cannot answer differently from the command that produced the entry:
`forbidden` for a commit-shaped move, everything unapproved for a merge, which is
how the integration gate is recognised.

A refused append is an error, not a silent drop, and the branch does not move. A
policy that cannot be read — a parse error, an object the daemon does not have —
refuses the move rather than passing it. A ref that appears (zero oid) and a
deletion are not judged; `docs/OWNERS.md` says why, and what that leaves open.

## What the daemon does not do

It does not compute commits, trees or merges. Clients do that locally, because
those are pure functions of the object database, and pushing them through one
process would turn the daemon into a bottleneck for no gain.
