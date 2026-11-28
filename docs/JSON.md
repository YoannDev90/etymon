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

`log`, `semantic-diff`, `fsck` and `gc` accept `--limit N`. Zero, the default,
means no limit. A limited result has `truncated: true` when more entries existed
than were returned. The `*_total` fields, where present, always report the full
count.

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

### `semantic-diff`

There is no separate `diff` command; `semantic-diff` is the diff surface.

```json
{"changes": [{"kind": "modified", "symbol": "...", "symbol_kind": "function",
              "path": "..."}],
 "truncated": false}
```

`kind` is one of `moved`, `renamed`, `shifted`, `modified`, `added`, `removed`.
A `moved` change has `from` and `to`; a `renamed` change has `path`, `from` and
`to`; a `shifted` change has `from_path`, `from_name`, `to_path` and
`similarity`.

### `callers`

```json
{"callers": [{"symbol": "...", "path": "...", "line": 12}]}
```

### `impact`

```json
{"impact": [{"symbol": "...", "path": "...", "line": 12}]}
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

### `fsck`

```json
{"checked": 12, "reachable": 11, "dangling": ["..."], "dangling_total": 1,
 "truncated": false, "errors": []}
```

`ok` is false when `errors` is non-empty; the process exits unsuccessfully.

### `gc`

A dry run:

```json
{"dry_run": true, "epochs": ["..."], "checked": 12, "reachable": 11,
 "would_remove": ["..."], "would_remove_total": 1, "truncated": false}
```

A real run uses `removed` and `removed_total` instead of `would_remove`.

Epoch commands carry `action`:

```json
{"action": "epoch-open", "epoch": "...", "commit": "...", "roots": 9}
{"action": "epoch-list", "epochs": [{"epoch": "...", "commit": "...", "roots": 9}]}
{"action": "epoch-close", "epoch": "...", "changed": true}
```
