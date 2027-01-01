# JSON output

`--json` is the machine-readable form of a command. It is a global flag, so it
can appear before or after the command. Without it, output is byte-for-byte the
human text.

## Envelope

Every result is one JSON object on stdout:

```json
{"schema": 1, "command": "log", "ok": true}
```

- `schema` is the integer schema version. Version 1 is described here.
- `command` is the command that produced the result.
- `ok` is `true` for a result and `false` for a structured error.

A failure looks like:

```json
{"schema": 1, "command": "status", "ok": false,
 "error": {"code": "command_failed", "message": "not a repository"}}
```

Stable error codes:

| code | meaning |
| --- | --- |
| `invalid_arguments` | the command line could not be parsed |
| `command_failed` | the command ran and failed |
| `unsupported_json` | reserved for a command that cannot emit JSON |

A JSON run writes only JSON to stdout. Human diagnostics, when any, go to
stderr. A command that has no JSON form fails with `command_failed` rather than
mixing human text into stdout.

## Limits

`log`, `semantic-diff`, `fsck`, `gc`, `map` and `outline` accept `--limit N`.
Zero, the default, means no limit. A limited result has `truncated: true` when
more entries existed than were returned. The `*_total` fields, where present,
always report the full count. `map` keeps whole nodes and only the edges whose
two endpoints survived, and adds `total_nodes`; `outline` stops at a declaration
boundary and counts the rest in `omitted`. `repack` does not accept a limit: it either finishes or fails; `--dry-run`
is the safe way to see its size first. Its result carries `bundles` and `deltas`
when it ran with `--bundle`: how many bundle files the store now holds and how
many entries are stored as deltas.

## Commands

### `log`

```json
{"commits": [{"oid": "...", "tree": "...", "parents": ["..."],
              "author": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
              "committer": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
              "message": "..."}],
 "truncated": false}
```

### `status`

```json
{"clean": false, "added": ["..."], "modified": ["..."], "deleted": ["..."]}
```

Paths are rendered lossily as UTF-8, like the human output.

### `update`

```json
{"current": "0.3.0", "latest": "0.4.0", "updated": false, "available": true}
```

After an install the document has `previous`, `current`, `updated: true`,
`available: false` and `directory`. With `--check`, nothing is installed and
`available` says whether a newer release exists. `--quiet` suppresses the human
result but not `--json`.

### `git import` and `git export`

```json
{"blobs": 4, "trees": 3, "commits": 2, "tags": 1, "refs": 2,
 "submodules": 1,
 "skipped": ["refs/pull/1/head: object is missing"],
 "clean": false}
```

`clean` is true when `skipped` is empty. `submodules` counts child repositories
imported or exported, at every nesting level. The two commands share the schema;
the `command` field says `git-import` or `git-export`.

### `branch`

Listing:

```json
{"branches": [{"name": "main", "commit": "..."}]}
```

Listing the branches that contain a revision:

```json
{"branches": [{"name": "main", "commit": "..."}], "contains": "..."}
```

Creating or finding an existing branch:

```json
{"branch": "main", "commit": "...", "changed": true}
```

### `map`

```json
{"revision": "...", "truncated": false,
 "nodes": [{"id": 1, "kind": "file", "path": "src/lib.rs", "module": "crate"},
           {"id": 2, "kind": "symbol", "name": "parse", "path": "src/lib.rs",
            "module": "crate", "line": 6, "end_line": 14,
            "symbol_kind": "function", "language": "Rust"}],
 "edges": [{"from": 1, "to": 2, "kind": "contains"},
           {"from": 2, "to": 3, "kind": "call", "line": 10,
            "confidence": "resolved"}]}
```

`kind` is `crate`, `module`, `file`, `symbol` or `test`. An edge is `contains`,
`import`, `call` or `test`; `confidence` is `resolved` or `candidate` and is
absent on containment edges. With `--around`, the document adds `focus`,
`depth` and `direction`, and each node adds `distance`. With `--changed`, the
document adds `base` and `changes`, a changed node adds `status` and `distance`,
and a caller reached by a test edge adds `test`. The full model is in
`docs/CODE-MAP.md`.

### `semantic-diff`

There is no separate `diff` command; `semantic-diff` is the diff surface.

```json
{"changes": [{"kind": "modified", "symbol": "...", "symbol_kind": "function",
              "path": "..."}],
 "truncated": false}
```

`kind` is one of `moved`, `renamed`, `shifted`, `modified`, `added`, `removed`,
`split`, `joined`. A `moved` change has `from` and `to`; a `renamed` change has
`path`, `from` and `to`; a `shifted` change has `from_path`, `from_name`,
`to_path` and `similarity`. A `modified` or `shifted` change also has
`signature_changed`, `from_signature` and `to_signature`; `signature_changed` is
true when the declaration prefix moved.

A `split` is one symbol that became several, filed under the symbol that went
away; a `joined` is the reverse, filed under the symbol that is there now. Both
carry `coverage`, the share of the original tokens the parts explain together, and
a list of parts: `split_into` for a split, `joined_from` for a join. Each part
names its `symbol`, `symbol_kind` and `path`.

```json
{"kind": "split", "symbol": "handle", "symbol_kind": "function",
 "path": "src/rows.rs", "coverage": 0.94,
 "split_into": [{"symbol": "parse", "symbol_kind": "function",
                 "path": "src/rows.rs"},
                {"symbol": "apply", "symbol_kind": "function",
                 "path": "src/rows.rs"}]}
```

With `--noise`, the result also has a `noise` array:

```json
{"noise": [{"path": "src/format.rs", "kind": "whitespace"}]}
```

`kind` is `whitespace`, `comments` or `reordered`. `--limit` bounds `changes`
only. With `--worktree`, the result also has `base` (the base commit),
`revision` (`"worktree"`) and `worktree: true`.

### `callers`

```json
{"callers": [{"symbol": "...", "path": "...", "line": 12}]}
```

### `impact`

```json
{"impact": [{"symbol": "...", "path": "...", "line": 12}]}
```

### `affected-tests`

```json
{"base": "...", "revision": "...", "changes": 3, "breaking": false,
 "worktree": false,
 "tests": [{"path": "tests/check.rs", "symbols": ["checks"]}]}
```

`tests` is sorted by path, and each `symbols` list is sorted. Only test files that
exist in `revision` are reported. An empty `tests` array is a successful answer:
no test file is reached. With `--breaking`, `changes` counts only the signature
changes and removals that were followed, and `breaking` is true. `worktree` is
true when the comparison read the working tree; `revision` is then `"worktree"`.

### `history`

```json
{"symbol": "tokenize", "revision": "...", "path": "src/lib.rs",
 "steps": [{"commit": "...",
            "author": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
            "kind": "renamed", "signature": false,
            "path": "src/lib.rs", "symbol": "function tokenize",
            "name": "tokenize", "from_name": "parse", "from_path": null,
            "similarity": null}]}
```

`steps` is newest first and stops at the commit that added the symbol. `kind` is
`added`, `modified`, `renamed`, `moved`, `split` or `joined`; a shifted symbol is
a `renamed` or `moved` step with `similarity`. A `split` step says the symbol is
one part of one that became several, and `from_name`/`from_path` name the symbol
it came from, with `similarity` carrying the coverage. `from_name` is set on a rename, `from_path` on a
move. `signature` says whether that step changed the declaration prefix. The
`--limit` bounds the commits walked, not the steps returned.

### `blame`

```json
{"path": "src/lib.rs", "revision": "...",
 "symbols": [{"name": "parse", "kind": "function", "start_line": 1,
              "end_line": 3, "commit": "...",
              "author": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
              "change": "modified", "signature": false}]}
```

Each symbol is attributed to the commit that last changed it. `change` is the kind
of that last change. A symbol whose change was not found within `--limit` has no
`commit`; the rest of its entry is still present.

### `raft`

```json
{"members": [{"id": 1, "address": "local", "voter": true, "leader": true}]}
```

`raft add-node` and `raft remove-node` report the node id:

```json
{"id": 2, "added": true}
{"id": 2, "removed": true}
```

### `index`

```json
{"artifacts": [{"kind": "semantic-rust", "subject": "...", "schema": 2,
                "oid": "...", "length": 812}],
 "count": 1}
```

`index verify` reports problems instead:

```json
{"problems": [{"kind": "tree", "subject": "...", "schema": 1,
               "message": "artifact ... declares ... but hashes to ..."}],
 "checked": 4}
```

The envelope is `ok: false` when `problems` is not empty. `index publish` and
`index fetch` report the manifest and the number of artifacts. A signed publish
also names the envelope object and the public key; a signed fetch sets `signed`,
`verified` (true only when `--verify-key` matched) and names the signer:

```json
{"manifest": "...", "artifacts": 2, "signed_manifest": "...", "signer": "..."}
{"manifest": "...", "artifacts": 2, "signed": true, "verified": true, "signer": "..."}
```

`index keygen --json` reports the public key and the file that holds the secret
key:

```json
{"public_key": "...", "secret_key": "signing.key"}
```

### `review`

`review --json` requires `--once`.

```json
{"from": "HEAD~1", "to": "HEAD", "view": "impact", "frame": "..."}
```

`frame` is the same fixed-size text the `--once` screen prints.

### `approve`

```json
{"branch": "topic", "commit": "...", "ready": true, "changed": true}
```

`commit` is absent when the branch was not found and nothing was dropped.

### `integrate --all`

```json
{"integrated": 2, "remaining": [], "notes": []}
```

`notes` records branches dropped because they were gone, moved or invalid.

### `hook`

```json
{"dir": ".etymon/hooks", "disabled": false,
 "hooks": [{"name": "pre-commit", "kind": "aborting",
            "summary": "before a commit is written",
            "installed": true, "path": ".etymon/hooks/pre-commit"}]}
```

`kind` is `aborting` or `advisory`; `disabled` says whether `ETYMON_NO_HOOKS` is
set. `etymon hook run` prints the hook's own output, not an envelope.

### `audit`

`keygen`:

```json
{"secret_key": ".etymon/audit.key", "public_key": "<hex>",
 "public_key_file": ".etymon/audit.pub"}
```

`checkpoint`:

```json
{"checkpoint": 12, "entry": 13, "signature": "<hex>", "public_key": "<hex>"}
```

`checkpoint` is the attested sequence and `entry` is the checkpoint entry's own
sequence.

`verify`:

```json
{"checkpoints": 3, "entries": 40, "last_sequence": 39,
 "last_signature": "<hex>", "errors": []}
```

`ok` is false when `errors` is non-empty; the process exits unsuccessfully.
`entries` is the sequence of the last retained entry and `checkpoints` counts
the verified ones. `last_sequence` and `last_signature` are absent when no
checkpoint verified.

### `fsck`

```json
{"checked": 12, "reachable": 11, "dangling": ["..."], "dangling_total": 1,
 "truncated": false, "errors": [], "warnings": []}
```

`ok` is false when `errors` is non-empty; the process exits unsuccessfully.
`warnings` holds the checks that found a valid but unportable object, such as a
tree holding `Foo.rs` and `foo.rs`; a warning does not change `ok` or the exit
status. With `--recursive`, the top-level `warnings` is the count and each
repository object carries its own list.
`fsck --audit-key <public key>` also verifies the signed checkpoints and adds
each failure to `errors`. With `--recursive`, the envelope also has
`repositories`, one object per checked repository with `repository`, `checked`,
`reachable`, `dangling`, `dangling_total`, `truncated`, `errors` and
`warnings`; the
top-level counters are sums and top-level `errors` are prefixed with the
repository label.

### `gc`

A dry run:

```json
{"dry_run": true, "epochs": ["..."], "checked": 12, "reachable": 11,
 "would_remove": ["..."], "would_remove_total": 1, "truncated": false}
```

A real run uses `removed` and `removed_total` instead of `would_remove`. With
`--recursive`, the envelope also has `repositories`, one object per repository
with the same fields plus `repository`; `checked`, `reachable` and
`changed_total` are sums.

Epoch commands carry `action`:

```json
{"action": "epoch-open", "epoch": "...", "commit": "...", "roots": 9}
{"action": "epoch-list", "epochs": [{"epoch": "...", "commit": "...", "roots": 9}]}
{"action": "epoch-close", "epoch": "...", "changed": true}
```

### `dictionary`

The inspect form lists the current dictionary and every known one:

```json
{"current": "3fa49c9a", "dictionaries": [{"id": "3fa49c9a", "bytes": 16384}],
 "trained": null, "applied": null, "pruned": null}
```

`--train` fills `trained`; `--apply` runs a repack and puts the repack result in
`applied`; `--prune` fills `pruned`:

```json
{"current": "...", "dictionaries": [{"id": "...", "bytes": 16384}],
 "trained": {"id": "...", "bytes": 16384, "path": ".etymon/dicts/....dict"},
 "applied": {"dry_run": false, "checked": 12, "rewritten": 5,
             "would_rewrite": 0, "objects_before": 12, "objects_after": 12,
             "bytes_before": 100, "bytes_after": 80, "pruned": 0,
             "would_prune": 0},
 "pruned": {"removed": ["..."], "kept": ["..."]}}
```

`--train --apply` trains and repacks in one command. `--prune` removes only
dictionary files that no existing object frame names and that are not the
current one.

### `repack`

A dry run computes the new bytes without writing:

```json
{"dry_run": true, "checked": 12, "rewritten": 0, "would_rewrite": 5,
 "objects_before": 12, "objects_after": null, "bytes_before": 100,
 "bytes_after": null, "pruned": 0, "would_prune": 0}
```

A real run fills `rewritten`, `objects_after` and `bytes_after`. `--progress`
writes only progress lines to stderr, never to stdout. `--prune` runs the same
reachability sweep as `gc` after rewriting; its result is `pruned` (or
`would_prune` in a dry run).
