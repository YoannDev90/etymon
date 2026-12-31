# Review

```
etymon review                 # the queue of branches waiting to be read
etymon review <old> [new]     # one change, on its impact
etymon review --once          # one frame, as text
```

A change read as code, on three screens. The first one is the question a reviewer
actually has — what does this break? — so it opens there.

| key | does |
|---|---|
| `1` `2` `3`, `Tab`, `Shift-Tab` | impact, changes, queue |
| `j` `k`, arrows | move |
| `Enter` | on the queue: open the change under the cursor |
| `q`, `Esc` | quit |

## Impact

Everything the change reaches through the call graph, nearest first, indented by how
far away it is. Tests are marked, because they are the files a reviewer wants to know
about first and the ones a plain diff hides among the rest.

```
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

The walk goes three steps and stops: a call graph is not a tree, and the reach of a
widely used name is the whole program. What it finds is what the extractor could see,
so a call through a receiver whose type is not stated is missing and the screen
cannot say so — an empty impact means "nothing that this repository's extractor
can follow", not "nothing".

A symbol that calls itself is not listed as reached by its own change.

## Changes

The same list `semantic-diff` prints, grouped by file, with the symbol's body under the
cursor.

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

## Ready

`a` on a waiting branch marks it ready, and the queue says so with a green tick. The
branch moves to the top of the queue: what happens next goes first. `a` again takes the
mark back.

```
│✓ feature            1 ahead             ││feature                                              │
│  other              2 ahead  !1         ││1 commit the older revision does not have            │
│                                           ││ready: integrate --all will take it                  │
```

Marking and integrating are separate because they are different decisions. Marking says
"this change is right"; integrating moves files into a workspace and can fail on a
merge. A reviewer who is reading a dozen agent branches wants to say the first thing
quickly and let the second happen once.

```
etymon approve feature        # mark, the same as pressing a
etymon approve --drop feature # take the mark back
etymon integrate --all        # merge every ready branch into main, in order
```

`integrate --all` merges into `main` in the order the branches were marked, prints one
line per merge, and rewrites the list after each one, so a run that is interrupted does
not redo what it finished. It stops at the first branch that cannot be merged and leaves
it, and everything after it, ready: a failed merge is a question for a person.

### When a merge stops

The branch that stopped is marked `blocked` in the list, and the queue puts it first:

```
│✗ feature-b            1 ahead             ││feature-b                                            │
│✓ feature-a            1 ahead             ││1 commit the older revision does not have            │
│  other                2 ahead  !1         ││                                                     │
│                                           ││blocked: src/lib.rs lines 2-2                        │
│                                           ││                                                     │
│                                           ││enter opens the file it stopped on                   │
```

`✗` in red, not `✓` in green: it is the one thing in the queue that cannot wait. The
detail says which file and which lines of the merged result disagree, and `Enter` opens
the change on that file with the cursor on its first change, so the body under it is the
side the branch wrote. Opening the queue with no revision does the same, because that is
what a reviewer has to look at first.

The lines are worked out again each time the screen is drawn, by running the merge
without writing anything (`blockers`), not read back from the list: the list records
that a merge stopped, the merge says where. So the screen never shows a stale reason.
A branch that moves after it was blocked is not blocked any more but waiting: the
approval it carried named the old tip, and an approval is about a change.

Marking the branch again clears the block — that is how a fixed branch is offered
another try — and `integrate --all` marks it again if it stops again.

The list lives in `.etymon/ready`, one line per entry:

```
<commit hex> <branch> [flags]
```

`flags` is empty, `blocked`, `approved-by=<actor>`, or both separated by a comma
(`blocked,approved-by=uid:1000`). The approver is the actor `etymon approve` ran
as, which is the same string the log records, and it is what an `OWNERS.toml`
rule that asks for review is checked against (`docs/OWNERS.md`). A line written
before this field existed carries no approver, and an older binary reading a new
line drops the flags it does not know when it rewrites the file — an approval
that is lost, never one that is invented.

The commit is recorded, not only the name, because an approval is about a change. A
branch that moves after it was marked is not approved any more: `integrate --all` says
so, drops the entry, and waits for the change to be read again. A line that does not
parse is skipped — the file is a note a reviewer left for themselves, and one bad line
should not cost the list.

## Queue

Every branch holding commits `main` does not have, oldest first, with how many, and
with what it shares with the others. The order is by what cannot wait: blocked first,
then what was marked ready, then the rest. `Enter` opens the one under the cursor, and
the queue stays one keypress away.

```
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

`!2` means two symbols this branch touched are also touched by another branch, in a
different way. `=2` in grey means the other branch changed them the same way: two
agents who made the same fix, which needs no attention. The detail names the branch
and says how many of the shared symbols are structural — renamed here, edited there,
removed here, added there — which is the kind that no text merge can settle.

This is a warning, not a verdict. The comparison is `etymon conflicts` between each
pair, restricted to the files some branch changed, so it costs one tree walk per branch
and one symbol read per file that moved. A symbol moved out of a file nobody touched is
out of its reach; `etymon conflicts <ours> <theirs>` stays the exact answer for a pair
that matters.

A branch whose tip is already reachable from `main` is not in the queue: there is
nothing left to read. Workspaces are not in the queue either — an uncommitted change
has no revision to compare against, and `etymon status` already answers that.

A branch an `OWNERS.toml` rule would refuse carries `⚖ policy` in the queue, and the
detail pane names the rules: `refused by policy: public-api until an owner approves`.
It is the same evaluator the merge runs, given the approval this exact commit already
carries, so the queue cannot disagree with the answer `integrate` will give. A branch
that would integrate shows nothing: silence is the common case.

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
caller, or a caller the extractor could not see, such as a call through a
receiver whose type is not stated.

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
