# Code map

`etymon map` turns one revision into a graph of modules, files, symbols, imports
and calls. The same graph feeds two clients:

- agents, through a versioned JSON document that they can query without reading
  every file;
- humans, later, through a rendered map.

The repository never needs this graph. Extraction is already syntactic and
per-blob; this document only says how those extracts are joined.

## Why a separate graph

`etymon semantic-diff` compares two revisions, `callers` walks the reverse call
graph, and `impact` walks it breadth first. `etymon map` exposes the underlying
graph once, so a client can ask its own question without a new command for every
shape of answer.

The graph is not a compiler. It inherits the limits of extraction:

- a call written inside a macro is invisible;
- a method reached through a value is invisible;
- an import that cannot be resolved is not guessed.

Those limits are part of the answer. An edge carries its confidence, and an
unresolved call is reported with `candidate` rather than promoted to a call.

## Nodes

Every node has a local identifier, a kind and a label. Identifiers are dense
integers, valid only within one document.

| kind | meaning | important fields |
| --- | --- | --- |
| `crate` | the repository root, named after it | `name` |
| `module` | a module path such as `crate::parse` | `name`, `module` |
| `file` | a path in the revision | `path` |
| `symbol` | a declaration from an extract | `name`, `path`, `line`, `end_line`, `symbol_kind` |
| `test` | a file under `tests/`, in its own `test::` module | `name`, `path` |

A symbol node also carries the module it belongs to and its language. The
fingerprint is deliberately not exported: it is useful for comparing revisions,
not for drawing a map, and it costs tokens without helping navigation.

## Edges

| kind | from | to | meaning |
| --- | --- | --- | --- |
| `contains` | crate | module, file | the root owns every module and file |
| `contains` | module | file | a file stands for this module |
| `contains` | file | symbol | the declaration is in this file |
| `contains` | module | symbol | the declaration belongs to this module |
| `import` | file | module or symbol | the import resolves to that target |
| `call` | symbol | symbol | the caller names the callee |
| `test` | test symbol | symbol | a test calls library code |

An edge also carries `line` when the source names one, and `confidence`:

- `resolved`: the extractor resolved the name in its file, or the import table
  resolved a candidate to exactly one symbol;
- `candidate`: the name was imported but no target could be resolved. The edge
  points at the module the import names, not at a guessed symbol.

A candidate never becomes a call. This is the same rule as the extractor: a
wrong edge is worse than no edge.

## Command

```sh
etymon map [REVISION]
etymon map [REVISION] --json
etymon map --around tokenize --depth 2 --direction callers
etymon map --around tokenize --depth 2 --html map.html
```

`REVISION` defaults to `HEAD`. The human form prints the revision, the crate
name and counts by node and edge kind. The JSON form is the document below.

`--around` keeps only the resolved call neighbourhood of a symbol, bare or
qualified. `--depth` counts hops and defaults to 2; `--direction` is `callers`,
`callees` or `both`. A focused document carries `focus`, `depth` and
`direction`, and each node carries its `distance` from the seeds. Identifiers
are remapped so the focused document is still dense.

## JSON v1

```json
{
  "schema": 1,
  "command": "map",
  "ok": true,
  "revision": "982841796f4c6e34ec2403b28f7297633caf2ba5",
  "nodes": [
    {"id": 0, "kind": "crate", "name": "etymon", "module": "crate"},
    {"id": 1, "kind": "file", "path": "src/lib.rs", "module": "crate"},
    {"id": 2, "kind": "symbol", "name": "parse", "path": "src/lib.rs", "module": "crate", "line": 6, "end_line": 14, "symbol_kind": "function", "language": "Rust"}
  ],
  "edges": [
    {"from": 0, "to": 1, "kind": "contains"},
    {"from": 1, "to": 2, "kind": "contains"}
  ],
  "truncated": false
}
```

The envelope is the one every JSON command uses: `schema`, `command`, `ok`.
Fields specific to the map are `revision`, `nodes`, `edges` and `truncated`.

A focused document adds `focus`, `depth` and `direction`, and each node adds
`distance`. The full document has none of those fields.

`truncated` is always false in version 1. A later token budget may set it; the
field exists now so a client does not need a new version to notice.

## Rendered view

`--html PATH` writes one self-contained file: the graph JSON, the styles and a
small canvas renderer are in the file, and it loads nothing from the network.
It is a first rendered view, not a second data model.

The renderer keeps symbol and test nodes, and resolved call and test edges. It
places modules on a sphere, puts their symbols in a small cloud around each
module, and rotates the result. Drag rotates, wheel zooms, double-click resets,
hovering shows the symbol, path and line. A focused document labels its seeds
and every node in a small graph.

Candidate edges are absent on purpose. A rendered dashed edge to a module would
suggest a call the builder has not resolved.

## Building

The builder takes `(path, module, extract)` triples for the library and for the
tests. It builds one symbol table for the repository, then resolves:

1. links, which are already local to one file;
2. calls, through the file's imports and the module table;
3. imports, to the module or symbol they name.

The graph crate has no repository or filesystem dependency. The CLI reads the
tree through the existing extract cache and passes plain extracts; the same
builder is unit-tested with hand-written extracts.

## Status

Version 1 is the full graph of one revision, as JSON and as a short human
summary, plus a resolved call neighbourhood through `--around` and a first
self-contained rendered view through `--html`. Token budgets and changed
overlays are later phases. They change the query, not the node and edge model.
