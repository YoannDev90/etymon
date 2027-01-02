# etymon on-disk format

Normative specification, format version 3. Anything that writes bytes to a
repository must follow this document. The wire protocol is specified separately.

## 1. Scope

This document defines the repository header, the object encoding, object
identity, and the encoding of log entries. It does not define the wire protocol,
the semantic index artifacts, or the workspace overlay on disk.

## 2. Conventions

- All integers are little-endian.
- `varint` is unsigned LEB128: seven bits per byte, low bits first, high bit set
  on every byte but the last. Values must be encoded in the shortest form.
- An object ID (`oid`) is 32 bytes.
- Text is UTF-8. Path components and tree entry names are raw bytes and are not
  required to be UTF-8.
- Encoding is canonical: one logical value has exactly one byte representation.
  No maps unless sorted, no floating point, no locale-dependent formatting.
- A decoder must reject any input that is not canonical.

## 3. Object identity

```
oid = BLAKE3( type || varint(payload_len) || payload )
```

`type` is one byte:

| value | type   |
| ----- | ------ |
| 0     | reserved: storage envelope |
| 1     | blob   |
| 2     | tree   |
| 3     | commit |
| 4     | tag    |

The type and the length are hashed with the payload, so a blob and a tree with
identical payloads never collide. The length is the payload length, excluding
the type byte and the length itself.

A format-1 object file contains **exactly the hashed bytes**:

```
raw = type || varint(payload_len) || payload
```

A format-2 or format-3 writer may store the same object inside a compressed envelope:

```
stored = 00 44 5a 01 || varint(len(raw)) || zstd_frame(raw)
```

The envelope magic starts with `00`, which is not a valid object type, so a raw
file can never be mistaken for a compressed one. `len(raw)` is the length of the
complete `raw` block, not the payload alone. The frame is a standard zstd frame.

Compression is a storage detail, not part of object identity. The oid is always
computed over `raw`. A reader accepts both forms, decompresses before decoding,
and checks the oid against the decompressed bytes. A writer stores the envelope
only when it is strictly smaller than `raw`; objects below 256 bytes stay raw.
A compressed file is not canonical in the object-identity sense: two writers
using different zstd versions may produce different frames for the same oid.
Canonicality applies to `raw` and to the decoded object model.

### Dictionary

A format-3 writer may compress with one of the dictionaries stored in
`.etymon/dicts/<id>.dict`, where `<id>` is the eight-hex zstd dictionary id. The
`dicts/current` file names the dictionary used for new frames. The dictionary
bytes are immutable once written; retraining adds a new id, and old frames keep
naming the old id, so a reader that has both files decodes both.

The encoder tries the frame both with and without the current dictionary and
keeps the smaller one, so a dictionary never makes an object file larger. The
frame records its dictionary id; a reader selects the matching file. A frame
whose dictionary id is not available is an error, not a guess. A format-2
repository does not load dictionaries; the feature belongs to format 3.

`etymon dictionary --train` samples the existing objects at a deterministic
stride, writes one new dictionary and points `current` at it. `--apply` runs
`repack` in the same command, which is the useful order: a dictionary trained
from an existing store only helps after those objects are rewritten. `--prune`
removes dictionary files that no object frame names and that are not current.

The dictionary files are not objects and are not removed by `gc`. `etymon repack
--prune` runs the same reachability sweep as `gc` after rewriting, which is how
chunks left behind by a format or chunking change are collected.

The hash algorithm is recorded in the repository header. Changing it is a format
version change, never a silent switch.

### Chunked blobs

A format-3 writer may store a blob of 1 MiB or more as a chunk manifest. The
manifest is the stored file for the outer blob; the blob's identity is still the
BLAKE3 of the whole `raw` block.

```
stored = 00 43 4b 01 || varint(total_len) || varint(count)
         || count * (32-byte chunk_oid || varint(chunk_len))
```

`total_len` is the payload length, not the raw block length. Each chunk is an
ordinary blob object: `chunk_oid = BLAKE3( 01 || varint(chunk_len) || chunk )`.
The chunks are stored in the same object database and may themselves be raw or
compressed. The reader verifies every chunk against its oid, checks its declared
length, concatenates them in manifest order, checks the total, and then verifies
the outer oid against the payload.

Chunk boundaries are content-defined FastCDC: minimum 64 KiB, target 256 KiB,
maximum 1 MiB. The gear table is deterministic, so the same bytes produce the
same boundaries on every machine. A manifest with a count above 2^20, a zero
chunk, a length sum that does not match `total_len`, or trailing bytes is
rejected.

The manifest is not compressed. The outer object is still a blob in the object
graph: a tree entry points at its oid, and a reader does not need to know that it
was chunked. The collector and `fsck` follow the manifest to keep and validate
the chunk objects.

### Bundled objects

A writer may store many objects in one file instead of one file per object. A
bundle is a pair under `objects/bundles/`: `<id>.bundle` holds the stored bytes of
its entries back to back, `<id>.idx` says where each one is.

```
.bundle = entry_0 || entry_1 || ...
```

An entry's bytes are either the stored form of an object — exactly what a loose
file of that object holds, so compressed or chunked as usual — or a delta.

```
.idx    = "ETYBNDL1" || u32 version(=1) || u32 count
          || count * entry || 32-byte BLAKE3 of everything before it
entry   = 32-byte oid || u64 offset || u32 length || u8 type || u8 flags
          || 32-byte base
```

`offset` and `length` locate the entry in the `.bundle`. `type` is the object
type byte of §3, `flags` bit 0 means "this entry is a delta against `base`", and
`base` is `oid` of the entry it was made against — zero when the entry is whole.
Entries are sorted by oid; the index carries its own checksum, so a damaged index
is an error rather than a silent miss. `<id>` is the BLAKE3 of the `.bundle`
contents: two bundles holding the same entries have the same name.

A delta is a list of operations that rebuilds the object's payload from the base
payload:

```
delta   = varint(target_len) || varint(base_len)
          || ( 01 || varint(offset) || varint(length)        # copy from base
             | 02 || varint(length) || length bytes )*       # insert
```

The decoder refuses a base whose length is not `base_len`, a copy that runs past
the base, an unknown operation, and a result that is not exactly `target_len`
bytes. The object identity is verified after reconstruction, exactly as for a
loose object.

A delta's entry bytes may be a compressed object (§3, "Compressed objects"): the
reader sees the magic, inflates, and decodes the delta from the result. A delta
is mostly literal runs of the new file, so it compresses like the file does. A
bundle written before this rule holds its deltas raw, and both forms stay
readable, because the magic tells them apart.

A delta's base may itself be a delta. The reader follows the chain and refuses
more than eight links, so a read is at most nine payloads; a chain deeper than
that is a corrupt store, not a slow one. The writer bounds its chains to seven
links and checks the depth as it plans, because the bound is what keeps a read
cheap. A chunk manifest (§3, "Chunked blobs") is never stored as a delta,
because the collector follows it to the chunks.

Which base the writer picks is not part of the format, but the choice is what the
size depends on. `repack --bundle` walks the history once, diffs each commit
against its first parent and records `path -> oid`, for blobs, for trees and for
commits alike. It then sorts every object by path and, inside a path, by size,
and tries the objects just before it in that order — up to four of them, within
a factor of four in size, and either a version of the same path or a file with
the same extension. Git searches a window of its path-sorted order for the same
reason. The smallest delta wins, and a delta that is not smaller than the
compressed object is dropped.

The plan reads a **logical size**, never a stored length: every form declares the
length of the object it holds in its head. A delta starts with `target_len`, a
chunk manifest with its total, a compressed entry with the length of the object
it wraps, and a raw entry is that length. The number therefore belongs to the
object and the rewrite that plans on it is a function of content alone — planning
on the stored length called a delta small and the same object whole large, so a
second `repack` of one store chose other bases and wrote other bytes.

Loose objects stay readable beside bundles and are read first. A repository that
holds both is valid; `etymon repack --bundle` rewrites the loose files into
bundles and removes the files it replaced. A bundle entry cannot be removed
alone: the collector drops a bundle whose objects are all unreachable, and `gc`
reports a bundled unreachable object rather than deleting it.

### Display

An oid is displayed as 64 lowercase hex characters. Interfaces may truncate it
to 16 characters for readability, but the full value is the identity.

## 4. Blob

The payload is the file content, byte for byte. No transformation, no
normalization, no line-ending conversion.

## 5. Tree

The payload is a sequence of entries with no count prefix; decoding stops at the
end of the payload.

```
entry  = mode name NUL oid
mode   = 1 byte
name   = 1*255 byte, no NUL, no "/", not "." and not ".."
oid    = 32 bytes
```

| mode | meaning              |
| ---- | -------------------- |
| 0    | regular file, 0644   |
| 1    | executable, 0755     |
| 2    | symbolic link        |
| 3    | gitlink (submodule)  |
| 4    | directory (subtree)  |
| 5-255 | reserved, reject    |

An entry with mode 4 points to a tree object; every other mode points to a blob.
`fsck` checks this, a decoder cannot without a lookup.

Entries are sorted by `name`, compared as unsigned bytes. Names are unique. A
tree with no entries is valid and encodes as an empty payload; it is the root of
an empty repository.

Names are raw bytes: no Unicode normalisation is applied on write or on read, and
no case folding is implied. A tree may therefore hold `Foo.rs` and `foo.rs`, or
the same name in NFC and in NFD. Such a tree is valid and canonical, but it cannot
be checked out on a case-insensitive or normalising filesystem, so `fsck` reports
a `path-collision` warning naming both entries. It is a warning and not an error
because the objects are correct; only the materialisation is ambiguous.

A symlink's payload is the target path, stored as a blob.

## 6. Header blocks

Commits, tags and log entries share one encoding: a header block followed by an
optional body.

```
header-block = *( header LF )
header       = key ":" SP value
key          = 1*( %x61-7A / %x30-39 / "-" )      ; lowercase letters, digits, dash
value        = *VCHAR *( LF SP *VCHAR )            ; continuation lines start with one space
body         = *OCTET                              ; everything after the blank line
```

Rules:

- Lines end with a single `LF`. `CR` is not allowed.
- No trailing whitespace on any line.
- A value that spans lines is emitted with every continuation line prefixed by
  exactly one space. A parser joins them back with `LF`, dropping the prefix.
- The header block ends at the first empty line. Everything after it is the body,
  preserved verbatim.
- Unknown keys are preserved, in their original order, and re-emitted unchanged.
  This is what makes commit metadata cheap to extend and the Git round-trip exact.
- Required keys come first, in the order given below; unknown keys follow in
  their original order.

### 6.1 Commit

```
tree: <oid hex>
parent: <oid hex>          ; zero or more, in order
author: <identity>
committer: <identity>
<unknown headers>
<blank line>
<message, verbatim>
```

`identity` is `Name <email> <unix-seconds> <tz>`, for example
`Ada <ada@example.com> 1795000000 +0100`. The timezone is `+HHMM` or `-HHMM`.
The name is non-empty; the email may be empty (`Deploy from CI <>`), because Git
writes that for an unconfigured or automated committer and a repository that
contains one must still import.

`tree`, `author` and `committer` are required. `parent` may repeat. A commit
with no parent is a root commit.

### 6.2 Tag

```
object: <oid hex>
type: blob | tree | commit | tag
tag: <name>
tagger: <identity>
<unknown headers>
<blank line>
<message, verbatim>
```

### 6.3 Log entry

```
entry: 1
id: <128-bit hex>
actor: <principal id>
epoch: <u64>
sequence: <u64>
time: <unix-seconds>
<blank line>
<one line per operation>
```

Each operation is one line, `op: <name> <key>=<value> ...`, with the field order
fixed per operation type. Oids are hex. Example:

```
op: change.created change=0192f0c1a2b3c4d5e6f708192a3b4c5d base=ab12...
op: ref.updated name=refs/heads/main old=cd34... new=ef56...
op: policy.set key=scope.read value=reader
```

A log entry is valid only if every operation in it is understood by the reader;
unknown operations are never skipped. `policy.set` keys and values are non-empty,
at most 256 and 4096 bytes, and contain no whitespace, control character or `=`.

#### 6.3.1 Operations

Version 1 defines four operations. Fields appear in the order below, all
required, `=` separated, no quoting and no spaces inside a value.

| operation         | fields                        | meaning                              |
| ----------------- | ----------------------------- | ------------------------------------ |
| `change.created`  | `change`, `base`              | a change was born from `base`        |
| `change.sealed`   | `change`, `commit`            | the change was resolved into a commit |
| `ref.updated`     | `name`, `old`, `new`          | compare-and-swap on a ref            |
| `policy.set`      | `key`, `value`                | set a policy value                   |

Two operations were added after version 1, both as new names, so an older reader
refuses them rather than guessing:

| operation          | fields        | meaning                                   |
| ------------------ | ------------- | ----------------------------------------- |
| `audit.checkpoint` | `sequence`, `state`, `key`, `previous`, `signature` | a signed checkpoint |
| `undo`             | `sequences`   | the entry reverses entries `sequences`     |

`sequences` is a comma-separated list of positive decimal sequence numbers, in
strictly ascending order with no repeats. It changes no state: the `ref.updated`
operations in the same entry do the work, and `undo` says why they are there.

`base`, `old` and `new` use the all-zero oid to mean "absent". A `ref.updated`
whose `old` does not match the current value is rejected: refs move by
compare-and-swap, never by blind overwrite.

The reflog is derived from these operations, in log order. It is not a separate
file: every `ref.updated` carries the entry's actor, time and sequence, which is
everything a reflog entry needs. Filtering by ref name gives that ref's history;
the newest entry is the current value.

### 6.4 Log segments

```
.etymon/log/<first-sequence>.log
```

Segment names are the decimal first sequence, zero-padded to twenty digits, so
they sort lexicographically. A segment holds a sequence of frames:

```
frame    = varint(payload_len) payload checksum
checksum = first 8 bytes of BLAKE3(payload)
```

A frame is only accepted when its checksum matches. On open, reading stops at
the first frame that is incomplete or fails its checksum, and the file is
truncated to the last good offset. A torn tail therefore costs at most the entry
being written, never the log.

Sequence numbers start at 1 and increase by exactly one per entry. An entry
carries the leader epoch that produced it; an epoch never decreases.

### 6.5 Snapshots and compaction

```
.etymon/log/snapshot
```

The snapshot file is the canonical snapshot body from section 13. It is written
with the durable atomic write, and only then is the covered prefix removed from
the segment. The retained tail starts at `snapshot.sequence + 1` and the segment
is renamed to that first sequence; an empty tail leaves no segment until the next
append. Opening a repository decodes the snapshot, then applies only the retained
tail. A corrupt snapshot is an error, never a reason to replay from zero.

The daemon builds the same snapshot through Raft. `ETYMON_RAFT_SNAPSHOT_ENTRIES`
sets how many entries trigger one (default 1024); zero disables automatic
snapshots. `etymon snapshot` forces one through the daemon, or compacts directly
when no daemon is running.

### 6.6 Raft sidecar

```
.etymon/log/raft/entries.jsonl
.etymon/log/raft/meta.json
.etymon/log/raft/applied.json
```

The daemon keeps its consensus state in this directory. It is internal: clients
never read it, and the application log above remains the canonical entry stream.
`entries.jsonl` holds one serialized OpenRaft entry per line, `meta.json` holds
the persisted vote, committed log id and last purged log id, and `applied.json`
holds the last applied log id and membership. The sidecar is written before an
entry is acknowledged and is replayed on daemon start; it does not change the
encoding of an application entry. Its layout follows the OpenRaft version pinned
in `Cargo.lock`, so it is not an interchange format between builds.

### 6.7 Raft peer transport

Raft peers speak over TCP. A frame is a 4-byte big-endian payload length, a
32-byte authentication tag, then the JSON payload. The tag is
`blake3::keyed_hash(blake3(secret), payload)` when `ETYMON_RAFT_SECRET` is set;
without it the tag is zero and the transport is unauthenticated. The secret
authenticates peers but does not encrypt the stream.

TLS is enabled by setting `ETYMON_RAFT_TLS_CERT` and `ETYMON_RAFT_TLS_KEY` (the
PEM certificate chain and private key this node presents) and
`ETYMON_RAFT_TLS_CA` (the PEM roots used to verify peers). All three must be set
together. The server authenticates itself to clients; it does not require client
certificates, so the shared secret remains the peer authorization. The client
uses the host part of the peer address as the TLS server name, so a certificate
must carry that name or IP as a subject alternative name.

The daemon reads `ETYMON_RAFT_PEERS` as `id@host:port,id@host:port` and
`ETYMON_RAFT_NODE_ID` as this node's id (default 1). `ETYMON_RAFT_LISTEN`
overrides the listen address; by default it is this node's peer address. With no
`ETYMON_RAFT_PEERS`, the daemon keeps the single-node in-memory path. Requests
carried over the transport are `AppendEntries`, `Vote`, `FullSnapshot` and a
forwarded `ClientWrite`; a client write that reaches a follower is retried at
the leader it names, up to three hops.

## 7. Repository header

`.etymon/repo` is a header block:

```
etymon: 3
hash: blake3
id: <uuidv7 hex>
created: <unix-seconds>
```

`etymon` is the format version. A reader refuses a repository whose major version
it does not implement. Unknown keys are preserved.

### 7.1 HEAD

`.etymon/HEAD` is local checkout state, not a log entry. It is one of:

```
ref: refs/heads/<branch> LF
<oid hex> LF
```

The first form is symbolic and names the branch a root checkout follows; the
second is detached. The file is written atomically. A missing file is read as
`ref: refs/heads/main`, which is what `init` writes, so an old repository without
one keeps working.

`HEAD` is not replicated: each checkout has its own. A workspace records its
branch in its overlay, and does not need a `HEAD` file of its own.

## 8. Limits

| limit                     | value      |
| ------------------------- | ---------- |
| maximum object payload    | 1 GiB      |
| maximum dictionary         | 128 KiB    |
| maximum chunk manifest    | 1 GiB      |
| maximum chunks             | 2^20       |
| minimum chunk             | 64 KiB     |
| target chunk              | 256 KiB    |
| maximum chunk             | 1 MiB      |
| maximum tree entry name   | 255 bytes  |
| maximum header block      | 1 MiB      |
| maximum tree entries      | 2^32 - 1   |

A decoder that exceeds a limit returns an error rather than allocating.

## 9. Validation

`fsck` checks, at minimum:

- every object file hashes to the oid it is stored under;
- every tree is sorted, has unique names, and uses only known modes;
- every tree entry's oid resolves to an object of the expected type;
- every commit's tree and parents resolve, and no commit is conflicted;
- every header block is canonical;
- every chunk manifest has ordered, non-zero chunk references whose lengths sum
  to the declared total, and every chunk hashes to its oid;
- every compressed frame that names a dictionary has that dictionary available.

## 10. Test vectors

Golden vectors live in `crates/etymon-core/tests/vectors/`. They are produced by
the encoder and checked in, so that a change in encoding fails a test instead of
silently altering every repository. Each vector is a pair: a description, the
exact bytes as hex, and the resulting oid.

The vectors cover, at least: the empty blob, a small blob, the empty tree, a tree
with mixed modes and a nested entry, a root commit, a merge commit with two
parents, a commit carrying an unknown header, a signed commit with a multi-line
`gpgsig`, a log entry with two operations, and a log entry carrying an audit
checkpoint.

## 11. Compatibility rules

- The format version and the hash algorithm are fixed per repository, not per
  object.
- A new object type is a format version change. A reader never guesses at an
  unknown type.
- New commit, tag and log-entry fields are additive: they appear as unknown
  headers or unknown operations. Headers survive; operations do not.
- Unknown log operations make an entry unreadable by design, which is why a new
  operation may only be written once every node understands it.

## 12. v3 scope

`etymon: 3` is the current major format version. Formats 1 and 2 remain readable:
format 1 objects are always raw and format 2 objects are raw or compressed, never
chunked. A writer opened on a format-1 or format-2 repository keeps that
representation, except for the explicit migration `etymon repack`, which writes
the new header first and then rewrites the objects. `repack --dry-run` performs
the same comparison without writing, including a format preview; a repeated
`repack` is idempotent because it only replaces files whose desired bytes differ.
There are no minor versions or feature flag bits. A reader refuses a newer major
version; it never guesses what a newer object means.

Unknown header keys are preserved and re-emitted in their original order. Unknown
object types, tree modes and log operations are rejected. An encoder must be
updated together with this document and the golden vectors.

The format makes these v3 scope choices:

- Tree entries sort by unsigned byte order, not by Git's trailing-slash rule.
- Tree entry names are raw bytes; header text is UTF-8.
- Regular files, executables, symlinks, gitlinks and subtrees are encoded.
  Gitlinks are preserved but not materialised as a worktree. Empty directories
  are not represented. Etymon's own tree has no submodule object; the Git bridge
  imports a checked-out submodule into a child Etymon repository.
- One logical object holds one whole payload, up to 1 GiB. Format 3 chunks large
  blobs for storage, but the object identity and the tree entry still name the
  whole payload; no object is offloaded to external storage. The object plane
  accepts 64 MiB per request and uses `PATCH` for larger uploads.
- A format-2 object may be stored raw or in the compressed envelope. A format-3
  blob of 1 MiB or more may also be stored as a chunk manifest, and a format-3
  frame may use a versioned dictionary. A format-1 reader cannot read a
  compressed or chunked object; a format-2 reader cannot read a chunked or
  dictionary frame.
- Case-insensitive filesystems are not supported. A checkout on such a
  filesystem is unsupported; it is not a compatibility target.
- A format-3 chunk manifest is not a new object type. Chunks are ordinary blobs,
  so the object graph and the existing tree modes do not change. A chunk must
  not itself be a manifest; a nested or cyclic manifest is rejected rather than
  followed.
- The FastCDC window is part of the format: 64 KiB minimum, 256 KiB target and
  1 MiB maximum. A different window moves chunk boundaries and therefore needs a
  new major format version.
- The snapshot format is not part of the object format; section 13 defines it.

## 13. State snapshots

A snapshot is a bootstrap aid, not a log entry. Its body is canonical binary:
magic `etymon-snapshot`, version `1`, `2` or `3`, then the state at a sequence number. The
state carries the sequence, the leader epoch, every ref (including
`refs/etymon/gc/*`), every change with its base, sealed commit and creator, and
every policy value, each in sorted order. Counts and lengths are unsigned
little-endian `u64`; a string is its byte length followed by UTF-8; an oid is 32
bytes and an identifier 16. A sealed change carries flag `1` and its commit, an
unsealed one flag `0`. A 32-byte BLAKE3 checksum follows the body. Decoding
rejects a bad magic, an unknown version, a bad checksum, a duplicate key, a
non-canonical string and trailing bytes.

Version 2 adds one field after the state: `last`, the 32-byte BLAKE3 of the last
entry the snapshot covers, so the tail after it can be chained across the cut. It
is the zero oid when the snapshot covers no entry. Version 1 has no anchor, and a
reader that finds one cannot verify the first entry after it; that entry is
therefore written without a link (see 14) and the chain resumes with the next.

Version 3 adds `last_checkpoint` to the state: one presence byte, and when it is
`1`, the 64-byte Ed25519 signature of the most recent `audit.checkpoint`. It is
covered by the state hash. Versions 1 and 2 have no checkpoint and decode with
none; a version 3 snapshot is written as soon as the state carries a checkpoint.

A snapshot plus the log entries after its sequence must replay to exactly the
state of the full log; the state hash is the comparison. The snapshot is written
before the covered prefix is removed, and the tail is kept until the snapshot is
durable. The daemon stores it at `.etymon/log/snapshot` and uses the same body for
Raft snapshots; the Raft metadata and retained tail are described in 6.5 and 6.6.

## 14. Log schema versions and migration

A log entry is `entry: 1` or `entry: 2`. Version 1 covers the header fields and the
operation grammar. Version 2 adds exactly one header field, `previous`: the
32-byte BLAKE3 of the previous entry's canonical bytes, written as 64 hex
characters. The zero oid means the entry is the first of the log. A reader accepts
only the versions it knows and refuses the rest, never partially applying them.
Operations are versioned by name: `op: change.created`, `op: change.sealed`,
`op: ref.updated` and `op: policy.set` are the version 1 set. `op:
audit.checkpoint` was added in 0.5.0 and `op: undo` after it; both are new
operation names, so the entry version stays 2 and an older reader refuses an
entry that carries them instead of dropping the operation.

- `previous` is derived by the writer from the head of the log, exactly like
  `sequence`: a client never chooses it, and a value a client sends is replaced.
  An entry built by a client is `entry: 1` and is written back as `entry: 2`.
- An `entry: 1` entry carries no link. It is accepted wherever it appears and its
  hash becomes the head for the entry after it, so a log written before chaining
  keeps working and the chain starts at the first `entry: 2`.
- The first entry after a version 1 snapshot has no known anchor and is written as
  `entry: 1`; the chain resumes with the entry after it.
- A reader that replays a tail verifies every `entry: 2` link against the hash of
  the entry before it, and refuses the log at the sequence where it breaks. An
  entry is hashed over its canonical bytes, so a link covers the entry's id, actor,
  epoch, sequence, time and operations together.
- `op: audit.checkpoint sequence=<n> state=<hex> key=<hex> previous=<hex>
  signature=<hex>` attests the state immediately before its own entry.
  `sequence` is the attested state's sequence and must be one less than the
  entry's own. `state` is the 32-byte `State::hash` at that sequence, `key` is
  the 32-byte Ed25519 public key, `previous` is the previous checkpoint's
  64-byte signature (all zero for the first), and `signature` is Ed25519 over
  `etymon.audit.checkpoint.v1 || sequence_le || state || previous`. Applying the
  operation changes only the state's `last_checkpoint`; it never changes a ref,
  a change, an attribution or a policy value. A checkpoint whose `previous` is
  not the state's current `last_checkpoint`, or whose `sequence` is not one less
  than the entry's, is refused. `State::hash` covers `last_checkpoint`, so the
  next checkpoint's state hash binds the previous signature.

- An operation has exactly the fields its table row lists. A missing field, an
  extra field or a repeated field is malformed, not an optional extension.
- Adding a field to an operation means a new operation name (`change.created2`)
  or a new entry version. Fields are never appended to an existing operation,
  because an old reader would reject the line and stop replaying.
- An old entry stays readable by every newer build: headers it does not know are
  preserved, and the operations it uses keep their meaning.
- A newer entry is refused by an older build. That is why a writer may only emit a
  new operation after every reader that can see the log understands it.
- Migration does not rewrite the log. A new build replays old entries unchanged;
  the first entry that needs the new schema is written after the upgrade. If a
  snapshot cutover is used, the snapshot is written by a build that understands
  both sides, and the tail is retained until the snapshot is durable.
- Mixed versions negotiate on the protocol, not by guessing. A client and daemon
  exchange `protocol: 1`; a peer with another version is refused. A follower that
  does not understand an operation must not accept the entry, so a rolling upgrade
  upgrades readers first and the writer last.

## 15. Local metadata

`.etymon/HEAD`, `.etymon/index`, `.etymon/ready`, the workspace markers and
`.etymon/hooks/` are local state, not part of the durable format: they are not
objects, not log entries, and `etymon backup` does not copy them. A hook is an
executable file under `.etymon/hooks/<name>`; its presence and its execute bit
decide whether it runs, and nothing about it is encoded anywhere.

`.etymon/audit.key` is the operator's Ed25519 secret, local metadata: it is
never backed up, exported or fsck'd. `.etymon/audit.pub` is its public half, 32
raw bytes. A verifier should be given the public key from outside the
repository, because anyone who can write `.etymon` can replace both files.
