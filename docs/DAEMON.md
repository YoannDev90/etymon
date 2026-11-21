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
thing as a separate binary. The socket is removed when the daemon stops cleanly;
if a daemon is killed, the leftover file makes the client fall back to a local
append with a warning, because nothing is listening and so nothing is
coordinating.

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
| `shutdown`|                                 | `bye`                   |

Every request and response carries `protocol: 1`. A peer that speaks another
version is refused rather than guessed at.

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

## What the daemon does not do

It does not compute commits, trees or merges. Clients do that locally, because
those are pure functions of the object database, and pushing them through one
process would turn the daemon into a bottleneck for no gain.
