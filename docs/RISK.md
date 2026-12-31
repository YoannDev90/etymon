# Risk

`etymon risk <symbol|path>` answers one question with one number: if this
changes, how much can it break? It is a score with its reasons, not a policy.
Nothing reads it to block a merge or gate a commit.

The score is deterministic: the same revision and the same flags give the same
number, because every factor is a count over the semantic graph, the tree or the
first-parent history, and the lists behind them are sorted.

## Factors

Every factor has a name, the value it measured, the points it added and, when it
has one, its cap. The weights live in `crates/etymon-cli/src/risk.rs` next to
these constants; changing one is a documented change with a test.

| factor | measure | points | cap |
| --- | --- | --- | --- |
| `fan-in` | distinct callers of the symbol | 3 per caller | 50 callers |
| `reach` | symbols within two reverse call hops | 1 per 10 | 200 symbols |
| `exported` | the signature starts with `pub` | 20 | — |
| `untested` | no `Test` edge reaches it within three hops | 25 | — |
| `churn` | commits touching the file in the last `--churn` (default 50) | 2 per commit | 20 points |
| `young` | the symbol is absent from the parent commit | 10 | — |

`reach` walks the call graph the way a change travels: to the callers of the
callers. A symbol nobody calls has no reach, and the score says so.

`exported` is read from the declaration signature, because that is what the
extractor keeps: a Rust `pub` prefix. A language without a visibility marker
scores 0 for this factor rather than guessing.

`untested` is the absence of a test that reaches the symbol, directly or through
three hops of callers. A test file that names the symbol in a `Test` edge counts,
whether or not it would fail.

## A file

`etymon risk src/lib.rs` scores the file when the path names one, and a symbol
only when no file carries the name. A file has three factors: the sum of its
symbols' fan-in (each capped at 50, the sum capped at 50), `untested` when no
test reaches any of its symbols, and its own churn.

## Output

```text
risk busy (symbol) at 03436ec2facb: 87
  fan-in       10, cap 50  +30
  reach         1, cap 200  +0
  exported    yes  +20
  untested    yes  +25
  churn         1, cap 10  +2
  young       yes  +10
```

`--json` carries the same answer as data: `target`, `mode` (`symbol` or `file`),
`revision`, `score` and `factors`, each with `name`, `value`, `points` and
`cap`. The envelope is the usual one, with `schema: 1` and `command: "risk"`.

## Out of scope

Ranking a queue, blocking a merge, gating a commit. This is a number with its
reasons; a policy that acts on it is a later issue.
