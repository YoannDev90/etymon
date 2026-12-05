<!-- etymon-source: guides/map-search.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

The HTML map is a single self-contained file. It contains the graph, the styles
and the renderer; it loads nothing from the network.

```sh
etymon map HEAD --html map.html
xdg-open map.html
```

For a large repository the whole graph is too dense to read as dots alone. The
left panel is the part that makes it usable: search, filters, a result list and a
details panel.

## The layout

| Area | What it does |
| --- | --- |
| Search box | Filters symbols by name, path or module |
| Result list | Click a result to select it; `Enter` selects the first |
| `tests` | Show or hide test nodes |
| `hide isolated` | Hide symbols with no call edge (on by default) |
| `rotate` | Turn the slow auto-rotation on or off |
| Module select | Keep one module, or all modules |
| Details panel | Selected symbol, its callers and its callees |
| Canvas | Drag to rotate, wheel to zoom, double-click to reset |

## Search

Type a fragment of a symbol name, a path or a module:

```text
parse
crates/etymon-cli/src/semantic.rs
crate::etymon-daemon::server
```

Matching is case-insensitive and covers all three fields. Results are ordered:

1. exact name;
2. name prefix;
3. name contains;
4. path contains;
5. everything else;
6. by number of calls.

The graph dims every non-matching node and draws a yellow ring around each match.
Only the first few matches get a text label; the result list is the reliable
place to read names.

Press `/` anywhere outside the search box to focus it. `Enter` selects the first
result. `Esc` clears the search and the selection.

## Select a symbol

Click a result, or click a node on the canvas. The selection:

- turns the node white;
- dims every node that is not a direct neighbour;
- colours outgoing call edges cyan and incoming call edges amber;
- fills the details panel.

The details panel shows:

```text
Daemon::handle_authorized
kind        method
module      crate::crates::etymon-daemon::server
path        crates/etymon-daemon/src/server.rs:203
calls       37
language    rust
callers (3)
  ← Daemon::handle_as
  ← Daemon::handle_peer
  ← Daemon::connection_tls
callees (34)
  → Daemon::advance
  → Daemon::append
  → Daemon::tree
  ...
```

Clicking a caller or callee selects it, so you can walk the graph without going
back to the search box. Duplicate call sites are collapsed in the list: a symbol
that calls `denied` twelve times appears once.

## Filters

`tests` is on by default. Turn it off to see only library symbols.

`hide isolated` is on by default. A symbol with no call edge is a dot that cannot
lead anywhere in the call graph; hiding it makes the map much smaller. Turn it
off to see every declaration, including files with no calls.

The module select keeps one module. This is the fastest way to make a large graph
readable:

```text
all modules
crate::crates::etymon-cas
crate::crates::etymon-cas::http
crate::crates::etymon-daemon
crate::crates::etymon-daemon::server
...
```

The counts in the header update to `visible / total symbols` and `visible calls`.

## Rotate and zoom

- Drag: rotate.
- Wheel: zoom between 0.25x and 8x.
- Double-click: reset rotation and zoom.
- `rotate`: slow automatic rotation. It is off by default and stops when you
  select a symbol.

The map is a 3D cloud: modules are placed around a sphere, their symbols in a
small cloud around each module. Node size grows with the number of calls. Colour
is derived from the module name, so the same module keeps the same colour.

## Keyboard

| Key | Action |
| --- | --- |
| `/` | focus the search box |
| `Enter` | select the first result |
| `Esc` | clear the search and selection |
| `Tab` | move focus between controls |

## Recipes

### Find who calls a function

```sh
etymon map HEAD --html map.html
```

Search the function name, select it, read `callers` in the details panel.

### Start from a change

```sh
etymon map --changed <old> <new> --html changed.html
```

Changed symbols are the seeds. Their direct callers in the new revision are
included, so the map answers "what does this change touch next?".

### Explore one direction

```sh
etymon map HEAD --around parse --depth 3 --direction callers --html callers.html
etymon map HEAD --around parse --depth 3 --direction callees --html callees.html
```

A focused document is much smaller and already carries `distance`; the HTML view
uses the same search and details.

### Keep one module

Choose the module in the select. This is useful when a crate has hundreds of
files and you only care about one subsystem.

## Troubleshooting

**The page is blank.** The canvas needs a non-zero size. A browser that blocks
local file scripts may need a local server:

```sh
python3 -m http.server 8000
# open http://localhost:8000/map.html
```

**The graph is too dense.** Keep `hide isolated` on, turn `tests` off, or select
a module. Then search for the symbol you want.

**A call is missing.** Extraction is syntactic. Calls inside macros and calls
through variables are not resolved. Check `etymon callers <name>` for the same
answer.

**A label is missing.** Labels are drawn only for the selection, the hovered
node and the first few search matches. The result list always has the name.

## Size

The file grows with the number of nodes and edges. A 2,000-symbol repository
produces a file around 1 MiB; a 20,000-symbol repository is several MiB. It is
still one file and opens without a server. For a smaller document, use
`--around`, `--changed` or `--json` and render only what you need.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
