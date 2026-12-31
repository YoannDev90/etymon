# etymon

**Version control that understands your code — for humans and agents alike.**

Etymon is a version control system built on a simple idea: a diff should tell you
what changed in your code, not which lines moved. It stores objects by content
hash, walks history through a compact commit DAG, and — unlike line-based tools —
tracks symbols and structure, so a function that moved to another file or was
renamed is still recognized as the same function.

The name comes from philology: an *etymon* is the ancestral form of a word, the
root that later forms descend from. That is what Etymon tries to preserve for your
codebase — lineage, not just snapshots.

## Why

Line-based version control answers the wrong question. It tells you that 40 lines
were deleted in one file and 40 added in another; it does not tell you that a
function was moved. It reports a rename as a delete plus an add and guesses
afterwards. It treats a reordered pair of independent blocks as a total rewrite.
It has no notion of a symbol, a call site, or an import, so it cannot answer
"what breaks if I change this signature?".

Etymon keeps the parts of Git's model that are genuinely good — a content-addressed
object store and a directed acyclic graph of commits — and rebuilds the layers
above them around structure rather than lines.

## Objective

Etymon is meant to be used by humans and by AI agents as first-class users, and
everything is optimized for that: heavy workflows, gigantic codebases, and the
sharing of derived intelligence.

- **Scale.** Every operation stays usable on repositories with millions of
  objects, with no full-history scan on the hot path.
- **Concurrency.** Many readers, no lock contention, no duplicated work.
- **Sharing.** Derived indexes are content-addressed and portable, so work done
  once is reused instead of rebuilt — without polluting the source history.

## Install

Linux x86-64 and arm64 releases are on the
[releases page](https://github.com/YoannDev90/etymon/releases). The installer
reads the latest release, verifies its SHA-256, and installs `etymon`,
`etyemond` and `etymon-server` together:

```sh
curl -fsSLO https://raw.githubusercontent.com/YoannDev90/etymon/main/install.sh
sh install.sh
```

It installs into `~/.local/bin` for a user and `/usr/local/bin` for root; use
`--dir DIR` to choose another directory. `--auto-update` also installs a daily
systemd timer.

Update the local binaries in place with:

```sh
etymon update
etymon update --check
```

See [docs/UPDATE.md](docs/UPDATE.md) for the options, the auto-update timer and
the checksum rules. A Debian package install is upgraded with `apt`, not with
`etymon update`.

## Documentation

- [Documentation site](https://YoannDev90.github.io/etymon/) — install, guides,
  command reference and examples.
- [docs/PLAN.md](docs/PLAN.md) — design, crate layout, phases and benchmarks.
- [docs/CLI.md](docs/CLI.md) — the Git-compatible command surface.
- [docs/FORMAT.md](docs/FORMAT.md) — the normative on-disk format.
- [docs/UPDATE.md](docs/UPDATE.md) — Linux installer, `etymon update` and the
  optional systemd timer.
- [docs/SEMANTIC.md](docs/SEMANTIC.md) — extraction, symbols, call graph and cache.
- [docs/CODE-MAP.md](docs/CODE-MAP.md) — the `etymon map` graph.
- [docs/LINEAGE.md](docs/LINEAGE.md) — symbol history and blame.
- [docs/REVIEW.md](docs/REVIEW.md) — the terminal review screen.
- [docs/INDEX.md](docs/INDEX.md) — portable, shareable derived artifacts.
- [docs/LANGUAGES.md](docs/LANGUAGES.md) — the tree-sitter language audit.
- [docs/GIT.md](docs/GIT.md) — Git import/export bridge, fidelity report and limits.
- [docs/BACKUP.md](docs/BACKUP.md) — backup and restore.
- [docs/GC.md](docs/GC.md) — collection roots, epochs and the writer guard.
- [docs/CAS.md](docs/CAS.md) — the HTTP object plane.
- [docs/SERVER.md](docs/SERVER.md) — the self-hosted multi-repository server,
  its configuration, tokens and deployment.
- [docs/DAEMON.md](docs/DAEMON.md) — the daemon, leases, authorization and Raft.
- [docs/AUDIT.md](docs/AUDIT.md) — signed audit checkpoints.
- [docs/HOOKS.md](docs/HOOKS.md) — repository hooks: which ones run, and how to
  skip them.
- [docs/OWNERS.md](docs/OWNERS.md) — ownership that follows symbols: the tracked
  `OWNERS.toml`, its selectors and where it is enforced.
- [docs/PLUGINS.md](docs/PLUGINS.md) — check plugins as WebAssembly modules, the
  ABI, and why the host links nothing.
- [docs/OPEN-QUESTIONS.md](docs/OPEN-QUESTIONS.md) — decisions still to be made.
- [docs/RELEASE.md](docs/RELEASE.md) — format-3 compatibility, migration and limits.

## Status

Early, and working: object store, atomic log, daemon and Raft cluster, workspaces,
semantic diff and call graph across 31 tree-sitter grammars, affected-test
selection, lineage, a portable derived-artifact index, signed audit checkpoints,
a review screen, repository hooks, WebAssembly check plugins, a self-hosted
multi-repository HTTP server,
and a Git import/export bridge for loose and packed SHA-1 and SHA-256 objects,
with incremental and resumable import and checked-out submodules as child
repositories.

## License

Released into the public domain under the [Unlicense](LICENSE).
