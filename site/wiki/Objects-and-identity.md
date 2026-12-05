<!-- etymon-source: concepts/objects.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

Everything durable in etymon is an object. An object has a type, a payload and an
identifier computed from both. The object store is content-addressed: writing the
same object twice is the same write.

## Identity

```text
oid = BLAKE3(type || varint(payload_len) || payload)
```

`type` is one byte:

| Value | Type |
| --- | --- |
| 0 | reserved storage envelope |
| 1 | blob |
| 2 | tree |
| 3 | commit |
| 4 | tag |

The type and the payload length are part of the hash, so a blob and a tree with
identical bytes cannot collide. The identifier is displayed as 64 lowercase hex
characters. Interfaces may truncate it to 16 characters, but the full value is
the identity.

The hash is BLAKE3. It is recorded in the repository header; changing it is a
format change, never a silent switch.

## Canonical encoding

One logical value has exactly one byte representation. A decoder rejects
anything else. There are no maps unless they are sorted, no floating point, and
no locale-dependent formatting. This is why a golden vector can be checked in and
reviewed like source.

## Blob

A blob payload is the file content byte for byte. No newline conversion, no
normalization, no encoding guess. A symlink is a blob whose payload is the target
path.

## Tree

A tree payload is a sequence of entries:

```text
entry = mode name NUL oid
```

| Mode | Meaning |
| --- | --- |
| 0 | regular file, `0644` |
| 1 | executable, `0755` |
| 2 | symbolic link |
| 3 | gitlink (submodule) |
| 4 | directory (subtree) |

Entries are sorted by name as unsigned bytes. Names are unique and may not be
empty, `.`, `..`, or contain `/` or NUL. A tree with no entries is valid and is
the root of an empty repository.

Modes 5 to 255 are reserved and rejected. An entry with mode 4 points at a tree;
every other mode points at a blob. A decoder cannot check that without a lookup,
so `fsck` does.

## Commit

A commit is a header block and a body:

```text
tree: <oid>
parent: <oid>
parent: <oid>
author: Ada <ada@example.com> 1795000000 +0100
committer: Ada <ada@example.com> 1795000000 +0100

The message, verbatim.
```

`tree`, `author` and `committer` are required. `parent` may repeat, in order. A
commit with no parent is a root. Unknown headers are preserved in their original
order and re-emitted unchanged. That is what makes the Git round-trip exact and
lets metadata grow without a format change.

## Tag

A tag names another object:

```text
object: <oid>
type: blob | tree | commit | tag
tag: v0.3.0
tagger: Ada <ada@example.com> 1795000000 +0100

Release notes.
```

An annotated tag is an object of its own. A lightweight tag is just a ref.

## Change

A change is the unit a commit is sealed from. It carries a client-generated
UUIDv7, a base, the overlay and conflict objects. The change identifier lives in
the operation log, not in the commit bytes, so commits stay pure and re-imports
deduplicate.

A commit is sealed only from a clean tree. Every commit in the graph is therefore
check-out-able, exportable and mergeable as-is.

## Storage envelopes

Format 1 stores exactly the hashed bytes:

```text
raw = type || varint(payload_len) || payload
```

Format 2 and 3 may store the same object in a compressed envelope:

```text
stored = 00 44 5a 01 || varint(len(raw)) || zstd_frame(raw)
```

The leading `00` is not a valid object type, so a raw file can never be mistaken
for a compressed one. Compression is a storage detail; the identifier is always
computed over `raw`. A writer stores the envelope only when it is strictly
smaller than the raw bytes; objects below 256 bytes stay raw.

Format 3 may also use a zstd dictionary from `.etymon/dicts/<id>.dict`. The
`dicts/current` file names the dictionary used for new frames. A frame whose
dictionary is unavailable is an error, not a guess.

## Chunked blobs

A format-3 blob of 1 MiB or more may be stored as a chunk manifest:

```text
stored = 00 43 4b 01 || varint(total_len) || varint(count)
         || count * (32-byte chunk_oid || varint(chunk_len))
```

Chunks are ordinary blob objects. The reader verifies every chunk against its
identifier, checks the declared length, concatenates in manifest order, checks
the total, and verifies the outer identifier. Boundaries are content-defined
FastCDC: minimum 64 KiB, target 256 KiB, maximum 1 MiB. The gear table is
deterministic, so the same bytes produce the same boundaries everywhere.

## What `fsck` checks

`etymon fsck` verifies:

- every object file hashes to its identifier and decodes canonically;
- every tree entry points at the right object type;
- every commit parent exists and is a commit;
- every ref, change and reflog entry points at something that exists;
- chunk manifests are complete and their chunks are present.

It also reports objects that no ref, reflog, ready branch, change, workspace or
epoch reaches. Those are dangling, not corrupt. `etymon gc --dry-run` lists what
a collection would remove.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
