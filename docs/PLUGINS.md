# Plugins

A plugin is a WebAssembly module a repository opts into by path. It runs inside
`etymon`, is handed files, and answers with a list of problems. Today the only
kind is `check`; the ABI is versioned so a second kind can arrive without
breaking the first.

The design question this answers is issue #74: which runtime, which interface,
and how much trust. The short version: `wasmi` (an interpreter, no JIT, no
compiler), an empty import set, JSON over linear memory, and fuel as the bound.

## Where a plugin lives

`.etymon/plugins/*.wasm`, plus whatever `--plugin PATH` names. Nothing is loaded
from `PATH`, from a manifest in the repository, or from the network: a plugin
runs because a file is in a directory the user controls, and that is the whole
permission model.

Plugins are local metadata, like hooks and the audit key. They are not cloned,
not exported to Git, not backed up, not packed into an index and not seen by
`fsck`. A repository that arrives from a remote never brings code with it.

The host accepts the text format too, so a plugin can be a file a reviewer reads
before running it: `examples/plugins/no-unwrap.wat` is one.

## What a guest cannot do

The linker is empty. A module that imports anything is refused at load time, by
name, so the set of capabilities a guest has is visible in one place:

```rust
Linker::new(&engine) // no host functions, ever
```

That single choice gives determinism and isolation at once:

- no clock, so nothing depends on when it ran;
- no randomness, so the same request gives the same answer;
- no filesystem, so a checker sees only the files the host hands it;
- no network, so a plugin cannot exfiltrate a repository or fetch instructions;
- no start function, so loading a module runs no code.

On top of the linker:

- **fuel** bounds the work of one call (200 million instructions by default);
- **memory** bounds the linear memory a guest may grow (64 MiB by default);
- **bytes** bounds one request and one answer (8 MiB by default), checked
  before a byte is read from guest memory;
- one instance is loaded once and reused across calls, so a checker does not pay
  the compile cost per file.

A guest that runs out of fuel, traps, or answers bytes that are not the answer
schema is an error naming the plugin; the run stops. There is no retry and no
partial answer.

`ETYMON_PLUGIN_FUEL`, `ETYMON_PLUGIN_MEMORY` and `ETYMON_PLUGIN_BYTES` set the
limits. An invalid value fails the run rather than being ignored, like every
other limit in this repository.

## The ABI

Four exports, and two JSON documents. `abi` is `1`.

| Export | Signature | Meaning |
| --- | --- | --- |
| `memory` | memory | the guest's linear memory |
| `etymon_alloc` | `(i32) -> i32` | reserve `len` bytes, answer the pointer |
| `etymon_manifest` | `() -> i64` | the manifest, as `(ptr << 32) \| len` |
| `etymon_run` | `(i32, i32) -> i64` | run over the request, answer as `(ptr << 32) \| len` |

The host writes the request into memory returned by `etymon_alloc`, calls
`etymon_run(ptr, len)`, and reads `len` bytes back from `ptr`. Packing pointer and
length into one 64-bit answer is what keeps the surface at four exports: no
out-parameter, no second call to learn the length.

The manifest:

```json
{"abi":1,"name":"no-unwrap","kind":"check","version":"1","description":"Reports files that call unwrap()."}
```

`name` is what the report attributes a problem to, `kind` must match the kind of
plugin the host is running, and `abi` must match the host's. An unknown `abi` or
`kind` is refused: a reader never guesses.

The request:

```json
{"abi":1,"kind":"check","files":[{"path":"src/lib.rs","text":"pub fn a() {}\n"}]}
```

The answer:

```json
{"problems":[{"path":"src/lib.rs","line":3,"severity":"error","code":"no-unwrap","message":"do not call unwrap()"}]}
```

`line` is optional, `severity` is `error` or `warning`, and `code` is a
short stable word the plugin owns. The host checks that every `path` is one of
the files it sent, so a plugin cannot report on a file it was not given.

Requests are batched: the host fills a request up to the byte limit and calls
again for the rest, so a repository larger than the limit is checked in several
calls rather than refused. Files that are not text (a NUL byte) and files larger
than one request are skipped.

## The two kinds, and the one that is next

`check` is implemented: files in, problems out, no writes. The shape is
deliberately the same one an extractor would use, which is why the ABI carries
`kind` in both the manifest and the request. A future `extract` kind would take
one file and answer the same symbols the built-in extractors answer:

```wit
// Sketch, not shipped: the ABI above is what exists.
package etymon:plugin@1;

interface check {
  record file { path: string, text: string }
  record problem { path: string, line: option<u32>, severity: severity, code: string, message: string }
  enum severity { error, warning, note }
  check: func(files: list<file>) -> list<problem>;
}

interface extract {
  record symbol { name: string, kind: symbol-kind, start: u32, end: u32 }
  record call { from: string, name: string, line: u32 }
  extract: func(path: string, text: string) -> tuple<list<symbol>, list<call>>;
}
```

Two things keep that door open without opening it now: the request carries
`kind`, and the answer is a JSON object rather than an array, so a second kind
adds a field instead of changing the shape. When an extractor plugin lands it
must obey the same rule the built-in extractors obey — per blob, pure, and never
answering from a file it has not read — and `SemanticExtractor::version` has to
learn that a plugin is part of the answer.

## Why `wasmi` and not `wasmtime`

Both run the same module. The difference is a compiler in the build and a JIT in
the process, against an interpreter that is slower per instruction.

Measured on the 4-core Linux sandbox used for the other numbers in
`docs/BENCHMARKS.md`, one guest (`bench` shape: `etymon_alloc`, a `run` that
answers 2 bytes, and a `spin` loop), release profile, cold build:

| | `wasmi` 2 | `wasmtime` 52 |
| --- | --- | --- |
| normal dependencies | 10 crates | 64 crates, 5 of them Cranelift |
| clean release build | 181 s | 184 s |
| binary, release | 4.6 MB | 20.5 MB |
| load + instantiate | 0.34 ms | 2.3 ms |
| one call (alloc + run) | 170 ns | 70 ns |
| 10 million loop iterations | 35.3 ms | 6.0 ms |

The build time is a wash on this machine: both are dominated by the crates
around the runtime, not by the runtime. Everything else is the trade. The
interpreter is 5.9 times slower on a tight loop and 2.4 times slower on a call,
and pays 0.34 ms to load a module instead of 2.3 ms. In exchange it is 4.5 times
smaller, adds ten crates instead of sixty-four, and never executes generated
code.

That last point is the one that decides it. `wasmtime` maps its JIT output with
`PROT_EXEC` inside the process that also holds the repository, the object store
and the log. A bug in a plugin then matters in a way a bug in an interpreter
cannot: there is no writable executable memory to reach. For a VCS whose whole
promise is that a repository is a few immutable files, that is worth 6 times the
instructions.

It also keeps the target list open: `wasmi` is `no_std`-capable and builds where
`wasmtime` does not, so a plugin host on a phone or in a constrained runner stays
plausible.

What that costs in practice is measured below: the shipped naive scanner takes
15 ms over 526 KiB of text under `wasmi`, against roughly 2.6 ms under a JIT, in
a pass where extraction of the same files takes about 280 ms. Five percent of the
neighbours against one percent, for a binary a quarter of the size and fifty-four
fewer crates. If a plugin ever needs to do heavy compute — compile something,
match regular expressions over tens of megabytes — this is the number to revisit,
and the decision is one Cargo feature list away from being wrong.

### The feature list is load-bearing

`wasmi` without `auto-dispatch` and `deterministic` recurses once per instruction
in the interpreter. A guest that loops then aborts the *host* with
`fatal runtime error: stack overflow`, which is not an error a plugin may cause.
Both features are in `Cargo.toml` and a test holds the fuel path to a clean
error, so a change to that list fails the build's tests rather than a user's
checkout.

## What one call costs

Two measurements, because they answer different questions.

`benches/plugin-overhead.sh` measures the *boundary*: a guest that answers a fixed
107-byte body and ignores the request, so every microsecond is the host's work —
encode the request to JSON, copy it into guest memory, call, decode the answer.
Median of 3000 calls, one warm instance:

| files per call | request | one call |
| --- | --- | --- |
| 0 | 35 B | 0.6 us |
| 1 | 2.8 KiB | 2.1 us |
| 20 | 56 KiB | 29 us |

Loading and instantiating the 1 KiB guest is 0.3 ms, paid once per run.

`cargo run --release -p etymon-plugin --example scan -- 30 20` measures a *working*
guest: the shipped `no-unwrap.wat`, which walks every byte it is given with a
naive six-byte match.

| files | text | one call |
| --- | --- | --- |
| 20 | 52 KiB | 2.0 ms |
| 200 | 526 KiB | 15.1 ms |

The scanner costs about 70 times the boundary that carries it, and about 28 ns per
byte. That is the naive text-format guest, not the host: a plugin compiled from
Rust does word-at-a-time matching and lands far below this. The number to keep is
the ratio against the pass beside it: `docs/BENCHMARKS.md` measures a cold
`semantic-diff` over 77 files at 106 ms, about 1.4 ms per file, so a checker over
526 KiB of text pays 15 ms next to roughly 280 ms of extraction — around five
percent, and under one percent of it would be `wasmtime`.

## Trust, honestly

A plugin is code the user installed, and `wasmi` is a sandbox, not a security
boundary against a hostile *author*:

- the linker means a guest cannot reach the clock, the filesystem or the network,
  and fuel means it cannot spin forever;
- but it can lie: it can report a problem that is not there, or miss one that is,
  and no signature stops that.

So a plugin is trusted the way a hook is trusted: it runs with the user's
decision, and its answer is a report, not a gate the repository enforces by
itself. `plugin check` fails the command on an error; whether that blocks a
commit is up to the `pre-commit` hook or CI the user writes.

There is no plugin registry, no signature, and no download. A future registry
would need a key story and a pinned digest before it could be worth the attack
surface, and this document would have to say what a plugin is allowed to see
before a repository accepts one from elsewhere.

## Limits

- One kind: `check`. An `extract` kind is sketched above and not implemented.
- A plugin cannot see the commit, the branch, the revision or the diff; it sees
  file paths and text. Anything else would need a new field and a new `abi`.
- `plugin check` reads the working tree only, and only files the ignore rules
  keep: `--rev` would need the tree reader and is not implemented.
- The report is a list, not a fix. A plugin cannot write, stage or commit.
- Nothing runs a plugin on the daemon's behalf, so a check never holds the log
  writer lock and never blocks a commit.
