# Content-addressed object plane

The object plane moves immutable objects between stores. It is deliberately
small: HTTP/1.1 over TCP, one object per URL, no sessions. Every object is
verified against the identifier in the URL before it is written.

## Layout

A store root holds two directories:

- `objects/` is the object database, with the two-hex fanout used everywhere
  else.
- `partials/` holds interrupted uploads, keyed by object id. A partial file is
  staging only: it is never visible as an object until it hashes correctly.

Partial uploads are not garbage-collected yet; a quota and an expiry policy are
still open in `docs/OPEN-QUESTIONS.md`.

A repository uses `.etymon` as its store root. `etymon cas serve` serves it;
`etymon cas fetch` and `etymon cas publish` move objects in and out.

## Refs document

A store that serves a repository keeps its refs in `<root>/refs`. The document is
canonical and tiny:

```text
etymon-refs 1
<oid> refs/heads/main
<oid> refs/tags/v1
```

Lines are sorted by full ref name and every target must exist in the store. The
ETag is the BLAKE3 digest of the document bytes. `GET /refs` reads it; `PUT
/refs` replaces it only when `If-Match` names the current ETag, and a stale
precondition answers `409`. The repository commands build on that primitive.

## Requests

| method | meaning |
| --- | --- |
| `GET /objects/{oid}` | fetch the object, or a byte range with `Range: bytes=start-end` |
| `HEAD /objects/{oid}` | 200 with the object length, or 404 with `X-Partial-Length` |
| `PUT /objects/{oid}` | publish one complete object |
| `PATCH /objects/{oid}` | append a chunk, with `Content-Range: bytes start-end/total` |
| `POST /objects/{oid}` | finalize a fully received partial, with `X-Total` |
| `GET /refs` | read the refs document and its ETag |
| `PUT /refs` | replace the refs document, guarded by `If-Match` |

The `ETag` is the object id, quoted. A range answer is `206` with
`Content-Range`; a range past the end is `416`. A complete upload is `201`; a
partial upload is `202` with `X-Received`. A chunk at the wrong offset is `409`
with `X-Expected-Offset`, which is how a client repairs a lost response. A
`POST` with `X-Total` finalizes a partial whose last chunk arrived before a
crash but was never verified.

## Integrity and durability

A put decodes the object, hashes the type, length and payload, and re-encodes
the payload to check canonical form. A mismatch, a malformed object and a
non-canonical object are rejected before an object file is created. A final
chunk is verified the same way before it is renamed into `objects/`; a failed
verification removes the partial file rather than leaving a poisoned upload.

The answer is sent only after the object directory has been synced. A partial
chunk is synced before its `202`, so a retry can trust the offset the server
reports. Because that flush can be slow on a shared disk, the client waits up to
five minutes for the answer; a write has a shorter two-minute socket timeout.

Limits are 1 GiB per object and 64 MiB per request body. A larger object must be
published with `PATCH` chunks.

## Authentication

`etymon cas serve` accepts bearer tokens when `ETYMON_AUTH_SECRET` is set. A
token from `etymon token` carries `read` or `append`; `GET` and `HEAD` require
`read`, and `PUT`, `PATCH` and `POST` require `append` (an `admin` token is also
accepted). The client reads `ETYMON_TOKEN`.

Without a secret the server is open, which is what loopback development and the
tests use. The object plane serves plain HTTP by default; `--tls-cert` and
`--tls-key` terminate TLS in the server itself, and `ETYMON_AUTH_SECRET` refuses
to start without them, so a token is never sent in clear.

## Rate limit

`ETYMON_CAS_RATE_LIMIT` caps object-plane requests per second per principal, in
fixed one-second windows. Zero or an unset variable is unlimited; an invalid value
stops the server. The key is the bearer token's principal id, or `anonymous` when
the server has no authority. An over-limit request gets `429` without touching the
store.

## Fuzzing

`fuzz/fuzz_targets/parsers.rs` covers the request-head parser, `Content-Range`
and `Range`, alongside the object, log and transport decoders.
