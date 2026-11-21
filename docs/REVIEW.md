# Review

```
etymon review <old> [new]
```

A change read as code: a list of files, each holding the symbols that changed, and
a panel that says what happened to the symbol under the cursor and who calls it.

```
┌ Changes ──────────────────────────────────┐┌ Detail ─────────────────────────────────────────────┐
│src/lib.rs  2                              ││function parse                                       │
│  modified function parse                  ││                                                     │
│  added    function new_helper             ││the body changed, the name did not                   │
│src/render.rs  1                           ││                                                     │
│  modified function render                 ││called by 1                                          │
│                                           ││  render  src/render.rs:4                            │
│                                           │└─────────────────────────────────────────────────────┘
│                                           │┌ Body ───────────────────────────────────────────────┐
│                                           ││- pub fn parse(input: &str) -> usize {               │
│                                           ││-     tokenize(input) * 2                            │
│                                           ││+ pub fn parse(input: &str, twice: bool) -> usize {  │
│                                           ││+     let tokens = tokenize(input);                  │
│                                           ││+     if twice {                                     │
│                                           ││+         tokens * 2                                 │
│                                           ││+     } else {                                       │
│                                           ││+         tokens                                     │
│                                           ││+     }                                              │
│                                           ││  }                                                  │
└───────────────────────────────────────────┘└─────────────────────────────────────────────────────┘
q quit   j/k move   2/5
```

`j`/`k` or the arrow keys move, `q` or `Esc` quit.

## Why the state is a plain struct

The screen is a function of [`App`]: the list is built once, drawing only reads it,
and the event loop does nothing but move a cursor. That is what lets the whole
interface be tested without a terminal, through `render_once`, which draws into a
ratatui `TestBackend` and returns the buffer as text.

`review --once` uses the same function at a fixed 100x24, so the output is the same
everywhere. It is also what runs when stdout is not a terminal, which means an
agent can read the review as text.

## What it shows, and what it does not

Each change is one of the verbs of `semantic-diff`: `added`, `removed`, `modified`,
`renamed`, `moved`. A symbol that moved is filed under the file it lives in now,
not the one it left.

The detail panel shows the callers the graph knows about. It says "no caller known
in this repository" rather than nothing, because the two mean different things: no
caller, or a caller the extractor could not see, such as a call inside a macro.

## The body pane

The bottom right shows the symbol itself: the lines it had, the lines it has. The
comparison is `body_diff` in `etymon-semantic`, not in this crate, so an agent and a
human read the same lines.

It is a line comparison and nothing more, and that is on purpose: the semantic work
already happened when the pair was chosen. Comparing the bodies of two symbols that
are known to be the same function is a solved problem, and a cleverer algorithm
there would only be a source of surprises.

Three lines of context are kept around each change, and longer runs of unchanged
lines collapse to a count. A body larger than a million line pairs is reported as
wholly replaced rather than compared, which keeps a pathological file from
allocating a table nobody asked for.
