<!-- etymon-source: reference/json.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`--json` is the machine-readable form of a command. It is a global flag, so it
can appear before or after the command name. Without it, output is the human
text.

Not every command implements JSON. A command that does not returns a structured
`unsupported_json` error instead of mixing text into stdout. Check the support
table before writing a script.

## Envelope

A supported command returns one JSON object on stdout:

```json
{"schema": 1, "command": "log", "ok": true}
```

| Field | Meaning |
| --- | --- |
| `schema` | integer schema version; version 1 is described here |
| `command` | the command that produced the result |
| `ok` | `true` for a result, `false` for a structured error |

A failure:

```json
{"schema": 1, "command": "status", "ok": false,
 "error": {"code": "command_failed", "message": "not a repository: /tmp/x/."}}
```

Stable error codes:

| Code | Meaning |
| --- | --- |
| `invalid_arguments` | the command line could not be parsed |
| `command_failed` | the command ran and failed |
| `unsupported_json` | the command has no JSON form |

A JSON run writes only JSON to stdout. Diagnostics go to stderr. The process exit
status still reports failure, even when a JSON error object was printed.

## Support

| Command | JSON | Notes |
| --- | --- | --- |
| `status` | yes | |
| `update` | yes | check or install |
| `branch` | yes | list, create, `--contains` |
| `tag` | yes | list, create, delete |
| `clone`, `fetch`, `push`, `pull` | yes | remote refs workflow |
| `log` | yes | |
| `fsck` | yes | |
| `hook` | yes | list; `hook run` is not |
| `approve` | yes | |
| `map` | yes | not with `--html` |
| `semantic-diff` | yes | |
| `callers` | yes | |
| `impact` | yes | |
| `review --once` | yes | `--json` requires `--once` |
| `backup` | yes | |
| `restore-backup` | yes | |
| `audit` | yes | |
| `history` | yes | |
| `blame` | yes | |
| `affected-tests` | yes | |
| `index` | yes | |
| `raft` | yes | |
| `update` | yes | |
| `gc` | yes | including `gc epoch` |
| `repack` | yes | |
| `dictionary` | yes | |
| `git import`, `git export` | yes | |
| `init`, `commit`, `sync`, `reflog`, `integrate`, `checkout` | no | |
| `symbols`, `conflicts` | no | |
| `workspace`, `lease`, `claim` | no | |
| `hash-object`, `cat-file`, `write-tree`, `commit-tree` | no | print one identifier or payload |
| `daemon`, `token`, `cas` | no | |
| `completion` | no | prints a shell script |
| `snapshot` | internal | prints a bare `{"sequence": N}`, not an envelope |

## Repository

### `status`

```json
{"clean": false, "added": ["new.rs"], "modified": ["lib.rs"], "deleted": []}
```

Paths are rendered lossily as UTF-8, like the human output. `clean` is true when
all three lists are empty.

### `update`

```json
{"current": "0.3.0", "latest": "0.4.0", "updated": false, "available": true}
```

After an install the document has `previous`, `current`, `updated: true`,
`available: false` and `directory`. With `--check`, nothing is installed and
`available` says whether a newer release exists.

### `branch`

Listing:

```json
{"branches": [{"name": "main", "commit": "..."}]}
```

Listing the branches that contain a revision:

```json
{"branches": [{"name": "main", "commit": "..."}], "contains": "..."}
```

Creating a branch:

```json
{"branch": "topic", "commit": "...", "changed": true}
```

`changed` is false when the branch already pointed at that commit.

### `tag`

Listing returns every tag and its type:

```json
{"tags": [{"name": "v1", "ref": "refs/tags/v1", "object": "...",
           "target": "...", "type": "commit", "annotated": true,
           "message": "Release one"}]}
```

Creating returns the new ref and the object it names:

```json
{"name": "v1", "ref": "refs/tags/v1", "object": "...",
 "target": "...", "type": "commit", "annotated": false}
```

Deleting returns:

```json
{"name": "v1", "deleted": true, "object": "..."}
```

### `clone`

```json
{"remote": "host:8080", "path": "/tmp/copy", "branch": "main",
 "refs": 3, "objects": 42}
```

### `fetch`

```json
{"remote": "origin", "server": "host:8080",
 "updated": ["refs/remotes/origin/main"]}
```

`updated` is empty when the remote had nothing new.

### `push`

```json
{"remote": "origin", "server": "host:8080", "branch": "main",
 "old": "...", "new": "...", "objects": 7, "tags": 1, "up_to_date": false}
```

`old` is the zero id when the remote branch did not exist. `objects` counts the
objects uploaded by this push, and `tags` counts local tags sent because
`--tags` was given. `up_to_date` is true when the push had nothing to move: it
then sends nothing, runs no `pre-push` hook, and reports `objects` and `tags` as
zero.

### `pull`

```json
{"remote": "origin", "server": "host:8080", "branch": "main", "merged": true}
```

### `log`

```json
{"commits": [{"oid": "...", "tree": "...", "parents": ["..."],
              "author": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
              "committer": {"name": "...", "email": "...", "time": 0, "tz": "+0000"},
              "message": "..."}],
 "truncated": false}
```

`parents` is empty for the root commit. `time` is seconds since the Unix epoch.
`--limit N` truncates the list and sets `truncated` when more commits existed.

### `hook`

```json
{"dir": ".etymon/hooks", "disabled": false,
 "hooks": [{"name": "pre-commit", "kind": "aborting",
            "summary": "before a commit is written",
            "installed": true, "path": ".etymon/hooks/pre-commit"}]}
```

`kind` is `aborting` or `advisory`; `disabled` says whether `ETYMON_NO_HOOKS` is
set. `etymon hook run` prints the hook's own output, not an envelope.

### `fsck`

```json
{"checked": 7, "reachable": 6, "dangling": ["..."], "dangling_total": 1,
 "truncated": false, "errors": []}
```

`checked` counts every object visited. A dangling object is unreachable, not
corrupt. `errors` is the only corruption signal.

## History

### `approve`

```json
{"branch": "topic", "commit": "...", "ready": true, "changed": true}
```

`commit` is absent when the branch was not found and nothing was dropped.

## Semantic

### `map`

```json
{"revision": "...", "truncated": false,
 "nodes": [{"id": 1, "kind": "file", "path": "src/lib.rs", "module": "crate",
            "name": "lib.rs", "language": "rust"},
           {"id": 2, "kind": "symbol", "name": "parse", "path": "src/lib.rs",
            "module": "crate", "line": 6, "end_line": 14,
            "symbol_kind": "function", "language": "rust"}],
 "edges": [{"from": 1, "to": 2, "kind": "contains"},
           {"from": 2, "to": 3, "kind": "call", "line": 10,
            "confidence": "resolved"}]}
```

`kind` is `crate`, `module`, `file`, `symbol` or `test`. An edge is `contains`,
`import`, `call` or `test`. `confidence` is `resolved` or `candidate` and is
absent on containment edges. `language` is the lower-case language name.

With `--around`, the document adds `focus`, `depth` and `direction`; each node
adds `distance`.

With `--changed`, the document adds `base` and a numeric `changes` count; a
changed node adds `status` and `distance`, and a caller reached by a test edge
adds `test`.

`--html` and `--json` cannot be combined.

### `semantic-diff`

```json
{"changes": [{"kind": "renamed", "symbol": "c", "symbol_kind": "function",
              "path": "lib.rs", "from": "b", "to": "c"},
             {"kind": "modified", "symbol": "a", "symbol_kind": "function",
              "path": "lib.rs"}],
 "truncated": false}
```

`kind` is one of `moved`, `renamed`, `shifted`, `modified`, `added`, `removed`.
A `moved` change carries `from` and `to` paths; a `renamed` change carries the
old and new names; a `shifted` change carries `from_path`, `from_name`,
`to_path` and `similarity`.

### `callers`

```json
{"callers": [{"symbol": "a", "path": "lib.rs", "line": 1}]}
```

Only direct callers are listed.

### `impact`

```json
{"impact": [{"symbol": "a", "path": "lib.rs", "line": 1}]}
```

Nearest first. A test caller is marked in the human output; the JSON body has no
separate test flag.

### `review`

`review --json` requires `--once`.

```json
{"from": "...", "to": "...", "view": "impact", "frame": "..."}
```

`view` is `impact`, `changes` or `queue`, or `null` when the default was used.
`frame` is the same fixed-size text the `--once` screen prints.

## Storage

### `backup`

```json
{"bytes": 4338, "entries": 11, "digest": "...", "daemon_stopped": false}
```

`digest` covers the manifest and every copied file. `--stop-daemon` sets
`daemon_stopped`.

### `restore-backup`

```json
{"bytes": 4338, "entries": 11, "digest": "...", "verified": true}
```

`verified` is false only with `--no-verify`.

### `gc`

A dry run:

```json
{"dry_run": true, "epochs": [], "checked": 7, "reachable": 6,
 "would_remove": ["..."], "would_remove_total": 1, "truncated": false}
```

A real run uses `removed` and `removed_total` instead of `would_remove`.

Epoch commands carry `action`:

```json
{"action": "epoch-open", "epoch": "...", "commit": "...", "roots": 9}
{"action": "epoch-list", "epochs": [{"epoch": "...", "commit": "...", "roots": 9}]}
{"action": "epoch-close", "epoch": "...", "changed": true}
```

### `dictionary`

```json
{"current": null, "dictionaries": [], "trained": null, "applied": null, "pruned": null}
```

`--train` fills `trained`; `--apply` runs a repack and puts the repack result in
`applied`; `--prune` fills `pruned`.

### `repack`

```json
{"dry_run": true, "checked": 7, "rewritten": 0, "would_rewrite": 0,
 "objects_before": 7, "objects_after": null, "bytes_before": 510,
 "bytes_after": null, "pruned": 0, "would_prune": 0}
```

A real run fills `rewritten`, `objects_after` and `bytes_after`. `--progress`
writes only progress lines to stderr, never to stdout.

## Network

### `git import` and `git export`

```json
{"blobs": 4, "trees": 3, "commits": 2, "tags": 1, "refs": 2,
 "skipped": ["refs/pull/1/head: object is missing"], "clean": false}
```

`clean` is true when `skipped` is empty. The two commands share the schema; the
`command` field says `git-import` or `git-export`.

## Consuming the output

Use `jq` or a typed client. Check `ok` before reading the body, and check
`schema` before trusting the field names:

```sh
etymon log --json | jq -r 'select(.ok) | .commits[] | .oid'
etymon map HEAD --json | jq '.nodes[] | select(.kind == "symbol") | .name'
etymon fsck --json | jq '.errors'
etymon branch --json | jq -r '.branches[].name'
```

A non-zero exit status means the command failed, even when a JSON object was
printed. `ok` is the in-band signal; the exit status is the process signal.

## What is not JSON

`etymon init`, `etymon commit`, `etymon reflog`, `etymon symbols`,
`etymon conflicts`, the workspace and lease commands, the plumbing commands, and
the network servers print human text only. `etymon commit --json` returns:

```json
{"schema": 1, "command": "commit", "ok": false,
 "error": {"code": "unsupported_json", "message": "--json is not supported for this command"}}
```

Do not parse the human text of those commands in a long-lived script. Use the
supported JSON command, or read the identifier the plumbing command prints on
its single output line.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
