<!-- etymon-source: guides/review.mdx -->

> Generated from the [etymon documentation](https://YoannDev90.github.io/etymon/). Edit the source page, not this copy.

`etymon review` reads a change as code, not as a patch. It opens on the question a
reviewer actually has: what does this break?

```sh
etymon review                  # the queue of branches waiting to be read
etymon review <old> [new]      # one change, on its impact
etymon review --once           # one frame, as text
etymon review --once --view changes <old> <new>
```

## Keys

| Key | Action |
| --- | --- |
| `1` `2` `3` | impact, changes, queue |
| `Tab`, `Shift-Tab` | next or previous screen |
| `j` `k`, arrows | move |
| `Enter` | queue: open the change under the cursor |
| `a` | mark the branch ready, or take the mark back |
| `q`, `Esc` | quit |

## Impact

Everything the change reaches through the call graph, nearest first, indented by
how far away it is. Tests are marked, because they are the files a reviewer wants
to know about first and the ones a plain diff hides among the rest.

```text
┌ Impact  Changes  Queue ───────────────────┐┌ Detail ─────────────────────────────────────────────┐
│modified function parse                    ││function parse                                       │
│  <- render  src/render.rs:4               ││                                                     │
│    <- test_render  tests/render.rs:4  test││the body changed, the name did not                   │
│modified function render                   ││                                                     │
│  <- test_render  tests/render.rs:4  test  ││called by 1                                          │
│                                           ││  render  src/render.rs:4                            │
└───────────────────────────────────────────┘└─────────────────────────────────────────────────────┘
q quit   1/2/3 view   tab next   j/k move   1/5   3 reached, 1 test file(s)
```

The walk goes three steps and stops: a call graph is not a tree, and the reach of
a widely used name is the whole program. What it finds is what the extractor could
see, so a call inside a macro is missing and the screen cannot say so. An empty
impact means "nothing this repository's extractor can follow", not "nothing".

A symbol that calls itself is not listed as reached by its own change.

## Changes

The same list `semantic-diff` prints, grouped by file, with the symbol's body under
the cursor.

```text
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

## Ready

`a` on a waiting branch marks it ready, and the queue says so with a green tick.
The branch moves to the top of the queue: what happens next goes first. `a` again
takes the mark back.

```text
│✓ feature            1 ahead             ││feature                                              │
│  other              2 ahead  !1         ││1 commit the older revision does not have            │
│                                           ││ready: integrate --all will take it                  │
```

Marking and integrating are separate because they are different decisions.
Marking says "this change is right"; integrating moves files into a workspace and
can fail on a merge. A reviewer reading a dozen agent branches wants to say the
first thing quickly and let the second happen once.

```sh
etymon approve feature        # mark, the same as pressing a
etymon approve --drop feature # take the mark back
etymon integrate --all        # merge every ready branch into main, in order
```

`integrate --all` merges into `main` in the order the branches were marked, prints
one line per merge, and rewrites the list after each one, so an interrupted run
does not redo what it finished. It stops at the first branch that cannot be merged
and leaves it, and everything after it, ready: a failed merge is a question for a
person.

## When a merge stops

The branch that stopped is marked `blocked` in the list, and the queue puts it
first:

```text
│✗ feature-b            1 ahead             ││feature-b                                            │
│✓ feature-a            1 ahead             ││1 commit the older revision does not have            │
│  other                2 ahead  !1         ││                                                     │
│                                           ││blocked: src/lib.rs lines 2-2                        │
│                                           ││                                                     │
│                                           ││enter opens the file it stopped on                   │
```

`✗` in red, not `✓` in green: it is the one thing in the queue that cannot wait.
The detail says which file and which lines of the merged result disagree, and
`Enter` opens the change on that file with the cursor on its first change.

The lines are worked out again each time the screen is drawn, by running the merge
without writing anything (`history::blockers`), not read back from the list: the
list records that a merge stopped, the merge says where. A branch that moves after
it was blocked is not blocked any more but waiting: the approval it carried named
the old tip, and an approval is about a change.

Marking the branch again clears the block — that is how a fixed branch is offered
another try — and `integrate --all` marks it again if it stops again.

## The ready list

The list lives in `.etymon/ready`, one line per entry:

```text
<commit hex> <branch> [blocked] approved-by=<actor>
```

The commit is recorded, not only the name, because an approval is about a change,
and the actor is recorded because an `OWNERS.toml` rule may only accept an
approval from a listed owner.
A branch that moves after it was marked is not approved any more: `integrate --all`
says so, drops the entry, and waits for the change to be read again. A line that
does not parse is skipped — the file is a note a reviewer left for themselves, and
one bad line should not cost the list.

## Queue

Every branch holding commits `main` does not have, oldest first, with how many,
and with what it shares with the others. A branch an `OWNERS.toml` rule would
refuse carries `⚖ policy`, and the detail pane names the rules. The order is by what cannot wait: blocked
first, then what was marked ready, then the rest. `Enter` opens the one under the
cursor, and the queue stays one keypress away.

```text
┌ Impact  Changes  Queue ───────────────────┐┌ Detail ─────────────────────────────────────────────┐
│a                    1 ahead  !2           ││a                                                    │
│b                    1 ahead  !2           ││1 commit the older revision does not have            │
│c                    1 ahead  !2           ││                                                     │
│d                    1 ahead               ││1 symbol also touched by b                           │
│                                           ││1 symbol also touched by c, 1 structural             │
│                                           ││                                                     │
│                                           ││enter opens it                                       │
└───────────────────────────────────────────┘└─────────────────────────────────────────────────────┘
q quit   1/2/3 view   tab next   j/k move   1/4   4 waiting, 3 conflicting
```

## JSON

```sh
etymon review --once --json <old> <new>
```

`--json` requires `--once`; it returns the same fixed-size text frame the `--once`
screen prints, so a test or a CI job can compare a screen as text.

## Related commands

```sh
etymon semantic-diff <old> <new>
etymon conflicts main feature
etymon callers parse
etymon impact parse
```

`semantic-diff` is the data behind the Changes screen. `conflicts` compares two
branches by symbol. `callers` and `impact` are the same graph the Impact screen
walks.

---

[Documentation site](https://YoannDev90.github.io/etymon/) · [Repository](https://github.com/YoannDev90/etymon) · [All pages](Home)
