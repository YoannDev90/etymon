<!-- etymon-source: guides/code-map.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon map` turns one revision into a graph. The same graph feeds agents through
a versioned JSON document and humans through a self-contained HTML view.

The repository never needs this graph. It is derived from the per-blob extracts,
joined at query time. A call written inside a macro is invisible, a method
reached through a value is invisible, and an import that cannot be resolved is
not guessed. Those limits are part of the answer.

## The command

```sh
etymon map                    # HEAD, human summary
etymon map <revision>         # one commit, tag or branch
etymon map HEAD --json        # versioned JSON
etymon map HEAD --html map.html
etymon map --around parse --depth 2 --direction callers
etymon map --changed <old> <new>
```

`REVISION` defaults to `HEAD`. The human form prints the revision, the crate name
and counts by node and edge kind.

```console
$ etymon map HEAD
revision 982841796f4c6e34...
crate etymon
nodes: 4 crate, 19 module, 141 file, 1289 symbol, 212 test
edges: 1549 contains, 46 import, 2101 call, 206 test
```

## Nodes

Every node has a dense integer identifier, valid only inside one document.

| Kind | Meaning | Important fields |
| --- | --- | --- |
| `crate` | repository root | `name` |
| `module` | module path such as `crate::parse` | `name`, `module` |
| `file` | a path in the revision | `path` |
| `symbol` | a declaration from an extract | `name`, `path`, `line`, `end_line`, `symbol_kind` |
| `test` | a file under `tests/`, in its own `test::` module | `name`, `path` |

A symbol also carries its `module` and `language`. The fingerprint is not
exported: it is useful for comparing revisions, not for drawing a map, and it
costs tokens without helping navigation.

## Edges

| Kind | From | To | Meaning |
| --- | --- | --- | --- |
| `contains` | crate | module, file | the root owns every module and file |
| `contains` | module | file | a file stands for this module |
| `contains` | file | symbol | the declaration is in this file |
| `contains` | module | symbol | the declaration belongs to this module |
| `import` | file | module or symbol | the import resolves to that target |
| `call` | symbol | symbol | the caller names the callee |
| `test` | test symbol | symbol | a test calls library code |

An edge carries `line` when the source names one, and `confidence`:

- `resolved`: the extractor resolved the name in its file, the import table
  resolved a candidate to exactly one symbol, or a call written as a path
  (`crate::parse::tokenize()`, `super::helper()`) matched that path exactly;
- `candidate`: the name was imported but no target could be resolved. The edge
  points at the module the import names, not at a guessed symbol.

A candidate never becomes a call. A wrong edge is worse than no edge.

## JSON

```json
{
  "schema": 1,
  "command": "map",
  "ok": true,
  "revision": "982841796f4c6e34ec2403b28f7297633caf2ba5",
  "nodes": [
    {"id": 0, "kind": "crate", "name": "etymon", "module": "crate"},
    {"id": 1, "kind": "file", "path": "src/lib.rs", "module": "crate"},
    {"id": 2, "kind": "symbol", "name": "parse", "path": "src/lib.rs",
     "module": "crate", "line": 6, "end_line": 14,
     "symbol_kind": "function", "language": "Rust"}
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
`truncated` is always false in version 1; a later token budget may set it.

## Focus a call neighbourhood

```sh
etymon map HEAD --around tokenize
etymon map HEAD --around tokenize --depth 3 --direction callers
etymon map HEAD --around Parser::new --depth 1 --direction callees
```

`--around` keeps only the resolved call neighbourhood of a symbol, bare or
qualified. `--depth` counts hops and defaults to 2. `--direction` is `callers`,
`callees` or `both`.

A focused document adds `focus`, `depth` and `direction`; each node adds its
`distance` from the seeds. Identifiers are remapped so the focused document is
still dense.

## Changed symbols

```sh
etymon map --changed <old> <new>
etymon map --changed <old> <new> --json
```

This keeps the symbols `semantic-diff` reports between the two revisions, plus
their direct callers in the new revision. A changed node has `distance` 0 and a
`status`:

| Status | Meaning |
| --- | --- |
| `added` | the symbol exists only in the new revision |
| `removed` | the symbol exists only in the old revision |
| `changed` | same path and name, different body |
| `moved` | same fingerprint, different path |
| `renamed` | same fingerprint, different name |

A caller has `distance` 1, and `test` when the edge is a test edge. A removed
symbol keeps the path and lines it had in the old revision. The document carries
`base` and `revision`. Only resolved call and test edges are kept; containment
edges are not, because the point is a small answer.

## HTML

```sh
etymon map HEAD --html map.html
xdg-open map.html
```

The file contains the graph JSON, the styles and the renderer. It loads nothing
from the network. See [Search and navigate the map](Search-and-navigate-the-map)
for the controls.

## Limits

- Extraction is syntactic. Calls inside macros and calls through values are not
  resolved.
- An import that cannot be resolved produces a `candidate` edge to a module, not
  a call to a guessed symbol.
- A test file is not part of the symbol index, but the call graph reads it with a
  `test::` module name, so a change can reach its tests.
- The graph is for one revision. Use `--changed` or `semantic-diff` to compare
  two.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
