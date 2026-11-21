# Benchmarks

Numbers, so that the claims can be checked. One machine, one shape at a time; this
is not a comparison with Git, and it does not pretend to be one.

## Method

```sh
cargo build --release -p etymon-cli
benches/generate.sh /tmp/etymon-bench 200 20   # synthetic repository
benches/run.sh /tmp/etymon-bench
```

`hyperfine` runs each command several times after a warmup and reports the mean.
Cold measurements delete `.etymon/semantic` before every run, which is what a fresh
clone looks like.

Two shapes were measured:

| Shape | Files | Source |
|---|---|---|
| Synthetic | 204 | 956K — 200 small modules that import and call each other, 3 files of 400 functions |
| Real | 77 | 772K — etymon's own crates, copied into a repository and committed twice |

## Results, 2026-11-21

| Command | Synthetic | Real |
|---|---|---|
| `semantic-diff`, cold | 115 ms | 106 ms |
| `semantic-diff`, warm | 13 ms | 7.6 ms |
| `callers`, warm | 7.3 ms | — |
| `impact`, warm | 7.8 ms | 4.6 ms |
| `log`, whole history | 1.6 ms | — |

| Disk | Synthetic | Real |
|---|---|---|
| Working tree | 956K | 772K |
| Objects | 2.5M | 1.3M |
| Extract cache | 2.4M | 756K |

## What the numbers say

**The cache pays.** 8.8× on the synthetic repository, 14× on real code. Without it,
every query pays to parse and fingerprint every file of both revisions.

**Cold cost is parsing.** 0.5 ms per file on the synthetic shape, 1.4 ms on real
code, and it is tree-sitter doing the work. That is the floor for any query that
touches a revision the cache has never seen.

**Graph queries are cheap once extracted.** `callers` and `impact` cost the same as
a warm `semantic-diff` minus the comparison, which is to say almost nothing. The
work is extraction, not traversal.

**The sketch is the expensive part of the cache.** It is 128 bytes per symbol,
written as 256 hex characters, and on the synthetic shape the cache ends up 2.4×
the size of the source. That is the price of recognising a symbol that moved and
changed without keeping its token set. The knob exists (`SKETCH` in
`etymon-semantic`), and it has not been turned: halving it would halve the cache
and make the similarity estimate noisier, and there is no measurement yet that says
which side is worth it.

## What is not measured

- **Memory.** `hyperfine` reports wall time. Peak resident size needs a different
  tool and has not been collected.
- **The daemon, the log, workspaces and merges.** They have no benchmark at all,
  which is the largest gap in this file.
- **Scaling.** 200 files and 77 files say nothing about 50 000. The shape of the
  curve is unknown.
