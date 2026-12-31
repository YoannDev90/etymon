# MCP

`etymon mcp serve [--repository <path>]` is a read-only
[Model Context Protocol](https://modelcontextprotocol.io) server over stdin and
stdout. It exists because every agent harness speaks MCP: without it an agent
shells out to `etymon`, parses text and rebuilds the same prompts.

The server is a transport, not a feature. Each tool is a thin wrapper over a
query the CLI already has, and its answer is the JSON envelope the CLI prints
with `--json`, so there is one implementation and one schema per query.

## Read-only by construction

- No tool writes the log, the worktree, a workspace or an object. A write verb
  (`etymon_commit`, `etymon_gc`, `etymon_task`, `etymon_checkout`, `etymon_merge`,
  `etymon_push`, `etymon_sync`, `etymon_repack`, `etymon_restore`,
  `etymon_reset`) is refused by name with `-32001`.
- A path argument that is absolute or contains `..` is refused with `-32001`, so
  a tool cannot reach outside the configured repository.
- Every query runs with `ETYMON_NO_DAEMON=1`: the server never starts the daemon
  that owns the index.
- The server never spawns a shell and never runs user code. It runs this same
  binary with `--json`, once per call.

## Transport

JSON-RPC 2.0, one message per line, so a response is one line. A client whose
body contains newlines may frame it LSP-style:

```text
Content-Length: 96

{"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}
```

A notification (a request without `id`) gets no answer. The server stops when
the client closes stdin.

## Methods

| method | answer |
| --- | --- |
| `initialize` | `protocolVersion`, `capabilities.tools`, `serverInfo` |
| `notifications/initialized` | nothing; it is a notification |
| `ping` | `{}` |
| `tools/list` | every tool with its `inputSchema` |
| `tools/call` | `content` with the query's JSON as text, and `isError` |

## Tools

| tool | arguments | backed by |
| --- | --- | --- |
| `etymon_symbols` | `path` | `symbols` |
| `etymon_map` | `rev`, `around`, `depth`, `direction` | `map` |
| `etymon_context` | `symbol`, `rev`, `path`, `body`, `callers`, `calls`, `tests` | `context` |
| `etymon_callers` | `name`, `rev` | `callers` |
| `etymon_impact` | `name`, `rev` | `impact` |
| `etymon_affected_tests` | `old`, `new`, `breaking` | `affected-tests` |
| `etymon_history` | `symbol`, `rev`, `path`, `limit` | `history` |
| `etymon_semantic_diff` | `old`, `new`, `noise` | `semantic-diff` |
| `etymon_origin` | `symbol`, `rev`, `threshold`, `limit` | `origin` |
| `etymon_dead_code` | `rev`, `path` | `dead-code` |
| `etymon_doctor` | `deep` | `doctor` |

## Errors

Errors are values, not process exits. A broken repository answers every call with
`isError: true` and keeps serving.

| code | meaning |
| --- | --- |
| `-32700` | the frame is not JSON |
| `-32600` | the request has no method |
| `-32601` | the method is not implemented |
| `-32602` | a required argument is missing or empty |
| `-32001` | a write verb, or a path that leaves the repository |
| `-32002` | no tool with that name |

A tool that runs but fails (an unknown symbol, a bad revision) is not a
JSON-RPC error: it is a result with `isError: true` and the CLI's message as
text, which is what a model should read.

## Session

```text
→ {"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}
← {"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2024-11-05",...}}
→ {"jsonrpc":"2.0","method":"notifications/initialized"}
→ {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"etymon_callers","arguments":{"name":"parse"}}}
← {"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"{\"callers\":[...],\"command\":\"callers\",\"ok\":true,\"schema\":1}"}],"isError":false}}
```
