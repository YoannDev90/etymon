<!-- etymon-source: guides/cas.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The object plane moves immutable objects between stores. It is deliberately
small: HTTP/1.1 over TCP, one object per URL, no sessions. Every object is
verified against the identifier in the URL before it is written.

## Serve a store

```sh
etymon cas serve
etymon cas serve --listen 127.0.0.1:8080
etymon cas serve --root /srv/etymon-store --listen 0.0.0.0:8080 \
  --tls-cert /etc/etymon/tls.pem --tls-key /etc/etymon/tls.key
```

`--listen` defaults to `127.0.0.1:0`, which picks an ephemeral port. `--root`
defaults to the repository's `.etymon` directory. The server prints the address it
bound.

A store root has two directories:

```text
objects/    the object database, two-hex fanout
partials/   interrupted uploads, keyed by object id
```

A partial file is staging only: it is never visible as an object until it hashes
correctly. Partial uploads are not garbage-collected yet.

## Fetch an object

```sh
etymon cas fetch <oid> --server 127.0.0.1:8080
etymon cas fetch <oid> --server host:443 --tls-ca ca.pem --tls-server-name host
```

`--root` selects the local store. `--tls-ca` pins the server certificate and
requires `--tls-server-name`. The object is verified against its identifier before
it is written to the local store.

## Publish an object

```sh
etymon cas publish <oid> --server 127.0.0.1:8080
```

The object must already exist in the local store. The server verifies the object
before accepting it.

## Refs document

The object plane stores immutable objects; a repository also needs a mutable
list of refs. The server keeps that list in a small canonical file at
`<root>/refs`:

```text
etymon-refs 1
<oid> refs/heads/main
<oid> refs/tags/v1
```

Lines are sorted by ref name and every target must already exist in the store.
The ETag is the BLAKE3 digest of the document bytes. A client reads it with
`GET /refs` and replaces it with `PUT /refs` and `If-Match: <etag>`. A stale
precondition answers `409`, and the client retries after reading the new list.
This is the primitive behind `etymon clone`, `fetch`, `push` and `pull`.

## Protocol

| Method | Meaning |
| --- | --- |
| `GET /objects/{oid}` | fetch the object, or a byte range with `Range: bytes=start-end` |
| `HEAD /objects/{oid}` | 200 with the length, or 404 with `X-Partial-Length` |
| `PUT /objects/{oid}` | publish one complete object |
| `PATCH /objects/{oid}` | append a chunk, with `Content-Range: bytes start-end/total` |
| `POST /objects/{oid}` | finalize a fully received partial, with `X-Total` |
| `GET /refs` | read the refs document and its ETag |
| `PUT /refs` | replace the refs document, guarded by `If-Match` |

The `ETag` is the quoted object identifier. A range answer is `206` with
`Content-Range`; a range past the end is `416`. A complete upload is `201`; a
partial upload is `202` with `X-Received`. A chunk at the wrong offset is `409`
with `X-Expected-Offset`, which is how a client repairs a lost response.

## Integrity

A put decodes the object, hashes type, length and payload, and re-encodes the
payload to check canonical form. A mismatch, a malformed object and a
non-canonical object are rejected before an object file is created. A final chunk
is verified the same way before it is renamed into `objects/`; a failed
verification removes the partial file rather than leaving a poisoned upload.

The answer is sent only after the object directory has been synced. A partial
chunk is synced before its `202`, so a retry can trust the offset the server
reports. The client waits up to five minutes for the answer; a write has a
two-minute socket timeout.

Limits are 1 GiB per object and 64 MiB per request body. A larger object must be
published with `PATCH` chunks.

## Authentication

`etymon cas serve` accepts bearer tokens when `ETYMON_AUTH_SECRET` is set. A token
from `etymon token` carries `read` or `append`:

- `GET` and `HEAD` require `read`;
- `PUT`, `PATCH` and `POST` require `append` (or `admin`);
- the client reads `ETYMON_TOKEN`.

```sh
export ETYMON_AUTH_SECRET='...'
export ETYMON_TOKEN="$(etymon token --principal agent-7 --scope read --scope append)"
etymon cas serve --listen 0.0.0.0:8080 --tls-cert server.pem --tls-key server.key
```

Without a secret the server is open, which is what loopback development and tests
use. The object plane serves plain HTTP by default; `--tls-cert` and `--tls-key`
terminate TLS in the server itself, and a secret is refused without them, so a
token is never sent in clear.

## Rate limit

`ETYMON_CAS_RATE_LIMIT` caps object-plane requests per second per principal, in
fixed one-second windows. Zero or unset is unlimited; an invalid value stops the
server. The key is the bearer token's principal, or `anonymous` when the server
has no authority. An over-limit request gets `429` without touching the store.

## Example: move one object

```sh
# On the source repository
etymon hash-object README.md --write
# prints the object id

# Serve the source store
etymon cas serve --listen 127.0.0.1:8080

# On the destination repository
etymon cas fetch <oid> --server 127.0.0.1:8080
etymon cat-file <oid> --pretty
```

## Example: a shared read-only cache

```sh
# A server with a large store
etymon cas serve --root /srv/etymon-cache --listen 0.0.0.0:8080

# Clients fetch only what they need
etymon cas fetch <oid> --server cache.internal:8080
```

The plane has no sessions and no negotiation: an object is either present and
correct, or it is not. That is what makes a cache safe to share.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
