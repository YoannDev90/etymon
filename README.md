# etymon

**Version control built for agents working on very large repositories.**

Etymon is an alternative to Git for one specific, growing workload: AI agents
reading, navigating and reasoning about codebases that are too large to hold in
context. It keeps the parts of Git's model that are good — a content-addressed
object store and a commit DAG — and adds the layer Git never had: fast, shared,
semantic indexes that an agent can query in milliseconds.

The name comes from philology: an *etymon* is the ancestral form of a word, the
root that later forms descend from. Etymon keeps track of where code came from.

## The problem

An agent working on a large repository asks questions Git answers badly:

| Question | Git today |
| --- | --- |
| Where is this function defined? | `grep`, then disambiguate by hand |
| Who calls it? | `grep`, with false positives |
| What breaks if I change this signature? | nothing answers this |
| What changed semantically on this branch? | a line diff, thousands of lines long |
| Where did this function move to? | `git log --follow`, reconstructed after the fact |

Worse, every answer starts from cold. The expensive derived data Git does have —
the commit graph, the changed-path Bloom filters — is rebuilt per clone, never
shared, and locked while it is written. Ten agents on the same monorepo each pay
for it again.

## The idea: shared sidecar indexes

Etymon never writes to your repository. It reads it, and publishes its derived
data — commit graph, symbol graph, chunk manifests, path filters — into a
**content-addressed sidecar store**, keyed by commit object ID.

Because an index for commit `X` is a pure function of `X`:

- **Nothing to coordinate.** Immutable artifacts, no locks, no staleness races,
  no "index is locked by another process".
- **Shared by construction.** Two clones, ten agents, CI and a laptop all resolve
  the same commit to the same index. The store is global and keyed only by commit
  OID, so forks share it too.
- **Invisible to Git.** No new files in `.git`, no rewritten refs, no format
  migration. Your repository stays a normal repository; delete the sidecar and
  nothing breaks.

Cold start becomes a lookup instead of a full history walk. That is the whole
trick: an agent should never pay twice for an index that already exists.

## What an agent gets

*Illustrative — this interface is a target, not an implementation.*

```console
$ etymon index --fetch              # reuse a published index, build only what is missing
$ etymon where parse_config --json  # definition sites, resolved
$ etymon calls Config::load --json  # call sites, with a certainty level
$ etymon impact --symbol Config::load --json
$ etymon changed --since origin/main --semantic
```

Machine-readable by default, stable schema, bounded output. Built to be called in
a loop by a model, not read by a human.

## Design principles

- **Read Git, do not replace it (yet).** Etymon indexes existing repositories
  without converting them. A standalone object store is a later phase, not a
  prerequisite for being useful.
- **Derived data is a pure function of content.** Same commit, same index,
  everywhere.
- **Semantic analysis is optional.** If a parser fails, queries fall back to
  syntax and text. Never a hard dependency.
- **Every cache is versioned.** A parser upgrade must not silently reuse stale
  results.
- **Measure on real repositories.** Linux, Chromium, rust-lang/rust — or it does
  not count.

## Status

Early. This repository contains a plan and a license. The read-only Git reader
and the sidecar store come first.

## Documentation

- [docs/PLAN.md](docs/PLAN.md) — design, crate layout, phases, benchmarks.

## License

Released into the public domain under the [Unlicense](LICENSE).
