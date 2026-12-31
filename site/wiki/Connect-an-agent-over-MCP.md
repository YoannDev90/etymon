<!-- etymon-source: guides/mcp.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon mcp serve` speaks the Model Context Protocol on stdin and stdout, so an
agent harness can ask etymon questions without shelling out and parsing text.

```sh
etymon mcp serve --repository /path/to/repository
```

Most harnesses take a server entry like this:

```json
{
  "mcpServers": {
    "etymon": {
      "command": "etymon",
      "args": ["mcp", "serve", "--repository", "/path/to/repository"]
    }
  }
}
```

## What it serves

Nine read-only tools, each a wrapper over a query the CLI already has, and each
answering with the same JSON envelope as the CLI's `--json` form:

| tool | backed by |
| --- | --- |
| `etymon_symbols` | `symbols` |
| `etymon_map` | `map` |
| `etymon_context` | `context` |
| `etymon_callers` | `callers` |
| `etymon_impact` | `impact` |
| `etymon_affected_tests` | `affected-tests` |
| `etymon_history` | `history` |
| `etymon_semantic_diff` | `semantic-diff` |
| `etymon_doctor` | `doctor` |

## What it refuses

The server is read-only. A write verb is refused by name, and a path argument
that is absolute or contains `..` is refused, so a tool cannot reach outside the
repository it was started on. Every query runs with `ETYMON_NO_DAEMON=1`: the
server never starts the daemon that owns the index.

A query that fails is not a protocol error. It comes back as a result with
`isError: true` and the CLI's message, which is what a model should read.

[`docs/MCP.md`](https://github.com/YoannDev90/etymon/blob/main/docs/MCP.md) is
the reference: methods, the tool table and the error codes.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
