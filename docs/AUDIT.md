# Signed audit trail

A checkpoint is an ordinary log entry that signs the state at the sequence just
before it. The chain of entry hashes proves only that the bytes agree with each
other; a writer who can edit the log can recompute every hash. A checkpoint adds
a signature the writer cannot recompute without the operator's Ed25519 secret.

## What it proves

A verified checkpoint proves that the holder of the secret key saw the state
hash at that sequence and signed it. Because the state hash covers the previous
checkpoint's signature, editing an entry between two checkpoints changes the
state hash the next checkpoint attests and fails its signature. Because the
snapshot carries the last signature forward, compaction does not lose the chain.

It does not prove that the key holder was honest, only that the key holder saw
that state. It also does not authenticate the head: an entry appended after the
last checkpoint is not covered until the next checkpoint is written. Treat the
checkpoint cadence as the window in which a trailing edit is invisible.

Deleting a middle checkpoint breaks the next checkpoint's `previous` link and is
reported. Deleting the last checkpoint, and the entries after it, leaves the
earlier checkpoints valid; only a record of the last accepted checkpoint, kept
outside the repository, detects that truncation. Deleting every checkpoint
leaves a log with no signatures, and `audit verify` treats an empty trail as a
failure.

## Keys

```sh
etymon audit keygen                 # .etymon/audit.key and .etymon/audit.pub
etymon audit keygen --out /secure/audit.key
```

The secret is 64 hex characters in a 0600 file. The public key is written beside
it with its extension replaced by `pub`, as 32 raw bytes. Keep the secret off the
repository host if the point is to survive a compromised writer; the default
location is convenient, not secure. `.etymon/audit.key` and `.etymon/audit.pub`
are local metadata: `backup`, `export` and `fsck` do not copy them, and a
verifier should be given the public key from outside the repository.

## Checkpoints

```sh
etymon audit checkpoint             # one checkpoint now
etymon audit verify                 # every checkpoint in the retained log
etymon audit verify --key a.pub --key b.pub
```

`audit checkpoint` takes the log writer lock, so it refuses while the daemon
holds it. Stop the daemon, or let the daemon write the checkpoint itself.

The daemon and the offline append path can write checkpoints automatically:

- `ETYMON_AUDIT_CHECKPOINT_ENTRIES=<n>` appends one when the sequence reaches a
  multiple of `n`. Zero or unset is off.
- `ETYMON_AUDIT_KEY=<path>` names the secret key; the daemon and the CLI read it
  on each write. Use an absolute path for the daemon, whose working directory is
  not the repository. Without it, a cadence is an error rather than a silent
  no-op.
- When `etymon snapshot` goes through the daemon, the daemon forces a checkpoint
  before compaction, so the snapshot carries the last signature. A direct local
  compaction does not.

A checkpoint is skipped when the last retained entry is already a checkpoint, so
a retried write does not append two.

A checkpoint failure is reported to the writer. The entry may already be
committed when the checkpoint is refused, so a retry sees the entry as a
duplicate and tries the checkpoint again.

## Verification

`etymon audit verify` replays the retained log from its snapshot base and checks,
for each checkpoint: the key is in the trust set, the attested sequence is the
state's sequence, the attested state hash matches the replay, the signature
verifies, and the checkpoint links to the previous signature. It fails when the
retained log has no checkpoint: an empty trail is not a verified one. `etymon
fsck --audit-key <public key>` adds the same check to the integrity report; a
failure is an `errors` entry and a non-zero exit.

Rotation uses the trust set: pass every public key that signed a checkpoint in
the range being verified. A checkpoint signed by a key outside the set is
reported, not ignored.

## Format

The operation line is

```
op: audit.checkpoint sequence=<n> state=<hex> key=<hex> previous=<hex> signature=<hex>
```

`sequence` is one less than the entry's own sequence. `state` is the 32-byte
`State::hash`, `key` is the 32-byte Ed25519 public key, `previous` is the previous
checkpoint's 64-byte signature (all zero for the first), and `signature` is
Ed25519 over `etymon.audit.checkpoint.v1 || sequence_le || state || previous`.
`docs/FORMAT.md` sections 13 and 14 are normative.

Applying a checkpoint changes only `State::last_checkpoint`; it never changes a
ref, a change, an attribution or a policy value. A checkpoint whose `previous` is
not the state's current `last_checkpoint`, or whose `sequence` is not one less
than the entry's, is refused during replay.
