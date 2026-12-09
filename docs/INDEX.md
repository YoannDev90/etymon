# Portable derived artifacts

Some answers cost more than the bytes they describe: a symbol graph needs a parse
of every file, a flattened tree needs a walk of every subtree. Every clone, every
workspace and every CI job would repeat that work. `etymon-index` stores the
answer once, under a name another clone can fetch.

The store is a cache. It never holds source history and never decides a commit.
Deleting `.etymon/artifacts` costs a rebuild, not a repository.

## A key

An artifact is named by three values:

```
(kind, subject object id, schema version)
```

- `kind` is a lowercase path component such as `semantic-rust` or `tree`.
- `subject` is the object the artifact was derived from: the blob for an extract,
  the tree for a flattened tree.
- `schema` is the artifact body's version. A change to the answer changes it, so
  an old artifact can never be read as a new answer.

The path is `.etymon/artifacts/<kind>/v<schema>/<fanout>/<rest>`, where the
subject is split after its first two hex characters.

A key is immutable. Writing different valid bytes under an existing key is a
conflict. A file that no longer verifies is not a value, so a later write may
replace it. A reader never trusts the path alone: it verifies the declared body
hash on every read.

## A file

```
artifact\t1
kind\tsemantic-rust
subject\t<blob oid>
schema\t2
oid\t<BLAKE3 of the body>
length\t<bytes>

<body>
```

The header is the canonical `HeaderBlock` encoding used by the object store. The
body is opaque to the store; its own format belongs to the kind. The decoder
rejects unknown or reordered headers, a path that does not match the header, a
length mismatch and a body hash mismatch.

## A manifest

A manifest is one blob listing artifacts:

```
manifest\t1
count\t2

artifact\tsemantic-rust\t<subject>\t2\t<oid>\t<length>
artifact\ttree\t<subject>\t1\t<oid>\t<length>
```

Entries are sorted by key and unique. The blob identifier of the manifest is the
BLAKE3 of the canonical encoding, so `index fetch` can pin one value: the
manifest cannot name artifacts the publisher did not intend, and each artifact
is verified against the hash the manifest declares.

## Commands

```sh
etymon index list [--kind semantic-rust]
etymon index verify
etymon index publish --server HOST:PORT [--kind KIND]
etymon index fetch <manifest-oid> --server HOST:PORT
```

`list` and `verify` read the local store. `publish` sends every selected artifact
and then the manifest to a `etymon cas serve` instance, and prints the manifest
identifier. `fetch` downloads the manifest, checks its hash, then downloads and
verifies every artifact before writing it. A failed download or a bad hash leaves
the local store as it was for that entry.

`publish` and `fetch` take `--tls-ca` and `--tls-server-name` like the other CAS
clients. `ETYMON_TOKEN` is sent only over TLS.

## Signing

```sh
etymon index keygen --out signing.key
etymon index publish --server HOST:PORT --sign-key signing.key
etymon index fetch <manifest-oid> --server HOST:PORT --verify-key PUBLIC_KEY
```

`keygen` writes a 32-byte Ed25519 secret key and prints the public key. A signed
publish uploads a `signed-index: 1` envelope instead of the bare manifest:

```
signed-index\t1
manifest\t<manifest oid>
signer\t<32-byte public key, hex>
signature\t<64-byte signature, hex>
```

The envelope is an ordinary blob, so the server needs no new object type. The
signature covers the canonical manifest bytes, not the envelope; `fetch` reads
the envelope, downloads the manifest by the oid it names, verifies the signature
over those bytes, and checks that the bytes hash to that oid.

Without `--verify-key`, `fetch` checks the envelope's own signature and reports
the signer, but says the result is not verified: a self-signed envelope proves
only that the manifest was not altered after signing. With `--verify-key`, the
signer must match the supplied key and the human output says `(verified)`; the
JSON output carries `verified` and `signer`. A malformed envelope is an error,
not a bare manifest.

## Kinds

| kind | subject | schema | written by |
| --- | --- | --- | --- |
| `semantic-<language>` | source blob | extractor version | `etymon-semantic` cache |
| `tree` | tree object | 1 | `etymon-repo::TreeCache` |

The semantic cache and the tree cache write the local fast path first and mirror
the same bytes into the artifact store. A local miss falls back to the artifact
store, and a corrupt artifact is a miss. A read-only or full artifact store
therefore slows the next query, never fails it.

The same store can hold commit graphs, chunk manifests and path filters. A new
kind needs an encoder, a schema version and a consumer; the key, the file and the
manifest do not change.

## What is not here

- `.etymon/artifacts` is not part of `etymon backup`: it is derived.
- `etymon gc` does not mark from it and does not delete it. An artifact for an
  object that was collected is harmless; it becomes useful again if the object
  returns.
- The artifact store has no authentication of its own: it rides the CAS plane,
  so use TLS and the bearer token, and bind loopback when the server is local.
